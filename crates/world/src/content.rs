//! Loading of game content (block and item definitions).
//!
//! The default content is embedded at compile time from `assets/content/`, so release builds are
//! a single executable.

use crate::block::{BlockDef, BlockRegistry, BlockRegistryError, BlockTextures, Drops};
use crate::item::{ItemDef, ItemKind, ItemRegistry, ItemRegistryError};
use std::sync::Arc;

const BLOCKS_RON: &str = include_str!("../../../assets/content/blocks.ron");
const ITEMS_RON: &str = include_str!("../../../assets/content/items.ron");

#[derive(Debug, thiserror::Error)]
pub enum ContentError {
    #[error("parsing {file}: {source}")]
    Parse { file: &'static str, source: ron::error::SpannedError },
    #[error(transparent)]
    Blocks(#[from] BlockRegistryError),
    #[error(transparent)]
    Items(#[from] ItemRegistryError),
    #[error("block `{block}` drops unknown item `{item}`")]
    UnknownDrop { block: String, item: String },
}

/// All registries. Immutable once loaded; cheap to clone (`Arc`s).
#[derive(Clone, Debug)]
pub struct Content {
    pub blocks: Arc<BlockRegistry>,
    pub items: Arc<ItemRegistry>,
    /// Identifies the parsed content (all block and item definitions in runtime-id order), so
    /// games can verify they share identical runtime ids without being sensitive to comments or
    /// formatting in the RON files.
    pub fingerprint: u64,
}

impl Content {
    /// Loads the content embedded in the binary.
    pub fn load_default() -> Result<Self, ContentError> {
        Self::from_sources(BLOCKS_RON, ITEMS_RON)
    }

    /// Loads content from RON sources (a list of block definitions and a list of item definitions).
    pub fn from_sources(blocks_ron: &str, items_ron: &str) -> Result<Self, ContentError> {
        let block_defs: Vec<BlockDef> =
            ron::from_str(blocks_ron).map_err(|source| ContentError::Parse { file: "blocks.ron", source })?;
        let item_defs: Vec<ItemDef> =
            ron::from_str(items_ron).map_err(|source| ContentError::Parse { file: "items.ron", source })?;
        let blocks = BlockRegistry::new(block_defs)?;
        let items = ItemRegistry::new(&blocks, item_defs)?;
        for ty in blocks.types() {
            if let Drops::Item { item, .. } = &ty.def.drops
                && items.by_name(item).is_none()
            {
                return Err(ContentError::UnknownDrop { block: ty.def.id.clone(), item: item.clone() });
            }
        }
        let fingerprint = fingerprint_registries(&blocks, &items);
        Ok(Content { blocks: Arc::new(blocks), items: Arc::new(items), fingerprint })
    }
}

/// 64-bit FNV-1a hasher: simple, deterministic across builds and platforms.
struct Fnv1a(u64);

impl Fnv1a {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn bytes(&mut self, data: &[u8]) {
        for &b in data {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    fn u8(&mut self, v: u8) {
        self.bytes(&[v]);
    }

    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }

    fn f32(&mut self, v: f32) {
        // Normalize -0.0 so equivalent floats hash identically.
        let bits = if v == 0.0 { 0u32 } else { v.to_bits() };
        self.u32(bits);
    }

    fn str(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.bytes(s.as_bytes());
    }
}

/// Hashes every registered block and item definition in runtime-id order.
fn fingerprint_registries(blocks: &BlockRegistry, items: &ItemRegistry) -> u64 {
    let mut h = Fnv1a::new();
    h.u32(blocks.types().len() as u32);
    for ty in blocks.types() {
        let d = &ty.def;
        h.str(&d.id);
        h.str(&d.name);
        h.u32(d.properties.len() as u32);
        for (prop, values) in &d.properties {
            h.str(prop);
            h.u32(values.len() as u32);
            for v in values {
                h.str(v);
            }
        }
        h.u8(d.shape as u8);
        match &d.textures {
            BlockTextures::None => h.u8(0),
            BlockTextures::All(t) => {
                h.u8(1);
                h.str(t);
            }
            BlockTextures::Column { end, side } => {
                h.u8(2);
                h.str(end);
                h.str(side);
            }
            BlockTextures::TopBottomSide { top, bottom, side } => {
                h.u8(3);
                h.str(top);
                h.str(bottom);
                h.str(side);
            }
        }
        h.u8(d.render_layer() as u8);
        h.u8(d.opaque as u8);
        h.u8(d.solid as u8);
        h.u8(d.liquid as u8);
        h.u8(d.replaceable as u8);
        h.u8(d.light);
        h.f32(d.light_absorption);
        h.f32(d.hardness);
        h.u8(d.tool.map_or(255, |t| t as u8));
        match &d.drops {
            Drops::Itself => h.u8(0),
            Drops::Nothing => h.u8(1),
            Drops::Item { item, count } => {
                h.u8(2);
                h.str(item);
                h.u32(*count);
            }
        }
        h.u8(d.item as u8);
    }
    h.u32(items.len() as u32);
    for (_, item) in items.iter() {
        h.str(&item.id);
        h.str(&item.name);
        h.u32(item.max_stack as u32);
        match &item.kind {
            ItemKind::Block(b) => {
                h.u8(0);
                h.u32(b.index() as u32);
            }
            ItemKind::Plain { texture } => {
                h.u8(1);
                h.str(texture);
            }
        }
    }
    h.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_content_loads() {
        let c = Content::load_default().unwrap();
        let granite = c.blocks.type_by_name("granite").unwrap();
        assert!(c.items.for_block(granite).is_some());
        assert!(c.items.for_block(c.blocks.type_by_name("bedrock").unwrap()).is_none());
    }

    #[test]
    fn fingerprint_follows_the_sources() {
        let a = Content::from_sources(r#"[(id: "a", name: "A")]"#, "[]").unwrap();
        let a_formatted = Content::from_sources("// comment\n[\n  (id: \"a\",  name: \"A\"),\n]\n", "[]").unwrap();
        let b = Content::from_sources(r#"[(id: "b", name: "B")]"#, "[]").unwrap();
        assert_eq!(a.fingerprint, a_formatted.fingerprint, "formatting and comments do not affect fingerprint");
        assert_ne!(a.fingerprint, b.fingerprint);
    }

    #[test]
    fn rejects_unknown_drop() {
        let blocks = r#"[(id: "a", name: "A", drops: Item(item: "nope", count: 1))]"#;
        assert!(matches!(Content::from_sources(blocks, "[]"), Err(ContentError::UnknownDrop { .. })));
    }
}
