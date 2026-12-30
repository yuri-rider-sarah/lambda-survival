//! Piles of layers: the sediments of continents, and volcanoes' lava and ash.

use super::Stone;
use crate::math::floor;
use crate::rng::{Rng, Stream};
use std::collections::VecDeque;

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

    /// Whether it is of a stone anywhere.
    pub fn may_be(&self, stone: Stone) -> bool {
        self.stones.contains(&stone)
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

    /// The layers from one depth down to another.
    pub fn between(&self, from: f64, to: f64) -> &[Layer] {
        let at =
            |depth: f64| self.at[(floor(depth) as i32 - Self::TOP).clamp(0, Self::BOTTOM - Self::TOP - 1) as usize];
        &self.layers[at(from) as usize..=at(to) as usize]
    }

    #[inline]
    pub fn get(&self, depth: f64) -> &Layer {
        let k = (floor(depth) as i32 - Self::TOP).clamp(0, Self::BOTTOM - Self::TOP - 1);
        &self.layers[self.at[k as usize] as usize]
    }
}

/// How the beds of a formation follow each other.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Sequence {
    /// Beds of its stone, with weak partings under some.
    Plain,
    /// Beds of limestone, with a course of flint nodules on some.
    Flinty,
    /// The swamps of a sinking river plain, drowned over and over: each time a soil, a coal seam,
    /// mud with ironstone, and sand. Out at sea there was only the mud and sand.
    Coal,
    /// A shallow sea that dried up over and over: each time gypsum, rock salt, and mud. Where
    /// rivers came in, only the mud.
    Evaporites,
}

/// A formation: some tens of blocks laid down under conditions of one kind.
#[derive(Copy, Clone, Debug)]
struct Formation {
    sequence: Sequence,
    /// Its main stone, and the stone it passes into nearer mountains.
    stones: [Stone; 2],
}

/// The sediments of continents: what a shallow sea laid down, and (the second stone) what
/// rivers brought from mountains at the same time.
pub(super) fn sediments(stream: Stream) -> Pile {
    use Stone::*;
    /// The formations, and how many of each a cycle has. The sea rose over the continents and
    /// fell back in cycles, each with every kind of formation in some order, so every world has
    /// them all.
    const CYCLE: [(Sequence, [Stone; 2], u32); 8] = [
        (Sequence::Flinty, [Limestone, Limestone], 3),
        (Sequence::Plain, [Limestone, Shale], 3),
        (Sequence::Plain, [Sandstone, Sandstone], 2),
        (Sequence::Plain, [Sandstone, Conglomerate], 1),
        (Sequence::Plain, [Shale, Shale], 2),
        (Sequence::Plain, [Shale, Sandstone], 1),
        (Sequence::Coal, [Shale, Shale], 1),
        (Sequence::Evaporites, [Gypsum, Shale], 1),
    ];
    /// Thickness of a formation, of a bed, and of a parting, in blocks.
    const FORMATION: (i32, i32) = (18, 75);
    const BED: (i32, i32) = (4, 13);
    const PARTING: (i32, i32) = (1, 2);
    /// Chance that a bed has a parting under it.
    const PARTINGS: f64 = 0.5;
    /// Thickness of a bed of flinty limestone, in blocks, the chance that it ends in a course of
    /// nodules, and how much of a
    /// course has them (as a layer's `change`).
    const FLINTY_BED: (i32, i32) = (3, 9);
    const NODULES: f64 = 0.7;
    const NODULES_CHANGE: f64 = 0.2;
    /// Coal seams, and the mud and sand over them, in blocks. (Seams are thick for the world's
    /// scale: a block is the thinnest there can be.)
    const SEAM: (i32, i32) = (1, 3);
    const ROOF: (i32, i32) = (3, 8);
    /// Chance that there is a course of ironstone in the mud over a seam (over a formation's first,
    /// there always is).
    const IRONSTONE: f64 = 0.6;
    /// How much like a basin beside mountains a place must have been for swamps (see
    /// [`Layer::stone`]).
    const COAL_CHANGE: (f64, f64) = (0.25, 0.45);
    /// Gypsum, rock salt, and the mud over them, in blocks; and conditions from which rivers kept
    /// the water fresh.
    const GYPSUM: (i32, i32) = (1, 4);
    const SALT: (i32, i32) = (4, 13);
    const MUD: (i32, i32) = (2, 5);
    const SALT_CHANGE: (f64, f64) = (0.65, 0.95);

    let mut rng = stream.rng2(0, 0);
    let mut cycle = CYCLE.map(|f| f.2);
    let mut formation = Formation { sequence: Sequence::Plain, stones: [Limestone; 2] };
    let (mut left, mut change) = (0, 0.5);
    // Layers of the current bed or flood still to be laid down.
    let mut pending: VecDeque<Deposit> = VecDeque::new();
    Pile::new(move || {
        if let Some(layer) = pending.pop_front() {
            return layer;
        }
        let first = left <= 0;
        if first {
            // Never the stone of the formation below, or the two would be one.
            let below = formation.stones[0];
            if !CYCLE.iter().zip(&cycle).any(|(f, &n)| n > 0 && f.1[0] != below) {
                cycle = CYCLE.map(|f| f.2);
            }
            let options = || (0..CYCLE.len()).filter(|&k| CYCLE[k].1[0] != below);
            let mut pick = rng.below(options().map(|k| cycle[k]).sum());
            for k in options() {
                if pick < cycle[k] {
                    cycle[k] -= 1;
                    formation = Formation { sequence: CYCLE[k].0, stones: CYCLE[k].1 };
                    break;
                }
                pick -= cycle[k];
            }
            left = within(&mut rng, FORMATION);
            let (least, most) = match formation.sequence {
                Sequence::Plain | Sequence::Flinty => (0.25, 0.85),
                Sequence::Coal => COAL_CHANGE,
                Sequence::Evaporites => SALT_CHANGE,
            };
            change = least + (most - least) * rng.unit();
        }
        let bed_change = change + 0.3 * (rng.unit() - 0.5);
        // From the bottom up: thickness, stones, change.
        let layers: Vec<((i32, i32), [Stone; 2], f64)> = match formation.sequence {
            Sequence::Plain if rng.chance(PARTINGS) => {
                vec![(PARTING, [Shale; 2], 1.0), (BED, formation.stones, bed_change)]
            }
            Sequence::Flinty if rng.chance(NODULES) => {
                vec![(FLINTY_BED, formation.stones, 1.0), ((1, 1), [FlintyLimestone, Limestone], NODULES_CHANGE)]
            }
            Sequence::Plain | Sequence::Flinty => vec![(BED, formation.stones, bed_change)],
            Sequence::Coal => vec![
                ((1, 1), [Shale, Fireclay], change),
                (SEAM, [Shale, Coal], change),
                (ROOF, [Shale; 2], 1.0),
                ((1, 1), [Shale, if rng.chance(IRONSTONE) || first { Ironstone } else { Shale }], change),
                (ROOF, [Sandstone; 2], 1.0),
            ],
            Sequence::Evaporites => {
                vec![(GYPSUM, [Gypsum, Shale], change), (SALT, [RockSalt, Shale], change), (MUD, [Shale; 2], 1.0)]
            }
        };
        pending.extend(layers.into_iter().map(|(thickness, stones, change)| Deposit {
            thickness: within(&mut rng, thickness),
            stones,
            change,
        }));
        left -= pending.iter().map(|l| l.thickness).sum::<i32>();
        pending.pop_front().expect("a bed has a layer")
    })
}

/// Lava flows and ash: a continental arc's volcanoes', and (the second stone) what they are
/// where the magma comes from the mantle little changed, as over hotspots, in rifts, and in
/// good part in arcs in the ocean.
pub(super) fn eruptions(stream: Stream) -> Pile {
    use Stone::*;
    /// Chance that a flow lies on a little ash and weathered ground, from the time since the last.
    const PAUSE: f64 = 0.45;
    /// Chance that a flow of rhyolite has a crust of obsidian, where it froze at once, and the
    /// crust's thickness in blocks.
    const GLASSY: f64 = 0.5;
    const GLASS: (i32, i32) = (1, 2);

    let mut rng = stream.rng2(1, 0);
    // Eruptions change in style: each flow or fall of ash is of another kind than the last.
    let mut last = Andesite;
    let mut paused = false;
    let mut crust: Option<Deposit> = None;
    Pile::new(move || {
        if let Some(crust) = crust.take() {
            return crust;
        }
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
        if kind == Rhyolite && rng.chance(GLASSY) {
            crust = Some(Deposit { thickness: within(&mut rng, GLASS), stones: [Obsidian, other], change });
        }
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

    #[test]
    fn every_world_has_coal_iron_salt_and_flint_within_reach() {
        for seed in 0..50 {
            let pile = sediments(Stream::new(seed, "a"));
            for stone in [Stone::Coal, Stone::Ironstone, Stone::RockSalt, Stone::FlintyLimestone] {
                let has = |l: &Layer| l.stones.contains(&stone) && l.bottom > 0 && l.top < 1500;
                assert!(pile.layers.iter().any(has), "no {stone:?} in world {seed}");
            }
        }
    }
}
