//! Chunk column serialisation.
//!
//! Blob layout: `u16` data version (little endian) followed by an LZ4 block (size-prepended)
//! containing a postcard-encoded record. Records store block states by name through a
//! per-column palette, so saves never depend on runtime ids.
//!
//! To change the format: add a new `ChunkRecordVn`, bump [`CHUNK_DATA_VERSION`], make `encode`
//! write the new version and teach `decode` to migrate every older version.

use crate::SaveError;
use lambda_world::chunk::SectionMask;
use lambda_world::coords::{CHUNK_SIZE, MIN_Z, SECTION_COUNT, SECTION_VOLUME};
use lambda_world::{BlockRegistry, BlockState, ChunkColumn, ChunkPos, Section};
use serde::{Deserialize, Serialize};

/// Current chunk data version written by [`encode`].
pub const CHUNK_DATA_VERSION: u16 = 2;
/// Hard ceiling on the uncompressed postcard payload of one column (16 MiB), preventing
/// corrupted or crafted LZ4 size headers from triggering multi-gigabyte allocations.
const MAX_CHUNK_PAYLOAD_BYTES: usize = 16 << 20;

/// Version 2: columns from `MIN_Z` to `MAX_Z`, and the generator version that made them.
#[derive(Serialize, Deserialize)]
struct ChunkRecordV2 {
    x: i32,
    y: i32,
    generator_version: u32,
    palette: Vec<String>,
    sections: Vec<SectionRecordV1>,
}

/// Version 1: columns from z = −256 to 256, and a record of generation passes.
#[derive(Serialize, Deserialize)]
struct ChunkRecordV1 {
    x: i32,
    y: i32,
    generation: Vec<(String, u32)>,
    palette: Vec<String>,
    sections: Vec<SectionRecordV1>,
}

/// The lowest Z of version 1 columns.
const V1_MIN_Z: i32 = -256;

#[derive(Serialize, Deserialize)]
struct SectionRecordV1 {
    blocks: BlocksRecordV1,
    modified: Option<Vec<u64>>,
}

#[derive(Serialize, Deserialize)]
enum BlocksRecordV1 {
    Uniform(u16),
    Dense8(Vec<u8>),
    Dense16(Vec<u16>),
}

/// Information about lossy decoding.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DecodeReport {
    /// Palette entries that didn't match a registered state exactly (and were substituted).
    pub substituted: Vec<String>,
}

/// Serialises a column.
pub fn encode(column: &ChunkColumn, blocks: &BlockRegistry) -> Vec<u8> {
    // Map runtime state -> palette index. `u16::MAX` = not yet in the palette.
    let mut lookup = vec![u16::MAX; blocks.state_count()];
    let mut palette = Vec::new();
    let mut intern = |s: BlockState| {
        let slot = &mut lookup[s.index()];
        if *slot == u16::MAX {
            *slot = palette.len() as u16;
            palette.push(blocks.state_name(s));
        }
    };

    // Pass 1: discover the column's palette so we know whether indices fit in u8 before
    // allocating dense section buffers.
    for section in column.sections() {
        match section.as_dense() {
            None => intern(section.as_uniform().expect("uniform")),
            Some(dense) => {
                for &s in dense.iter() {
                    intern(s);
                }
            }
        }
    }

    let use_u8 = palette.len() <= 256;
    let mut sections = Vec::with_capacity(SECTION_COUNT);
    for section in column.sections() {
        let blocks = match section.as_dense() {
            None => BlocksRecordV1::Uniform(lookup[section.as_uniform().expect("uniform").index()]),
            Some(dense) if use_u8 => BlocksRecordV1::Dense8(dense.iter().map(|&s| lookup[s.index()] as u8).collect()),
            Some(dense) => BlocksRecordV1::Dense16(dense.iter().map(|&s| lookup[s.index()]).collect()),
        };
        let modified = section.modified_mask().map(|m| m.to_vec());
        sections.push(SectionRecordV1 { blocks, modified });
    }

    let record = ChunkRecordV2 {
        x: column.pos().x,
        y: column.pos().y,
        generator_version: column.generator_version,
        palette,
        sections,
    };
    let payload = postcard::to_stdvec(&record).expect("serialising to a Vec cannot fail");
    let mut out = CHUNK_DATA_VERSION.to_le_bytes().to_vec();
    out.extend_from_slice(&lz4_flex::compress_prepend_size(&payload));
    out
}

/// Deserialises a column, migrating older data versions.
pub fn decode(bytes: &[u8], blocks: &BlockRegistry) -> Result<(ChunkColumn, DecodeReport), SaveError> {
    let (version, body) = bytes.split_first_chunk::<2>().ok_or_else(|| corrupt("blob too short"))?;
    let version = u16::from_le_bytes(*version);
    if version == 0 || version > CHUNK_DATA_VERSION {
        return Err(SaveError::UnsupportedVersion { what: "chunk", version: version as u32 });
    }
    let (size_bytes, compressed) = body.split_first_chunk::<4>().ok_or_else(|| corrupt("lz4 header too short"))?;
    let uncompressed_len = u32::from_le_bytes(*size_bytes) as usize;
    if uncompressed_len > MAX_CHUNK_PAYLOAD_BYTES {
        return Err(corrupt(format!("uncompressed chunk payload too large ({uncompressed_len} bytes)")));
    }
    let payload = lz4_flex::decompress(compressed, uncompressed_len).map_err(|e| corrupt(format!("lz4: {e}")))?;
    let parse = |e: postcard::Error| corrupt(format!("postcard: {e}"));
    let record = match version {
        2 => postcard::from_bytes::<ChunkRecordV2>(&payload).map_err(parse)?,
        1 => migrate_v1(postcard::from_bytes(&payload).map_err(parse)?)?,
        _ => unreachable!("version range checked above"),
    };
    decode_record(record, blocks)
}

/// Places the old, shorter column at its height in a full column, with air around it. Version 1
/// columns came from the throwaway `dev` generator (generator version 0).
fn migrate_v1(record: ChunkRecordV1) -> Result<ChunkRecordV2, SaveError> {
    let ChunkRecordV1 { x, y, generation: _, mut palette, sections: old } = record;
    let offset = ((V1_MIN_Z - MIN_Z) / CHUNK_SIZE) as usize;
    if offset + old.len() > SECTION_COUNT {
        return Err(corrupt(format!("{} sections don't fit", old.len())));
    }
    let air = palette.iter().position(|n| n == "air").unwrap_or_else(|| {
        palette.push("air".to_owned());
        palette.len() - 1
    }) as u16;
    let mut sections: Vec<SectionRecordV1> = Vec::with_capacity(SECTION_COUNT);
    sections.extend((0..offset).map(|_| SectionRecordV1 { blocks: BlocksRecordV1::Uniform(air), modified: None }));
    sections.extend(old);
    sections.resize_with(SECTION_COUNT, || SectionRecordV1 { blocks: BlocksRecordV1::Uniform(air), modified: None });
    Ok(ChunkRecordV2 { x, y, generator_version: 0, palette, sections })
}

fn decode_record(record: ChunkRecordV2, blocks: &BlockRegistry) -> Result<(ChunkColumn, DecodeReport), SaveError> {
    let mut report = DecodeReport::default();
    let palette: Vec<BlockState> = record
        .palette
        .iter()
        .map(|name| {
            let (state, exact) = blocks.parse_state(name);
            if !exact {
                report.substituted.push(name.clone());
            }
            state
        })
        .collect();
    let lookup = |i: usize| palette.get(i).copied().ok_or_else(|| corrupt(format!("palette index {i} out of range")));

    if record.sections.len() != SECTION_COUNT {
        return Err(corrupt(format!("expected {SECTION_COUNT} sections, got {}", record.sections.len())));
    }

    let mut column = ChunkColumn::empty(ChunkPos::new(record.x, record.y));
    column.generator_version = record.generator_version;
    for (dst, src) in column.sections_mut().iter_mut().zip(record.sections) {
        *dst = match src.blocks {
            BlocksRecordV1::Uniform(i) => Section::uniform(lookup(i as usize)?),
            BlocksRecordV1::Dense8(v) => dense_section(v.into_iter().map(usize::from), &lookup)?,
            BlocksRecordV1::Dense16(v) => dense_section(v.into_iter().map(usize::from), &lookup)?,
        };
        if let Some(mask) = src.modified {
            let mask: Box<SectionMask> =
                mask.into_boxed_slice().try_into().map_err(|_| corrupt("bad modified mask length"))?;
            dst.set_modified_mask(Some(mask));
        }
    }
    Ok((column, report))
}

fn dense_section(
    indices: impl ExactSizeIterator<Item = usize>,
    lookup: &impl Fn(usize) -> Result<BlockState, SaveError>,
) -> Result<Section, SaveError> {
    if indices.len() != SECTION_VOLUME {
        return Err(corrupt(format!("dense section has {} blocks", indices.len())));
    }
    let mut out = Vec::with_capacity(SECTION_VOLUME);
    for i in indices {
        out.push(lookup(i)?);
    }
    let boxed: Box<[BlockState; SECTION_VOLUME]> = out.into_boxed_slice().try_into().expect("length checked");
    Ok(Section::from_dense(boxed))
}

fn corrupt(msg: impl Into<String>) -> SaveError {
    SaveError::Corrupt(msg.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::block::BlockDef;
    use lambda_world::{Content, LocalPos};

    fn sample(blocks: &BlockRegistry) -> ChunkColumn {
        let mut c = ChunkColumn::empty(ChunkPos::new(-3, 7));
        let granite = blocks.default_state_of("granite");
        let log_x = blocks.with_property(blocks.default_state_of("oak_log"), "axis", "x").unwrap();
        for s in &mut c.sections_mut()[..10] {
            s.fill(granite);
        }
        c.set_natural(LocalPos::new(1, 1, 0), log_x);
        c.set(LocalPos::new(2, 3, 5), granite);
        c.set(LocalPos::new(15, 15, MIN_Z), BlockState::AIR);
        c.generator_version = 7;
        c
    }

    fn assert_same(a: &ChunkColumn, b: &ChunkColumn) {
        assert_eq!(a.pos(), b.pos());
        assert_eq!(a.generator_version, b.generator_version);
        for (sa, sb) in a.sections().iter().zip(b.sections()) {
            for i in 0..SECTION_VOLUME {
                assert_eq!(sa.get(i), sb.get(i));
                assert_eq!(sa.is_modified(i), sb.is_modified(i));
            }
        }
    }

    #[test]
    fn roundtrip() {
        let content = Content::load_default().unwrap();
        let c = sample(&content.blocks);
        let bytes = encode(&c, &content.blocks);
        let (d, report) = decode(&bytes, &content.blocks).unwrap();
        assert!(report.substituted.is_empty());
        assert_same(&c, &d);
        assert!(d.sections()[5].as_uniform().is_some(), "uniform sections stay uniform");
    }

    #[test]
    fn roundtrip_across_registries_with_different_ids() {
        // Saving with one registry and loading with another (blocks added in front) must
        // preserve blocks by name.
        let a = Content::load_default().unwrap();
        let mut defs: Vec<BlockDef> = ron::from_str(include_str!("../../../assets/content/blocks.ron")).unwrap();
        defs.insert(0, ron::from_str(r#"(id: "zzz_new", name: "New")"#).unwrap());
        let b = BlockRegistry::new(defs).unwrap();
        assert_ne!(a.blocks.default_state_of("granite"), b.default_state_of("granite"));
        let c = sample(&a.blocks);
        let (d, _) = decode(&encode(&c, &a.blocks), &b).unwrap();
        assert_eq!(b.state_name(d.get(LocalPos::new(1, 1, 0))), "oak_log[axis=x]");
        assert_eq!(b.state_name(d.get(LocalPos::new(0, 0, MIN_Z))), "granite");
    }

    #[test]
    fn unknown_blocks_become_missing() {
        let a = Content::from_sources("[(id: \"gone\", name: \"Gone\")]", "[]").unwrap();
        let b = Content::from_sources("[]", "[]").unwrap();
        let mut c = ChunkColumn::empty(ChunkPos::new(0, 0));
        c.set(LocalPos::new(0, 0, 0), a.blocks.default_state_of("gone"));
        let (d, report) = decode(&encode(&c, &a.blocks), &b.blocks).unwrap();
        assert_eq!(report.substituted, vec!["gone".to_owned()]);
        assert_eq!(b.blocks.state_name(d.get(LocalPos::new(0, 0, 0))), "missing");
    }

    #[test]
    fn migrates_v1() {
        let content = Content::load_default().unwrap();
        let blocks = &content.blocks;
        let mut modified = vec![0u64; SECTION_VOLUME / 64];
        modified[0] = 1;
        let record = ChunkRecordV1 {
            x: 4,
            y: -2,
            generation: vec![("dev".into(), 1)],
            palette: vec!["granite".into()],
            sections: (0..16)
                .map(|i| SectionRecordV1 {
                    blocks: BlocksRecordV1::Uniform(0),
                    modified: (i == 0).then(|| modified.clone()),
                })
                .collect(),
        };
        let mut bytes = 1u16.to_le_bytes().to_vec();
        bytes.extend_from_slice(&lz4_flex::compress_prepend_size(&postcard::to_stdvec(&record).unwrap()));
        let (c, _) = decode(&bytes, blocks).unwrap();
        let granite = blocks.default_state_of("granite");
        assert_eq!(c.pos(), ChunkPos::new(4, -2));
        assert_eq!(c.generator_version, 0);
        assert_eq!(c.get(LocalPos::new(0, 0, V1_MIN_Z)), granite);
        assert!(c.is_modified(LocalPos::new(0, 0, V1_MIN_Z)));
        assert_eq!(c.get(LocalPos::new(0, 0, 255)), granite);
        assert_eq!(c.get(LocalPos::new(0, 0, V1_MIN_Z - 1)), BlockState::AIR);
        assert_eq!(c.get(LocalPos::new(0, 0, 256)), BlockState::AIR);
    }

    #[test]
    fn rejects_garbage() {
        let content = Content::load_default().unwrap();
        assert!(decode(&[], &content.blocks).is_err());
        assert!(decode(&[1, 0, 9, 9, 9], &content.blocks).is_err());
        // Oversized uncompressed-length prefix must be rejected without allocating.
        assert!(matches!(decode(&[2, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0], &content.blocks), Err(SaveError::Corrupt(_))));
        assert!(matches!(decode(&[99, 0], &content.blocks), Err(SaveError::UnsupportedVersion { .. })));
    }
}
