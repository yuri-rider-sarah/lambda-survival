//! Coordinates, world dimensions and the cylindrical world shape.
//!
//! Axes: **x = east, y = north, z = up** (right-handed). The world wraps around in X and is
//! bounded in Y by the polar walls. All X arithmetic that crosses chunk boundaries must go
//! through [`WorldShape`].

use serde::{Deserialize, Serialize};
use std::fmt;

/// `log2(CHUNK_SIZE)`. Change this to change the chunk size; everything else derives from it.
pub const CHUNK_SHIFT: u32 = 5;
/// Horizontal size of a chunk column and edge length of a section, in blocks.
pub const CHUNK_SIZE: i32 = 1 << CHUNK_SHIFT;
/// `CHUNK_SIZE - 1`, for extracting local coordinates.
pub const CHUNK_MASK: i32 = CHUNK_SIZE - 1;
/// Number of blocks in one section (a cube of `CHUNK_SIZE`).
pub const SECTION_VOLUME: usize = 1 << (3 * CHUNK_SHIFT);
/// Lowest valid block Z (inclusive). Sea level is z = 0, and 1 block = 1 m.
pub const MIN_Z: i32 = -512;
/// Highest valid block Z (exclusive).
pub const MAX_Z: i32 = 1024;
/// Number of vertical sections in a column.
pub const SECTION_COUNT: usize = ((MAX_Z - MIN_Z) / CHUNK_SIZE) as usize;

const _: () = assert!((MAX_Z - MIN_Z) % CHUNK_SIZE == 0 && MIN_Z % CHUNK_SIZE == 0);
const _: () = assert!(SECTION_COUNT <= u8::MAX as usize);

/// Absolute block position. X is canonical (`0 <= x < circumference`) when it comes from
/// [`WorldShape::canonical_block`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BlockPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl BlockPos {
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    /// Offsets the position. The result may need re-canonicalising in X.
    pub const fn offset(self, dx: i32, dy: i32, dz: i32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.z + dz)
    }

    /// Chunk column containing this block. Only meaningful for canonical positions.
    pub const fn chunk(self) -> ChunkPos {
        ChunkPos::new(self.x >> CHUNK_SHIFT, self.y >> CHUNK_SHIFT)
    }

    /// Position within the containing chunk column.
    pub const fn local(self) -> LocalPos {
        LocalPos { x: (self.x & CHUNK_MASK) as u8, y: (self.y & CHUNK_MASK) as u8, z: self.z }
    }

    pub const fn z_in_range(self) -> bool {
        self.z >= MIN_Z && self.z < MAX_Z
    }
}

impl fmt::Display for BlockPos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}, {}, {})", self.x, self.y, self.z)
    }
}

/// Horizontal position of a chunk column, in chunk units.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ChunkPos {
    pub x: i32,
    pub y: i32,
}

impl ChunkPos {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    /// World position of the column's minimum horizontal corner at height `z`.
    pub const fn origin(self, z: i32) -> BlockPos {
        BlockPos::new(self.x << CHUNK_SHIFT, self.y << CHUNK_SHIFT, z)
    }
}

impl fmt::Display for ChunkPos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}, {}]", self.x, self.y)
    }
}

/// A vertical section of a column: the unit of light storage and of meshing.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct SectionPos {
    pub chunk: ChunkPos,
    /// `0..SECTION_COUNT`, bottom to top.
    pub index: u8,
}

impl SectionPos {
    /// Calls `f` for each section touching the block at `p`: its own, plus its neighbours
    /// across any section boundary `p` lies on.
    pub fn for_each_touching(shape: WorldShape, p: BlockPos, mut f: impl FnMut(SectionPos)) {
        let p = shape.canonical_block(p);
        if !p.z_in_range() {
            return;
        }
        let local = p.local();
        let span = |v: i32| -> &'static [i32] {
            match v {
                0 => &[0, -1],
                CHUNK_MASK => &[0, 1],
                _ => &[0],
            }
        };
        let section = local.section() as i32;
        for &dz in span((p.z - MIN_Z) & CHUNK_MASK) {
            let s = section + dz;
            if s < 0 || s >= SECTION_COUNT as i32 {
                continue;
            }
            for &dy in span(local.y as i32) {
                for &dx in span(local.x as i32) {
                    let chunk = p.chunk();
                    let chunk = shape.canonical_chunk(ChunkPos::new(chunk.x + dx, chunk.y + dy));
                    f(SectionPos { chunk, index: s as u8 });
                }
            }
        }
    }
}

/// Position inside a chunk column: `x, y` in `0..CHUNK_SIZE`, `z` in `MIN_Z..MAX_Z`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct LocalPos {
    pub x: u8,
    pub y: u8,
    pub z: i32,
}

impl LocalPos {
    #[inline]
    pub fn new(x: u8, y: u8, z: i32) -> Self {
        debug_assert!((x as i32) < CHUNK_SIZE && (y as i32) < CHUNK_SIZE && (MIN_Z..MAX_Z).contains(&z));
        Self { x, y, z }
    }

    /// Index of the vertical section containing this position.
    #[inline]
    pub const fn section(self) -> usize {
        ((self.z - MIN_Z) >> CHUNK_SHIFT) as usize
    }

    /// Index of this position within its section.
    #[inline]
    pub const fn index_in_section(self) -> usize {
        section_index(self.x as usize, self.y as usize, ((self.z - MIN_Z) & CHUNK_MASK) as usize)
    }
}

/// Index of `(x, y, z)` (each `0..CHUNK_SIZE`) inside a section. Layout is Z-major (horizontal
/// layers are contiguous), then Y, then X.
#[inline]
pub const fn section_index(x: usize, y: usize, z: usize) -> usize {
    (z << (2 * CHUNK_SHIFT)) | (y << CHUNK_SHIFT) | x
}

/// A face of a block, named by the direction it faces. The order (east, west, north, south, up,
/// down) is also the order of per-face data everywhere (textures, mesh face indices).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Face {
    East,
    West,
    North,
    South,
    Up,
    Down,
}

impl Face {
    pub const ALL: [Face; 6] = [Face::East, Face::West, Face::North, Face::South, Face::Up, Face::Down];

    /// The outward unit normal.
    pub const fn normal(self) -> (i32, i32, i32) {
        match self {
            Face::East => (1, 0, 0),
            Face::West => (-1, 0, 0),
            Face::North => (0, 1, 0),
            Face::South => (0, -1, 0),
            Face::Up => (0, 0, 1),
            Face::Down => (0, 0, -1),
        }
    }

    /// The axis the face is perpendicular to: 0 = x, 1 = y, 2 = z.
    pub const fn axis(self) -> usize {
        self as usize / 2
    }

    /// The face on an axis (0 = x, 1 = y, 2 = z) facing the positive or negative direction.
    pub const fn from_axis(axis: usize, positive: bool) -> Face {
        Face::ALL[axis * 2 + !positive as usize]
    }

    /// The block next to `pos` across this face.
    pub const fn neighbor(self, pos: BlockPos) -> BlockPos {
        let (dx, dy, dz) = self.normal();
        pos.offset(dx, dy, dz)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum WorldShapeError {
    #[error("circumference must be a positive number of chunks, got {0}")]
    BadCircumference(i32),
    #[error("north-south span must be a positive, even number of chunks, got {0}")]
    BadSpan(i32),
}

/// Dimensions of a cylindrical world.
///
/// X wraps with period `circumference_chunks * CHUNK_SIZE`. Y ranges over
/// `-y_span/2 .. y_span/2`, with `y = 0` at the equator and `+y` towards the north pole.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "WorldShapeRepr", into = "WorldShapeRepr")]
pub struct WorldShape {
    circumference_chunks: i32,
    half_span_chunks: i32,
}

#[derive(Serialize, Deserialize)]
struct WorldShapeRepr {
    circumference_chunks: i32,
    y_span_chunks: i32,
}

impl TryFrom<WorldShapeRepr> for WorldShape {
    type Error = WorldShapeError;
    fn try_from(r: WorldShapeRepr) -> Result<Self, Self::Error> {
        WorldShape::new(r.circumference_chunks, r.y_span_chunks)
    }
}

impl From<WorldShape> for WorldShapeRepr {
    fn from(s: WorldShape) -> Self {
        WorldShapeRepr { circumference_chunks: s.circumference_chunks, y_span_chunks: s.y_span_chunks() }
    }
}

impl Default for WorldShape {
    /// 65536 × 32768 blocks.
    fn default() -> Self {
        Self::new(65536 / CHUNK_SIZE, 32768 / CHUNK_SIZE).expect("valid default shape")
    }
}

impl WorldShape {
    pub fn new(circumference_chunks: i32, y_span_chunks: i32) -> Result<Self, WorldShapeError> {
        if circumference_chunks <= 0 || circumference_chunks.checked_mul(CHUNK_SIZE).is_none() {
            return Err(WorldShapeError::BadCircumference(circumference_chunks));
        }
        if y_span_chunks <= 0 || y_span_chunks % 2 != 0 || y_span_chunks.checked_mul(CHUNK_SIZE).is_none() {
            return Err(WorldShapeError::BadSpan(y_span_chunks));
        }
        Ok(Self { circumference_chunks, half_span_chunks: y_span_chunks / 2 })
    }

    pub const fn circumference_chunks(&self) -> i32 {
        self.circumference_chunks
    }

    pub const fn circumference_blocks(&self) -> i32 {
        self.circumference_chunks * CHUNK_SIZE
    }

    pub const fn y_span_chunks(&self) -> i32 {
        self.half_span_chunks * 2
    }

    /// Southernmost valid chunk Y (inclusive).
    pub const fn min_chunk_y(&self) -> i32 {
        -self.half_span_chunks
    }

    /// Northernmost valid chunk Y (exclusive).
    pub const fn max_chunk_y(&self) -> i32 {
        self.half_span_chunks
    }

    /// Southernmost valid block Y (inclusive).
    pub const fn min_block_y(&self) -> i32 {
        self.min_chunk_y() * CHUNK_SIZE
    }

    /// Northernmost valid block Y (exclusive).
    pub const fn max_block_y(&self) -> i32 {
        self.max_chunk_y() * CHUNK_SIZE
    }

    #[inline]
    pub const fn wrap_block_x(&self, x: i32) -> i32 {
        x.rem_euclid(self.circumference_blocks())
    }

    #[inline]
    pub const fn wrap_chunk_x(&self, x: i32) -> i32 {
        x.rem_euclid(self.circumference_chunks)
    }

    /// Wraps a continuous X coordinate strictly into `[0, circumference)`.
    #[inline]
    pub fn wrap_x_f64(&self, x: f64) -> f64 {
        let c = self.circumference_blocks() as f64;
        let r = x.rem_euclid(c);
        // Tiny negative inputs can round up to `c` in IEEE 754 arithmetic.
        if r >= c { 0.0 } else { r }
    }

    /// Canonical chunk column containing continuous horizontal coordinates `(x, y)`.
    #[inline]
    pub fn chunk_at(&self, x: f64, y: f64) -> ChunkPos {
        let bx = self.wrap_x_f64(x).floor() as i32;
        let by = y.floor() as i32;
        ChunkPos::new(bx >> CHUNK_SHIFT, by >> CHUNK_SHIFT)
    }

    #[inline]
    pub const fn canonical_block(&self, p: BlockPos) -> BlockPos {
        BlockPos::new(self.wrap_block_x(p.x), p.y, p.z)
    }

    #[inline]
    pub const fn canonical_chunk(&self, p: ChunkPos) -> ChunkPos {
        ChunkPos::new(self.wrap_chunk_x(p.x), p.y)
    }

    /// Whether the chunk's Y lies inside the world (X always does, after wrapping).
    #[inline]
    pub const fn contains_chunk(&self, p: ChunkPos) -> bool {
        p.y >= self.min_chunk_y() && p.y < self.max_chunk_y()
    }

    /// Whether the block's Y and Z lie inside the world.
    #[inline]
    pub const fn contains_block(&self, p: BlockPos) -> bool {
        p.z_in_range() && p.y >= self.min_block_y() && p.y < self.max_block_y()
    }

    /// Shortest signed offset from `from` to `to` around the cylinder, in `(-C/2, C/2]`.
    #[inline]
    pub const fn delta_block_x(&self, from: i32, to: i32) -> i32 {
        wrap_delta(to - from, self.circumference_blocks())
    }

    /// Shortest signed offset between chunk X coordinates.
    #[inline]
    pub const fn delta_chunk_x(&self, from: i32, to: i32) -> i32 {
        wrap_delta(to - from, self.circumference_chunks)
    }

    /// Shortest signed offset between continuous X coordinates.
    #[inline]
    pub fn delta_x_f64(&self, from: f64, to: f64) -> f64 {
        let c = self.circumference_blocks() as f64;
        let d = (to - from).rem_euclid(c);
        if d > c / 2.0 { d - c } else { d }
    }

    /// Latitude in degrees for a Y coordinate: 0 at the equator, +90 at the north wall, −90 at
    /// the south wall.
    ///
    /// The mapping is equal-area (`sin(latitude) = y / y_max`, as in a Lambert cylindrical
    /// projection), so each climate band covers the share of the world it would on a sphere,
    /// and the polar regions don't dominate.
    #[inline]
    pub fn latitude_degrees(&self, y: f64) -> f64 {
        libm::asin((y / self.max_block_y() as f64).clamp(-1.0, 1.0)).to_degrees()
    }

    /// Inverse of [`latitude_degrees`](Self::latitude_degrees).
    #[inline]
    pub fn y_at_latitude(&self, latitude_degrees: f64) -> f64 {
        libm::sin(latitude_degrees.to_radians()) * self.max_block_y() as f64
    }
}

#[inline]
const fn wrap_delta(d: i32, period: i32) -> i32 {
    let d = d.rem_euclid(period);
    if d > period / 2 { d - period } else { d }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_and_chunk_of_negative_positions() {
        let p = BlockPos::new(CHUNK_SIZE + 1, -1, -1);
        assert_eq!(p.chunk(), ChunkPos::new(1, -1));
        let l = p.local();
        assert_eq!((l.x, l.y, l.z), (1, CHUNK_MASK as u8, -1));
        assert_eq!(l.section(), ((-1 - MIN_Z) / CHUNK_SIZE) as usize);
        assert_eq!(l.index_in_section(), section_index(1, CHUNK_MASK as usize, CHUNK_MASK as usize));
        assert!(section_index(CHUNK_MASK as usize, CHUNK_MASK as usize, CHUNK_MASK as usize) < SECTION_VOLUME);
    }

    #[test]
    fn faces() {
        for face in Face::ALL {
            let n = face.normal();
            let positive = n.0 + n.1 + n.2 > 0;
            assert_eq!(Face::from_axis(face.axis(), positive), face);
            assert_eq!([n.0, n.1, n.2][face.axis()].abs(), 1);
        }
        assert_eq!(Face::Up.neighbor(BlockPos::new(1, 2, 3)), BlockPos::new(1, 2, 4));
    }

    #[test]
    fn wrapping() {
        let s = WorldShape::new(4, 2).unwrap();
        let c = s.circumference_blocks();
        assert_eq!(s.wrap_block_x(-1), c - 1);
        assert_eq!(s.wrap_block_x(c), 0);
        assert_eq!(s.wrap_chunk_x(-1), 3);
        assert_eq!(s.delta_block_x(c - 1, 0), 1);
        assert_eq!(s.delta_block_x(0, c - 1), -1);
        assert_eq!(s.delta_block_x(0, c / 2), c / 2);
        assert_eq!(s.delta_chunk_x(3, 0), 1);
        assert!((s.delta_x_f64(c as f64 - 0.5, 0.5) - 1.0).abs() < 1e-9);
        assert!(s.contains_chunk(ChunkPos::new(100, -1)));
        assert!(!s.contains_chunk(ChunkPos::new(0, 1)));
        // Tiny negative floats must stay strictly below `circumference`.
        assert!(s.wrap_x_f64(-1e-17) < c as f64);
        assert_eq!(s.chunk_at(-1e-17, 0.0), ChunkPos::new(0, 0));
        assert!(WorldShape::new(i32::MAX, 2).is_err());
    }

    #[test]
    fn equal_area_latitude() {
        let s = WorldShape::default();
        let max = s.max_block_y() as f64;
        assert_eq!(s.latitude_degrees(0.0), 0.0);
        assert!((s.latitude_degrees(max) - 90.0).abs() < 1e-9);
        assert!((s.latitude_degrees(-max / 2.0) + 30.0).abs() < 1e-9);
        // Polar circles (±66.5°) leave ~8% of the world polar.
        let polar_fraction = 1.0 - s.y_at_latitude(66.5) / max;
        assert!((0.07..0.09).contains(&polar_fraction));
        assert!((s.latitude_degrees(s.y_at_latitude(42.0)) - 42.0).abs() < 1e-9);
    }

    #[test]
    fn shape_serde_validates() {
        let s: WorldShape = ron::from_str("(circumference_chunks: 8, y_span_chunks: 4)").unwrap();
        assert_eq!(s.y_span_chunks(), 4);
        assert!(ron::from_str::<WorldShape>("(circumference_chunks: 8, y_span_chunks: 3)").is_err());
    }
}
