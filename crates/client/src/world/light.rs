//! Light storage and propagation.
//!
//! Two channels per block, packed into a `u16`: sky light (high byte) and block light (low byte),
//! each in steps of 1/[`LIGHT_STEPS`] of a level, up to [`MAX_LIGHT`] (level 15). Light spreads
//! by breadth-first search, losing 1 level per block plus the entered block's absorption. Sky
//! light at full strength travels straight down without loss through blocks that don't absorb;
//! inside liquids, sky light going down loses only the liquid's absorption (like daylight
//! sinking into water), so liquid absorption can be physical.
//!
//! Propagation crosses column borders into loaded neighbours. When a column loads, light flows
//! in from its neighbours' borders and out of its own; unloaded columns are skipped and catch up
//! when they load.

use super::{ClientColumn, SectionPos};
use lambda_core::block::LIGHT_STEPS;
use lambda_core::coords::{CHUNK_MASK, CHUNK_SHIFT, CHUNK_SIZE, MAX_Z, MIN_Z, SECTION_COUNT, SECTION_VOLUME};
use lambda_core::{BlockPos, BlockRegistry, BlockState, ChunkPos, LocalPos, WorldShape};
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
}

// --- propagation ------------------------------------------------------------------------------

const DIRS: [(i32, i32, i32); 6] = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)];
const DOWN: usize = 5;

/// Access to the loaded columns for light propagation.
pub(super) struct Lighter<'a> {
    pub shape: WorldShape,
    pub blocks: &'a BlockRegistry,
    pub columns: &'a mut FxHashMap<ChunkPos, ClientColumn>,
    /// Sections whose meshes must be rebuilt because light changed; `None` to skip tracking.
    pub dirty: Option<&'a mut FxHashSet<SectionPos>>,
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
    fn block(&self, p: BlockPos) -> Option<BlockState> {
        self.columns.get(&p.chunk()).map(|c| c.blocks.get(p.local()))
    }

    #[inline]
    fn light(&self, p: BlockPos, ch: Channel) -> u8 {
        self.columns.get(&p.chunk()).map_or(0, |c| ch.get(c.light.get(p.local())))
    }

    #[inline]
    fn set_light(&mut self, p: BlockPos, ch: Channel, v: u8) {
        let Some(column) = self.columns.get_mut(&p.chunk()) else { return };
        let local = p.local();
        let packed = column.light.get(local);
        column.light.set(local, ch.set(packed, v));
        if let Some(dirty) = &mut self.dirty {
            mark_around(self.shape, p, dirty);
        }
    }

    /// Light `level` spreading from a block (a liquid if `from_liquid`) into one in state
    /// `n_state`, in direction `dir`.
    #[inline]
    fn spread(&self, level: u8, ch: Channel, dir: usize, from_liquid: bool, n_state: BlockState) -> u8 {
        let absorption = self.blocks.light_absorption(n_state);
        if ch == Channel::Sky && dir == DOWN {
            sky_light_below(level, from_liquid, absorption, self.blocks.is_liquid(n_state))
        } else {
            level.saturating_sub(LIGHT_STEPS.saturating_add(absorption))
        }
    }

    /// Spreads light outward from every queued position.
    fn increase(&mut self, ch: Channel, mut queue: VecDeque<BlockPos>) {
        while let Some(p) = queue.pop_front() {
            let level = self.light(p, ch);
            if level == 0 {
                continue;
            }
            let from_liquid = self.block(p).is_some_and(|s| self.blocks.is_liquid(s));
            for dir in 0..6 {
                let Some(n) = self.neighbor(p, dir) else { continue };
                let Some(state) = self.block(n) else { continue };
                let new = self.spread(level, ch, dir, from_liquid, state);
                if new > self.light(n, ch) {
                    self.set_light(n, ch, new);
                    queue.push_back(n);
                }
            }
        }
    }

    /// Removes light that originated from the queued positions (already zeroed, with their
    /// previous levels). Returns positions from which surviving light must re-spread.
    fn decrease(&mut self, ch: Channel, mut queue: VecDeque<(BlockPos, u8)>) -> VecDeque<BlockPos> {
        let mut refill = VecDeque::new();
        while let Some((p, level)) = queue.pop_front() {
            for dir in 0..6 {
                let Some(n) = self.neighbor(p, dir) else { continue };
                let nl = self.light(n, ch);
                if nl == 0 {
                    continue;
                }
                let lit_by_p =
                    nl < level || (ch == Channel::Sky && dir == DOWN && level == MAX_LIGHT && nl == MAX_LIGHT);
                if lit_by_p {
                    self.set_light(n, ch, 0);
                    queue.push_back((n, nl));
                } else {
                    refill.push_back(n);
                }
            }
        }
        refill
    }

    /// Computes light for a newly inserted column (whose light is uninitialised), and exchanges
    /// light with its loaded neighbours.
    pub fn light_new_column(&mut self, pos: ChunkPos) {
        let origin = pos.origin(0);
        let mut sky_seeds = VecDeque::new();
        let mut block_seeds = VecDeque::new();
        {
            let column = self.columns.get_mut(&pos).expect("column inserted");
            let blocks = self.blocks;
            let top_section = column.blocks.sections().iter().rposition(|s| s.as_uniform() != Some(BlockState::AIR));
            let mut light = ColumnLight::default();
            for s in top_section.map_or(0, |t| t + 1)..SECTION_COUNT {
                light.sections[s] = LightSection::Uniform(FULL_SKY);
            }
            let start_z = top_section.map_or(MIN_Z, |t| MIN_Z + (t as i32 + 1) * CHUNK_SIZE) - 1;

            // Sky light straight down, recording where it stops being full.
            let mut full_until = [MAX_Z; (CHUNK_SIZE * CHUNK_SIZE) as usize];
            for ly in 0..CHUNK_SIZE as u8 {
                for lx in 0..CHUNK_SIZE as u8 {
                    let mut level = MAX_LIGHT;
                    let mut z = start_z;
                    let mut lowest_full = start_z + 1;
                    let mut above_liquid = false;
                    while z >= MIN_Z && level > 0 {
                        let p = LocalPos::new(lx, ly, z);
                        let state = column.blocks.get(p);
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
                            // Dimmed light (under leaves, in water) may spread sideways too.
                            sky_seeds.push_back(BlockPos::new(origin.x + lx as i32, origin.y + ly as i32, z));
                        }
                        z -= 1;
                    }
                    full_until[ly as usize * CHUNK_SIZE as usize + lx as usize] = lowest_full;
                }
            }

            // Seeds: lit cells that may spread sideways, i.e. below the highest point where a
            // neighbouring column of blocks stops being fully lit.
            let idx = |x: i32, y: i32| (y.clamp(0, CHUNK_MASK) * CHUNK_SIZE + x.clamp(0, CHUNK_MASK)) as usize;
            for ly in 0..CHUNK_SIZE {
                for lx in 0..CHUNK_SIZE {
                    let own = full_until[idx(lx, ly)];
                    let edge = lx == 0 || ly == 0 || lx == CHUNK_MASK || ly == CHUNK_MASK;
                    let reach = if edge {
                        start_z + 1
                    } else {
                        [(1, 0), (-1, 0), (0, 1), (0, -1)]
                            .iter()
                            .map(|&(dx, dy)| full_until[idx(lx + dx, ly + dy)])
                            .max()
                            .expect("4 neighbours")
                    };
                    for z in own.min(reach)..=reach.min(start_z) {
                        let p = LocalPos::new(lx as u8, ly as u8, z);
                        if Channel::Sky.get(light.get(p)) > LIGHT_STEPS {
                            sky_seeds.push_back(BlockPos::new(origin.x + lx, origin.y + ly, z));
                        }
                    }
                }
            }

            // Block light emitters.
            for (si, section) in column.blocks.sections().iter().enumerate() {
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
                        block_seeds.push_back(BlockPos::new(origin.x + lx as i32, origin.y + ly as i32, z));
                    }
                }
            }
            column.light = light;
        }

        // Light flowing in from loaded neighbours.
        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let npos = self.shape.canonical_chunk(ChunkPos::new(pos.x + dx, pos.y + dy));
            let Some(neighbor) = self.columns.get(&npos) else { continue };
            let n_origin = npos.origin(0);
            for i in 0..CHUNK_SIZE {
                // The neighbour's cells adjacent to this column.
                let (lx, ly) = match (dx, dy) {
                    (1, 0) => (0, i),
                    (-1, 0) => (CHUNK_MASK, i),
                    (0, 1) => (i, 0),
                    _ => (i, CHUNK_MASK),
                };
                for z in MIN_Z..MAX_Z {
                    let packed = neighbor.light.get(LocalPos::new(lx as u8, ly as u8, z));
                    let p = BlockPos::new(n_origin.x + lx, n_origin.y + ly, z);
                    if Channel::Sky.get(packed) > LIGHT_STEPS {
                        sky_seeds.push_back(p);
                    }
                    if Channel::Block.get(packed) > LIGHT_STEPS {
                        block_seeds.push_back(p);
                    }
                }
            }
        }

        self.increase(Channel::Sky, sky_seeds);
        self.increase(Channel::Block, block_seeds);
    }

    /// Updates light after the block at `p` changed.
    pub fn block_changed(&mut self, p: BlockPos) {
        let Some(state) = self.block(p) else { return };
        for ch in Channel::ALL {
            let mut refill = VecDeque::new();
            let old = self.light(p, ch);
            if old > 0 {
                self.set_light(p, ch, 0);
                refill = self.decrease(ch, VecDeque::from([(p, old)]));
            }
            if ch == Channel::Block {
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

/// Marks every section whose mesh can see the block at `p` (its own, plus neighbours when `p`
/// lies on a section boundary).
/// Sky light entering a block from the block above (a liquid if `from_liquid`) at `level`, if
/// the block absorbs `absorption` and is a liquid if `into_liquid`.
///
/// - Full sky light passes through blocks that don't absorb without loss.
/// - Sky light sinking into a liquid from full sky, or within a liquid, loses only the liquid's
///   absorption (at least one step, so that light always fades along its path, which removal
///   relies on). This is daylight dimming with depth, as in a lake.
/// - Otherwise light loses 1 level plus the absorption, as when spreading in any direction.
///
/// The initial column pass and incremental updates must agree on this.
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

pub(super) fn mark_around(shape: WorldShape, p: BlockPos, dirty: &mut FxHashSet<SectionPos>) {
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
                dirty.insert(SectionPos { chunk, index: s as u8 });
            }
        }
    }
}
