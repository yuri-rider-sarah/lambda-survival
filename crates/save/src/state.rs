//! Live world state persisted atomically with chunks and players in `chunks.redb`:
//! current game time and loose items in the world.
//!
//! Blob layout: `u16` data version (little endian) followed by a postcard-encoded record.

use crate::SaveError;
use crate::player::StackRecord;
use serde::{Deserialize, Serialize};

/// Current world-state data version written by [`encode`].
pub const WORLD_STATE_VERSION: u16 = 1;

/// Live world state saved atomically alongside chunks and player records.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorldStateRecord {
    /// Current game time, in ticks.
    pub game_time: u64,
    /// Loose items lying in the world.
    pub items: Vec<LooseItemRecord>,
}

/// A saved loose item entity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LooseItemRecord {
    pub stack: StackRecord,
    pub pos: [f64; 3],
    pub vel: [f64; 3],
    pub on_ground: bool,
    pub pickup_at: u64,
    pub despawn_at: u64,
}

/// Serialises a world-state record.
pub fn encode(record: &WorldStateRecord) -> Vec<u8> {
    let mut blob = WORLD_STATE_VERSION.to_le_bytes().to_vec();
    blob.extend(postcard::to_allocvec(record).expect("world state records serialise"));
    blob
}

/// Deserialises a world-state record.
pub fn decode(blob: &[u8]) -> Result<WorldStateRecord, SaveError> {
    let (version, body) =
        blob.split_first_chunk::<2>().ok_or_else(|| SaveError::Corrupt("world state blob too short".into()))?;
    match u16::from_le_bytes(*version) {
        WORLD_STATE_VERSION => {
            postcard::from_bytes(body).map_err(|e| SaveError::Corrupt(format!("world state record: {e}")))
        }
        v => Err(SaveError::UnsupportedVersion { what: "world state", version: v as u32 }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_bad_blobs() {
        let record = WorldStateRecord {
            game_time: 12345,
            items: vec![LooseItemRecord {
                stack: StackRecord { item: "dirt".into(), count: 4 },
                pos: [1.5, 2.5, 3.0],
                vel: [0.1, -0.2, 0.0],
                on_ground: true,
                pickup_at: 12400,
                despawn_at: 30000,
            }],
        };
        assert_eq!(decode(&encode(&record)).unwrap(), record);
        assert!(matches!(decode(&[1]), Err(SaveError::Corrupt(_))));
        assert!(matches!(decode(&[1, 0, 0xFF]), Err(SaveError::Corrupt(_))));
        assert!(matches!(decode(&[9, 0]), Err(SaveError::UnsupportedVersion { .. })));
    }
}
