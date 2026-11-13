//! Chunk blob storage backends.

use crate::SaveError;
use lambda_world::ChunkPos;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

/// Key-value storage of encoded chunk blobs. Implementations must be safe to call from
/// several threads.
pub trait ChunkStore: Send + Sync {
    fn load(&self, pos: ChunkPos) -> Result<Option<Vec<u8>>, SaveError>;
    /// Writes all blobs atomically (all or none).
    fn save_batch(&self, chunks: &[(ChunkPos, Vec<u8>)]) -> Result<(), SaveError>;
    /// Number of stored chunks.
    fn chunk_count(&self) -> Result<u64, SaveError>;
}

const CHUNKS: redb::TableDefinition<(i32, i32), &[u8]> = redb::TableDefinition::new("chunks");

/// Chunk store backed by a single redb database file (ACID, crash safe).
pub struct RedbStore {
    db: redb::Database,
}

impl RedbStore {
    pub fn open(path: &Path) -> Result<Self, SaveError> {
        let db = redb::Database::create(path).map_err(db_err)?;
        // Make sure the table exists so read transactions can open it.
        let txn = db.begin_write().map_err(db_err)?;
        txn.open_table(CHUNKS).map_err(db_err)?;
        txn.commit().map_err(db_err)?;
        Ok(Self { db })
    }
}

impl ChunkStore for RedbStore {
    fn load(&self, pos: ChunkPos) -> Result<Option<Vec<u8>>, SaveError> {
        use redb::ReadableDatabase;
        let txn = self.db.begin_read().map_err(db_err)?;
        let table = txn.open_table(CHUNKS).map_err(db_err)?;
        Ok(table.get((pos.x, pos.y)).map_err(db_err)?.map(|v| v.value().to_vec()))
    }

    fn save_batch(&self, chunks: &[(ChunkPos, Vec<u8>)]) -> Result<(), SaveError> {
        let txn = self.db.begin_write().map_err(db_err)?;
        {
            let mut table = txn.open_table(CHUNKS).map_err(db_err)?;
            for (pos, blob) in chunks {
                table.insert((pos.x, pos.y), blob.as_slice()).map_err(db_err)?;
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
}

fn db_err(e: impl Into<redb::Error>) -> SaveError {
    SaveError::Database(e.into())
}

/// In-memory store for tests and throwaway worlds.
#[derive(Default)]
pub struct MemoryStore {
    chunks: Mutex<HashMap<ChunkPos, Vec<u8>>>,
}

impl ChunkStore for MemoryStore {
    fn load(&self, pos: ChunkPos) -> Result<Option<Vec<u8>>, SaveError> {
        Ok(self.chunks.lock().expect("poisoned").get(&pos).cloned())
    }

    fn save_batch(&self, chunks: &[(ChunkPos, Vec<u8>)]) -> Result<(), SaveError> {
        self.chunks.lock().expect("poisoned").extend(chunks.iter().cloned());
        Ok(())
    }

    fn chunk_count(&self) -> Result<u64, SaveError> {
        Ok(self.chunks.lock().expect("poisoned").len() as u64)
    }
}
