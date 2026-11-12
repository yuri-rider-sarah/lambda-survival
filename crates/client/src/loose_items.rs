//! Loose items in view, as the server reports them.

use glam::DVec3;
use lambda_core::inventory::ItemStack;
use lambda_protocol::EntityId;
use rustc_hash::FxHashMap;

#[derive(Copy, Clone, Debug)]
pub struct LooseItem {
    pub stack: ItemStack,
    /// Bottom centre of the item's box.
    pub pos: DVec3,
}

#[derive(Default)]
pub struct LooseItems {
    items: FxHashMap<EntityId, LooseItem>,
}

impl LooseItems {
    pub fn add(&mut self, id: EntityId, stack: ItemStack, pos: DVec3) {
        self.items.insert(id, LooseItem { stack, pos });
    }

    pub fn moved(&mut self, id: EntityId, pos: DVec3) {
        if let Some(item) = self.items.get_mut(&id) {
            item.pos = pos;
        }
    }

    pub fn remove(&mut self, id: EntityId) {
        self.items.remove(&id);
    }

    pub fn iter(&self) -> impl Iterator<Item = (EntityId, &LooseItem)> {
        self.items.iter().map(|(&id, item)| (id, item))
    }
}
