//! The stored planet (`planet.bin`).
//!
//! Layout: `u16` format version (little endian), then an LZ4 block (size-prepended) holding a
//! compact little-endian binary payload of the planet's packed layers (no per-element varints
//! and no full-planet clone on save). Any change to the layout bumps [`PLANET_FORMAT_VERSION`].
//! Older versions are refused rather than migrated, because changes to stored planet layers
//! correspond to incompatible terrain changes (`OLDEST_COMPATIBLE`).

use super::{Layers, Planet, climate, geology_grid, grid::Grid, planet_grid};
use crate::rock::GeologyMap;
use lambda_world::WorldShape;

/// Current planet format version written by [`Planet::encode`].
pub const PLANET_FORMAT_VERSION: u16 = 9;

/// Fixed header size before the LZ4 block: `version: u16`, `circumference_chunks: i32`,
/// `y_span_chunks: i32`.
const OUTER_HEADER_BYTES: usize = 10;
/// Fixed header size inside the LZ4 payload: `width: u32`, `height: u32`.
const INNER_HEADER_BYTES: usize = 8;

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

/// Exact uncompressed payload size in bytes for a planet of `n` cells and a climate grid of
/// `climate_rows` rows and `climate_cells` cells, and a geology grid of `geology_cells`.
fn expected_payload_len(n: usize, climate_rows: usize, climate_cells: usize, geology_cells: usize) -> Option<usize> {
    // Per planet cell: elevation(2) + rock_soil(1) + plate(2) + sediment(1) + water(2) +
    // water_placers(2) + drain(1) + discharge(2) + course(1) = 14 bytes.
    let cells = n.checked_mul(14)?;
    let climate = climate_rows.checked_mul(2)?.checked_add(climate_cells.checked_mul(4)?)?;
    INNER_HEADER_BYTES.checked_add(cells)?.checked_add(climate)?.checked_add(GeologyMap::stored_len(geology_cells)?)
}

impl Planet {
    pub fn encode(&self) -> Vec<u8> {
        let l = &self.layers;
        let climate_rows = l.sea_level_temperature.len();
        let climate_cells = l.swing.len();
        let len = expected_payload_len(self.grid.len(), climate_rows, climate_cells, geology_grid(self.shape).len())
            .expect("payload size fits");
        let mut payload = Vec::with_capacity(len);
        payload.extend_from_slice(&(self.grid.w as u32).to_le_bytes());
        payload.extend_from_slice(&(self.grid.h as u32).to_le_bytes());
        write_i16s(&mut payload, &l.elevation);
        payload.extend_from_slice(&l.rock_soil);
        write_u16s(&mut payload, &l.plate);
        payload.extend_from_slice(&l.sediment);
        write_i16s(&mut payload, &l.water);
        write_u16s(&mut payload, &l.water_placers);
        payload.extend_from_slice(&l.drain);
        write_u16s(&mut payload, &l.discharge);
        payload.extend_from_slice(&l.course);
        write_i16s(&mut payload, &l.sea_level_temperature);
        write_u16s(&mut payload, &l.swing);
        write_u16s(&mut payload, &l.precipitation);
        payload.extend(self.geology.values().flat_map(i16::to_le_bytes));
        debug_assert_eq!(payload.len(), len);

        let compressed = lz4_flex::compress_prepend_size(&payload);
        let mut out = Vec::with_capacity(OUTER_HEADER_BYTES + compressed.len());
        out.extend_from_slice(&PLANET_FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&self.shape.circumference_chunks().to_le_bytes());
        out.extend_from_slice(&self.shape.y_span_chunks().to_le_bytes());
        out.extend_from_slice(&compressed);
        out
    }

    /// Decodes a stored planet, which must belong to a world of `shape`.
    pub fn decode(bytes: &[u8], shape: WorldShape) -> Result<Self, PlanetError> {
        let corrupt = |e: String| PlanetError::Corrupt(e);
        let (version, rest) = bytes.split_first_chunk::<2>().ok_or_else(|| corrupt("too short".into()))?;
        let version = u16::from_le_bytes(*version);
        if version != PLANET_FORMAT_VERSION {
            return Err(PlanetError::UnsupportedVersion(version));
        }
        let (shape_bytes, body) = rest.split_first_chunk::<8>().ok_or_else(|| corrupt("too short".into()))?;
        let circ = i32::from_le_bytes(shape_bytes[0..4].try_into().expect("4 bytes"));
        let span = i32::from_le_bytes(shape_bytes[4..8].try_into().expect("4 bytes"));
        let decoded_shape = WorldShape::new(circ, span).map_err(|e| corrupt(e.to_string()))?;
        if decoded_shape != shape {
            return Err(PlanetError::ShapeMismatch);
        }
        let grid = planet_grid(shape)?;
        let climate_grid = Grid::covering(shape, climate::CLIMATE_CELL);
        let geology_grid = geology_grid(shape);
        let expected = expected_payload_len(grid.len(), climate_grid.h, climate_grid.len(), geology_grid.len())
            .ok_or_else(|| corrupt("grid too large".into()))?;
        let (size_bytes, compressed) =
            body.split_first_chunk::<4>().ok_or_else(|| corrupt("lz4 header too short".into()))?;
        let uncompressed_len = u32::from_le_bytes(*size_bytes) as usize;
        if uncompressed_len != expected {
            return Err(corrupt(format!("unexpected uncompressed size {uncompressed_len} (expected {expected})")));
        }
        let payload = lz4_flex::decompress(compressed, uncompressed_len).map_err(|e| corrupt(format!("lz4: {e}")))?;

        let mut cursor = payload.as_slice();
        let width = read_u32(&mut cursor)? as usize;
        let height = read_u32(&mut cursor)? as usize;
        if (width, height) != (grid.w, grid.h) {
            return Err(corrupt("wrong grid size".into()));
        }
        let n = grid.len();
        let layers = Layers {
            elevation: read_i16s(&mut cursor, n)?,
            rock_soil: read_u8s(&mut cursor, n)?,
            plate: read_u16s(&mut cursor, n)?,
            sediment: read_u8s(&mut cursor, n)?,
            water: read_i16s(&mut cursor, n)?,
            water_placers: read_u16s(&mut cursor, n)?,
            drain: read_u8s(&mut cursor, n)?,
            discharge: read_u16s(&mut cursor, n)?,
            course: read_u8s(&mut cursor, n)?,
            sea_level_temperature: read_i16s(&mut cursor, climate_grid.h)?,
            swing: read_u16s(&mut cursor, climate_grid.len())?,
            precipitation: read_u16s(&mut cursor, climate_grid.len())?,
        };
        let geology_len = cursor.len();
        let stored = read_i16s(&mut cursor, geology_len / 2)?;
        let geology =
            GeologyMap::from_values(geology_grid, &stored).ok_or_else(|| corrupt("wrong geology size".into()))?;
        if !cursor.is_empty() {
            return Err(corrupt("trailing bytes".into()));
        }
        Planet::from_layers(shape, layers, geology)
    }
}

fn write_i16s(out: &mut Vec<u8>, v: &[i16]) {
    for &x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
}

fn write_u16s(out: &mut Vec<u8>, v: &[u16]) {
    for &x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
}

fn take<'a>(cursor: &mut &'a [u8], n: usize) -> Result<&'a [u8], PlanetError> {
    if cursor.len() < n {
        return Err(PlanetError::Corrupt("truncated planet payload".into()));
    }
    let (head, rest) = cursor.split_at(n);
    *cursor = rest;
    Ok(head)
}

fn read_u32(cursor: &mut &[u8]) -> Result<u32, PlanetError> {
    Ok(u32::from_le_bytes(take(cursor, 4)?.try_into().expect("4 bytes")))
}

fn read_u8s(cursor: &mut &[u8], n: usize) -> Result<Vec<u8>, PlanetError> {
    Ok(take(cursor, n)?.to_vec())
}

fn read_i16s(cursor: &mut &[u8], n: usize) -> Result<Vec<i16>, PlanetError> {
    Ok(take(cursor, n * 2)?.as_chunks::<2>().0.iter().map(|&c| i16::from_le_bytes(c)).collect())
}

fn read_u16s(cursor: &mut &[u8], n: usize) -> Result<Vec<u16>, PlanetError> {
    Ok(take(cursor, n * 2)?.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect())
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
        let mut bad = bytes[..OUTER_HEADER_BYTES].to_vec();
        bad.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 0]);
        assert!(matches!(Planet::decode(&bad, shape), Err(PlanetError::Corrupt(_))));
    }
}
