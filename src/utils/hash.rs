//! A fast hasher for the maps that are looked up for every element of every frame.

use std::{
    collections::HashMap,
    hash::{BuildHasherDefault, Hasher},
};

/// A map from something the compositor numbers itself: a surface, an element, an output, a renderer.
///
/// The hasher of the standard library resists keys chosen to collide. Nobody chooses these, and with it hashing
/// took longer than the lookup.
pub type IdMap<K, V> = HashMap<K, V, BuildHasherDefault<IdHasher>>;

/// Multiplies and rotates each word, like the hasher of the Rust compiler.
#[derive(Debug, Default, Clone, Copy)]
pub struct IdHasher(u64);

impl IdHasher {
    const FACTOR: u64 = 0xf135_7aea_2e62_a9c5;

    #[inline]
    fn add(&mut self, word: u64) {
        self.0 = self.0.wrapping_add(word).wrapping_mul(Self::FACTOR);
    }
}

impl Hasher for IdHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.add(u64::from_ne_bytes(word));
        }
    }

    #[inline]
    fn write_u8(&mut self, n: u8) {
        self.add(n.into());
    }

    #[inline]
    fn write_u32(&mut self, n: u32) {
        self.add(n.into());
    }

    #[inline]
    fn write_u64(&mut self, n: u64) {
        self.add(n);
    }

    #[inline]
    fn write_usize(&mut self, n: usize) {
        self.add(n as u64);
    }

    #[inline]
    fn finish(&self) -> u64 {
        // The best bits are the high ones and the map picks the place with the low ones.
        self.0.rotate_left(26)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashSet, hash::Hash};

    /// Consecutive numbers and pointers, which only differ in some bits, spread over a table.
    #[test]
    fn ids_spread() {
        for step in [1u64, 8, 64, 4096] {
            let places: HashSet<u64> = (0..256u64)
                .map(|n| {
                    let mut hasher = IdHasher::default();
                    (n * step, 0u32).hash(&mut hasher);
                    hasher.finish() % 512
                })
                .collect();
            assert!(places.len() > 160, "{} places with a step of {step}", places.len());
        }
    }
}
