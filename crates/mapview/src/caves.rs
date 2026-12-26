//! Where caves are, and how deep: the caves layer, coloured by depth under the ground.

use crate::Loaded;
use crate::layer::ramp;
use crate::survey::{Finding, Found, View};
use lambda_world::ChunkPos;
use lambda_worldgen::Cave;

/// Colours by depth under the ground, in blocks: from bright near it to dark.
pub const TINTS: [(f64, [u8; 3]); 5] = [
    (0.0, [255, 245, 90]),
    (40.0, [255, 150, 30]),
    (100.0, [225, 40, 60]),
    (200.0, [130, 30, 170]),
    (400.0, [40, 40, 150]),
];
/// Deeper than any cave, in blocks.
pub const DEEPEST: i32 = 1000;

/// The caves of a chunk.
#[derive(Clone, Debug, Default)]
pub struct Caves(pub Vec<Cave>);

impl Finding for Caves {
    fn search(loaded: &Loaded, chunk: ChunkPos) -> Self {
        Caves(loaded.generator.caves(chunk))
    }
}

/// The depths under the ground to show, in blocks: from the first to the second.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Depths(pub i32, pub i32);

impl Depths {
    pub const ALL: Depths = Depths(0, DEEPEST);

    pub fn shows(self, cave: &Cave) -> bool {
        cave.ground - cave.top <= self.1 && cave.ground - cave.floor >= self.0
    }
}

/// A picture over the map: RGBA pixels, `size` of them `scale` blocks apart, whose north-west corner is
/// at `corner` (blocks). Where caves lie one above another, it shows the highest.
pub fn picture(
    loaded: &Loaded,
    found: &Found<Caves>,
    view: View,
    depths: Depths,
    [w, h]: [usize; 2],
    corner: [f64; 2],
    scale: f64,
) -> Vec<u8> {
    let mut pixels = vec![0u8; w * h * 4];
    let mut tops = vec![i32::MIN; w * h];
    for (caves, shift) in found.of(loaded, view) {
        for cave in caves.into_iter().flat_map(|c| &c.0).filter(|c| depths.shows(c)) {
            let (x, y) = ((cave.x + shift) as f64, cave.y as f64);
            // The pixels the column covers: at least one.
            let along = |from: f64, to: f64, size: usize| {
                let (a, b) = ((from / scale).floor() as i64, (to / scale).ceil() as i64);
                a.clamp(0, size as i64) as usize..b.max(a + 1).clamp(0, size as i64) as usize
            };
            let rows = along(corner[1] - y - 1.0, corner[1] - y, h);
            let columns = along(x - corner[0], x + 1.0 - corner[0], w);
            let color = ramp(&TINTS, (cave.ground - cave.top).max(0) as f64);
            for k in rows.flat_map(|row| columns.clone().map(move |c| row * w + c)) {
                if cave.top > tops[k] {
                    tops[k] = cave.top;
                    pixels[4 * k..4 * k + 4].copy_from_slice(&[color[0], color[1], color[2], 255]);
                }
            }
        }
    }
    pixels
}

/// The caves under a block column, from the top down.
pub fn under(loaded: &Loaded, found: &Found<Caves>, x: i32, y: i32) -> Vec<Cave> {
    let x = loaded.planet.shape().wrap_block_x(x);
    let caves = found.at(loaded, x, y).into_iter().flat_map(|c| &c.0);
    let mut caves: Vec<Cave> = caves.filter(|c| (c.x, c.y) == (x, y)).copied().collect();
    caves.sort_by_key(|c| std::cmp::Reverse(c.top));
    caves
}
