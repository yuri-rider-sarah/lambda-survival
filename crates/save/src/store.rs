//! Storage backends for encoded chunk and player blobs.

use crate::SaveError;
use lambda_world::ChunkPos;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

/// Blobs to write together.
#[derive(Default, Debug)]
pub struct Batch {
    pub chunks: Vec<(ChunkPos, Vec<u8>)>,
    /// By player name.
    pub players: Vec<(String, Vec<u8>)>,
}

/// Key-value storage of encoded chunks (by position) and players (by name). Implementations
/// must be safe to call from several threads.
pub trait Store: Send + Sync {
    fn load_chunk(&self, pos: ChunkPos) -> Result<Option<Vec<u8>>, SaveError>;
    fn load_player(&self, name: &str) -> Result<Option<Vec<u8>>, SaveError>;
    /// Writes all blobs atomically (all or none).
    fn save_batch(&self, batch: &Batch) -> Result<(), SaveError>;
    /// Number of stored chunks.
    fn chunk_count(&self) -> Result<u64, SaveError>;
    /// Positions of all stored chunks, in no particular order.
    fn chunk_positions(&self) -> Result<Vec<ChunkPos>, SaveError>;
}

const CHUNKS: redb::TableDefinition<(i32, i32), &[u8]> = redb::TableDefinition::new("chunks");
const PLAYERS: redb::TableDefinition<&str, &[u8]> = redb::TableDefinition::new("players");

/// Store backed by a single redb database file (ACID, crash safe).
pub struct RedbStore {
    db: redb::Database,
}

impl RedbStore {
    pub fn open(path: &Path) -> Result<Self, SaveError> {
        let db = redb::Database::create(path).map_err(db_err)?;
        // Make sure the tables exist so read transactions can open them.
        let txn = db.begin_write().map_err(db_err)?;
        txn.open_table(CHUNKS).map_err(db_err)?;
        txn.open_table(PLAYERS).map_err(db_err)?;
        txn.commit().map_err(db_err)?;
        Ok(Self { db })
    }
}

impl Store for RedbStore {
    fn load_chunk(&self, pos: ChunkPos) -> Result<Option<Vec<u8>>, SaveError> {
        use redb::ReadableDatabase;
        let txn = self.db.begin_read().map_err(db_err)?;
        let table = txn.open_table(CHUNKS).map_err(db_err)?;
        Ok(table.get((pos.x, pos.y)).map_err(db_err)?.map(|v| v.value().to_vec()))
    }

    fn load_player(&self, name: &str) -> Result<Option<Vec<u8>>, SaveError> {
        use redb::ReadableDatabase;
        let txn = self.db.begin_read().map_err(db_err)?;
        let table = txn.open_table(PLAYERS).map_err(db_err)?;
        Ok(table.get(name).map_err(db_err)?.map(|v| v.value().to_vec()))
    }

    fn save_batch(&self, batch: &Batch) -> Result<(), SaveError> {
        let txn = self.db.begin_write().map_err(db_err)?;
        {
            let mut chunks = txn.open_table(CHUNKS).map_err(db_err)?;
            for (pos, blob) in &batch.chunks {
                chunks.insert((pos.x, pos.y), blob.as_slice()).map_err(db_err)?;
            }
            let mut players = txn.open_table(PLAYERS).map_err(db_err)?;
            for (name, blob) in &batch.players {
                players.insert(name.as_str(), blob.as_slice()).map_err(db_err)?;
            }
        }
        txn.commit().map_err(db_err)
    }

    fn chunk_count(&self) -> Result<u64, SaveError> {
        use redb::{ReadableDatabase, ReadableTableMetadata};
        let txn = self.db.begin_read().map_err(db_err)?;
        let table = txn.open_table(CHUNKS).map_err(db_err)?;
        table.len().map_err(db_err)
    }

    fn chunk_positions(&self) -> Result<Vec<ChunkPos>, SaveError> {
        use redb::{ReadableDatabase, ReadableTable};
        let txn = self.db.begin_read().map_err(db_err)?;
        let table = txn.open_table(CHUNKS).map_err(db_err)?;
        let mut out = Vec::new();
        for entry in table.iter().map_err(db_err)? {
            let (x, y) = entry.map_err(db_err)?.0.value();
            out.push(ChunkPos::new(x, y));
        }
        Ok(out)
    }
}

fn db_err(e: impl Into<redb::Error>) -> SaveError {
    SaveError::Database(e.into())
}

/// In-memory store for tests and throwaway worlds.
#[derive(Default)]
pub struct MemoryStore {
    chunks: Mutex<HashMap<ChunkPos, Vec<u8>>>,
    players: Mutex<HashMap<String, Vec<u8>>>,
}

impl Store for MemoryStore {
    fn load_chunk(&self, pos: ChunkPos) -> Result<Option<Vec<u8>>, SaveError> {
        Ok(self.chunks.lock().expect("poisoned").get(&pos).cloned())
    }

    fn load_player(&self, name: &str) -> Result<Option<Vec<u8>>, SaveError> {
        Ok(self.players.lock().expect("poisoned").get(name).cloned())
    }

    fn save_batch(&self, batch: &Batch) -> Result<(), SaveError> {
        self.chunks.lock().expect("poisoned").extend(batch.chunks.iter().cloned());
        self.players.lock().expect("poisoned").extend(batch.players.iter().cloned());
        Ok(())
    }

    fn chunk_count(&self) -> Result<u64, SaveError> {
        Ok(self.chunks.lock().expect("poisoned").len() as u64)
    }

    fn chunk_positions(&self) -> Result<Vec<ChunkPos>, SaveError> {
        Ok(self.chunks.lock().expect("poisoned").keys().copied().collect())
    }
}
