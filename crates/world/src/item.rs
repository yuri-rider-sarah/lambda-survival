//! Item definitions and the item registry.
//!
//! Items are identified by string ids in saves; [`ItemId`] is a runtime-only dense id.
//! Every block with `item: true` gets an item with the same id that places that block.

use crate::block::{BlockRegistry, BlockTypeId};
use crate::names::{NameError, NameTable};
use serde::Deserialize;

/// Runtime id of an item. Never persist it; it may go over the network, between games that
/// checked they have the same content.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct ItemId(u16);

impl ItemId {
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Some number (at least 1) of one item.
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ItemStack {
    pub item: ItemId,
    pub count: u16,
}

impl ItemStack {
    pub fn new(item: ItemId, count: u16) -> Self {
        debug_assert!(count > 0);
        Self { item, count }
    }

    /// Splits off up to `count` items (must be at least 1). Returns them and what is left.
    pub fn split(self, count: u16) -> (ItemStack, Option<ItemStack>) {
        debug_assert!(count > 0);
        let taken = count.min(self.count);
        let rest = self.count - taken;
        (ItemStack { count: taken, ..self }, (rest > 0).then_some(ItemStack { count: rest, ..self }))
    }

    /// Whether the stack names a registered item with a legal non-zero count.
    pub fn is_valid(self, items: &ItemRegistry) -> bool {
        self.count > 0 && items.is_valid_item(self.item) && self.count <= items.get(self.item).max_stack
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

/// What an item does when used, and how it looks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemKind {
    /// Places the given block, and looks like it.
    Block(BlockTypeId),
    /// No intrinsic use (materials, etc.). Drawn with the named texture from
    /// `assets/textures/item/`.
    Plain { texture: String },
}

#[derive(Debug)]
pub struct ItemType {
    pub id: String,
    pub name: String,
    pub max_stack: u16,
    pub kind: ItemKind,
}

impl ItemType {
    /// The block this item places, if any.
    pub fn block(&self) -> Option<BlockTypeId> {
        match self.kind {
            ItemKind::Block(block) => Some(block),
            ItemKind::Plain { .. } => None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ItemRegistryError {
    #[error("item names: {0}")]
    Name(#[from] NameError),
    #[error("item `{0}`: max_stack must be at least 1")]
    BadStack(String),
    #[error("too many items (limit {})", u16::MAX)]
    TooManyItems,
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
            let texture = def.texture.unwrap_or_else(|| def.id.clone());
            reg.add(
                ItemType { id: def.id, name: def.name, max_stack: def.max_stack, kind: ItemKind::Plain { texture } },
                &def.aliases,
            )?;
        }
        Ok(reg)
    }

    fn add(&mut self, ty: ItemType, aliases: &[String]) -> Result<ItemId, ItemRegistryError> {
        let id = ItemId(u16::try_from(self.types.len()).map_err(|_| ItemRegistryError::TooManyItems)?);
        self.names.insert(&ty.id, aliases, id)?;
        self.types.push(ty);
        Ok(id)
    }

    #[inline]
    pub fn is_valid_item(&self, id: ItemId) -> bool {
        id.index() < self.types.len()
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

    /// Iterates item types with their ids.
    pub fn iter(&self) -> impl Iterator<Item = (ItemId, &ItemType)> {
        self.types.iter().enumerate().map(|(i, t)| (ItemId(i as u16), t))
    }

    pub fn is_empty(&self) -> bool {
        self.types.is_empty()
    }
}
