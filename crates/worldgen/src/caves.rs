//! The `caves` pass: opens the fissures along faults in the rock the terrain pass made, and puts the
//! ore of their veins (`rock::fissures`).

use crate::generator::Palette;
use crate::model::{Area, Column, Water};
use crate::rock::{ChunkStrata, ColumnStrata, Fill, Fissured, Surface};
use lambda_world::coords::{CHUNK_SIZE, MIN_Z};
use lambda_world::{BlockState, ChunkColumn, ChunkPos, LocalPos};
use std::borrow::Borrow;
use std::cell::RefCell;
use std::ops::Range;

/// Rock and ground kept between caves and water, sideways and above, in blocks. (Until water flows, it
/// mustn't stand against air.)
const WATER_MARGIN: i32 = 4;
/// Columns the caves of a column read around it, each way.
pub(crate) const MARGIN: i32 = WATER_MARGIN;

/// Carves the chunk's caves. `columns` and `strata` are its columns', row by row, and `rock` its rock.
pub(crate) fn carve(
    col: &mut ChunkColumn,
    area: &Area<'_>,
    columns: &[Column],
    strata: &[ColumnStrata],
    rock: &ChunkStrata<'_>,
    b: &Palette,
) {
    let highest = columns.iter().map(|c| c.ground).max().unwrap_or(MIN_Z);
    each(
        area,
        col.pos(),
        columns,
        |at| &strata[at],
        rock,
        MIN_Z + 1..highest,
        |(x, y, z), fill| {
            col.set_natural(LocalPos::new(x as u8, y as u8, z), b.fill(fill));
        },
    );
}

/// An open stretch of a block column under the ground.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Cave {
    pub x: i32,
    pub y: i32,
    /// Its lowest and highest open blocks' heights.
    pub floor: i32,
    pub top: i32,
    /// The ground's height there: blocks of it are those below.
    pub ground: i32,
}

/// The caves of a chunk, as [`carve`] makes them.
pub(crate) fn find(pos: ChunkPos, area: &Area<'_>) -> Vec<Cave> {
    let columns = area.chunk_columns(pos);
    let highest = columns.iter().map(|c| c.ground).max().unwrap_or(MIN_Z);
    let bottom = MIN_Z + 1;
    let rock = area.chunk_strata(pos, bottom, highest);
    let origin = pos.origin(0);
    let strata = |at: usize| area.column_strata(origin.x + at as i32 % CHUNK_SIZE, origin.y + at as i32 / CHUNK_SIZE);
    let mut open = Vec::new();
    each(area, pos, &columns, strata, &rock, bottom..highest, |at, fill| {
        if fill == Fill::Open {
            open.push(at);
        }
    });
    open.sort_unstable();
    let stretches = open.chunk_by(|a, b| (a.0, a.1, a.2 + 1) == *b);
    let cave = |s: &[(i32, i32, i32)]| {
        let (x, y, floor) = s[0];
        let ground = columns[(y * CHUNK_SIZE + x) as usize].ground;
        Cave { x: origin.x + x, y: origin.y + y, floor, top: s[s.len() - 1].2, ground }
    };
    stretches.map(cave).collect()
}

/// Calls `put` with what faults left at heights `range` of chunk `pos`: at which block (from the chunk's
/// corner), and what. `strata` gives the rock of a column by its place among `columns`.
pub(crate) fn each<S: Borrow<ColumnStrata>>(
    area: &Area<'_>,
    pos: ChunkPos,
    columns: &[Column],
    strata: impl Fn(usize) -> S,
    rock: &ChunkStrata<'_>,
    range: Range<i32>,
    mut put: impl FnMut((i32, i32, i32), Fill),
) {
    let origin = pos.origin(0);
    let water = NearbyWater::new(area, (origin.x, origin.y), columns);
    let fissured = |at: usize| {
        let (x, y) = (at as i32 % CHUNK_SIZE, at as i32 / CHUNK_SIZE);
        let c = &columns[at];
        (!c.polar)
            .then(|| (column(area, c, (origin.x + x, origin.y + y), |dx, dy| water.at(x + dx, y + dy)), strata(at)))
    };
    rock.each_fissure(range, fissured, |(x, y), z, fill| put((x as i32, y as i32, z), fill));
}

/// What is at a place of the world instead of the ground the terrain pass made, if a fault passes
/// there, as [`carve`] has it. `area` must cover [`MARGIN`] columns around.
pub(crate) fn at(area: &Area<'_>, c: &Column, (x, y, z): (i32, i32, i32), b: &Palette) -> Option<BlockState> {
    if c.polar || z >= c.ground {
        return None;
    }
    let water = |dx, dy| water(&area.column(x + dx, y + dy));
    let fill = area.fissure((x, y, z), || column(area, c, (x, y), water))?;
    Some(b.fill(fill))
}

/// The water over a column, if any: from the ground up to below its surface.
type Wet = Option<(i32, i32)>;

fn water(c: &Column) -> Wet {
    (c.water > c.ground).then_some((c.ground, c.water))
}

/// The water over the columns of a chunk and [`MARGIN`] around it. Those around are worked out as they
/// are asked for: most never are, and each costs about as much as one of the chunk's.
struct NearbyWater<'a> {
    area: &'a Area<'a>,
    /// The first column of the margin.
    corner: (i32, i32),
    columns: RefCell<Vec<Option<Wet>>>,
}

impl<'a> NearbyWater<'a> {
    const SIDE: i32 = CHUNK_SIZE + 2 * MARGIN;

    /// For the chunk whose corner is `origin`, with its `columns`, row by row.
    fn new(area: &'a Area<'a>, origin: (i32, i32), columns: &[Column]) -> Self {
        let mut wet = vec![None; (Self::SIDE * Self::SIDE) as usize];
        for (y, row) in columns.as_chunks::<{ CHUNK_SIZE as usize }>().0.iter().enumerate() {
            let start = (y as i32 + MARGIN) * Self::SIDE + MARGIN;
            wet[start as usize..].iter_mut().zip(row).for_each(|(w, c)| *w = Some(water(c)));
        }
        NearbyWater { area, corner: (origin.0 - MARGIN, origin.1 - MARGIN), columns: RefCell::new(wet) }
    }

    /// Over the column at `(x, y)` from the chunk's corner.
    fn at(&self, x: i32, y: i32) -> Wet {
        let (x, y) = (x + MARGIN, y + MARGIN);
        let k = (y * Self::SIDE + x) as usize;
        *self.columns.borrow_mut()[k]
            .get_or_insert_with(|| water(&self.area.column(self.corner.0 + x, self.corner.1 + y)))
    }
}

/// The fissures of a column at `(x, y)` that is like `c`. `water` is the water over the column this far
/// from it.
fn column(area: &Area<'_>, c: &Column, (x, y): (i32, i32), water: impl Fn(i32, i32) -> Wet) -> Fissured {
    // Kept closed: from a little below any water near up to its surface.
    let mut sealed = (i32::MAX, i32::MIN);
    for (dx, dy) in (-MARGIN..=MARGIN).flat_map(|dy| (-MARGIN..=MARGIN).map(move |dx| (dx, dy))) {
        if let Some((floor, surface)) = water(dx, dy) {
            sealed = (sealed.0.min(floor - WATER_MARGIN), sealed.1.max(surface));
        }
    }
    let surface = Surface {
        ground: c.ground,
        rock: c.ground - c.cover().depth - c.sediment,
        bare: c.body == Water::None && c.sediment == 0,
        sealed,
    };
    area.fissured(x, y, surface)
}
