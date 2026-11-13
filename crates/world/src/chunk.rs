//! Chunk column storage.
//!
//! A [`ChunkColumn`] is `CHUNK_SIZE × CHUNK_SIZE` blocks across and 512 tall, split into
//! [`SECTION_COUNT`] cubic sections.
//! Sections are either uniform (one state; typical for air and deep rock) or dense arrays.
//! Each section also tracks which blocks were modified after world generation, so that world
//! upgrades can avoid touching player-made changes.

use crate::block::BlockState;
use crate::coords::{ChunkPos, LocalPos, SECTION_COUNT, SECTION_VOLUME};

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

/// Which generation passes, at which versions, have been applied to a column.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GenerationRecord {
    passes: Vec<(String, u32)>,
}

impl GenerationRecord {
    pub fn get(&self, pass: &str) -> Option<u32> {
        self.passes.iter().find(|(p, _)| p == pass).map(|&(_, v)| v)
    }

    pub fn set(&mut self, pass: &str, version: u32) {
        match self.passes.iter_mut().find(|(p, _)| p == pass) {
            Some(e) => e.1 = version,
            None => self.passes.push((pass.to_owned(), version)),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, u32)> {
        self.passes.iter().map(|(p, v)| (p.as_str(), *v))
    }
}

/// A full-height chunk column.
#[derive(Clone, Debug)]
pub struct ChunkColumn {
    pos: ChunkPos,
    sections: Box<[Section; SECTION_COUNT]>,
    pub generation: GenerationRecord,
}

impl ChunkColumn {
    /// An all-air column with no generation passes applied.
    pub fn empty(pos: ChunkPos) -> Self {
        ChunkColumn {
            pos,
            sections: Box::new(std::array::from_fn(|_| Section::default())),
            generation: GenerationRecord::default(),
        }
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
        let p = LocalPos::new(3, 7, -200);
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
    fn generation_record() {
        let mut g = GenerationRecord::default();
        g.set("terrain", 1);
        g.set("ores", 2);
        g.set("terrain", 3);
        assert_eq!(g.get("terrain"), Some(3));
        assert_eq!(g.get("caves"), None);
        assert_eq!(g.iter().count(), 2);
    }
}
