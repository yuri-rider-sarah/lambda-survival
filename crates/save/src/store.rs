//! Storage backends for encoded chunk, player, and world-state blobs.

use crate::SaveError;
use lambda_world::ChunkPos;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

/// Blobs to write together in one atomic transaction.
#[derive(Default, Debug)]
pub struct Batch {
    pub chunks: Vec<(ChunkPos, Vec<u8>)>,
    /// By player name.
    pub players: Vec<(String, Vec<u8>)>,
    /// Live world state (`game_time`, loose items), if updated.
    pub world_state: Option<Vec<u8>>,
}

/// Key-value storage of encoded chunks (by position), players (by name), and world state.
/// Implementations must be safe to call from several threads.
pub trait Store: Send + Sync {
    fn load_chunk(&self, pos: ChunkPos) -> Result<Option<Vec<u8>>, SaveError>;
    fn load_player(&self, name: &str) -> Result<Option<Vec<u8>>, SaveError>;
    fn load_world_state(&self) -> Result<Option<Vec<u8>>, SaveError>;
    /// Writes all blobs atomically (all or none).
    fn save_batch(&self, batch: &Batch) -> Result<(), SaveError>;
    /// Number of stored chunks.
    fn chunk_count(&self) -> Result<u64, SaveError>;
    /// Positions of all stored chunks, in no particular order.
    fn chunk_positions(&self) -> Result<Vec<ChunkPos>, SaveError>;
}

const CHUNKS: redb::TableDefinition<(i32, i32), &[u8]> = redb::TableDefinition::new("chunks");
const PLAYERS: redb::TableDefinition<&str, &[u8]> = redb::TableDefinition::new("players");
const STATE: redb::TableDefinition<&str, &[u8]> = redb::TableDefinition::new("state");
const WORLD_STATE_KEY: &str = "world";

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
        txn.open_table(STATE).map_err(db_err)?;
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

    fn load_world_state(&self) -> Result<Option<Vec<u8>>, SaveError> {
        use redb::ReadableDatabase;
        let txn = self.db.begin_read().map_err(db_err)?;
        let table = txn.open_table(STATE).map_err(db_err)?;
        Ok(table.get(WORLD_STATE_KEY).map_err(db_err)?.map(|v| v.value().to_vec()))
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
            if let Some(state) = &batch.world_state {
                let mut table = txn.open_table(STATE).map_err(db_err)?;
                table.insert(WORLD_STATE_KEY, state.as_slice()).map_err(db_err)?;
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

#[derive(Default)]
struct MemoryData {
    chunks: HashMap<ChunkPos, Vec<u8>>,
    players: HashMap<String, Vec<u8>>,
    world_state: Option<Vec<u8>>,
}

/// In-memory store for tests and throwaway worlds.
#[derive(Default)]
pub struct MemoryStore {
    data: Mutex<MemoryData>,
}

impl Store for MemoryStore {
    fn load_chunk(&self, pos: ChunkPos) -> Result<Option<Vec<u8>>, SaveError> {
        Ok(self.data.lock().expect("poisoned").chunks.get(&pos).cloned())
    }

    fn load_player(&self, name: &str) -> Result<Option<Vec<u8>>, SaveError> {
        Ok(self.data.lock().expect("poisoned").players.get(name).cloned())
    }

    fn load_world_state(&self) -> Result<Option<Vec<u8>>, SaveError> {
        Ok(self.data.lock().expect("poisoned").world_state.clone())
    }

    fn save_batch(&self, batch: &Batch) -> Result<(), SaveError> {
        let mut data = self.data.lock().expect("poisoned");
        data.chunks.extend(batch.chunks.iter().cloned());
        data.players.extend(batch.players.iter().cloned());
        if let Some(state) = &batch.world_state {
            data.world_state = Some(state.clone());
        }
        Ok(())
    }

    fn chunk_count(&self) -> Result<u64, SaveError> {
        Ok(self.data.lock().expect("poisoned").chunks.len() as u64)
    }

    fn chunk_positions(&self) -> Result<Vec<ChunkPos>, SaveError> {
        Ok(self.data.lock().expect("poisoned").chunks.keys().copied().collect())
    }
}
