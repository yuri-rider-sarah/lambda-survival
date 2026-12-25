//! Rock outcrops on steep ground. Rock doesn't wear back evenly: where it is stronger or less
//! jointed it stands out of a hillside as crags (buttresses and tors, rising to a crest), and
//! in bedded rock (sediments, stacked lava flows) a hard bed here and there holds up a short
//! band of cliff with a ledge above it, following the strata's level around the hill for a while
//! before it is buried again. Outcrop strength is blended smoothly across neighbouring rock
//! provinces so steep slopes never tear vertically at province borders.

use super::relief::Relief;
use super::strata::{BED_THICKNESS, Strata};
use crate::GenParams;
use crate::math::{smoothstep, smoothstep_slope};
use crate::noise::Fbm2;
use crate::planet::Rock;
use crate::rng::Stream;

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

/// Dips of the beds (rise over run) between which their ledges fade out: steeply dipping beds
/// come out too close together for ledges of whole blocks.
const LEDGE_DIP: (f64, f64) = (0.25, 0.75);

/// How far a rock's crags stand out at their edges, in metres.
fn crag_height(rock: Rock) -> f64 {
    match rock {
        Rock::Platform | Rock::Basin => 3.0,
        Rock::FoldBelt | Rock::OldOrogen => 6.0,
        Rock::Basalt | Rock::Volcanic | Rock::Rift | Rock::OceanCrust => 5.0,
        Rock::Metamorphic => 9.0,
        Rock::Granite | Rock::Shield => 11.0,
    }
}

/// The ground's outcrops.
pub(super) struct Cliffs {
    crags: Fbm2,
    exposure: Fbm2,
}

impl Cliffs {
    pub fn new(params: GenParams, stream: &Stream) -> Self {
        let stream = stream.child("cliffs");
        let noise =
            |name: &str, wavelength, octaves| Fbm2::new(stream.child(name), params.shape, wavelength, octaves, 0.5);
        Cliffs { crags: noise("crags", CRAG_WAVELENGTH, 2), exposure: noise("exposure", EXPOSURE_WAVELENGTH, 2) }
    }

    /// The height and gradient of `relief` with outcrops added, those of the rocks around
    /// blended by their weights (which add up to 1).
    pub fn apply(
        &self,
        relief: &Relief,
        strata: &Strata,
        rocks: [(Rock, f64); 4],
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
        let crag_height: f64 = rocks.iter().map(|&(rock, w)| w * crag_height(rock)).sum();

        let (mut h, mut g) = (height, gradient);
        let (e, de) = self.exposure.sample(x, y);
        let exposed = smoothstep((e - EXPOSURE_LEVEL) / EXPOSURE_EDGE);
        if exposed > 0.0 {
            let d_exposed = smoothstep_slope((e - EXPOSURE_LEVEL) / EXPOSURE_EDGE) / EXPOSURE_EDGE;
            for (i, &(rock, _)) in rocks.iter().enumerate() {
                // Each different rock once, with the weight of all its cells.
                if rocks[..i].iter().any(|(r, _)| *r == rock) {
                    continue;
                }
                let weight: f64 = rocks.iter().filter(|(r, _)| *r == rock).map(|(_, w)| w).sum();
                let Some((rise, d_rise)) = ledge(strata, rock, (height, gradient), (x, y)) else { continue };
                let k = factor * weight;
                h += k * exposed * rise;
                g = std::array::from_fn(|a| g[a] + k * (exposed * d_rise[a] + rise * d_exposed * de[a]));
            }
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
}

/// How far a province's beds move ground at `height` up or down (and the gradient of that), if
/// the bed there stands as a cliff: its rise is gathered into a cliff at its top, with a ledge
/// where its parting wears back.
fn ledge(
    strata: &Strata,
    rock: Rock,
    (height, gradient): (f64, [f64; 2]),
    (x, y): (f64, f64),
) -> Option<(f64, [f64; 2])> {
    let (shift, d_shift) = strata.bed_shift(rock, x, y);
    let u = (height + shift) / BED_THICKNESS;
    let k = u.floor();
    if !strata.holds_cliff(rock, k as i64) {
        return None;
    }
    // (The dip changes slowly: its own gradient is left out.)
    let dip = libm::sqrt(d_shift[0] * d_shift[0] + d_shift[1] * d_shift[1]);
    let level = 1.0 - smoothstep((dip - LEDGE_DIP.0) / (LEDGE_DIP.1 - LEDGE_DIP.0));
    let f = u - k;
    let t = (f - (1.0 - CLIFF_SHARE)) / CLIFF_SHARE;
    // The height within the bed, 0 at its bottom to 1 at its top like `f`.
    let stepped = LEDGE_RISE * f + (1.0 - LEDGE_RISE) * smoothstep(t);
    let slope = LEDGE_RISE + (1.0 - LEDGE_RISE) * smoothstep_slope(t) / CLIFF_SHARE;
    let rise = level * (stepped - f) * BED_THICKNESS;
    Some((rise, std::array::from_fn(|a| level * (slope - 1.0) * (gradient[a] + d_shift[a]))))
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
        let strata = Strata::new(params);
        let granite = [(Rock::Granite, 0.25); 4];
        assert_eq!(cliffs.apply(&ground(50.0, 0.1), &strata, granite, (10.0, 10.0), 1.0, None).0, 50.0);
        assert_eq!(cliffs.apply(&ground(50.0, 0.8), &strata, granite, (10.0, 10.0), 0.0, None).0, 50.0);
        for rock in [Rock::Granite, Rock::Platform] {
            let rocks = [(rock, 0.25); 4];
            let (mut steps, mut total) = (0, 0);
            for y in 0..20 {
                let at = |x: i32| {
                    let (x, y) = (x as f64 + 0.5, y as f64 * 97.0);
                    cliffs.apply(&ground(100.0 + 0.6 * x, 0.6), &strata, rocks, (x, y), 1.0, None).0.round()
                };
                for x in 0..400 {
                    steps += ((at(x + 1) - at(x)).abs() >= 2.0) as usize;
                    total += 1;
                }
            }
            let share = steps as f64 / total as f64;
            assert!((0.01..0.25).contains(&share), "{rock:?}: {share}");
        }
        assert!(cliffs.apply(&ground(0.5, 0.8), &strata, granite, (10.0, 10.0), 1.0, Some(0.0)).0 >= 0.0);
        for rock in [Rock::Granite, Rock::Platform] {
            let rocks = [(rock, 0.25); 4];
            let at = |x: f64| cliffs.apply(&ground(100.0 + 0.6 * x, 0.6), &strata, rocks, (x, 30.0), 1.0, None);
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
