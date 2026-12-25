//! Chunk column storage.
//!
//! A [`ChunkColumn`] is `CHUNK_SIZE × CHUNK_SIZE` blocks across and `MAX_Z - MIN_Z` tall,
//! split into [`SECTION_COUNT`] cubic sections.
//! Sections are either uniform (one state; typical for air and deep rock) or dense arrays.
//! Each section also tracks which blocks were modified after world generation, so that world
//! upgrades can avoid touching player-made changes.

use crate::block::BlockState;
use crate::coords::{CHUNK_MASK, CHUNK_SHIFT, CHUNK_SIZE, ChunkPos, LocalPos, MIN_Z, SECTION_COUNT, SECTION_VOLUME};

const MASK_WORDS: usize = SECTION_VOLUME / 64;

/// Bitset over the blocks of one section.
pub type SectionMask = [u64; MASK_WORDS];

#[derive(Clone, Debug)]
enum Blocks {
    Uniform(BlockState),
    Dense(Box<[BlockState; SECTION_VOLUME]>),
}

/// One cubic section of a chunk column.
#[derive(Clone, Debug)]
pub struct Section {
    blocks: Blocks,
    /// Set bits mark blocks changed after generation. `None` = no modifications.
    modified: Option<Box<SectionMask>>,
}

impl Default for Section {
    fn default() -> Self {
        Section::uniform(BlockState::AIR)
    }
}

impl Section {
    pub fn uniform(state: BlockState) -> Self {
        Section { blocks: Blocks::Uniform(state), modified: None }
    }

    /// Builds a section from a dense array, collapsing it to uniform if possible.
    pub fn from_dense(blocks: Box<[BlockState; SECTION_VOLUME]>) -> Self {
        let mut s = Section { blocks: Blocks::Dense(blocks), modified: None };
        s.compact();
        s
    }

    #[inline]
    pub fn get(&self, index: usize) -> BlockState {
        match &self.blocks {
            Blocks::Uniform(s) => *s,
            Blocks::Dense(b) => b[index],
        }
    }

    /// Sets a block without touching the modified mask (world generation).
    #[inline]
    pub fn set(&mut self, index: usize, state: BlockState) {
        match &mut self.blocks {
            Blocks::Dense(b) => b[index] = state,
            Blocks::Uniform(s) if *s == state => {}
            Blocks::Uniform(s) => {
                let mut b = new_dense(*s);
                b[index] = state;
                self.blocks = Blocks::Dense(b);
            }
        }
    }

    /// Fills the whole section with one state (world generation).
    pub fn fill(&mut self, state: BlockState) {
        self.blocks = Blocks::Uniform(state);
    }

    /// `Some(state)` if every block in the section is `state`.
    #[inline]
    pub fn as_uniform(&self) -> Option<BlockState> {
        match self.blocks {
            Blocks::Uniform(s) => Some(s),
            Blocks::Dense(_) => None,
        }
    }

    /// The dense block array, if the section is not uniform.
    #[inline]
    pub fn as_dense(&self) -> Option<&[BlockState; SECTION_VOLUME]> {
        match &self.blocks {
            Blocks::Uniform(_) => None,
            Blocks::Dense(b) => Some(b),
        }
    }

    /// Mutable dense array, converting a uniform section if needed. For bulk generation.
    pub fn dense_mut(&mut self) -> &mut [BlockState; SECTION_VOLUME] {
        if let Blocks::Uniform(s) = self.blocks {
            self.blocks = Blocks::Dense(new_dense(s));
        }
        match &mut self.blocks {
            Blocks::Dense(b) => b,
            Blocks::Uniform(_) => unreachable!(),
        }
    }

    /// Collapses a dense section whose blocks are all identical. Returns whether it is uniform.
    pub fn compact(&mut self) -> bool {
        if let Blocks::Dense(b) = &self.blocks {
            let first = b[0];
            if b.iter().all(|&s| s == first) {
                self.blocks = Blocks::Uniform(first);
            }
        }
        matches!(self.blocks, Blocks::Uniform(_))
    }

    #[inline]
    pub fn is_modified(&self, index: usize) -> bool {
        self.modified.as_ref().is_some_and(|m| m[index / 64] & (1 << (index % 64)) != 0)
    }

    #[inline]
    pub fn mark_modified(&mut self, index: usize) {
        let m = self.modified.get_or_insert_with(|| Box::new([0; MASK_WORDS]));
        m[index / 64] |= 1 << (index % 64);
    }

    /// The modified mask, if any block was modified.
    pub fn modified_mask(&self) -> Option<&SectionMask> {
        self.modified.as_deref()
    }

    /// Replaces the modified mask (used when loading). An all-zero mask is dropped.
    pub fn set_modified_mask(&mut self, mask: Option<Box<SectionMask>>) {
        self.modified = mask.filter(|m| m.iter().any(|&w| w != 0));
    }
}

fn new_dense(fill: BlockState) -> Box<[BlockState; SECTION_VOLUME]> {
    vec![fill; SECTION_VOLUME].into_boxed_slice().try_into().expect("length matches")
}

/// A full-height chunk column.
#[derive(Clone, Debug)]
pub struct ChunkColumn {
    pos: ChunkPos,
    sections: Box<[Section; SECTION_COUNT]>,
    /// Version of the world generator that generated (or last upgraded) the column; 0 if none.
    pub generator_version: u32,
}

impl ChunkColumn {
    /// An all-air column, not generated (generator version 0).
    pub fn empty(pos: ChunkPos) -> Self {
        ChunkColumn { pos, sections: Box::new(std::array::from_fn(|_| Section::default())), generator_version: 0 }
    }

    pub fn pos(&self) -> ChunkPos {
        self.pos
    }

    #[inline]
    pub fn get(&self, p: LocalPos) -> BlockState {
        self.sections[p.section()].get(p.index_in_section())
    }

    /// Sets a block as world generation would: the block stays "natural".
    #[inline]
    pub fn set_natural(&mut self, p: LocalPos, state: BlockState) {
        self.sections[p.section()].set(p.index_in_section(), state);
    }

    /// Sets a block and marks it modified (any change not made by world generation).
    /// Returns the previous state.
    #[inline]
    pub fn set(&mut self, p: LocalPos, state: BlockState) -> BlockState {
        let section = &mut self.sections[p.section()];
        let i = p.index_in_section();
        let old = section.get(i);
        section.set(i, state);
        section.mark_modified(i);
        old
    }

    #[inline]
    pub fn is_modified(&self, p: LocalPos) -> bool {
        self.sections[p.section()].is_modified(p.index_in_section())
    }

    pub fn sections(&self) -> &[Section; SECTION_COUNT] {
        &self.sections
    }

    pub fn sections_mut(&mut self) -> &mut [Section; SECTION_COUNT] {
        &mut self.sections
    }

    /// Every block changed after generation, with its state, bottom to top.
    pub fn modified_blocks(&self) -> impl Iterator<Item = (LocalPos, BlockState)> + '_ {
        self.sections.iter().enumerate().flat_map(|(si, section)| {
            let mask = section.modified_mask().into_iter().flat_map(|m| m.iter().copied().enumerate());
            mask.flat_map(move |(w, mut bits)| {
                std::iter::from_fn(move || {
                    if bits == 0 {
                        return None;
                    }
                    let b = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    let i = w * 64 + b;
                    let m = CHUNK_MASK as usize;
                    let z = MIN_Z + (si as i32) * CHUNK_SIZE + (i >> (2 * CHUNK_SHIFT)) as i32;
                    Some((LocalPos::new((i & m) as u8, ((i >> CHUNK_SHIFT) & m) as u8, z), section.get(i)))
                })
            })
        })
    }

    /// Takes every modified block (and its modified bit) from `old`, a previous version of this
    /// column, keeping this column's blocks elsewhere. This is how a world upgrade merges a
    /// fresh generation with what the players changed.
    pub fn keep_modified_from(&mut self, old: &ChunkColumn) {
        debug_assert_eq!(self.pos, old.pos);
        for (dst, src) in self.sections.iter_mut().zip(old.sections.iter()) {
            let Some(mask) = src.modified_mask() else { continue };
            for (w, &word) in mask.iter().enumerate() {
                let mut bits = word;
                while bits != 0 {
                    let i = w * 64 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    dst.set(i, src.get(i));
                    dst.mark_modified(i);
                }
            }
            dst.compact();
        }
    }

    /// Collapses uniform sections to save memory. Call after bulk edits.
    pub fn compact(&mut self) {
        for s in self.sections.iter_mut() {
            s.compact();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_get_and_modified() {
        let mut c = ChunkColumn::empty(ChunkPos::new(0, 0));
        let s = BlockState::from_raw(5);
        let p = LocalPos::new(3, 7, MIN_Z + 1);
        c.set_natural(p, s);
        assert_eq!(c.get(p), s);
        assert!(!c.is_modified(p));
        let q = LocalPos::new(3, 7, 100);
        assert_eq!(c.set(q, s), BlockState::AIR);
        assert!(c.is_modified(q));
        assert!(!c.is_modified(LocalPos::new(4, 7, 100)));
    }

    #[test]
    fn compaction() {
        let mut sec = Section::default();
        sec.set(10, BlockState::from_raw(2));
        assert!(sec.as_uniform().is_none());
        sec.set(10, BlockState::AIR);
        assert!(sec.compact());
        assert_eq!(sec.as_uniform(), Some(BlockState::AIR));
    }

    #[test]
    fn keeping_modified_blocks() {
        let (a, b) = (BlockState::from_raw(2), BlockState::from_raw(3));
        let mut old = ChunkColumn::empty(ChunkPos::new(1, 1));
        old.set_natural(LocalPos::new(0, 0, 0), a);
        old.set(LocalPos::new(1, 0, 0), a);
        old.set(LocalPos::new(2, 0, 5), BlockState::AIR);
        let mut fresh = ChunkColumn::empty(ChunkPos::new(1, 1));
        for s in fresh.sections_mut() {
            s.fill(b);
        }
        fresh.keep_modified_from(&old);
        assert_eq!(fresh.get(LocalPos::new(0, 0, 0)), b, "natural blocks come from the fresh column");
        assert_eq!(fresh.get(LocalPos::new(1, 0, 0)), a);
        assert_eq!(fresh.get(LocalPos::new(2, 0, 5)), BlockState::AIR);
        assert!(fresh.is_modified(LocalPos::new(1, 0, 0)) && fresh.is_modified(LocalPos::new(2, 0, 5)));
        assert!(!fresh.is_modified(LocalPos::new(0, 0, 0)));
        assert_eq!(fresh.sections()[0].as_uniform(), Some(b));
        let modified: Vec<_> = old.modified_blocks().collect();
        assert_eq!(modified, vec![(LocalPos::new(1, 0, 0), a), (LocalPos::new(2, 0, 5), BlockState::AIR)]);
    }
}
