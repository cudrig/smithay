use super::OutputDamageTracker;
use crate::{
    backend::renderer::{
        element::{Element, Id},
        utils::{CommitCounter, DamageSet, OpaqueRegions},
    },
    utils::{Buffer, Physical, Point, Rectangle, Scale, Transform},
};

const SIZE: i32 = 24;

#[derive(Debug, Clone)]
struct TestElement {
    id: Id,
    commit: CommitCounter,
    geometry: Rectangle<i32, Physical>,
    opaque: bool,
}

impl TestElement {
    fn new(x: i32, y: i32, w: i32, h: i32, opaque: bool) -> Self {
        TestElement {
            id: Id::new(),
            commit: CommitCounter::default(),
            geometry: Rectangle::new((x, y).into(), (w, h).into()),
            opaque,
        }
    }
}

impl Element for TestElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        Rectangle::from_size((1.0, 1.0).into())
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.geometry
    }

    fn damage_since(&self, _scale: Scale<f64>, commit: Option<CommitCounter>) -> DamageSet<i32, Physical> {
        if commit == Some(self.commit) {
            DamageSet::default()
        } else {
            DamageSet::from_slice(&[Rectangle::from_size(self.geometry.size)])
        }
    }

    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        if self.opaque {
            OpaqueRegions::from_slice(&[Rectangle::from_size(self.geometry.size)])
        } else {
            OpaqueRegions::default()
        }
    }
}

fn tracker() -> OutputDamageTracker {
    OutputDamageTracker::new((SIZE, SIZE), 1.0, Transform::Normal)
}

fn damage(tracker: &mut OutputDamageTracker, elements: &[TestElement]) -> Vec<Rectangle<i32, Physical>> {
    tracker.damage_output(1, elements).unwrap().0.cloned().unwrap_or_default()
}

/// What is seen at a pixel: the elements from the front to the first opaque one
fn seen(
    elements: &[TestElement],
    pixel: Point<i32, Physical>,
) -> Vec<(Id, CommitCounter, Rectangle<i32, Physical>)> {
    let mut seen = Vec::new();
    for element in elements.iter().filter(|e| e.geometry.contains(pixel)) {
        seen.push((element.id.clone(), element.commit, element.geometry));
        if element.opaque {
            break;
        }
    }
    seen
}

fn pixels() -> impl Iterator<Item = Point<i32, Physical>> {
    (0..SIZE).flat_map(|y| (0..SIZE).map(move |x| (x, y).into()))
}

#[test]
fn an_element_added_or_removed_in_front_only_damages_itself() {
    let mut tracker = tracker();
    let wallpaper = TestElement::new(0, 0, SIZE, SIZE, true);
    let window = TestElement::new(4, 4, 10, 10, false);
    let popup = TestElement::new(6, 6, 3, 3, false);
    let without = [window.clone(), wallpaper.clone()];
    let with = [popup.clone(), window, wallpaper];

    damage(&mut tracker, &without);
    assert!(damage(&mut tracker, &without).is_empty());
    assert_eq!(damage(&mut tracker, &with), vec![popup.geometry]);
    assert!(damage(&mut tracker, &with).is_empty());
    assert_eq!(damage(&mut tracker, &without), vec![popup.geometry]);
    assert!(damage(&mut tracker, &without).is_empty());
}

#[test]
fn swapping_two_elements_damages_where_they_overlap() {
    let mut tracker = tracker();
    let wallpaper = TestElement::new(0, 0, SIZE, SIZE, true);
    let a = TestElement::new(2, 2, 8, 8, false);
    let b = TestElement::new(6, 6, 8, 8, false);

    damage(&mut tracker, &[a.clone(), b.clone(), wallpaper.clone()]);
    let damage = damage(&mut tracker, &[b.clone(), a.clone(), wallpaper.clone()]);
    let overlap = a.geometry.intersection(b.geometry).unwrap();
    assert!(pixels()
        .filter(|p| overlap.contains(*p))
        .all(|p| damage.iter().any(|d| d.contains(p))));
}

#[test]
fn losing_one_of_two_instances_damages_where_it_was() {
    let mut tracker = tracker();
    let wallpaper = TestElement::new(0, 0, SIZE, SIZE, true);
    let first = TestElement::new(1, 1, 4, 4, false);
    let mut second = first.clone();
    second.geometry.loc = (12, 12).into();

    damage(&mut tracker, &[first.clone(), second.clone(), wallpaper.clone()]);
    let damage = damage(&mut tracker, &[first, wallpaper]);
    assert!(pixels()
        .filter(|p| second.geometry.contains(*p))
        .all(|p| damage.iter().any(|d| d.contains(p))));
}

/// Repainting only the damage of each frame has to leave the same picture as painting everything.
#[test]
fn painting_the_damage_equals_painting_everything() {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut random = move |max: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % max as u64) as usize
    };

    for _ in 0..300 {
        let mut tracker = tracker();
        let mut elements = vec![TestElement::new(0, 0, SIZE, SIZE, true)];
        let mut painted = vec![Vec::new(); (SIZE * SIZE) as usize];

        for frame in 0..30 {
            for _ in 0..random(4) {
                let at = random(elements.len() + 1);
                match random(6) {
                    0 | 1 => {
                        let (x, y) = (random(20) as i32 - 2, random(20) as i32 - 2);
                        let (w, h) = (1 + random(14) as i32, 1 + random(14) as i32);
                        elements.insert(at, TestElement::new(x, y, w, h, random(2) == 0));
                    }
                    2 if at < elements.len() => {
                        elements.remove(at);
                    }
                    3 if at < elements.len() => {
                        let element = elements.remove(at);
                        elements.insert(random(elements.len() + 1), element);
                    }
                    4 if at < elements.len() => {
                        // another instance of the same element, somewhere else
                        let mut instance = elements[at].clone();
                        instance.geometry.loc = (random(20) as i32, random(20) as i32).into();
                        elements.insert(random(elements.len() + 1), instance);
                    }
                    _ if at < elements.len() => {
                        let id = elements[at].id.clone();
                        for element in elements.iter_mut().filter(|e| e.id == id) {
                            element.commit.increment();
                        }
                    }
                    _ => {}
                }
            }

            let damage = damage(&mut tracker, &elements);
            for (pixel, painted) in pixels().zip(&mut painted) {
                let expected = seen(&elements, pixel);
                if damage.iter().any(|d| d.contains(pixel)) {
                    *painted = expected;
                } else {
                    assert_eq!(*painted, expected, "frame {frame}, {pixel:?}");
                }
            }
        }
    }
}
