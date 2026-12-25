//! Piles of layers: the sediments of continents, and volcanoes' lava and ash.

use super::Stone;
use crate::math::floor;
use crate::rng::{Rng, Stream};

/// Layers thinner than this (blocks) make no ledges.
const MIN_LEDGE: i32 = 4;

/// One layer of a pile: a bed, a parting, a lava flow.
#[derive(Copy, Clone, Debug)]
pub(super) struct Layer {
    /// What it is made of, and what it passes into where conditions differed.
    stones: [Stone; 2],
    /// How different conditions must be for that (0–1).
    change: f64,
    /// Its top's and bottom's depth in the pile, in blocks.
    pub top: i32,
    pub bottom: i32,
    /// Whether it stands as a cliff on a hillside: a hard one over a weak one. For each of its
    /// stones.
    cliffs: [bool; 2],
}

impl Layer {
    /// Its stone, where conditions differ this much from the usual.
    #[inline]
    pub fn stone(&self, conditions: f64) -> Stone {
        self.stones[(conditions > self.change) as usize]
    }

    /// Whether it stands as a cliff there.
    pub fn holds_cliff(&self, conditions: f64) -> bool {
        self.cliffs[(conditions > self.change) as usize]
    }
}

/// A layer being laid down.
struct Deposit {
    thickness: i32,
    stones: [Stone; 2],
    change: f64,
}

/// A pile of layers of varied thickness.
pub(super) struct Pile {
    pub layers: Vec<Layer>,
    /// The layer at each depth (blocks) from [`Pile::TOP`] down.
    at: Vec<u16>,
}

impl Pile {
    /// Depths the piles span: more than any place reaches (warps, folds and faults included).
    pub const TOP: i32 = -2500;
    pub const BOTTOM: i32 = 6000;

    /// The pile whose layers `next` lays down, from the bottom up.
    fn new(mut next: impl FnMut() -> Deposit) -> Self {
        let mut layers: Vec<Layer> = Vec::new();
        let mut bottom = Self::BOTTOM;
        while bottom > Self::TOP {
            let Deposit { thickness, stones, change } = next();
            let top = bottom - thickness;
            let below = layers.last().map(|l| l.stones);
            let cliffs = std::array::from_fn(|k| {
                let weak_below = below.is_some_and(|b| !b[k].is_hard());
                stones[k].is_hard() && weak_below && thickness >= MIN_LEDGE
            });
            layers.push(Layer { stones, change, top, bottom, cliffs });
            bottom = top;
        }
        layers.reverse();
        let mut at = Vec::with_capacity((Self::BOTTOM - Self::TOP) as usize);
        for (k, l) in layers.iter().enumerate() {
            at.extend(std::iter::repeat_n(k as u16, (l.bottom - l.top.max(Self::TOP)) as usize));
        }
        Pile { layers, at }
    }

    #[inline]
    pub fn get(&self, depth: f64) -> &Layer {
        let k = (floor(depth) as i32 - Self::TOP).clamp(0, Self::BOTTOM - Self::TOP - 1);
        &self.layers[self.at[k as usize] as usize]
    }
}

/// The sediments of continents: what a shallow sea laid down, and (the second stone) what
/// rivers brought from mountains at the same time.
pub(super) fn sediments(stream: Stream) -> Pile {
    use Stone::*;
    /// A formation's stone, the stone it passes into nearer mountains, and its share.
    const FORMATIONS: [(Stone, Stone, u32); 6] = [
        (Limestone, Limestone, 3),
        (Limestone, Shale, 3),
        (Sandstone, Sandstone, 2),
        (Sandstone, Conglomerate, 1),
        (Shale, Shale, 3),
        (Shale, Sandstone, 1),
    ];
    /// Thickness of a formation, of a bed, and of a parting, in blocks.
    const FORMATION: (i32, i32) = (18, 75);
    const BED: (i32, i32) = (4, 13);
    const PARTING: (i32, i32) = (1, 2);
    /// Chance that a bed has a parting under it.
    const PARTINGS: f64 = 0.5;

    let mut rng = stream.rng2(0, 0);
    let mut formation = FORMATIONS[0];
    let (mut left, mut change, mut parted) = (0, 0.5, false);
    Pile::new(move || {
        if left <= 0 {
            // Never the stone of the formation below, or the two would be one.
            let options: Vec<_> = FORMATIONS.iter().filter(|f| f.0 != formation.0).collect();
            let mut pick = rng.below(options.iter().map(|f| f.2).sum());
            for f in options {
                if pick < f.2 {
                    formation = *f;
                    break;
                }
                pick -= f.2;
            }
            left = within(&mut rng, FORMATION);
            change = 0.25 + 0.6 * rng.unit();
        }
        let (stone, other, _) = formation;
        parted = !parted && rng.chance(PARTINGS);
        let thickness = within(&mut rng, if parted { PARTING } else { BED });
        left -= thickness;
        let (stones, change) =
            if parted { ([Shale; 2], 1.0) } else { ([stone, other], change + 0.3 * (rng.unit() - 0.5)) };
        Deposit { thickness, stones, change }
    })
}

/// Lava flows and ash: a continental arc's volcanoes', and (the second stone) what they are
/// where the magma comes from the mantle little changed, as over hotspots, in rifts, and in
/// good part in arcs in the ocean.
pub(super) fn eruptions(stream: Stream) -> Pile {
    use Stone::*;
    /// Chance that a flow lies on a little ash and weathered ground, from the time since the last.
    const PAUSE: f64 = 0.45;

    let mut rng = stream.rng2(1, 0);
    // Eruptions change in style: each flow or fall of ash is of another kind than the last.
    let mut last = Andesite;
    let mut paused = false;
    Pile::new(move || {
        paused = !paused && last != Tuff && rng.chance(PAUSE);
        if paused {
            return Deposit { thickness: within(&mut rng, (1, 2)), stones: [Tuff; 2], change: 1.0 };
        }
        let u = rng.unit();
        let kind = match last {
            Andesite if u < 0.65 => Tuff,
            Andesite if u < 0.85 => Basalt,
            Andesite => Rhyolite,
            _ if u < 0.7 => Andesite,
            Tuff if u < 0.85 => Basalt,
            Tuff => Rhyolite,
            _ => Tuff,
        };
        last = kind;
        let change = 0.3 + 0.35 * rng.unit();
        let (thickness, other, change) = match kind {
            Andesite => ((8, 26), Basalt, change),
            // Ash: little of it where the lava is runny.
            Tuff => ((2, 11), if rng.chance(0.4) { Tuff } else { Basalt }, change),
            Rhyolite => ((8, 24), Basalt, 0.5 * change),
            _ => ((3, 9), Basalt, change),
        };
        Deposit { thickness: within(&mut rng, thickness), stones: [kind, other], change }
    })
}

fn within(rng: &mut Rng, (a, b): (i32, i32)) -> i32 {
    a + rng.below((b - a + 1) as u32) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn piles_have_a_layer_at_every_depth() {
        for pile in [sediments(Stream::new(1, "a")), eruptions(Stream::new(1, "b"))] {
            for depth in Pile::TOP..Pile::BOTTOM {
                let l = pile.get(depth as f64);
                assert!((l.top..l.bottom).contains(&depth), "{depth}: {l:?}");
            }
        }
    }

    #[test]
    fn some_formations_of_limestone_are_thick_enough_for_caves() {
        let pile = sediments(Stream::new(1, "a"));
        // Partings aside.
        let main: Vec<&Layer> = pile.layers.iter().filter(|l| l.bottom - l.top > 2).collect();
        let runs = main.chunk_by(|a, b| a.stones[0] == b.stones[0]);
        let thick = runs.filter(|r| r[0].stones[0] == Stone::Limestone && r.len() >= 4).count();
        assert!(thick > 5, "{thick}");
    }
}
