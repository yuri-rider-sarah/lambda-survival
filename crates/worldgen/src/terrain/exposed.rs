//! Which deposits show on the surface, without generating whole chunks: for tools, and to measure
//! how easily players find them.

use super::Profile;
use crate::caves;
use crate::generator::Palette;
use crate::model::{Area, Column, Water};
use lambda_world::coords::{CHUNK_SIZE, MAX_Z};
use lambda_world::{BlockState, ChunkPos};
use std::collections::HashMap;

/// A block of a deposit with a face to the air or water, on top or on a side.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Exposure {
    /// Its position.
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// Its place in [`DEPOSITS`](crate::DEPOSITS).
    pub deposit: u8,
    /// Whether every such face is under water.
    pub under_water: bool,
}

/// The deposits that show on a chunk's surface, and its cave entrances.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Exposures {
    /// Whether at least half of the chunk is dry land.
    pub land: bool,
    pub blocks: Vec<Exposure>,
    /// The columns whose top is open to a cave.
    pub entrances: Vec<(i32, i32)>,
}

/// The deposits that show in chunk `pos`, which `area` must cover with
/// [`caves::MARGIN`] around it. (What shows inside caves, and features, aside.)
pub(crate) fn exposed(pos: ChunkPos, area: &Area<'_>, b: &Palette) -> Exposures {
    let o = pos.origin(0);
    let stride = CHUNK_SIZE + 2;
    // With the margin.
    let columns: Vec<Column> =
        (0..stride * stride).map(|k| area.column(o.x - 1 + k % stride, o.y - 1 + k / stride)).collect();
    let column = |x: i32, y: i32| &columns[((y + 1) * stride + x + 1) as usize];
    let around = |x: i32, y: i32| [(1, 0), (-1, 0), (0, 1), (0, -1)].map(|(dx, dy)| column(x + dx, y + dy));
    // The lowest block of a column with a face open: beside the lowest ground around, or its top.
    let lowest = |x: i32, y: i32| {
        let beside = around(x, y).iter().map(|c| if c.polar { MAX_Z } else { c.ground }).min().unwrap_or(MAX_Z);
        beside.min(column(x, y).ground - 1)
    };
    let inside = || (0..CHUNK_SIZE).flat_map(|y| (0..CHUNK_SIZE).map(move |x| (x, y)));

    // The rock, if any shows (under loose sediment and soil it needn't be worked out).
    let shown = inside().filter(|&(x, y)| !column(x, y).polar).map(|(x, y)| {
        let profile = Profile::new(column(x, y), b);
        (lowest(x, y), profile.soil_bottom)
    });
    // (And the tops of all dry land: a vein or a cave may reach them.)
    let shown = shown.zip(inside().filter(|&(x, y)| !column(x, y).polar));
    let rocky = shown.filter(|&((low, top), (x, y))| low < top || column(x, y).body == Water::None);
    let heights = rocky.map(|((low, _), (x, y))| (low, column(x, y).ground));
    let heights = heights.reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
    let rock = heights.map(|(bottom, top)| area.chunk_strata(pos, bottom, top));
    // What faults left in those heights.
    let mut fills = HashMap::new();
    if let Some((rock, (bottom, top))) = rock.as_ref().zip(heights) {
        let columns: Vec<Column> = inside().map(|(x, y)| *column(x, y)).collect();
        caves::each(
            area,
            pos,
            &columns,
            |at| area.column_strata(o.x + at as i32 % CHUNK_SIZE, o.y + at as i32 / CHUNK_SIZE),
            rock,
            bottom..top,
            |at, fill| {
                fills.insert(at, b.fill(fill));
            },
        );
    }

    let (mut blocks, mut entrances) = (Vec::new(), Vec::new());
    for (x, y) in inside() {
        let c = column(x, y);
        if c.polar {
            continue;
        }
        if fills.get(&(x, y, c.ground - 1)) == Some(&BlockState::AIR) {
            entrances.push((o.x + x, o.y + y));
        }
        let mut note = |z: i32, state| {
            let state = fills.get(&(x, y, z)).copied().unwrap_or(state);
            let Some(deposit) = b.deposit(state) else { return };
            let dry_beside = |n: &Column| !n.polar && z >= n.ground && z >= n.water;
            let dry = z + 1 >= c.ground.max(c.water) || around(x, y).into_iter().any(dry_beside);
            blocks.push(Exposure { x: o.x + x, y: o.y + y, z, deposit, under_water: !dry });
        };
        let profile = Profile::new(c, b);
        let low = lowest(x, y);
        if let Some(rock) = rock.as_ref().filter(|_| low < profile.soil_bottom) {
            let strata = area.column_strata(o.x + x, o.y + y);
            let mut z = low;
            rock.each((x as usize, y as usize), &strata, low..profile.soil_bottom, profile.sediment_bottom, |ground| {
                note(z, profile.ground_block(z, ground, b));
                z += 1;
            });
        }
        for z in low.max(profile.soil_bottom)..c.ground {
            note(z, profile.soil_at(z, b));
        }
    }
    let dry = inside().filter(|&(x, y)| !column(x, y).polar && column(x, y).water <= column(x, y).ground).count();
    Exposures { land: 2 * dry >= (CHUNK_SIZE * CHUNK_SIZE) as usize, blocks, entrances }
}
