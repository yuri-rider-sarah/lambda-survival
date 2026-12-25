//! Rock outcrops on steep ground. Rock doesn't wear back evenly: where it is stronger or less
//! jointed it stands out of a hillside as crags (buttresses and tors, rising to a crest), and
//! in bedded rock (sediments, stacked lava flows) a hard bed here and there holds up a short
//! band of cliff with a ledge above it, following the strata's level around the hill for a while
//! before it is buried again. Outcrop strength is blended smoothly across neighbouring rock
//! provinces so steep slopes never tear vertically at province borders.

use super::relief::Relief;
use crate::GenParams;
use crate::math::{smoothstep, smoothstep_slope};
use crate::noise::Fbm2;
use crate::planet::Rock;
use crate::rng::Stream;
use crate::rock::{Bedding, GeologyMap, Strata};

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

/// How far dykes and necks stand out of the ground, in blocks.
const WALL_HEIGHT: f64 = 5.0;
/// Distance over which beds' dip is measured, in blocks.
const DIP_STEP: f64 = 0.5;
/// Ledges fade out this close (blocks) to a contact with other rock.
const CONTACT_FADE: f64 = 12.0;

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

    /// The height and gradient of `relief` with outcrops added, as `rock` makes them.
    pub fn apply(
        &self,
        relief: &Relief,
        rock: &impl RockAt,
        (x, y): (f64, f64),
        share: f64,
        waterline: Option<f64>,
    ) -> (f64, [f64; 2]) {
        let Relief { height, gradient, slope, crest, .. } = *relief;
        let steep = smoothstep((slope - STEEP.0) / (STEEP.1 - STEEP.0));
        let shore = waterline.map_or(1.0, |w| smoothstep((height - w) / SHORE_FADE));
        // (It changes slowly: its own gradient is left out.)
        let factor = steep * shore * share;
        let (mut h, mut g) = (height, gradient);
        // Dykes and necks stand out anywhere, as softer rock around them wears away.
        if let Some((rise, d_rise)) = wall(rock, (x, y)).filter(|_| shore * share > 0.0) {
            h += shore * share * rise;
            g = std::array::from_fn(|a| g[a] + shore * share * d_rise[a]);
        }
        if factor <= 0.0 {
            return (h, g);
        }
        let crag_height = rock.crag_height();
        let (e, de) = self.exposure.sample(x, y);
        let exposed = smoothstep((e - EXPOSURE_LEVEL) / EXPOSURE_EDGE);
        if exposed > 0.0 {
            let d_exposed = smoothstep_slope((e - EXPOSURE_LEVEL) / EXPOSURE_EDGE) / EXPOSURE_EDGE;
            if let Some((rise, d_rise)) = ledge(rock, (height, gradient), (x, y)) {
                h += factor * exposed * rise;
                g = std::array::from_fn(|a| g[a] + factor * (exposed * d_rise[a] + rise * d_exposed * de[a]));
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

/// The rock the outcrops are of.
pub(super) trait RockAt {
    /// The bedding at a place, if the rock is bedded there.
    fn bedding(&self, at: (f64, f64, f64)) -> Option<Bedding>;
    /// How far into a dyke a place is (see `Strata::in_dyke`).
    fn in_dyke(&self, at: (f64, f64)) -> Option<f64>;
    /// How far the crags stand out at their edges, in metres.
    fn crag_height(&self) -> f64;
}

/// The rock around a column: the planet's, and the provinces of the four cells around with
/// their weights (which add up to 1).
pub(super) struct Rocks<'a> {
    pub strata: &'a Strata,
    pub map: &'a GeologyMap,
    pub provinces: [(Rock, f64); 4],
}

impl RockAt for Rocks<'_> {
    fn bedding(&self, at: (f64, f64, f64)) -> Option<Bedding> {
        self.strata.bedding(self.map, at)
    }

    fn in_dyke(&self, at: (f64, f64)) -> Option<f64> {
        let volcanic = |(rock, _): &(Rock, f64)| matches!(rock, Rock::Volcanic | Rock::Basalt | Rock::Rift);
        self.provinces.iter().any(volcanic).then(|| self.strata.in_dyke(self.map, at))?
    }

    fn crag_height(&self) -> f64 {
        self.provinces.iter().map(|&(rock, w)| w * crag_height(rock)).sum()
    }
}

/// How far a dyke or a volcano's neck stands above the ground around (and the gradient of that),
/// if there is one.
fn wall(rock: &impl RockAt, (x, y): (f64, f64)) -> Option<(f64, [f64; 2])> {
    // It rises over the block around its side.
    let rise = |inside: f64| WALL_HEIGHT * smoothstep((inside + 0.6) / 0.8);
    let here = rise(rock.in_dyke((x, y))?);
    if here <= 0.0 {
        return None;
    }
    let slope = |dx: f64, dy: f64| {
        let at = |sign: f64| rock.in_dyke((x + sign * dx, y + sign * dy)).map_or(0.0, rise);
        (at(1.0) - at(-1.0)) / (2.0 * DIP_STEP)
    };
    Some((here, [slope(DIP_STEP, 0.0), slope(0.0, DIP_STEP)]))
}

/// How far the beds move ground at `height` up or down (and the gradient of that), if the bed
/// there stands as a cliff: its rise is gathered into a cliff at its top, with a ledge where the
/// weak layer under it wears back.
fn ledge(rock: &impl RockAt, (height, gradient): (f64, [f64; 2]), (x, y): (f64, f64)) -> Option<(f64, [f64; 2])> {
    let bed = rock.bedding((x, y, height)).filter(|b| b.holds_cliff)?;
    // How far up the bed's thickness a step along X, Y or up goes (nothing, where the step
    // leaves the bed).
    let step = |dx: f64, dy: f64, dz: f64| {
        let up = |sign: f64| {
            let b = rock.bedding((x + sign * dx, y + sign * dy, height + sign * dz))?;
            let rise = sign * (b.share - bed.share) * bed.thickness / DIP_STEP;
            (b.thickness == bed.thickness && b.holds_cliff).then_some(rise)
        };
        up(1.0).or_else(|| up(-1.0)).unwrap_or(0.0)
    };
    let rises = [step(DIP_STEP, 0.0, 0.0), step(0.0, DIP_STEP, 0.0)];
    // (The dip changes slowly: its own gradient is left out.)
    let dip = libm::sqrt(rises[0] * rises[0] + rises[1] * rises[1]);
    let level = 1.0 - smoothstep((dip - LEDGE_DIP.0) / (LEDGE_DIP.1 - LEDGE_DIP.0));
    // None at contacts, where the beds end.
    let level = level * smoothstep(bed.inside / CONTACT_FADE);
    let f = bed.share;
    let t = (f - (1.0 - CLIFF_SHARE)) / CLIFF_SHARE;
    // The height within the bed, 0 at its bottom to 1 at its top like `f`.
    let stepped = LEDGE_RISE * f + (1.0 - LEDGE_RISE) * smoothstep(t);
    let slope = LEDGE_RISE + (1.0 - LEDGE_RISE) * smoothstep_slope(t) / CLIFF_SHARE;
    let rise = level * (stepped - f) * bed.thickness;
    Some((rise, std::array::from_fn(|a| level * (slope - 1.0) * (gradient[a] + rises[a]))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::WorldShape;

    fn ground(height: f64, slope: f64) -> Relief {
        Relief { height, gradient: [slope, 0.0], sediment: 0.0, slope, crest: 0.0 }
    }

    /// Level beds 7 blocks thick, half of them hard, with a province's crags.
    struct Beds(Rock);

    impl RockAt for Beds {
        fn bedding(&self, (_, _, z): (f64, f64, f64)) -> Option<Bedding> {
            let k = (z / 7.0).floor();
            Some(Bedding { share: z / 7.0 - k, thickness: 7.0, holds_cliff: k as i64 % 2 == 0, inside: 100.0 })
        }

        fn in_dyke(&self, _: (f64, f64)) -> Option<f64> {
            None
        }

        fn crag_height(&self) -> f64 {
            crag_height(self.0)
        }
    }

    #[test]
    fn steep_ground_has_outcrops_and_gentle_ground_has_none() {
        let params = GenParams { seed: 1, shape: WorldShape::new(64, 32).unwrap() };
        let cliffs = Cliffs::new(params, &Stream::new(1, "test"));
        let granite = Beds(Rock::Granite);
        assert_eq!(cliffs.apply(&ground(50.0, 0.1), &granite, (10.0, 10.0), 1.0, None).0, 50.0);
        assert_eq!(cliffs.apply(&ground(50.0, 0.8), &granite, (10.0, 10.0), 0.0, None).0, 50.0);
        for rock in [Rock::Granite, Rock::Platform] {
            let rocks = Beds(rock);
            let (mut steps, mut total) = (0, 0);
            for y in 0..20 {
                let at = |x: i32| {
                    let (x, y) = (x as f64 + 0.5, y as f64 * 97.0);
                    cliffs.apply(&ground(100.0 + 0.6 * x, 0.6), &rocks, (x, y), 1.0, None).0.round()
                };
                for x in 0..400 {
                    steps += ((at(x + 1) - at(x)).abs() >= 2.0) as usize;
                    total += 1;
                }
            }
            let share = steps as f64 / total as f64;
            assert!((0.01..0.25).contains(&share), "{rock:?}: {share}");
        }
        assert!(cliffs.apply(&ground(0.5, 0.8), &granite, (10.0, 10.0), 1.0, Some(0.0)).0 >= 0.0);
        for rock in [Rock::Granite, Rock::Platform] {
            let rocks = Beds(rock);
            let at = |x: f64| cliffs.apply(&ground(100.0 + 0.6 * x, 0.6), &rocks, (x, 30.0), 1.0, None);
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
