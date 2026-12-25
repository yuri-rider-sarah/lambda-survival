//! Rock outcrops on steep ground. Rock doesn't wear back evenly: where it is stronger or less
//! jointed it stands out of a hillside as crags (buttresses and tors, rising to a crest), and
//! in bedded rock (sediments, stacked lava flows) a hard bed here and there holds up a short
//! band of cliff with a ledge above it, following the strata's level around the hill for a while
//! before it is buried again. Outcrop strength is blended smoothly across neighbouring rock
//! provinces so steep slopes never tear vertically at province borders.

use super::relief::Relief;
use crate::GenParams;
use crate::math::{lerp, smoothstep, smoothstep_slope};
use crate::noise::Fbm2;
use crate::planet::Rock;
use crate::rng::Stream;
use crate::terrain::{BED_THICKNESS, BED_UNDULATION, UNDULATION_WAVELENGTH};

/// Slopes (rise over run, at the planet's scale) between which outcrops grow from none to
/// their full size.
const STEEP: (f64, f64) = (0.15, 0.5);
/// Outcrops fade out this close (metres) above standing water nearby: shores are the planet's.
const SHORE_FADE: f64 = 4.0;

/// Wavelength of the pattern of crags, in blocks; a crag stands where the pattern is above
/// [`CRAG_LEVEL`], its sides as steep as the pattern crossing [`CRAG_EDGE`] more makes them,
/// and it rises towards its middle, up to twice its edge's height where the pattern is
/// [`CRAG_DOME`] higher.
const CRAG_WAVELENGTH: f64 = 56.0;
const CRAG_LEVEL: f64 = 0.05;
const CRAG_EDGE: f64 = 0.06;
const CRAG_DOME: f64 = 0.3;
/// On crests, the crags' pattern is raised by this much: more of them, higher.
const CREST_CRAGS: f64 = 0.15;

/// Wavelength (blocks) of the pattern that decides where along a hillside a bed's cliff shows,
/// and the pattern's level above which it does.
const EXPOSURE_WAVELENGTH: f64 = 64.0;
const EXPOSURE_LEVEL: f64 = 0.05;
/// How much more the pattern rises above its level where the cliff shows fully.
const EXPOSURE_EDGE: f64 = 0.1;
/// Share of a bed's run (across the slope) its cliff takes, and share of its rise the ledge
/// above keeps (it isn't quite flat).
const CLIFF_SHARE: f64 = 0.12;
const LEDGE_RISE: f64 = 0.3;

/// How a rock stands out: its crags' height at their edges (metres), and the share of its
/// strata beds hard enough to hold up a cliff (0 for non-bedded rock).
struct Strength {
    crag: f64,
    hard_beds: f64,
}

fn strength(rock: Rock) -> Strength {
    match rock {
        Rock::Platform | Rock::Basin => Strength { crag: 3.0, hard_beds: 0.45 },
        Rock::FoldBelt | Rock::OldOrogen => Strength { crag: 6.0, hard_beds: 0.25 },
        Rock::Basalt | Rock::Volcanic | Rock::Rift | Rock::OceanCrust => Strength { crag: 5.0, hard_beds: 0.3 },
        Rock::Metamorphic => Strength { crag: 9.0, hard_beds: 0.0 },
        Rock::Granite | Rock::Shield => Strength { crag: 11.0, hard_beds: 0.0 },
    }
}

/// The ground's outcrops.
pub(super) struct Cliffs {
    stream: Stream,
    crags: Fbm2,
    /// Shares wavelength/amplitude with `terrain::Strata`'s sedimentary undulation so cliff
    /// ledges align with the exposed rock beds.
    undulation: Fbm2,
    exposure: Fbm2,
}

impl Cliffs {
    pub fn new(params: GenParams, stream: &Stream) -> Self {
        let strata_stream = Stream::new(params.seed, "terrain/strata");
        let stream = stream.child("cliffs");
        let noise =
            |name: &str, wavelength, octaves| Fbm2::new(stream.child(name), params.shape, wavelength, octaves, 0.5);
        Cliffs {
            crags: noise("crags", CRAG_WAVELENGTH, 2),
            undulation: Fbm2::new(strata_stream.child("undulation"), params.shape, UNDULATION_WAVELENGTH, 3, 0.5),
            exposure: noise("exposure", EXPOSURE_WAVELENGTH, 2),
            stream,
        }
    }

    /// The height and gradient of `relief` with outcrops added, blending rock strength smoothly
    /// across the 2×2 cells' rocks `rocks` with fractional weights `(tx, ty)`.
    pub fn apply(
        &self,
        relief: &Relief,
        rocks: [Rock; 4],
        (tx, ty): (f64, f64),
        (x, y): (f64, f64),
        share: f64,
        waterline: Option<f64>,
    ) -> (f64, [f64; 2]) {
        let Relief { height, gradient, slope, crest, .. } = *relief;
        let steep = smoothstep((slope - STEEP.0) / (STEEP.1 - STEEP.0));
        let shore = waterline.map_or(1.0, |w| smoothstep((height - w) / SHORE_FADE));
        // (It changes slowly: its own gradient is left out.)
        let factor = steep * shore * share;
        if factor <= 0.0 {
            return (height, gradient);
        }
        let s = rocks.map(strength);
        let crag_height = lerp(lerp(s[0].crag, s[1].crag, tx), lerp(s[2].crag, s[3].crag, tx), ty);
        let hard_beds = lerp(lerp(s[0].hard_beds, s[1].hard_beds, tx), lerp(s[2].hard_beds, s[3].hard_beds, tx), ty);

        let (mut h, mut g) = (height, gradient);
        if hard_beds > 0.0 {
            let (lh, lg) = self.ledges((height, gradient), hard_beds, (x, y));
            h += factor * (lh - height);
            g = std::array::from_fn(|a| g[a] + factor * (lg[a] - gradient[a]));
        }
        let (c, dc) = self.crags.sample(x, y);
        // Crags stand out more readily on crests.
        let c = c - CRAG_LEVEL + CREST_CRAGS * crest;
        if c > 0.0 {
            let edge = smoothstep(c / CRAG_EDGE);
            let dome = 1.0 + (c / CRAG_DOME).min(1.0);
            h += factor * crag_height * edge * dome;
            let edge_slope = smoothstep_slope(c / CRAG_EDGE) / CRAG_EDGE;
            let dome_slope = if c < CRAG_DOME { 1.0 / CRAG_DOME } else { 0.0 };
            let k = factor * crag_height * (edge_slope * dome + edge * dome_slope);
            g = std::array::from_fn(|a| g[a] + k * dc[a]);
        }
        match waterline {
            Some(w) if height >= w && h < w => (w, [0.0; 2]),
            _ => (h, g),
        }
    }

    /// Ground broken by hard rock beds aligned with the sedimentary strata.
    fn ledges(&self, (height, gradient): (f64, [f64; 2]), hard: f64, (x, y): (f64, f64)) -> (f64, [f64; 2]) {
        let (e, de) = self.exposure.sample(x, y);
        let exposed = smoothstep((e - EXPOSURE_LEVEL) / EXPOSURE_EDGE);
        if exposed <= 0.0 {
            return (height, gradient);
        }
        let (w, dw) = self.undulation.sample(x, y);
        let offset = BED_UNDULATION * w;
        let u = (height + offset) / BED_THICKNESS;
        let k = u.floor();
        // Smoothly fade ledges by how far `hard` exceeds each bed's uniform hash draw, so
        // crossing from a bedded province into a non-bedded one never jumps discontinuously.
        let draw = self.stream.hash2(k as i64, 0) as f64 / u64::MAX as f64;
        if draw >= hard {
            return (height, gradient);
        }
        let f = u - k;
        let t = (f - (1.0 - CLIFF_SHARE)) / CLIFF_SHARE;
        let g = LEDGE_RISE * f + (1.0 - LEDGE_RISE) * smoothstep(t);
        let stepped = (k + g) * BED_THICKNESS - offset;
        // d(stepped) = g'·(d(height) + d(offset)) − d(offset).
        let g_slope = LEDGE_RISE + (1.0 - LEDGE_RISE) * smoothstep_slope(t) / CLIFF_SHARE;
        let d_offset = dw.map(|v| BED_UNDULATION * v);
        let d_stepped: [f64; 2] = std::array::from_fn(|a| g_slope * (gradient[a] + d_offset[a]) - d_offset[a]);
        let d_exposed = smoothstep_slope((e - EXPOSURE_LEVEL) / EXPOSURE_EDGE) / EXPOSURE_EDGE;
        let bed_weight = smoothstep((hard - draw) / 0.1);
        let eff = exposed * bed_weight;
        let h = height + eff * (stepped - height);
        let gr = std::array::from_fn(|a| {
            gradient[a] + eff * (d_stepped[a] - gradient[a]) + (stepped - height) * bed_weight * d_exposed * de[a]
        });
        (h, gr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::WorldShape;

    fn ground(height: f64, slope: f64) -> Relief {
        Relief { height, gradient: [slope, 0.0], sediment: 0.0, slope, crest: 0.0 }
    }

    #[test]
    fn steep_ground_has_outcrops_and_gentle_ground_has_none() {
        let params = GenParams { seed: 1, shape: WorldShape::new(64, 32).unwrap() };
        let cliffs = Cliffs::new(params, &Stream::new(1, "test"));
        let granite = [Rock::Granite; 4];
        assert_eq!(cliffs.apply(&ground(50.0, 0.1), granite, (0.5, 0.5), (10.0, 10.0), 1.0, None).0, 50.0);
        assert_eq!(cliffs.apply(&ground(50.0, 0.8), granite, (0.5, 0.5), (10.0, 10.0), 0.0, None).0, 50.0);
        for rock in [Rock::Granite, Rock::Platform] {
            let rocks = [rock; 4];
            let (mut steps, mut total) = (0, 0);
            for y in 0..20 {
                let at = |x: i32| {
                    let (x, y) = (x as f64 + 0.5, y as f64 * 97.0);
                    cliffs.apply(&ground(100.0 + 0.6 * x, 0.6), rocks, (0.5, 0.5), (x, y), 1.0, None).0.round()
                };
                for x in 0..400 {
                    steps += ((at(x + 1) - at(x)).abs() >= 2.0) as usize;
                    total += 1;
                }
            }
            let share = steps as f64 / total as f64;
            assert!((0.01..0.25).contains(&share), "{rock:?}: {share}");
        }
        assert!(cliffs.apply(&ground(0.5, 0.8), granite, (0.5, 0.5), (10.0, 10.0), 1.0, Some(0.0)).0 >= 0.0);
        for rock in [Rock::Granite, Rock::Platform] {
            let rocks = [rock; 4];
            let at = |x: f64| cliffs.apply(&ground(100.0 + 0.6 * x, 0.6), rocks, (0.5, 0.5), (x, 30.0), 1.0, None);
            for k in 0..200 {
                let x = k as f64 * 1.7 + 0.25;
                let h = 1e-6;
                let numeric = (at(x + h).0 - at(x - h).0) / (2.0 * h);
                if ((at(x + h).0 - at(x - h).0) / (2.0 * h) - (at(x + 2.0 * h).0 - at(x).0) / (2.0 * h)).abs() < 1e-3 {
                    assert!((at(x).1[0] - numeric).abs() < 1e-3, "{rock:?} at {x}: {} vs {numeric}", at(x).1[0]);
                }
            }
        }
    }
}
