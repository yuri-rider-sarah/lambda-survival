//! Vertical cross-sections of the generated world: the blocks under (and over) a line on the
//! map, exactly as chunk generation makes them. The way to check what lies underground.

use crate::Loaded;
use crate::picture::parallel_rows;
use lambda_world::coords::{MAX_Z, MIN_Z};
use lambda_world::{BlockPos, BlockState, ChunkPos, LocalPos};
use lambda_worldgen::WorldGenerator;
use std::collections::HashMap;
use std::sync::Arc;

/// Colour of the air above the ground.
const SKY: [u8; 3] = [185, 215, 245];
/// Colour of air under the ground (caves).
const CAVE: [u8; 3] = [15, 10, 20];
/// Colour beyond the world's ends.
const OUTSIDE: [u8; 3] = [0, 0, 0];

/// A cross-section to draw.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Section {
    /// The line's start and end, in blocks. It runs straight from one to the other (X isn't
    /// wrapped: an end past the seam continues around the world).
    pub from: [f64; 2],
    pub to: [f64; 2],
    /// Lowest and highest height shown, in blocks.
    pub heights: [f64; 2],
}

/// A drawn cross-section.
pub struct Picture {
    pub size: [usize; 2],
    /// RGB, the line's start at the left, up at the top.
    pub pixels: Vec<u8>,
    /// The blocks under each pixel column (`None` beyond the world's ends).
    pub strips: Vec<Option<Arc<Strip>>>,
}

/// All blocks of one block column.
pub struct Strip {
    /// From `MIN_Z` up to the highest block that isn't air.
    blocks: Vec<BlockState>,
}

impl Strip {
    /// The block at height `z`, if that is inside the world.
    pub fn block(&self, z: i32) -> Option<BlockState> {
        (MIN_Z..MAX_Z).contains(&z).then(|| self.blocks.get((z - MIN_Z) as usize).copied().unwrap_or(BlockState::AIR))
    }

    fn color(&self, z: i32, loaded: &Loaded) -> [u8; 3] {
        match self.block(z) {
            None => OUTSIDE,
            Some(BlockState::AIR) if z >= MIN_Z + self.blocks.len() as i32 => SKY,
            Some(BlockState::AIR) => CAVE,
            Some(block) => loaded.block_colors[block.index()],
        }
    }
}

/// The block columns of the picture drawn last, by position, so that a similar one is quick.
#[derive(Default)]
pub struct Strips(HashMap<(i32, i32), Arc<Strip>>);

impl Strips {
    /// Makes these the strips at `columns` (canonical, inside the world), generating the
    /// missing ones.
    fn prepare(&mut self, loaded: &Loaded, columns: impl Iterator<Item = (i32, i32)>) {
        let mut kept = HashMap::new();
        let mut missing: HashMap<ChunkPos, Vec<(i32, i32)>> = HashMap::new();
        for c in columns {
            if let Some(strip) = self.0.remove(&c) {
                kept.insert(c, strip);
            } else if !kept.contains_key(&c) {
                missing.entry(BlockPos::new(c.0, c.1, 0).chunk()).or_default().push(c);
            }
        }
        let missing: Vec<_> = missing.into_iter().collect();
        kept.extend(parallel_rows(missing.len(), 1, |k, out| {
            let (chunk, columns) = &missing[k];
            let chunk = loaded.generator.generate(*chunk);
            out.extend(columns.iter().map(|&(x, y)| {
                let LocalPos { x: lx, y: ly, .. } = BlockPos::new(x, y, 0).local();
                let mut blocks: Vec<_> = (MIN_Z..MAX_Z).map(|z| chunk.get(LocalPos::new(lx, ly, z))).collect();
                blocks.truncate(blocks.iter().rposition(|&b| b != BlockState::AIR).map_or(0, |top| top + 1));
                ((x, y), Arc::new(Strip { blocks }))
            }));
        }));
        self.0 = kept;
    }
}

impl Section {
    /// The line's length, in blocks.
    pub fn length(&self) -> f64 {
        (self.to[0] - self.from[0]).hypot(self.to[1] - self.from[1])
    }

    /// The position this far along the line, in blocks (X isn't wrapped).
    pub fn at(&self, along: f64) -> [f64; 2] {
        let t = along / self.length();
        std::array::from_fn(|a| self.from[a] + (self.to[a] - self.from[a]) * t)
    }

    /// The picture's size at a scale (blocks per pixel, both ways).
    pub fn size(&self, scale: f64) -> [usize; 2] {
        [self.length(), self.heights[1] - self.heights[0]].map(|v| (v / scale).ceil() as usize)
    }

    /// Draws the section at a scale (blocks per pixel, both ways).
    pub fn draw(&self, loaded: &Loaded, scale: f64, strips: &mut Strips) -> Picture {
        let shape = loaded.planet.shape();
        let [w, h] = self.size(scale);
        // The block column under each pixel column.
        let columns: Vec<Option<(i32, i32)>> = (0..w)
            .map(|k| {
                let [x, y] = self.at((k as f64 + 0.5) / w as f64 * self.length()).map(|v| v.floor() as i32);
                let p = shape.canonical_block(BlockPos::new(x, y, 0));
                shape.contains_block(p).then_some((p.x, p.y))
            })
            .collect();
        strips.prepare(loaded, columns.iter().flatten().copied());
        let strips: Vec<Option<Arc<Strip>>> = columns.iter().map(|c| c.map(|c| strips.0[&c].clone())).collect();
        let pixels = parallel_rows(h, w * 3, |row, out| {
            let z = (self.heights[1] - (row as f64 + 0.5) * scale).floor() as i32;
            for strip in &strips {
                out.extend_from_slice(&strip.as_ref().map_or(OUTSIDE, |s| s.color(z, loaded)));
            }
        });
        Picture { size: [w, h], pixels, strips }
    }
}
