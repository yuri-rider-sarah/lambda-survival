//! The stored planet (`planet.bin`).
//!
//! Layout: `u16` format version (little endian), then an LZ4 block (size-prepended) holding a
//! postcard-encoded record. Any change to it (the planet's `Layers` included) bumps
//! [`PLANET_FORMAT_VERSION`]. Older versions are refused, not migrated: a change to what the
//! simulation stores is a terrain change, which makes older worlds incompatible anyway
//! (`OLDEST_COMPATIBLE`).

use super::{Layers, Planet, grid_size};
use lambda_world::WorldShape;
use serde::{Deserialize, Serialize};

/// Current planet format version written by [`Planet::encode`].
pub const PLANET_FORMAT_VERSION: u16 = 2;

#[derive(Serialize, Deserialize)]
struct PlanetRecord {
    shape: WorldShape,
    width: u32,
    height: u32,
    layers: Layers,
}

#[derive(Debug, thiserror::Error)]
pub enum PlanetError {
    #[error("the world's size isn't a whole number of planet cells")]
    Shape,
    #[error("unsupported planet format version {0} (is the world from a newer game version?)")]
    UnsupportedVersion(u16),
    #[error("corrupt planet data: {0}")]
    Corrupt(String),
    #[error("the planet data is for a world of a different size")]
    ShapeMismatch,
}

impl Planet {
    pub fn encode(&self) -> Vec<u8> {
        let record = PlanetRecord {
            shape: self.shape,
            width: self.width as u32,
            height: self.height as u32,
            layers: self.layers.clone(),
        };
        let payload = postcard::to_stdvec(&record).expect("serialising to a Vec cannot fail");
        let mut out = PLANET_FORMAT_VERSION.to_le_bytes().to_vec();
        out.extend_from_slice(&lz4_flex::compress_prepend_size(&payload));
        out
    }

    /// Decodes a stored planet, which must belong to a world of `shape`.
    pub fn decode(bytes: &[u8], shape: WorldShape) -> Result<Self, PlanetError> {
        let corrupt = |e: String| PlanetError::Corrupt(e);
        let (version, body) = bytes.split_first_chunk::<2>().ok_or_else(|| corrupt("too short".into()))?;
        let version = u16::from_le_bytes(*version);
        if version != PLANET_FORMAT_VERSION {
            return Err(PlanetError::UnsupportedVersion(version));
        }
        let payload = lz4_flex::decompress_size_prepended(body).map_err(|e| corrupt(format!("lz4: {e}")))?;
        let r: PlanetRecord = postcard::from_bytes(&payload).map_err(|e| corrupt(format!("postcard: {e}")))?;
        if r.shape != shape {
            return Err(PlanetError::ShapeMismatch);
        }
        let (width, height) = grid_size(shape)?;
        if (r.width as usize, r.height as usize) != (width, height) || !r.layers.have_len(width * height) {
            return Err(corrupt("wrong grid size".into()));
        }
        Ok(Planet { shape, width, height, layers: r.layers })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GenParams;

    #[test]
    fn roundtrip() {
        let shape = WorldShape::new(8, 4).unwrap();
        let planet = Planet::simulate(GenParams { seed: 9, shape }).unwrap();
        let bytes = planet.encode();
        assert_eq!(Planet::decode(&bytes, shape).unwrap(), planet);
        assert!(matches!(Planet::decode(&bytes, WorldShape::new(8, 6).unwrap()), Err(PlanetError::ShapeMismatch)));
        assert!(Planet::decode(&bytes[..10], shape).is_err());
    }
}
