//! Stage 7 of the planet simulation, second half: the lasting minerals rivers carry.
//!
//! Gold, tin stone (cassiterite) and flint outlast the rock they weather out of. Rivers sort them by
//! weight and size, so they gather in patches of the gravel downstream (placers). How much of them a river's gravel
//! holds goes by what it is made of: the rock its basin wears down, each part as fast as it
//! erodes. Nothing gets past a lake.
//!
//! (Every other deposit follows from the rock or the soil where it lies, so chunk generation
//! works it out. What lies upstream it can't know.)

use super::drainage::NO_FLOW;
use super::grid::Grid;
use crate::rock::{GeologyMap, Stone, Strata};

/// How rich in gold a stone is, relative to the richest: veins in greenstone belts and in folded
/// mud and ash hold most of the Earth's, volcanic arcs' hot springs some.
fn gold(stone: Stone) -> f32 {
    match stone {
        Stone::Greenstone | Stone::BandedIron => 1.0,
        Stone::Schist | Stone::Slate => 0.5,
        Stone::Andesite | Stone::Rhyolite => 0.25,
        _ => 0.0,
    }
}

/// How much flint a stone leaves, relative to the most. (Limestone has courses of it every few
/// blocks.)
fn flint(stone: Stone) -> f32 {
    if matches!(stone, Stone::Limestone | Stone::FlintyLimestone) { 1.0 } else { 0.0 }
}

pub(super) struct PlacerInput<'a> {
    pub strata: &'a Strata,
    pub geology: &'a GeologyMap,
    /// Height of the rock under loose sediment, in metres.
    pub bedrock: &'a [f32],
    /// Rate at which the ground erodes (m/yr).
    pub erosion: &'a [f32],
    /// Whether a cell lies under a lake.
    pub lake: &'a [bool],
    /// The land's cells, each before the cells upstream of it.
    pub order: &'a [u32],
    /// Flow directions (indices into the neighbour offsets, or `NO_FLOW`).
    pub flow: &'a [u8],
    /// Distributary source directions (indices into the neighbour offsets, or `NO_FLOW`).
    pub source: &'a [u8],
}

/// How rich the gravel in each cell is, 0 to 1: 1 if it all came from the richest rock.
pub(super) struct Placers {
    pub gold: Vec<f32>,
    pub tin: Vec<f32>,
    pub flint: Vec<f32>,
}

/// What a river carries through a cell in a year: rock in all, and the minerals in it.
#[derive(Copy, Clone, Default)]
struct Load {
    rock: f32,
    gold: f32,
    tin: f32,
    flint: f32,
}

impl std::ops::AddAssign for Load {
    fn add_assign(&mut self, other: Load) {
        self.rock += other.rock;
        self.gold += other.gold;
        self.tin += other.tin;
        self.flint += other.flint;
    }
}

pub(super) fn simulate(grid: &Grid, input: &PlacerInput) -> Placers {
    let mut land = vec![false; grid.len()];
    input.order.iter().for_each(|&i| land[i as usize] = true);
    let worn = grid.field(|i| {
        if !land[i] || input.lake[i] {
            return Load::default();
        }
        let (x, y) = grid.center(i);
        let stone = input.strata.exposed(input.geology, (x, y, input.bedrock[i] as f64 - 0.5));
        let rock = input.erosion[i].max(0.0);
        let tin = if stone == Stone::Granite { input.strata.tin(x, y) as f32 } else { 0.0 };
        Load { rock, gold: rock * gold(stone), tin: rock * tin, flint: rock * flint(stone) }
    });
    // A delta's distributaries carry what their river does where they leave it, which is known
    // once the rivers are done.
    let rivers = carry(grid, input, &worn, |_| Load::default());
    let loads = carry(grid, input, &worn, |i| match input.source[i] {
        NO_FLOW => Load::default(),
        d => grid.neighbour(i, d as usize).map_or(Load::default(), |apex| rivers[apex]),
    });
    let share = |part: fn(&Load) -> f32| -> Vec<f32> {
        loads.iter().map(|l| if l.rock > 0.0 { part(l) / l.rock } else { 0.0 }).collect()
    };
    Placers { gold: share(|l| l.gold), tin: share(|l| l.tin), flint: share(|l| l.flint) }
}

/// What passes through each cell: what is `worn` from it, what comes from upstream, and what
/// `joins` it otherwise.
fn carry(grid: &Grid, input: &PlacerInput, worn: &[Load], joins: impl Fn(usize) -> Load) -> Vec<Load> {
    let mut loads = worn.to_vec();
    for &i in input.order.iter().rev() {
        let i = i as usize;
        if input.lake[i] {
            loads[i] = Load::default();
            continue;
        }
        loads[i] += joins(i);
        if input.flow[i] != NO_FLOW
            && let Some(down) = grid.neighbour(i, input.flow[i] as usize)
        {
            let load = loads[i];
            loads[down] += load;
        }
    }
    loads
}
