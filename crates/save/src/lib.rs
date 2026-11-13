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

use lambda_world::{BlockRegistry, ChunkColumn, ChunkPos};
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
const CORRUPT_DIR: &str = "corrupt";

/// An open world save. Shareable between threads.
///
/// The metadata is not held here: [`create`](Self::create) and [`open`](Self::open) hand it to
/// the caller, which owns the live copy and writes it back with [`write_meta`](Self::write_meta).
pub struct WorldSave {
    /// `None` for in-memory worlds.
    dir: Option<PathBuf>,
    store: Box<dyn ChunkStore>,
}

impl WorldSave {
    /// Creates a new world in `dir` (which must not already contain a world).
    pub fn create(dir: &Path, meta: &WorldMeta) -> Result<Self, SaveError> {
        if Self::exists(dir) {
            return Err(SaveError::AlreadyExists(dir.to_owned()));
        }
        std::fs::create_dir_all(dir)?;
        meta.write(&dir.join(META_FILE))?;
        let store = RedbStore::open(&dir.join(CHUNKS_FILE))?;
        Ok(Self { dir: Some(dir.to_owned()), store: Box::new(store) })
    }

    /// Opens an existing world.
    pub fn open(dir: &Path) -> Result<(Self, WorldMeta), SaveError> {
        let meta = WorldMeta::read(&dir.join(META_FILE))?;
        let store = RedbStore::open(&dir.join(CHUNKS_FILE))?;
        Ok((Self { dir: Some(dir.to_owned()), store: Box::new(store) }, meta))
    }

    /// Whether `dir` contains a world.
    pub fn exists(dir: &Path) -> bool {
        dir.join(META_FILE).is_file()
    }

    /// A world that lives only in memory (tests, previews).
    pub fn in_memory() -> Self {
        Self { dir: None, store: Box::new(MemoryStore::default()) }
    }

    /// Writes the metadata to disk atomically (no-op for in-memory worlds).
    pub fn write_meta(&self, meta: &WorldMeta) -> Result<(), SaveError> {
        match &self.dir {
            Some(dir) => meta.write(&dir.join(META_FILE)),
            None => Ok(()),
        }
    }

    pub fn store(&self) -> &dyn ChunkStore {
        &*self.store
    }

    /// Loads and decodes a chunk. Substitutions are logged.
    ///
    /// If the stored blob can't be decoded, it is copied to `<world>/corrupt/` and
    /// [`SaveError::Corrupt`] is returned; the caller may then regenerate the chunk.
    pub fn load_chunk(&self, pos: ChunkPos, blocks: &BlockRegistry) -> Result<Option<ChunkColumn>, SaveError> {
        let Some(bytes) = self.store.load(pos)? else { return Ok(None) };
        match codec::decode(&bytes, blocks) {
            Ok((column, report)) => {
                if !report.substituted.is_empty() {
                    log::warn!("chunk {pos}: substituted unknown block states {:?}", report.substituted);
                }
                Ok(Some(column))
            }
            Err(e @ SaveError::Corrupt(_)) => {
                self.quarantine(pos, &bytes)?;
                Err(e)
            }
            Err(e) => Err(e),
        }
    }

    fn quarantine(&self, pos: ChunkPos, bytes: &[u8]) -> Result<(), SaveError> {
        let Some(dir) = &self.dir else { return Ok(()) };
        let dir = dir.join(CORRUPT_DIR);
        std::fs::create_dir_all(&dir)?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let path = dir.join(format!("chunk_{}_{}_{stamp}.bin", pos.x, pos.y));
        std::fs::write(&path, bytes)?;
        log::error!("chunk {pos} is corrupt; original data saved to {}", path.display());
        Ok(())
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
    use lambda_world::{Content, LocalPos, WorldShape};

    #[test]
    fn create_save_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("w");
        let content = Content::load_default().unwrap();
        let granite = content.blocks.default_state_of("granite");

        {
            let mut meta = WorldMeta::new("Test", 42, WorldShape::default(), "dev");
            let save = WorldSave::create(&path, &meta).unwrap();
            let mut c = ChunkColumn::empty(ChunkPos::new(5, -5));
            c.set(LocalPos::new(0, 0, 0), granite);
            save.save_chunks([&c], &content.blocks).unwrap();
            meta.game_time = 1234;
            save.write_meta(&meta).unwrap();
        }
        assert!(matches!(
            WorldSave::create(&path, &WorldMeta::new("Again", 1, WorldShape::default(), "dev")),
            Err(SaveError::AlreadyExists(_))
        ));

        let (save, meta) = WorldSave::open(&path).unwrap();
        assert_eq!(meta.seed, 42);
        assert_eq!(meta.game_time, 1234);
        assert_eq!(save.store().chunk_count().unwrap(), 1);
        let c = save.load_chunk(ChunkPos::new(5, -5), &content.blocks).unwrap().unwrap();
        assert_eq!(c.get(LocalPos::new(0, 0, 0)), granite);
        assert!(save.load_chunk(ChunkPos::new(0, 0), &content.blocks).unwrap().is_none());
    }

    #[test]
    fn corrupt_chunks_are_quarantined() {
        let dir = tempfile::tempdir().unwrap();
        let content = Content::load_default().unwrap();
        let save = WorldSave::create(dir.path(), &WorldMeta::new("T", 1, WorldShape::default(), "dev")).unwrap();
        let pos = ChunkPos::new(1, 2);
        save.store().save_batch(&[(pos, vec![1, 0, 0xFF, 0xFF])]).unwrap();
        assert!(matches!(save.load_chunk(pos, &content.blocks), Err(SaveError::Corrupt(_))));
        let files: Vec<_> = std::fs::read_dir(dir.path().join(CORRUPT_DIR)).unwrap().collect();
        assert_eq!(files.len(), 1);
    }
}
