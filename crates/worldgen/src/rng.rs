//! Independent random streams.
//!
//! Every feature and noise field draws from its own [`Stream`], derived from the world seed and
//! a stable name. Values come from hashing the stream with a position, never from a shared
//! sequence, so adding, removing or reordering one consumer never changes another, and the
//! result doesn't depend on the order in which chunks are generated.

/// A named source of position-dependent random values.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Stream(u64);

impl Stream {
    /// The stream named `id` (e.g. `"feature/tree"`) of the world with `seed`.
    pub fn new(seed: u64, id: &str) -> Self {
        Stream(mix(seed ^ mix(fnv1a(id))))
    }

    /// A stream derived from this one (e.g. one per noise octave).
    pub fn child(self, id: &str) -> Self {
        Stream(mix(self.0 ^ mix(fnv1a(id))))
    }

    /// A random value for an integer position.
    pub fn hash2(self, a: i64, b: i64) -> u64 {
        mix(mix(self.0 ^ a as u64) ^ (b as u64).rotate_left(32))
    }

    /// A random value for a position in three dimensions.
    pub fn hash3(self, a: i64, b: i64, c: i64) -> u64 {
        mix(mix(mix(self.0 ^ a as u64) ^ (b as u64).rotate_left(32)) ^ (c as u64).rotate_left(16))
    }

    /// A sequence of random values for an integer position.
    pub fn rng2(self, a: i64, b: i64) -> Rng {
        Rng(self.hash2(a, b))
    }
}

/// A small sequential generator for one decision (one feature in one cell, say).
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn next_u64(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        mix(self.0)
    }

    /// Uniform in `0..n` (`n > 0`).
    pub fn below(&mut self, n: u32) -> u32 {
        (((self.next_u64() >> 32) * n as u64) >> 32) as u32
    }

    /// Uniform in `[0, 1)`.
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }

    /// `true` with probability `p`.
    pub fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }
}

/// The splitmix64 finaliser: a bijective, well-mixing hash of 64 bits.
pub(crate) fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// FNV-1a: a stable hash of a name.
pub(crate) fn fnv1a(s: &str) -> u64 {
    s.bytes().fold(0xCBF2_9CE4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01B3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_are_independent_and_stable() {
        let a = Stream::new(1, "feature/tree");
        assert_eq!(a, Stream::new(1, "feature/tree"));
        assert_ne!(a, Stream::new(2, "feature/tree"));
        assert_ne!(a, Stream::new(1, "feature/rock"));
        assert_ne!(a.hash2(1, 2), a.hash2(2, 1));
        // Pinned, so an accidental change to the hashing (which would change every world) fails.
        assert_eq!(Stream::new(42, "test").hash2(-5, 7), 0x4CBC_0282_42BA_F6F8);
    }

    #[test]
    fn rng_ranges() {
        let mut r = Stream::new(3, "x").rng2(0, 0);
        let mut counts = [0; 4];
        for _ in 0..4000 {
            counts[r.below(4) as usize] += 1;
            let u = r.unit();
            assert!((0.0..1.0).contains(&u));
        }
        assert!(counts.iter().all(|&c| (900..1100).contains(&c)), "{counts:?}");
    }
}
