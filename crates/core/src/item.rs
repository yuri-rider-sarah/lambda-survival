//! Item definitions and the item registry.
//!
//! Items are identified by string ids in saves; [`ItemId`] is a runtime-only dense id.
//! Every block with `item: true` gets an item with the same id that places that block.

use crate::block::{BlockRegistry, BlockTypeId};
use crate::names::{NameError, NameTable};
use serde::Deserialize;

/// Runtime id of an item. Never persist it.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemId(u16);

impl ItemId {
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// An item as defined in `assets/content/items.ron`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemDef {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default = "default_stack")]
    pub max_stack: u16,
    /// Texture in `assets/textures/item/`. Defaults to the id.
    #[serde(default)]
    pub texture: Option<String>,
}

fn default_stack() -> u16 {
    64
}

/// What an item does when used.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ItemKind {
    /// Places the given block.
    Block(BlockTypeId),
    /// No intrinsic use (materials, etc.).
    Plain,
}

#[derive(Debug)]
pub struct ItemType {
    pub id: String,
    pub name: String,
    pub max_stack: u16,
    pub kind: ItemKind,
}

#[derive(Debug, thiserror::Error)]
pub enum ItemRegistryError {
    #[error("item names: {0}")]
    Name(#[from] NameError),
    #[error("item `{0}`: max_stack must be at least 1")]
    BadStack(String),
}

#[derive(Debug)]
pub struct ItemRegistry {
    types: Vec<ItemType>,
    names: NameTable<ItemId>,
    /// Indexed by `BlockTypeId`.
    by_block: Vec<Option<ItemId>>,
}

impl ItemRegistry {
    /// Builds the registry: block items first (in block order), then `defs`.
    pub fn new(blocks: &BlockRegistry, defs: impl IntoIterator<Item = ItemDef>) -> Result<Self, ItemRegistryError> {
        let mut reg =
            ItemRegistry { types: Vec::new(), names: NameTable::default(), by_block: vec![None; blocks.types().len()] };
        for (block, ty) in blocks.iter().filter(|(_, ty)| ty.def.item) {
            let id = reg.add(
                ItemType {
                    id: ty.def.id.clone(),
                    name: ty.def.name.clone(),
                    max_stack: 64,
                    kind: ItemKind::Block(block),
                },
                &ty.def.aliases,
            )?;
            reg.by_block[block.index()] = Some(id);
        }
        for def in defs {
            if def.max_stack == 0 {
                return Err(ItemRegistryError::BadStack(def.id));
            }
            reg.add(
                ItemType { id: def.id, name: def.name, max_stack: def.max_stack, kind: ItemKind::Plain },
                &def.aliases,
            )?;
        }
        Ok(reg)
    }

    fn add(&mut self, ty: ItemType, aliases: &[String]) -> Result<ItemId, ItemRegistryError> {
        let id = ItemId(self.types.len() as u16);
        self.names.insert(&ty.id, aliases, id)?;
        self.types.push(ty);
        Ok(id)
    }

    pub fn get(&self, id: ItemId) -> &ItemType {
        &self.types[id.index()]
    }

    pub fn by_name(&self, name: &str) -> Option<ItemId> {
        self.names.get(name)
    }

    /// The item that places the given block, if any.
    pub fn for_block(&self, block: BlockTypeId) -> Option<ItemId> {
        self.by_block[block.index()]
    }

    pub fn len(&self) -> usize {
        self.types.len()
    }

    pub fn is_empty(&self) -> bool {
        self.types.is_empty()
    }
}
