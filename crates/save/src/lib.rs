//! World persistence: world metadata, chunk serialisation and chunk storage.
//!
//! ```text
//! <world dir>/
//!   world.ron     world metadata (WorldMeta)
//!   chunks.redb   chunk blobs (see `codec`)
//! ```

pub mod codec;
mod meta;
pub mod store;

pub use codec::DecodeReport;
pub use meta::{WORLD_FORMAT_VERSION, WorldMeta};
pub use store::{ChunkStore, MemoryStore, RedbStore};

use lambda_core::{BlockRegistry, ChunkColumn, ChunkPos};
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("world metadata: {0}")]
    Meta(String),
    #[error("database: {0}")]
    Database(#[from] redb::Error),
    #[error("corrupt data: {0}")]
    Corrupt(String),
    #[error("unsupported {what} version {version} (is the save from a newer game version?)")]
    UnsupportedVersion { what: &'static str, version: u32 },
    #[error("a world already exists at {0}")]
    AlreadyExists(PathBuf),
}

const META_FILE: &str = "world.ron";
const CHUNKS_FILE: &str = "chunks.redb";

/// An open world save: metadata plus chunk store.
pub struct WorldSave {
    /// `None` for in-memory worlds.
    dir: Option<PathBuf>,
    meta: WorldMeta,
    store: Box<dyn ChunkStore>,
}

impl WorldSave {
    /// Creates a new world in `dir` (which must not already contain a world).
    pub fn create(dir: &Path, meta: WorldMeta) -> Result<Self, SaveError> {
        if dir.join(META_FILE).exists() {
            return Err(SaveError::AlreadyExists(dir.to_owned()));
        }
        std::fs::create_dir_all(dir)?;
        meta.write(&dir.join(META_FILE))?;
        let store = RedbStore::open(&dir.join(CHUNKS_FILE))?;
        Ok(Self { dir: Some(dir.to_owned()), meta, store: Box::new(store) })
    }

    /// Opens an existing world.
    pub fn open(dir: &Path) -> Result<Self, SaveError> {
        let meta = WorldMeta::read(&dir.join(META_FILE))?;
        let store = RedbStore::open(&dir.join(CHUNKS_FILE))?;
        Ok(Self { dir: Some(dir.to_owned()), meta, store: Box::new(store) })
    }

    /// Whether `dir` contains a world.
    pub fn exists(dir: &Path) -> bool {
        dir.join(META_FILE).is_file()
    }

    /// A world that lives only in memory (tests, previews).
    pub fn in_memory(meta: WorldMeta) -> Self {
        Self { dir: None, meta, store: Box::new(MemoryStore::default()) }
    }

    pub fn meta(&self) -> &WorldMeta {
        &self.meta
    }

    pub fn meta_mut(&mut self) -> &mut WorldMeta {
        &mut self.meta
    }

    /// Writes the metadata to disk (no-op for in-memory worlds).
    pub fn save_meta(&self) -> Result<(), SaveError> {
        match &self.dir {
            Some(dir) => self.meta.write(&dir.join(META_FILE)),
            None => Ok(()),
        }
    }

    pub fn store(&self) -> &dyn ChunkStore {
        &*self.store
    }

    /// Loads and decodes a chunk. Substitutions are logged.
    pub fn load_chunk(&self, pos: ChunkPos, blocks: &BlockRegistry) -> Result<Option<ChunkColumn>, SaveError> {
        let Some(bytes) = self.store.load(pos)? else { return Ok(None) };
        let (column, report) = codec::decode(&bytes, blocks)?;
        if !report.substituted.is_empty() {
            log::warn!("chunk {pos}: substituted unknown block states {:?}", report.substituted);
        }
        Ok(Some(column))
    }

    /// Encodes and writes chunks in one atomic batch.
    pub fn save_chunks<'a>(
        &self,
        columns: impl IntoIterator<Item = &'a ChunkColumn>,
        blocks: &BlockRegistry,
    ) -> Result<(), SaveError> {
        let batch: Vec<_> = columns.into_iter().map(|c| (c.pos(), codec::encode(c, blocks))).collect();
        self.store.save_batch(&batch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_core::{Content, LocalPos, WorldShape};

    #[test]
    fn create_save_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("w");
        let content = Content::load_default().unwrap();
        let granite = content.blocks.default_state_of("granite");

        {
            let mut save = WorldSave::create(&path, WorldMeta::new("Test", 42, WorldShape::default(), "dev")).unwrap();
            let mut c = ChunkColumn::empty(ChunkPos::new(5, -5));
            c.set(LocalPos::new(0, 0, 0), granite);
            save.save_chunks([&c], &content.blocks).unwrap();
            save.meta_mut().game_time = 1234;
            save.save_meta().unwrap();
        }
        assert!(matches!(
            WorldSave::create(&path, WorldMeta::new("Again", 1, WorldShape::default(), "dev")),
            Err(SaveError::AlreadyExists(_))
        ));

        let save = WorldSave::open(&path).unwrap();
        assert_eq!(save.meta().seed, 42);
        assert_eq!(save.meta().game_time, 1234);
        assert_eq!(save.store().chunk_count().unwrap(), 1);
        let c = save.load_chunk(ChunkPos::new(5, -5), &content.blocks).unwrap().unwrap();
        assert_eq!(c.get(LocalPos::new(0, 0, 0)), granite);
        assert!(save.load_chunk(ChunkPos::new(0, 0), &content.blocks).unwrap().is_none());
    }
}
