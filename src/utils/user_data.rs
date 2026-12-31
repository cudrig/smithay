//! Various utilities used for user data implementations

use std::any::{Any, TypeId};
use std::hash::{Hash, Hasher};
use std::mem::ManuallyDrop;
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::OnceLock;
use std::thread::{self, ThreadId};

use self::list::AppendList;

// `UserData.get()` is called frequently, and unfortunately
// `thread::current().id()` is not very efficient to be calling every time.
#[inline]
fn current_thread_id() -> ThreadId {
    thread_local! {
        static ID: ThreadId = thread::current().id();
    }
    ID.with(|id| *id)
}

/// A wrapper for user data, able to store any type, and correctly
/// handling access from a wrong thread
#[derive(Debug)]
pub struct UserData {
    /// With the type of the value next to it: a [`UserDataMap`] is searched many times per surface and
    /// frame, and asking each value for its type is a call through a pointer to somewhere else in memory.
    inner: OnceLock<(TypeId, UserDataInner)>,
}

#[derive(Debug)]
enum UserDataInner {
    ThreadSafe(Box<dyn Any + Send + Sync + 'static>),
    NonThreadSafe(Box<ManuallyDrop<dyn Any + 'static>>, ThreadId),
}

// UserData itself is always threadsafe, as it only gives access to its
// content if it is Send + Sync, or we are on the right thread
unsafe impl Send for UserData {}
unsafe impl Sync for UserData {}

impl Default for UserData {
    fn default() -> Self {
        Self::new()
    }
}

impl UserData {
    /// Create a new UserData instance
    pub const fn new() -> UserData {
        UserData {
            inner: OnceLock::new(),
        }
    }

    /// Sets the UserData to a given value
    ///
    /// The provided closure is called to init the UserData,
    /// does nothing is the UserData had already been set.
    pub fn set<T: Any + 'static, F: FnOnce() -> T>(&self, f: F) {
        self.inner.get_or_init(|| {
            let value = UserDataInner::NonThreadSafe(Box::new(ManuallyDrop::new(f())), current_thread_id());
            (TypeId::of::<T>(), value)
        });
    }

    /// Sets the UserData to a given threadsafe value
    ///
    /// The provided closure is called to init the UserData,
    /// does nothing is the UserData had already been set.
    pub fn set_threadsafe<T: Any + Send + Sync + 'static, F: FnOnce() -> T>(&self, f: F) {
        self.inner
            .get_or_init(|| (TypeId::of::<T>(), UserDataInner::ThreadSafe(Box::new(f()))));
    }

    /// Attempt to access the wrapped user data
    ///
    /// Will return `None` if either:
    ///
    /// - The requested type `T` does not match the type used for construction
    /// - This `UserData` has been created using the non-threadsafe variant and access
    ///   is attempted from another thread than the one it was created on
    pub fn get<T: 'static>(&self) -> Option<&T> {
        let (type_id, inner) = self.inner.get()?;
        if *type_id != TypeId::of::<T>() {
            return None;
        }
        match inner {
            UserDataInner::ThreadSafe(val) => <dyn Any>::downcast_ref::<T>(&**val),
            &UserDataInner::NonThreadSafe(ref val, threadid) => {
                // only give access if we are on the right thread
                if threadid == current_thread_id() {
                    <dyn Any>::downcast_ref::<T>(&***val)
                } else {
                    None
                }
            }
        }
    }
}

impl Drop for UserData {
    fn drop(&mut self) {
        // only drop non-Send user data if we are on the right thread, leak it otherwise
        if let Some(&mut (_, UserDataInner::NonThreadSafe(ref mut val, threadid))) = self.inner.get_mut() {
            if threadid == current_thread_id() {
                unsafe {
                    ManuallyDrop::drop(&mut **val);
                }
            }
        }
    }
}

/// A storage able to store several values of `UserData`
/// of different types. It behaves similarly to a `TypeMap`.
#[derive(Debug)]
pub struct UserDataMap {
    list: AppendList<UserData>,
    /// Where each value of the list is, by its type, with the next free slot for the ones that coincide: a
    /// surface has some twenty values, and asking for one it does not have went through all of them.
    ///
    /// They are never taken out, so a type that is not found before a free slot is not there.
    slots: [AtomicPtr<UserData>; SLOTS],
}

/// More than the types there are. With more, the rest are only in the list.
const SLOTS: usize = 64;

impl UserDataMap {
    /// Create a new map
    pub fn new() -> UserDataMap {
        UserDataMap {
            list: AppendList::new(),
            slots: [const { AtomicPtr::new(ptr::null_mut()) }; SLOTS],
        }
    }

    /// The slots where a value of type `T` can be, in order.
    #[inline]
    fn slots_of<T: 'static>(&self) -> impl Iterator<Item = &AtomicPtr<UserData>> {
        let mut hasher = super::IdHasher::default();
        TypeId::of::<T>().hash(&mut hasher);
        let (before, after) = self.slots.split_at(hasher.finish() as usize % SLOTS);
        after.iter().chain(before)
    }

    /// Attempt to access the wrapped user data of a given type
    ///
    /// Will return `None` if no value of type `T` is stored in this `UserDataMap`
    /// and accessible from this thread
    pub fn get<T: 'static>(&self) -> Option<&T> {
        for slot in self.slots_of::<T>() {
            let data = slot.load(Ordering::Acquire);
            if data.is_null() {
                return None;
            }
            // SAFETY: it points to a value of `list`, which neither moves nor drops them until it is dropped.
            if let Some(val) = unsafe { &*data }.get::<T>() {
                return Some(val);
            }
        }
        // There are no free slots.
        for user_data in &self.list {
            if let Some(val) = user_data.get::<T>() {
                return Some(val);
            }
        }
        None
    }

    /// Access the user data of a given type, initializing it if required.
    pub fn get_or_insert<T: 'static, F: FnOnce() -> T>(&self, init: F) -> &T {
        match self.get() {
            Some(data) => data,
            None => {
                // Insert the new node.
                self.insert(init);

                // Return it again immediately.
                self.list.iter().last().and_then(|data| data.get::<T>()).unwrap()
            }
        }
    }

    /// Access the user data of a given type, initializing it if required.
    pub fn get_or_insert_threadsafe<T: Send + Sync + 'static, F: FnOnce() -> T>(&self, init: F) -> &T {
        match self.get() {
            Some(data) => data,
            None => {
                // Insert the new node.
                self.insert_threadsafe(init);

                // Return it again immediately.
                self.list.iter().last().and_then(|data| data.get::<T>()).unwrap()
            }
        }
    }

    /// Insert a value in the map if it is not already there
    ///
    /// This is the non-threadsafe variant, the type you insert don't have to be
    /// threadsafe, but they will not be visible from other threads (even if they are
    /// actually threadsafe).
    ///
    /// If the value does not already exist, the closure is called to create it and
    /// this function returns `true`. If the value already exists, the closure is not
    /// called, and this function returns `false`.
    pub fn insert_if_missing<T: 'static, F: FnOnce() -> T>(&self, init: F) -> bool {
        if self.get::<T>().is_some() {
            return false;
        }

        self.insert(init);

        true
    }

    /// Insert a value in the map if it is not already there
    ///
    /// This is the threadsafe variant, the type you insert must be threadsafe and will
    /// be visible from all threads.
    ///
    /// If the value does not already exist, the closure is called to create it and
    /// this function returns `true`. If the value already exists, the closure is not
    /// called, and this function returns `false`.
    pub fn insert_if_missing_threadsafe<T: Send + Sync + 'static, F: FnOnce() -> T>(&self, init: F) -> bool {
        if self.get::<T>().is_some() {
            return false;
        }

        self.insert_threadsafe(init);

        true
    }

    /// Insert a value into the user data.
    fn insert<T: 'static, F: FnOnce() -> T>(&self, init: F) {
        let data = UserData::new();
        data.set(init);
        self.append::<T>(data);
    }

    /// Insert a value into the user data.
    fn insert_threadsafe<T: Send + Sync + 'static, F: FnOnce() -> T>(&self, init: F) {
        let data = UserData::new();
        data.set_threadsafe(init);
        self.append::<T>(data);
    }

    fn append<T: 'static>(&self, data: UserData) {
        let data = self.list.append(data);
        for slot in self.slots_of::<T>() {
            if slot
                .compare_exchange(ptr::null_mut(), data, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                break;
            }
        }
    }
}

impl Default for UserDataMap {
    fn default() -> UserDataMap {
        UserDataMap::new()
    }
}

mod list {
    /*
     * This is a lock-free append-only list, it is used as an implementation
     * detail of the UserDataMap.
     *
     * It was extracted from https://github.com/Diggsey/lockless under MIT license
     * Copyright © Diggory Blake <diggsey@googlemail.com>
     */

    use std::sync::atomic::{AtomicPtr, Ordering};
    use std::{mem, ptr};

    type NodePtr<T> = Option<Box<Node<T>>>;

    #[derive(Debug)]
    struct Node<T> {
        value: T,
        next: AppendList<T>,
    }

    #[derive(Debug)]
    pub struct AppendList<T>(AtomicPtr<Node<T>>);

    impl<T> AppendList<T> {
        fn node_into_raw(ptr: NodePtr<T>) -> *mut Node<T> {
            match ptr {
                Some(b) => Box::into_raw(b),
                None => ptr::null_mut(),
            }
        }
        unsafe fn node_from_raw(ptr: *mut Node<T>) -> NodePtr<T> {
            if ptr.is_null() {
                None
            } else {
                Some(unsafe { Box::from_raw(ptr) })
            }
        }

        fn new_internal(ptr: NodePtr<T>) -> Self {
            AppendList(AtomicPtr::new(Self::node_into_raw(ptr)))
        }

        pub fn new() -> Self {
            Self::new_internal(None)
        }

        /// The pointer is valid until the list is dropped.
        pub fn append(&self, value: T) -> *mut T {
            let node = Self::node_into_raw(Some(Box::new(Node {
                value,
                next: AppendList::new(),
            })));
            // SAFETY: it was just created, and from here on the list owns it.
            unsafe {
                self.append_ptr(node);
                &raw mut (*node).value
            }
        }

        unsafe fn append_ptr(&self, p: *mut Node<T>) {
            loop {
                match self
                    .0
                    .compare_exchange_weak(ptr::null_mut(), p, Ordering::AcqRel, Ordering::Acquire)
                {
                    Ok(_) => return,
                    Err(head) => {
                        if !head.is_null() {
                            return unsafe { (*head).next.append_ptr(p) };
                        }
                    }
                }
            }
        }

        pub fn iter(&self) -> AppendListIterator<'_, T> {
            AppendListIterator(&self.0)
        }

        pub fn iter_mut(&mut self) -> AppendListMutIterator<'_, T> {
            AppendListMutIterator(&mut self.0)
        }
    }

    impl<'a, T> IntoIterator for &'a AppendList<T> {
        type Item = &'a T;
        type IntoIter = AppendListIterator<'a, T>;

        fn into_iter(self) -> AppendListIterator<'a, T> {
            self.iter()
        }
    }

    impl<'a, T> IntoIterator for &'a mut AppendList<T> {
        type Item = &'a mut T;
        type IntoIter = AppendListMutIterator<'a, T>;

        fn into_iter(self) -> AppendListMutIterator<'a, T> {
            self.iter_mut()
        }
    }

    impl<T> Drop for AppendList<T> {
        fn drop(&mut self) {
            unsafe { Self::node_from_raw(mem::replace(self.0.get_mut(), ptr::null_mut())) };
        }
    }

    impl<T> Default for AppendList<T> {
        fn default() -> Self {
            Self::new()
        }
    }

    #[derive(Debug)]
    pub struct AppendListIterator<'a, T>(&'a AtomicPtr<Node<T>>);

    impl<'a, T: 'a> Iterator for AppendListIterator<'a, T> {
        type Item = &'a T;

        fn next(&mut self) -> Option<&'a T> {
            let p = self.0.load(Ordering::Acquire);
            if p.is_null() {
                None
            } else {
                unsafe {
                    self.0 = &(*p).next.0;
                    Some(&(*p).value)
                }
            }
        }
    }

    #[derive(Debug)]
    pub struct AppendListMutIterator<'a, T>(&'a mut AtomicPtr<Node<T>>);

    impl<'a, T: 'a> Iterator for AppendListMutIterator<'a, T> {
        type Item = &'a mut T;

        fn next(&mut self) -> Option<&'a mut T> {
            let p = self.0.load(Ordering::Acquire);
            if p.is_null() {
                None
            } else {
                unsafe {
                    self.0 = &mut (*p).next.0;
                    Some(&mut (*p).value)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::UserDataMap;

    #[test]
    fn insert_twice() {
        let map = UserDataMap::new();

        assert_eq!(map.get::<usize>(), None);
        assert!(map.insert_if_missing(|| 42usize));
        assert!(!map.insert_if_missing(|| 43usize));
        assert_eq!(map.get::<usize>(), Some(&42));
    }

    /// With more types than slots, the rest are looked for in the list.
    #[test]
    fn more_types_than_slots() {
        struct Numbered<const N: usize>(usize);
        fn insert<const N: usize>(map: &UserDataMap) {
            assert!(map.get::<Numbered<N>>().is_none());
            assert!(map.insert_if_missing(|| Numbered::<N>(N)));
        }
        fn check<const N: usize>(map: &UserDataMap) {
            assert_eq!(map.get::<Numbered<N>>().map(|n| n.0), Some(N));
        }
        macro_rules! all {
            ($what:ident, $map:expr, $($high:literal)*) => { $(all!(@ $what, $map, $high, 0 1 2 3 4 5 6 7 8 9);)* };
            (@ $what:ident, $map:expr, $high:literal, $($low:literal)*) => { $($what::<{ $high * 10 + $low }>($map);)* };
        }
        let map = UserDataMap::new();
        all!(insert, &map, 0 1 2 3 4 5 6 7);
        all!(check, &map, 0 1 2 3 4 5 6 7);
        assert!(map.get::<Numbered<80>>().is_none());
    }

    #[test]
    fn each_type_has_its_value() {
        let map = UserDataMap::new();
        map.insert_if_missing(|| 1u32);
        map.insert_if_missing_threadsafe(|| "two");
        map.insert_if_missing(|| 3u64);

        assert_eq!(map.get::<u32>(), Some(&1));
        assert_eq!(map.get::<&str>(), Some(&"two"));
        assert_eq!(map.get::<u64>(), Some(&3));
        assert_eq!(map.get::<i32>(), None);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                assert_eq!(map.get::<&str>(), Some(&"two"));
                assert_eq!(map.get::<u32>(), None);
            });
        });
    }
}
