//! Light storage and propagation.
//!
//! Two channels per block, packed into a `u16`: sky light (high byte) and block light (low byte),
//! each in steps of 1/[`LIGHT_STEPS`] of a level, up to [`MAX_LIGHT`] (level 15). Light spreads
//! by breadth-first search, losing 1 level per block plus the entered block's absorption. Sky
//! light at full strength travels straight down without loss through blocks that don't absorb;
//! inside liquids, sky light going down loses only the liquid's absorption (like daylight
//! sinking into water), so liquid absorption can be physical.
//!
//! Initial intra-column lighting ([`compute_local_light`]) runs on worker threads; the main
//! thread only stitches border light across neighbouring lit columns ([`Lighter::light_new_column`]).

use super::Column;
use lambda_world::block::LIGHT_STEPS;
use lambda_world::coords::{CHUNK_MASK, CHUNK_SHIFT, CHUNK_SIZE, MAX_Z, MIN_Z, SECTION_COUNT, SECTION_VOLUME};
use lambda_world::{BlockPos, BlockRegistry, BlockState, ChunkColumn, ChunkPos, LocalPos, SectionPos, WorldShape};
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::VecDeque;

/// Full light (level 15), in steps.
pub const MAX_LIGHT: u8 = 15 * LIGHT_STEPS;
/// Packed value of a block in open sky with no block light.
pub const FULL_SKY: u16 = (MAX_LIGHT as u16) << 8;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Channel {
    Sky,
    Block,
}

impl Channel {
    const ALL: [Channel; 2] = [Channel::Sky, Channel::Block];

    #[inline]
    pub fn get(self, packed: u16) -> u8 {
        match self {
            Channel::Sky => (packed >> 8) as u8,
            Channel::Block => packed as u8,
        }
    }

    #[inline]
    pub fn set(self, packed: u16, v: u8) -> u16 {
        match self {
            Channel::Sky => (packed & 0x00FF) | (v as u16) << 8,
            Channel::Block => (packed & 0xFF00) | v as u16,
        }
    }
}

// --- storage ----------------------------------------------------------------------------------

#[derive(Clone)]
enum LightSection {
    Uniform(u16),
    Dense(Box<[u16; SECTION_VOLUME]>),
}

impl LightSection {
    #[inline]
    fn as_uniform(&self) -> Option<u16> {
        match *self {
            LightSection::Uniform(v) => Some(v),
            LightSection::Dense(_) => None,
        }
    }

    fn compact(&mut self) {
        if let LightSection::Dense(d) = self {
            let first = d[0];
            if d.iter().all(|&v| v == first) {
                *self = LightSection::Uniform(first);
            }
        }
    }
}

/// Light values of one column.
#[derive(Clone)]
pub struct ColumnLight {
    sections: Box<[LightSection; SECTION_COUNT]>,
}

impl Default for ColumnLight {
    /// Completely dark.
    fn default() -> Self {
        Self { sections: Box::new(std::array::from_fn(|_| LightSection::Uniform(0))) }
    }
}

impl ColumnLight {
    /// Packed light (sky << 8 | block) at a position.
    #[inline]
    pub fn get(&self, p: LocalPos) -> u16 {
        match &self.sections[p.section()] {
            LightSection::Uniform(v) => *v,
            LightSection::Dense(d) => d[p.index_in_section()],
        }
    }

    #[inline]
    fn set(&mut self, p: LocalPos, v: u16) {
        let section = &mut self.sections[p.section()];
        match section {
            LightSection::Dense(d) => d[p.index_in_section()] = v,
            LightSection::Uniform(u) if *u == v => {}
            LightSection::Uniform(u) => {
                let mut d: Box<[u16; SECTION_VOLUME]> =
                    vec![*u; SECTION_VOLUME].into_boxed_slice().try_into().expect("length");
                d[p.index_in_section()] = v;
                *section = LightSection::Dense(d);
            }
        }
    }

    /// Collapses any dense section whose light values are all identical back to `Uniform`,
    /// freeing 64 KiB per compacted section.
    pub fn compact(&mut self) {
        for s in self.sections.iter_mut() {
            s.compact();
        }
    }
}

// --- intra-column lighting (runs on worker threads) -------------------------------------------

const DIRS: [(i32, i32, i32); 6] = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)];
const DOWN: usize = 5;

/// Computes a column's complete internal light (sky light down, block emitters, and intra-column
/// BFS) without accessing neighbouring columns. Pure and safe to run on chunk worker threads.
pub(crate) fn compute_local_light(column: &ChunkColumn, blocks: &BlockRegistry) -> ColumnLight {
    let top_section = column.blocks_top_non_air();
    let mut light = ColumnLight::default();
    for s in top_section.map_or(0, |t| t + 1)..SECTION_COUNT {
        light.sections[s] = LightSection::Uniform(FULL_SKY);
    }
    let start_z = top_section.map_or(MIN_Z, |t| MIN_Z + (t as i32 + 1) * CHUNK_SIZE) - 1;
    let mut sky_seeds: VecDeque<LocalPos> = VecDeque::new();
    let mut block_seeds: VecDeque<LocalPos> = VecDeque::new();

    // Sky light straight down, recording the lowest full-sky height of each (x, y) sub-column.
    let mut full_until = [MAX_Z; (CHUNK_SIZE * CHUNK_SIZE) as usize];
    for ly in 0..CHUNK_SIZE as u8 {
        for lx in 0..CHUNK_SIZE as u8 {
            let mut level = MAX_LIGHT;
            let mut z = start_z;
            let mut lowest_full = start_z + 1;
            let mut above_liquid = false;
            while z >= MIN_Z && level > 0 {
                let p = LocalPos::new(lx, ly, z);
                let state = column.get(p);
                let liquid = blocks.is_liquid(state);
                level = sky_light_below(level, above_liquid, blocks.light_absorption(state), liquid);
                above_liquid = liquid;
                if level == 0 {
                    break;
                }
                light.set(p, Channel::Sky.set(0, level));
                if level == MAX_LIGHT {
                    lowest_full = z;
                } else if level > LIGHT_STEPS {
                    sky_seeds.push_back(p);
                }
                z -= 1;
            }
            full_until[ly as usize * CHUNK_SIZE as usize + lx as usize] = lowest_full;
        }
    }

    // Seed internal sideways spread where a neighbouring (x, y) sub-column stopped being full sky.
    let idx = |x: i32, y: i32| (y * CHUNK_SIZE + x) as usize;
    for ly in 0..CHUNK_SIZE {
        for lx in 0..CHUNK_SIZE {
            let own = full_until[idx(lx, ly)];
            let mut reach = own;
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let (nx, ny) = (lx + dx, ly + dy);
                if (0..CHUNK_SIZE).contains(&nx) && (0..CHUNK_SIZE).contains(&ny) {
                    reach = reach.max(full_until[idx(nx, ny)]);
                }
            }
            for z in own..=reach.min(start_z) {
                let p = LocalPos::new(lx as u8, ly as u8, z);
                if Channel::Sky.get(light.get(p)) > LIGHT_STEPS {
                    sky_seeds.push_back(p);
                }
            }
        }
    }

    // Block light emitters.
    for (si, section) in column.sections().iter().enumerate() {
        if section.as_uniform().is_some_and(|s| blocks.light_emission(s) == 0) {
            continue;
        }
        for i in 0..SECTION_VOLUME {
            let e = blocks.light_emission(section.get(i));
            if e > 0 {
                let mask = CHUNK_MASK as usize;
                let (lx, ly, lz) = (i & mask, (i >> CHUNK_SHIFT) & mask, i >> (2 * CHUNK_SHIFT));
                let z = MIN_Z + si as i32 * CHUNK_SIZE + lz as i32;
                let p = LocalPos::new(lx as u8, ly as u8, z);
                light.set(p, Channel::Block.set(light.get(p), e * LIGHT_STEPS));
                block_seeds.push_back(p);
            }
        }
    }

    increase_local(column, blocks, &mut light, Channel::Sky, sky_seeds);
    increase_local(column, blocks, &mut light, Channel::Block, block_seeds);
    light.compact();
    light
}

/// Intra-column BFS (clamped to `0..CHUNK_SIZE` in X/Y, zero HashMap lookups).
fn increase_local(
    column: &ChunkColumn,
    blocks: &BlockRegistry,
    light: &mut ColumnLight,
    ch: Channel,
    mut queue: VecDeque<LocalPos>,
) {
    while let Some(p) = queue.pop_front() {
        let level = ch.get(light.get(p));
        if level == 0 {
            continue;
        }
        let from_liquid = blocks.is_liquid(column.get(p));
        for (dir, &(dx, dy, dz)) in DIRS.iter().enumerate() {
            let (nx, ny, nz) = (p.x as i32 + dx, p.y as i32 + dy, p.z + dz);
            if !(0..CHUNK_SIZE).contains(&nx) || !(0..CHUNK_SIZE).contains(&ny) || !(MIN_Z..MAX_Z).contains(&nz) {
                continue;
            }
            let np = LocalPos::new(nx as u8, ny as u8, nz);
            let n_state = column.get(np);
            let new = spread_light(blocks, level, ch, dir, from_liquid, n_state);
            let old_packed = light.get(np);
            if new > ch.get(old_packed) {
                light.set(np, ch.set(old_packed, new));
                queue.push_back(np);
            }
        }
    }
}

trait ColumnTopExt {
    fn blocks_top_non_air(&self) -> Option<usize>;
}

impl ColumnTopExt for ChunkColumn {
    fn blocks_top_non_air(&self) -> Option<usize> {
        self.sections().iter().rposition(|s| s.as_uniform() != Some(BlockState::AIR))
    }
}

// --- cross-column propagation -----------------------------------------------------------------

/// Access to the loaded columns for light propagation. Only lit columns take part.
pub(super) struct Lighter<'a> {
    pub shape: WorldShape,
    pub blocks: &'a BlockRegistry,
    pub columns: &'a mut FxHashMap<ChunkPos, Column>,
    /// Records sections whose light changed; `None` to skip recording.
    pub changed: Option<&'a mut FxHashSet<SectionPos>>,
}

impl Lighter<'_> {
    #[inline]
    fn neighbor(&self, p: BlockPos, dir: usize) -> Option<BlockPos> {
        let (dx, dy, dz) = DIRS[dir];
        let n = p.offset(dx, dy, dz);
        if n.z < MIN_Z || n.z >= MAX_Z {
            return None;
        }
        Some(self.shape.canonical_block(n))
    }

    #[inline]
    fn block_and_light(&self, p: BlockPos, ch: Channel) -> Option<(BlockState, u8)> {
        let col = self.columns.get(&p.chunk())?;
        let light = col.light.as_ref()?;
        let local = p.local();
        Some((col.blocks.get(local), ch.get(light.get(local))))
    }

    #[inline]
    fn light(&self, p: BlockPos, ch: Channel) -> u8 {
        self.columns.get(&p.chunk()).and_then(|c| c.light.as_ref()).map_or(0, |l| ch.get(l.get(p.local())))
    }

    #[inline]
    fn set_light(&mut self, p: BlockPos, ch: Channel, v: u8) {
        let Some(light) = self.columns.get_mut(&p.chunk()).and_then(|c| c.light.as_mut()) else { return };
        let local = p.local();
        let packed = light.get(local);
        light.set(local, ch.set(packed, v));
        if let Some(changed) = &mut self.changed {
            mark_around(self.shape, p, changed);
        }
    }

    /// Spreads light outward from every queued position.
    fn increase(&mut self, ch: Channel, mut queue: VecDeque<BlockPos>) {
        while let Some(p) = queue.pop_front() {
            let Some((p_state, level)) = self.block_and_light(p, ch) else { continue };
            if level == 0 {
                continue;
            }
            let from_liquid = self.blocks.is_liquid(p_state);
            for dir in 0..6 {
                let Some(n) = self.neighbor(p, dir) else { continue };
                let Some((state, nl)) = self.block_and_light(n, ch) else { continue };
                let new = spread_light(self.blocks, level, ch, dir, from_liquid, state);
                if new > nl {
                    self.set_light(n, ch, new);
                    queue.push_back(n);
                }
            }
        }
    }

    /// Removes light that originated from the queued positions (already zeroed, with their
    /// previous levels). Returns positions from which surviving light must re-spread, and
    /// restores any dimmer block-light emitters that were masked by the removed brighter light.
    fn decrease(&mut self, ch: Channel, mut queue: VecDeque<(BlockPos, u8)>) -> VecDeque<BlockPos> {
        let mut refill = VecDeque::new();
        let mut emitters = Vec::new();
        while let Some((p, level)) = queue.pop_front() {
            for dir in 0..6 {
                let Some(n) = self.neighbor(p, dir) else { continue };
                let Some((state, nl)) = self.block_and_light(n, ch) else { continue };
                if nl == 0 {
                    continue;
                }
                let lit_by_p =
                    nl < level || (ch == Channel::Sky && dir == DOWN && level == MAX_LIGHT && nl == MAX_LIGHT);
                if lit_by_p {
                    self.set_light(n, ch, 0);
                    queue.push_back((n, nl));
                    if ch == Channel::Block {
                        let e = self.blocks.light_emission(state) * LIGHT_STEPS;
                        if e > 0 {
                            emitters.push((n, e));
                        }
                    }
                } else {
                    refill.push_back(n);
                }
            }
        }
        // Re-seed any dimmer emitters that were cleared while removing a brighter light source.
        for (pos, emission) in emitters {
            self.set_light(pos, ch, emission);
            refill.push_back(pos);
        }
        refill
    }

    /// Installs a column's local light (using precomputed worker light if available) and
    /// exchanges light bidirectionally across borders with all lit neighbours.
    pub fn light_new_column(&mut self, pos: ChunkPos) {
        let column = self.columns.get_mut(&pos).expect("column loaded");
        let local_light = column.prelit.take().unwrap_or_else(|| compute_local_light(&column.blocks, self.blocks));
        column.light = Some(local_light);

        let mut sky_seeds = VecDeque::new();
        let mut block_seeds = VecDeque::new();
        let own_origin = pos.origin(0);
        let own = self.columns.get(&pos).and_then(|c| c.light.as_ref()).expect("just lit");

        // Bidirectional border exchange: skip uniform section pairs that can't raise each other
        // (covers ~90% of sections: open sky and solid underground).
        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let npos = self.shape.canonical_chunk(ChunkPos::new(pos.x + dx, pos.y + dy));
            let Some(neighbor) = self.columns.get(&npos).and_then(|c| c.light.as_ref()) else { continue };
            let n_origin = npos.origin(0);
            for si in 0..SECTION_COUNT {
                if let (Some(a), Some(b)) = (own.sections[si].as_uniform(), neighbor.sections[si].as_uniform()) {
                    let sky_diff = Channel::Sky.get(a).abs_diff(Channel::Sky.get(b));
                    let blk_diff = Channel::Block.get(a).abs_diff(Channel::Block.get(b));
                    if sky_diff <= LIGHT_STEPS && blk_diff <= LIGHT_STEPS {
                        continue;
                    }
                }
                let z_base = MIN_Z + si as i32 * CHUNK_SIZE;
                for i in 0..CHUNK_SIZE {
                    let ((nx, ny), (ox, oy)) = match (dx, dy) {
                        (1, 0) => ((0, i), (CHUNK_MASK, i)),
                        (-1, 0) => ((CHUNK_MASK, i), (0, i)),
                        (0, 1) => ((i, 0), (i, CHUNK_MASK)),
                        _ => ((i, CHUNK_MASK), (i, 0)),
                    };
                    for lz in 0..CHUNK_SIZE {
                        let z = z_base + lz;
                        let n_packed = neighbor.get(LocalPos::new(nx as u8, ny as u8, z));
                        let o_packed = own.get(LocalPos::new(ox as u8, oy as u8, z));
                        if n_packed == o_packed {
                            continue;
                        }
                        let np = BlockPos::new(n_origin.x + nx, n_origin.y + ny, z);
                        let op = BlockPos::new(own_origin.x + ox, own_origin.y + oy, z);
                        for (ch, seeds) in [(Channel::Sky, &mut sky_seeds), (Channel::Block, &mut block_seeds)] {
                            let nv = ch.get(n_packed);
                            let ov = ch.get(o_packed);
                            if nv > ov.saturating_add(LIGHT_STEPS) {
                                seeds.push_back(np);
                            } else if ov > nv.saturating_add(LIGHT_STEPS) {
                                seeds.push_back(op);
                            }
                        }
                    }
                }
            }
        }

        self.increase(Channel::Sky, sky_seeds);
        self.increase(Channel::Block, block_seeds);
        if let Some(light) = self.columns.get_mut(&pos).and_then(|c| c.light.as_mut()) {
            light.compact();
        }
    }

    /// Updates light after the block at `p` changed.
    pub fn block_changed(&mut self, p: BlockPos) {
        let Some((state, _)) = self.block_and_light(p, Channel::Sky) else { return };
        for ch in Channel::ALL {
            let mut refill = VecDeque::new();
            let old = self.light(p, ch);
            if old > 0 {
                self.set_light(p, ch, 0);
                refill = self.decrease(ch, VecDeque::from([(p, old)]));
            }
            if ch == Channel::Sky && p.z == MAX_Z - 1 {
                let sky = sky_light_below(
                    MAX_LIGHT,
                    false,
                    self.blocks.light_absorption(state),
                    self.blocks.is_liquid(state),
                );
                if sky > 0 {
                    self.set_light(p, ch, sky);
                    refill.push_back(p);
                }
            } else if ch == Channel::Block {
                let e = self.blocks.light_emission(state) * LIGHT_STEPS;
                if e > 0 {
                    self.set_light(p, ch, e);
                    refill.push_back(p);
                }
            }
            for dir in 0..6 {
                if let Some(n) = self.neighbor(p, dir) {
                    refill.push_back(n);
                }
            }
            self.increase(ch, refill);
        }
    }
}

/// Light `level` spreading from a block (a liquid if `from_liquid`) into one in state `n_state`,
/// in direction `dir`.
#[inline]
fn spread_light(
    blocks: &BlockRegistry,
    level: u8,
    ch: Channel,
    dir: usize,
    from_liquid: bool,
    n_state: BlockState,
) -> u8 {
    let absorption = blocks.light_absorption(n_state);
    if ch == Channel::Sky && dir == DOWN {
        sky_light_below(level, from_liquid, absorption, blocks.is_liquid(n_state))
    } else {
        level.saturating_sub(LIGHT_STEPS.saturating_add(absorption))
    }
}

/// Sky light entering a block from the block above (a liquid if `from_liquid`) at `level`, if
/// the block absorbs `absorption` and is a liquid if `into_liquid`.
///
/// - Full sky light passes through blocks that don't absorb without loss.
/// - Sky light sinking into a liquid from full sky, or within a liquid, loses only the liquid's
///   absorption (at least one step, so that light always fades along its path, which removal
///   relies on). This is daylight dimming with depth, as in a lake.
/// - Otherwise light loses 1 level plus the absorption, as when spreading in any direction.
#[inline]
fn sky_light_below(level: u8, from_liquid: bool, absorption: u8, into_liquid: bool) -> u8 {
    if level == MAX_LIGHT && absorption == 0 {
        MAX_LIGHT
    } else if into_liquid && (level == MAX_LIGHT || from_liquid) {
        level.saturating_sub(absorption.max(1))
    } else {
        level.saturating_sub(LIGHT_STEPS.saturating_add(absorption))
    }
}

/// Records the sections touching the block at `p`.
pub(super) fn mark_around(shape: WorldShape, p: BlockPos, sections: &mut FxHashSet<SectionPos>) {
    SectionPos::for_each_touching(shape, p, |s| {
        sections.insert(s);
    });
}
