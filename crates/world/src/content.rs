//! Loading of game content (block and item definitions).
//!
//! The default content is embedded at compile time from `assets/content/`, so release builds are
//! a single executable.

use crate::block::{BlockDef, BlockRegistry, BlockRegistryError, Drops};
use crate::item::{ItemDef, ItemRegistry, ItemRegistryError};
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
    /// Identifies the content (a hash of its sources), so games can check they have the same
    /// content, and so the same runtime ids, before exchanging them.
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
        let fingerprint = fnv1a([blocks_ron, "\0", items_ron].iter().flat_map(|s| s.bytes()));
        Ok(Content { blocks: Arc::new(blocks), items: Arc::new(items), fingerprint })
    }
}

/// 64-bit FNV-1a: simple, and stable across builds and platforms.
fn fnv1a(bytes: impl Iterator<Item = u8>) -> u64 {
    bytes.fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3))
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
        let b = Content::from_sources(r#"[(id: "b", name: "B")]"#, "[]").unwrap();
        assert_eq!(a.fingerprint, Content::from_sources(r#"[(id: "a", name: "A")]"#, "[]").unwrap().fingerprint);
        assert_ne!(a.fingerprint, b.fingerprint);
    }

    #[test]
    fn rejects_unknown_drop() {
        let blocks = r#"[(id: "a", name: "A", drops: Item(item: "nope", count: 1))]"#;
        assert!(matches!(Content::from_sources(blocks, "[]"), Err(ContentError::UnknownDrop { .. })));
    }
}
