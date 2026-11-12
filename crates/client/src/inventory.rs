//! The player's inventory as the client sees it: the server's copy, with the client's own
//! actions applied on top until the server confirms them, so the inventory screen responds at
//! once even when the server is far away.
//!
//! Actions are numbered. Each inventory the server sends says which actions it includes; the
//! rest are applied again on top of it. Both sides apply them with the same rules
//! ([`Inventory::apply`]).

use lambda_core::ItemRegistry;
use lambda_core::inventory::{Inventory, InventoryAction};
use lambda_protocol::ClientMessage;
use std::collections::VecDeque;

#[derive(Default)]
pub struct LocalInventory {
    /// The server's latest inventory plus the pending actions.
    predicted: Inventory,
    /// Actions sent but not yet included in an inventory from the server, oldest first.
    pending: VecDeque<(u32, InventoryAction)>,
    last_seq: u32,
}

impl LocalInventory {
    /// The inventory, as predicted.
    pub fn get(&self) -> &Inventory {
        &self.predicted
    }

    /// Applies an action locally. Returns the message telling the server.
    pub fn act(&mut self, action: InventoryAction, items: &ItemRegistry) -> ClientMessage {
        self.last_seq += 1;
        self.predicted.apply(action, items);
        self.pending.push_back((self.last_seq, action));
        ClientMessage::Inventory { seq: self.last_seq, action }
    }

    /// Takes the server's inventory, which includes the actions up to `seq`.
    pub fn confirm(&mut self, seq: u32, inventory: Inventory, items: &ItemRegistry) {
        self.pending.retain(|&(s, _)| s > seq);
        self.predicted = inventory;
        for &(_, action) in &self.pending {
            self.predicted.apply(action, items);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_core::Content;
    use lambda_core::inventory::{Click, ItemStack};

    #[test]
    fn unconfirmed_actions_are_reapplied_on_the_servers_inventory() {
        let content = Content::load_default().unwrap();
        let items = &content.items;
        let dirt = ItemStack::new(items.by_name("dirt").unwrap(), 4);
        let mut server = Inventory::default();
        server.add(dirt, items);

        let mut local = LocalInventory::default();
        local.confirm(0, server.clone(), items);
        let pick = InventoryAction::Click { slot: 0, button: Click::Primary };
        let put = InventoryAction::Click { slot: 3, button: Click::Primary };
        local.act(pick, items);
        local.act(put, items);
        assert_eq!(local.get().slot(3), Some(dirt), "predicted at once");

        // The server has done the first action only.
        server.apply(pick, items);
        local.confirm(1, server.clone(), items);
        assert_eq!(local.get().slot(3), Some(dirt), "the second is still predicted");
        assert_eq!(local.get().cursor(), None);

        // The server also picked something up meanwhile.
        let sand = ItemStack::new(items.by_name("sand").unwrap(), 1);
        server.apply(put, items);
        server.add(sand, items);
        local.confirm(2, server, items);
        assert_eq!(local.get().slot(0), Some(sand));
        assert_eq!(local.get().slot(3), Some(dirt));
    }
}
