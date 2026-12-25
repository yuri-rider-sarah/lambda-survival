//! Compact binary wire encoding for [`ChunkColumn`]s.
//!
//! Unlike the on-disk save format (`lambda_save::codec`), wire columns use runtime
//! [`BlockState`] ids directly (both sides have already verified an identical
//! [`Content::fingerprint`](lambda_world::Content::fingerprint)) and omit save-only metadata
//! (`modified` masks and `generator_version`).
//!
//! Layout (before LZ4 compression with prepended uncompressed size):
//! - `pos.x: i32` (LE), `pos.y: i32` (LE)
//! - For each of the [`SECTION_COUNT`] sections:
//!   - Tag `0` (uniform): `state: u16` (LE)
//!   - Tag `1` (paletted u8): `palette_len: u16` (LE, `1..=256`), `palette: [u16; palette_len]`,
//!     `indices: [u8; SECTION_VOLUME]`
//!   - Tag `2` (raw u16): `blocks: [u16; SECTION_VOLUME]` (LE)

use anyhow::{Context, bail};
use lambda_world::coords::{SECTION_COUNT, SECTION_VOLUME};
use lambda_world::{BlockRegistry, BlockState, ChunkColumn, ChunkPos, Section, WorldShape};
use rustc_hash::FxHashMap;

const TAG_UNIFORM: u8 = 0;
const TAG_PALETTE_U8: u8 = 1;
const TAG_RAW_U16: u8 = 2;

/// Maximum uncompressed payload size accepted for a single column (4 MiB).
/// A worst-case all-raw column is `8 + 32 * (1 + 32768 * 2) ≈ 2.0 MiB`.
const MAX_WIRE_CHUNK_BYTES: usize = 4 << 20;

/// Encodes `column` into a compressed binary buffer using runtime [`BlockState`] ids.
pub fn encode(column: &ChunkColumn) -> Vec<u8> {
    let mut raw = Vec::with_capacity(8 + SECTION_COUNT * 3);
    let pos = column.pos();
    raw.extend_from_slice(&pos.x.to_le_bytes());
    raw.extend_from_slice(&pos.y.to_le_bytes());

    let mut palette: Vec<BlockState> = Vec::new();
    let mut to_index: FxHashMap<BlockState, u8> = FxHashMap::default();

    for section in column.sections() {
        if let Some(state) = section.as_uniform() {
            raw.push(TAG_UNIFORM);
            raw.extend_from_slice(&state.raw().to_le_bytes());
            continue;
        }
        let blocks = section.as_dense().expect("non-uniform section is dense");
        palette.clear();
        to_index.clear();
        let mut fits_u8 = true;
        for &state in blocks.iter() {
            if let std::collections::hash_map::Entry::Vacant(e) = to_index.entry(state) {
                if palette.len() == 256 {
                    fits_u8 = false;
                    break;
                }
                e.insert(palette.len() as u8);
                palette.push(state);
            }
        }
        if fits_u8 {
            if palette.len() == 1 {
                raw.push(TAG_UNIFORM);
                raw.extend_from_slice(&palette[0].raw().to_le_bytes());
            } else {
                raw.push(TAG_PALETTE_U8);
                raw.extend_from_slice(&(palette.len() as u16).to_le_bytes());
                for &state in &palette {
                    raw.extend_from_slice(&state.raw().to_le_bytes());
                }
                raw.reserve(SECTION_VOLUME);
                for &state in blocks.iter() {
                    raw.push(to_index[&state]);
                }
            }
        } else {
            raw.push(TAG_RAW_U16);
            raw.reserve(SECTION_VOLUME * 2);
            for &state in blocks.iter() {
                raw.extend_from_slice(&state.raw().to_le_bytes());
            }
        }
    }

    lz4_flex::compress_prepend_size(&raw)
}

/// Decodes and validates a wire-encoded [`ChunkColumn`].
pub fn decode(bytes: &[u8], shape: WorldShape, blocks: &BlockRegistry) -> anyhow::Result<ChunkColumn> {
    if bytes.len() < 4 {
        bail!("wire column is truncated");
    }
    let uncompressed = u32::from_le_bytes(bytes[..4].try_into().expect("4 bytes")) as usize;
    if uncompressed > MAX_WIRE_CHUNK_BYTES {
        bail!("wire column claims {uncompressed} uncompressed bytes (limit {MAX_WIRE_CHUNK_BYTES})");
    }
    let raw = lz4_flex::decompress_size_prepended(bytes).context("decompressing wire column")?;
    let mut r = Reader::new(&raw);

    let pos = ChunkPos::new(r.i32()?, r.i32()?);
    if !shape.contains_chunk(pos) || pos != shape.canonical_chunk(pos) {
        bail!("wire column position {pos} is out of bounds or non-canonical");
    }

    let mut column = ChunkColumn::empty(pos);
    for section_dst in column.sections_mut() {
        let section = match r.u8()? {
            TAG_UNIFORM => {
                let state = BlockState::from_raw(r.u16()?);
                if !blocks.is_valid_state(state) {
                    bail!("invalid block state {} in wire column", state.raw());
                }
                Section::uniform(state)
            }
            TAG_PALETTE_U8 => {
                let len = r.u16()? as usize;
                if len == 0 || len > 256 {
                    bail!("invalid wire palette length {len}");
                }
                let mut palette = Vec::with_capacity(len);
                for _ in 0..len {
                    let state = BlockState::from_raw(r.u16()?);
                    if !blocks.is_valid_state(state) {
                        bail!("invalid block state {} in wire column palette", state.raw());
                    }
                    palette.push(state);
                }
                let indices = r.slice(SECTION_VOLUME)?;
                let mut dense = vec![BlockState::AIR; SECTION_VOLUME].into_boxed_slice();
                for (dst, &idx) in dense.iter_mut().zip(indices) {
                    let Some(&state) = palette.get(idx as usize) else {
                        bail!("wire palette index {idx} out of range (len {len})");
                    };
                    *dst = state;
                }
                let dense: Box<[BlockState; SECTION_VOLUME]> = dense.try_into().expect("length matches");
                Section::from_dense(dense)
            }
            TAG_RAW_U16 => {
                let data = r.slice(SECTION_VOLUME * 2)?;
                let mut dense = vec![BlockState::AIR; SECTION_VOLUME].into_boxed_slice();
                let (chunks, _) = data.as_chunks::<2>();
                for (dst, &chunk) in dense.iter_mut().zip(chunks) {
                    let state = BlockState::from_raw(u16::from_le_bytes(chunk));
                    if !blocks.is_valid_state(state) {
                        bail!("invalid block state {} in raw wire section", state.raw());
                    }
                    *dst = state;
                }
                let dense: Box<[BlockState; SECTION_VOLUME]> = dense.try_into().expect("length matches");
                Section::from_dense(dense)
            }
            tag => bail!("unknown wire section tag {tag}"),
        };
        *section_dst = section;
    }

    if !r.is_empty() {
        bail!("{} trailing bytes in wire column", r.remaining());
    }
    Ok(column)
}

struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    fn remaining(&self) -> usize {
        self.data.len()
    }

    fn slice(&mut self, n: usize) -> anyhow::Result<&'a [u8]> {
        if self.data.len() < n {
            bail!("unexpected end of wire column");
        }
        let (head, tail) = self.data.split_at(n);
        self.data = tail;
        Ok(head)
    }

    fn u8(&mut self) -> anyhow::Result<u8> {
        Ok(self.slice(1)?[0])
    }

    fn u16(&mut self) -> anyhow::Result<u16> {
        Ok(u16::from_le_bytes(self.slice(2)?.try_into().expect("2 bytes")))
    }

    fn i32(&mut self) -> anyhow::Result<i32> {
        Ok(i32::from_le_bytes(self.slice(4)?.try_into().expect("4 bytes")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::{Content, LocalPos};

    #[test]
    fn round_trips_uniform_and_paletted_sections() {
        let content = Content::load_default().unwrap();
        let shape = WorldShape::new(8, 8).unwrap();
        let pos = ChunkPos::new(3, -2);
        let mut column = ChunkColumn::empty(pos);
        let granite = content.blocks.default_state_of("granite");
        let dirt = content.blocks.default_state_of("dirt");
        column.sections_mut()[0].fill(granite);
        column.set_natural(LocalPos::new(5, 7, 10), granite);
        column.set_natural(LocalPos::new(6, 7, 10), dirt);

        let bytes = encode(&column);
        let decoded = decode(&bytes, shape, &content.blocks).unwrap();
        assert_eq!(decoded.pos(), pos);
        assert_eq!(decoded.sections()[0].as_uniform(), Some(granite));
        assert_eq!(decoded.get(LocalPos::new(5, 7, 10)), granite);
        assert_eq!(decoded.get(LocalPos::new(6, 7, 10)), dirt);
        assert_eq!(decoded.get(LocalPos::new(0, 0, 10)), BlockState::AIR);
    }

    #[test]
    fn rejects_oversized_lz4_header_and_out_of_bounds_chunk() {
        let content = Content::load_default().unwrap();
        let shape = WorldShape::new(8, 8).unwrap();
        let mut fake = (MAX_WIRE_CHUNK_BYTES as u32 + 1).to_le_bytes().to_vec();
        fake.extend_from_slice(&[0u8; 8]);
        assert!(decode(&fake, shape, &content.blocks).is_err());

        let bad_col = ChunkColumn::empty(ChunkPos::new(99, 0));
        let bytes = encode(&bad_col);
        assert!(decode(&bytes, shape, &content.blocks).is_err());
    }
}
