//! Player records: what is saved about a player between sessions, by name.
//!
//! Blob layout: `u16` data version (little endian) followed by a postcard-encoded record. Items
//! and body states are stored by name, so saves never depend on runtime ids. Interpreting the
//! names (and what to do with unknown ones) is up to the engine.
//!
//! To change the format: add a new `PlayerRecordVn`, bump [`PLAYER_DATA_VERSION`], make
//! `encode` write the new version and teach `decode` to migrate every older version.

use crate::SaveError;
use serde::{Deserialize, Serialize};

/// Current player data version written by [`encode`].
pub const PLAYER_DATA_VERSION: u16 = 1;

/// A saved player.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlayerRecord {
    /// Centre of the bottom of the body's box.
    pub feet: [f64; 3],
    /// Radians counter-clockwise from east.
    pub yaw: f32,
    /// Radians above the horizon.
    pub pitch: f32,
    /// The body's state (`standing`, `crawling` …), which sets its box.
    pub body: String,
    /// Flying (a debug mode) rather than walking.
    pub flying: bool,
    pub inventory: InventoryRecord,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InventoryRecord {
    /// Every slot, in order.
    pub slots: Vec<Option<StackRecord>>,
    /// The selected hotbar slot.
    pub selected: Option<u8>,
    /// The stack carried on the cursor in the inventory screen.
    pub cursor: Option<StackRecord>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StackRecord {
    /// Item id, as in `assets/content/items.ron`.
    pub item: String,
    pub count: u16,
}

/// Serialises a record.
pub fn encode(record: &PlayerRecord) -> Vec<u8> {
    let mut blob = PLAYER_DATA_VERSION.to_le_bytes().to_vec();
    blob.extend(postcard::to_allocvec(record).expect("player records serialise"));
    blob
}

/// Deserialises a record, migrating older versions.
pub fn decode(blob: &[u8]) -> Result<PlayerRecord, SaveError> {
    let (version, body) =
        blob.split_first_chunk::<2>().ok_or_else(|| SaveError::Corrupt("player blob too short".into()))?;
    match u16::from_le_bytes(*version) {
        PLAYER_DATA_VERSION => {
            postcard::from_bytes(body).map_err(|e| SaveError::Corrupt(format!("player record: {e}")))
        }
        v => Err(SaveError::UnsupportedVersion { what: "player data", version: v as u32 }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_bad_blobs() {
        let record = PlayerRecord {
            feet: [1.5, -2.0, 70.25],
            yaw: 0.5,
            pitch: -0.25,
            body: "crawling".into(),
            flying: false,
            inventory: InventoryRecord {
                slots: vec![None, Some(StackRecord { item: "dirt".into(), count: 12 })],
                selected: Some(3),
                cursor: None,
            },
        };
        assert_eq!(decode(&encode(&record)).unwrap(), record);
        assert!(matches!(decode(&[1]), Err(SaveError::Corrupt(_))));
        assert!(matches!(decode(&[1, 0, 0xFF]), Err(SaveError::Corrupt(_))));
        assert!(matches!(decode(&[9, 0]), Err(SaveError::UnsupportedVersion { .. })));
    }
}
