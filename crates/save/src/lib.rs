//! World persistence: world metadata, chunk and player serialisation, and storage.
//!
//! ```text
//! <world dir>/
//!   world.ron     world metadata (WorldMeta)
//!   planet.bin    the planet simulation's result (encoded by `lambda_worldgen`)
//!   chunks.redb   chunk blobs (see `codec`) and player blobs (see `player`)
//! ```

pub mod codec;
mod meta;
pub mod player;
pub mod state;
pub mod store;

pub use codec::DecodeReport;
pub use meta::{WORLD_FORMAT_VERSION, WorldMeta};
pub use player::PlayerRecord;
pub use state::{LooseItemRecord, WorldStateRecord};
pub use store::{Batch, MemoryStore, RedbStore, Store};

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
const PLANET_FILE: &str = "planet.bin";
const CORRUPT_DIR: &str = "corrupt";

/// An open world save. Shareable between threads.
///
/// The metadata is not held here: [`create`](Self::create) and [`open`](Self::open) hand it to
/// the caller, which owns the live copy and writes it back with [`write_meta`](Self::write_meta).
pub struct WorldSave {
    /// `None` for in-memory worlds.
    dir: Option<PathBuf>,
    store: Box<dyn Store>,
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

    /// Reads the stored planet data (`None` if there is none, or for in-memory worlds). Its
    /// format belongs to the world generator, which versions it.
    pub fn read_planet(&self) -> Result<Option<Vec<u8>>, SaveError> {
        let Some(dir) = &self.dir else { return Ok(None) };
        match std::fs::read(dir.join(PLANET_FILE)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes the planet data atomically (no-op for in-memory worlds).
    pub fn write_planet(&self, bytes: &[u8]) -> Result<(), SaveError> {
        use std::io::Write;
        let Some(dir) = &self.dir else { return Ok(()) };
        let path = dir.join(PLANET_FILE);
        let tmp = path.with_extension("bin.tmp");
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn store(&self) -> &dyn Store {
        &*self.store
    }

    /// Loads and decodes a chunk. Substitutions are logged.
    ///
    /// If the stored blob can't be decoded, it is copied to `<world>/corrupt/` and
    /// [`SaveError::Corrupt`] is returned; the caller may then regenerate the chunk.
    pub fn load_chunk(&self, pos: ChunkPos, blocks: &BlockRegistry) -> Result<Option<ChunkColumn>, SaveError> {
        let Some(bytes) = self.store.load_chunk(pos)? else { return Ok(None) };
        match codec::decode(&bytes, blocks) {
            Ok((column, report)) => {
                if !report.substituted.is_empty() {
                    log::warn!("chunk {pos}: substituted unknown block states {:?}", report.substituted);
                }
                Ok(Some(column))
            }
            Err(e @ SaveError::Corrupt(_)) => {
                self.quarantine(&format!("chunk_{}_{}", pos.x, pos.y), &bytes)?;
                Err(e)
            }
            Err(e) => Err(e),
        }
    }

    /// Loads and decodes a player's record.
    ///
    /// If the stored blob can't be decoded, it is copied to `<world>/corrupt/` and
    /// [`SaveError::Corrupt`] is returned.
    pub fn load_player(&self, name: &str) -> Result<Option<PlayerRecord>, SaveError> {
        let Some(bytes) = self.store.load_player(name)? else { return Ok(None) };
        match player::decode(&bytes) {
            Ok(record) => Ok(Some(record)),
            Err(e @ SaveError::Corrupt(_)) => {
                let safe: String = name.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
                self.quarantine(&format!("player_{safe}"), &bytes)?;
                Err(e)
            }
            Err(e) => Err(e),
        }
    }

    /// Copies a blob that can't be decoded to `<world>/corrupt/<label>_<time>.bin`.
    fn quarantine(&self, label: &str, bytes: &[u8]) -> Result<(), SaveError> {
        let Some(dir) = &self.dir else { return Ok(()) };
        let dir = dir.join(CORRUPT_DIR);
        std::fs::create_dir_all(&dir)?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let path = dir.join(format!("{label}_{stamp}.bin"));
        std::fs::write(&path, bytes)?;
        log::error!("{label} is corrupt; original data saved to {}", path.display());
        Ok(())
    }

    /// Loads and decodes the live world state (`game_time`, loose items), if stored.
    ///
    /// If the stored blob can't be decoded, it is copied to `<world>/corrupt/` and
    /// [`SaveError::Corrupt`] is returned.
    pub fn load_world_state(&self) -> Result<Option<WorldStateRecord>, SaveError> {
        let Some(bytes) = self.store.load_world_state()? else { return Ok(None) };
        match state::decode(&bytes) {
            Ok(record) => Ok(Some(record)),
            Err(e @ SaveError::Corrupt(_)) => {
                self.quarantine("world_state", &bytes)?;
                Err(e)
            }
            Err(e) => Err(e),
        }
    }

    /// Encodes and writes chunks and players in one atomic batch.
    pub fn save<'a>(
        &self,
        columns: impl IntoIterator<Item = &'a ChunkColumn>,
        players: impl IntoIterator<Item = (&'a str, &'a PlayerRecord)>,
        blocks: &BlockRegistry,
    ) -> Result<(), SaveError> {
        let batch = Batch {
            chunks: columns.into_iter().map(|c| (c.pos(), codec::encode(c, blocks))).collect(),
            players: players.into_iter().map(|(name, p)| (name.to_owned(), player::encode(p))).collect(),
            world_state: None,
        };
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
            let mut meta = WorldMeta::new("Test", 42, WorldShape::default(), 1);
            let save = WorldSave::create(&path, &meta).unwrap();
            let mut c = ChunkColumn::empty(ChunkPos::new(5, -5));
            c.set(LocalPos::new(0, 0, 0), granite);
            let record = PlayerRecord {
                feet: [1.0, 2.0, 3.0],
                yaw: 0.0,
                pitch: 0.0,
                body: "standing".into(),
                flying: false,
                inventory: Default::default(),
            };
            save.save([&c], [("Ann", &record)], &content.blocks).unwrap();
            meta.game_time = 1234;
            save.write_meta(&meta).unwrap();
        }
        assert!(matches!(
            WorldSave::create(&path, &WorldMeta::new("Again", 1, WorldShape::default(), 1)),
            Err(SaveError::AlreadyExists(_))
        ));

        let (save, meta) = WorldSave::open(&path).unwrap();
        assert_eq!(meta.seed, 42);
        assert_eq!(meta.game_time, 1234);
        assert_eq!(save.store().chunk_count().unwrap(), 1);
        assert_eq!(save.store().chunk_positions().unwrap(), vec![ChunkPos::new(5, -5)]);
        assert_eq!(save.read_planet().unwrap(), None);
        save.write_planet(&[1, 2, 3]).unwrap();
        assert_eq!(save.read_planet().unwrap(), Some(vec![1, 2, 3]));
        let c = save.load_chunk(ChunkPos::new(5, -5), &content.blocks).unwrap().unwrap();
        assert_eq!(c.get(LocalPos::new(0, 0, 0)), granite);
        assert!(save.load_chunk(ChunkPos::new(0, 0), &content.blocks).unwrap().is_none());
        assert_eq!(save.load_player("Ann").unwrap().unwrap().feet, [1.0, 2.0, 3.0]);
        assert!(save.load_player("Bob").unwrap().is_none());
    }

    #[test]
    fn corrupt_chunks_are_quarantined() {
        let dir = tempfile::tempdir().unwrap();
        let content = Content::load_default().unwrap();
        let save = WorldSave::create(dir.path(), &WorldMeta::new("T", 1, WorldShape::default(), 1)).unwrap();
        let pos = ChunkPos::new(1, 2);
        let batch = Batch {
            chunks: vec![(pos, vec![1, 0, 0xFF, 0xFF])],
            players: vec![("Ann".into(), vec![1, 0, 0xFF])],
            world_state: None,
        };
        save.store().save_batch(&batch).unwrap();
        assert!(matches!(save.load_chunk(pos, &content.blocks), Err(SaveError::Corrupt(_))));
        assert!(matches!(save.load_player("Ann"), Err(SaveError::Corrupt(_))));
        let files: Vec<_> = std::fs::read_dir(dir.path().join(CORRUPT_DIR)).unwrap().collect();
        assert_eq!(files.len(), 2);
    }
}
