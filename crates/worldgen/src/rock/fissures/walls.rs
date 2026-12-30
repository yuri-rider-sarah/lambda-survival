//! How rough caves' walls and roofs are: rock breaks off in lumps, small ones and large, so they are
//! never flat for long.

use crate::GenParams;
use crate::noise::Noise3;
use crate::rng::Stream;

/// Lumps of two sizes: across and up, and how far they reach into the rock or out of it at most, all in
/// blocks.
const SMALL: (f64, f64, f64) = (6.0, 4.5, 1.7);
const LARGE: (f64, f64, f64) = (17.0, 11.0, 2.6);
/// How much further they reach in than out, in blocks.
const HOLLOWED: f64 = 0.2;
/// The furthest out, and in.
const LEAST: f64 = -0.7;
pub(super) const MOST: f64 = 2.2;

pub(super) struct Walls {
    small: Noise3,
    large: Noise3,
}

impl Walls {
    pub fn new(params: GenParams, stream: Stream) -> Self {
        let lumps =
            |name: &str, (across, up, _): (f64, f64, f64)| Noise3::new(stream.child(name), params.shape, across, up);
        Walls { small: lumps("small", SMALL), large: lumps("large", LARGE) }
    }

    /// How much further into the rock a wall lies at a place than if it were smooth, in blocks
    /// ([`LEAST`] to [`MOST`]).
    pub fn roughness(&self, [x, y, z]: [f64; 3]) -> f64 {
        let lumps = SMALL.2 * self.small.get(x, y, z) + LARGE.2 * self.large.get(x, y, z);
        (HOLLOWED + lumps).clamp(LEAST, MOST)
    }

    /// A distance from open space (negative in it) to smooth walls, made one to rough walls.
    pub fn roughen(&self, at: [f64; 3], gap: f64) -> f64 {
        // (Elsewhere it makes no difference to what is open.)
        if (LEAST..=MOST).contains(&gap) { gap - self.roughness(at) } else { gap }
    }
}
