//! Inventories: stacks of items in slots, and the player's actions on them.
//!
//! The rules live here, so every engine (the authoritative one, and later a client's predicting
//! one) applies them identically.
//!
//! The player's inventory is a grid of [`ROWS`] × [`COLUMNS`] slots, numbered row by row from the
//! top left. The bottom row is the hotbar: the player holds the item in the selected hotbar
//! slot, or nothing. While the inventory screen is open, a stack can be carried on the mouse
//! cursor.

use lambda_save::player::{InventoryRecord, StackRecord};
use lambda_world::{ItemRegistry, ItemStack};

/// Slots per row of the inventory grid (and in the hotbar).
pub const COLUMNS: usize = 9;
/// Rows of the inventory grid, the hotbar included.
pub const ROWS: usize = 4;
pub const SLOT_COUNT: usize = ROWS * COLUMNS;
/// Index of the first hotbar slot: the hotbar is the bottom row.
pub const HOTBAR_START: usize = SLOT_COUNT - COLUMNS;

/// Which mouse button clicked a slot.
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Click {
    /// Picks up, puts down, merges or swaps whole stacks.
    Primary,
    /// Picks up half a stack, or puts down one item.
    Secondary,
}

/// Something the player does with their inventory.
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum InventoryAction {
    /// Holds the item in a hotbar slot (0 to [`COLUMNS`] − 1), or nothing.
    Select(Option<u8>),
    /// Throws away one item (or the whole stack) from the held stack.
    DropHeld { whole_stack: bool },
    /// Clicks a slot in the inventory screen.
    Click { slot: u8, button: Click },
    /// Throws away the stack on the cursor (or one item of it): a click outside the inventory
    /// screen.
    DropCursor { whole_stack: bool },
    /// The inventory screen closes: the stack on the cursor goes back into the inventory, and
    /// whatever doesn't fit is thrown away.
    Close,
}

/// The stacks an inventory action acts on, as the player saw them. An action whose
/// expectation no longer holds is refused rather than moving the wrong stack.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Expected {
    /// The slot clicked, or the held stack.
    slot: Option<ItemStack>,
    cursor: Option<ItemStack>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "InventoryWire", into = "InventoryWire")]
pub struct Inventory {
    slots: [Option<ItemStack>; SLOT_COUNT],
    /// Hotbar slot held (0 to `COLUMNS` − 1), if any.
    selected: Option<u8>,
    /// The stack carried on the mouse cursor in the inventory screen.
    cursor: Option<ItemStack>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct InventoryWire {
    #[serde(with = "slots_serde")]
    slots: [Option<ItemStack>; SLOT_COUNT],
    selected: Option<u8>,
    cursor: Option<ItemStack>,
}

impl TryFrom<InventoryWire> for Inventory {
    type Error = &'static str;
    fn try_from(w: InventoryWire) -> Result<Self, Self::Error> {
        if w.selected.is_some_and(|s| (s as usize) >= COLUMNS) {
            return Err("selected hotbar slot out of range");
        }
        if w.slots.iter().flatten().any(|s| s.count == 0) || w.cursor.is_some_and(|s| s.count == 0) {
            return Err("item stack count must be non-zero");
        }
        Ok(Self { slots: w.slots, selected: w.selected, cursor: w.cursor })
    }
}

impl From<Inventory> for InventoryWire {
    fn from(inv: Inventory) -> Self {
        Self { slots: inv.slots, selected: inv.selected, cursor: inv.cursor }
    }
}

impl Default for Inventory {
    /// Empty, holding the first hotbar slot.
    fn default() -> Self {
        Self { slots: [None; SLOT_COUNT], selected: Some(0), cursor: None }
    }
}

impl Inventory {
    pub fn slot(&self, index: usize) -> Option<ItemStack> {
        self.slots.get(index).copied().flatten()
    }

    pub fn cursor(&self) -> Option<ItemStack> {
        self.cursor
    }

    /// Removes and returns any stack carried on the cursor (used when restoring a player whose
    /// inventory was full when they left).
    pub(crate) fn take_cursor(&mut self) -> Option<ItemStack> {
        self.cursor.take()
    }

    pub(crate) fn set_slot(&mut self, index: usize, stack: Option<ItemStack>) {
        if let Some(slot) = self.slots.get_mut(index) {
            *slot = stack;
        }
    }

    pub(crate) fn set_selected(&mut self, selected: Option<u8>) {
        if selected.is_none_or(|s| (s as usize) < COLUMNS) {
            self.selected = selected;
        }
    }

    pub(crate) fn set_cursor(&mut self, cursor: Option<ItemStack>) {
        self.cursor = cursor;
    }

    /// Whether every stack in this inventory references a valid registered item within its stack
    /// limit (used to validate inventories received over the network).
    pub fn is_valid(&self, items: &ItemRegistry) -> bool {
        self.selected.is_none_or(|s| (s as usize) < COLUMNS)
            && self.slots.iter().flatten().all(|s| s.is_valid(items))
            && self.cursor.is_none_or(|s| s.is_valid(items))
    }

    /// Whether `action` addresses legal slot indices.
    pub fn is_valid_action(&self, action: InventoryAction) -> bool {
        match action {
            InventoryAction::Select(slot) => slot.is_none_or(|s| (s as usize) < COLUMNS),
            InventoryAction::Click { slot, .. } => (slot as usize) < SLOT_COUNT,
            InventoryAction::DropHeld { .. } | InventoryAction::DropCursor { .. } | InventoryAction::Close => true,
        }
    }

    /// The selected hotbar slot (0 to [`COLUMNS`] − 1), if any.
    pub fn selected(&self) -> Option<u8> {
        self.selected
    }

    /// The stack in the player's hand: the selected hotbar slot's.
    pub fn held(&self) -> Option<ItemStack> {
        self.held_slot().and_then(|i| self.slots[i])
    }

    fn held_slot(&self) -> Option<usize> {
        self.selected.map(|s| HOTBAR_START + s as usize)
    }

    /// Removes up to `count` items from the held stack and returns them.
    pub fn take_held(&mut self, count: u16) -> Option<ItemStack> {
        let slot = &mut self.slots[self.held_slot()?];
        let (taken, rest) = slot.take()?.split(count);
        *slot = rest;
        Some(taken)
    }

    /// Adds a stack: first onto stacks of the same item with room, then into the first empty
    /// slot (counting from the top left, so the hotbar comes last). Returns what didn't fit.
    pub fn add(&mut self, stack: ItemStack, items: &ItemRegistry) -> Option<ItemStack> {
        let max = items.get(stack.item).max_stack;
        let mut left = stack.count;
        for slot in self.slots.iter_mut().flatten().filter(|s| s.item == stack.item) {
            let moved = left.min(max.saturating_sub(slot.count));
            slot.count += moved;
            left -= moved;
        }
        for slot in self.slots.iter_mut().filter(|s| s.is_none()) {
            if left == 0 {
                break;
            }
            let moved = left.min(max);
            *slot = Some(ItemStack::new(stack.item, moved));
            left -= moved;
        }
        (left > 0).then_some(ItemStack { count: left, ..stack })
    }

    /// What `action` acts on in this inventory.
    pub fn expected(&self, action: InventoryAction) -> Expected {
        match action {
            InventoryAction::Select(_) => Expected::default(),
            InventoryAction::DropHeld { .. } => Expected { slot: self.held(), cursor: None },
            InventoryAction::Click { slot, .. } => {
                Expected { slot: self.slots.get(slot as usize).copied().flatten(), cursor: self.cursor }
            }
            InventoryAction::DropCursor { .. } | InventoryAction::Close => Expected { slot: None, cursor: self.cursor },
        }
    }

    /// Applies an action. Returns the stack it throws away, if any. Invalid actions do nothing.
    pub fn apply(&mut self, action: InventoryAction, items: &ItemRegistry) -> Option<ItemStack> {
        match action {
            InventoryAction::Select(slot) => {
                if slot.is_none_or(|s| (s as usize) < COLUMNS) {
                    self.selected = slot;
                }
                None
            }
            InventoryAction::DropHeld { whole_stack } => self.take_held(if whole_stack { u16::MAX } else { 1 }),
            InventoryAction::Click { slot, button } => {
                if let Some(slot) = self.slots.get_mut(slot as usize) {
                    click(slot, &mut self.cursor, button, items);
                }
                None
            }
            InventoryAction::DropCursor { whole_stack } => {
                let (thrown, rest) = self.cursor?.split(if whole_stack { u16::MAX } else { 1 });
                self.cursor = rest;
                Some(thrown)
            }
            InventoryAction::Close => {
                let carried = self.cursor.take()?;
                self.add(carried, items)
            }
        }
    }
}

impl Inventory {
    /// The inventory for saving: items by name.
    pub(crate) fn to_record(&self, items: &ItemRegistry) -> InventoryRecord {
        let stack =
            |s: &Option<ItemStack>| s.map(|s| StackRecord { item: items.get(s.item).id.clone(), count: s.count });
        InventoryRecord {
            slots: self.slots.iter().map(stack).collect(),
            selected: self.selected,
            cursor: stack(&self.cursor),
        }
    }

    /// A saved inventory. Unknown items are dropped and oversized stacks shrunk (content can
    /// change between sessions), with a warning. A stack carried on the cursor goes back into
    /// the inventory, as when the screen closes; what doesn't fit stays on the cursor.
    pub(crate) fn from_record(record: &InventoryRecord, items: &ItemRegistry) -> Self {
        let stack = |r: &StackRecord| {
            let Some(item) = items.by_name(&r.item) else {
                log::warn!("dropping {} × unknown item `{}` from a saved inventory", r.count, r.item);
                return None;
            };
            let max = items.get(item).max_stack;
            if r.count > max {
                log::warn!("shrinking a saved stack of {} `{}` to {max}", r.count, r.item);
            }
            (r.count > 0).then(|| ItemStack::new(item, r.count.min(max)))
        };
        if record.slots.len() > SLOT_COUNT {
            log::warn!("dropping {} saved inventory slots beyond the last", record.slots.len() - SLOT_COUNT);
        }
        let mut inventory = Inventory {
            slots: std::array::from_fn(|i| record.slots.get(i).and_then(|s| s.as_ref().and_then(stack))),
            selected: record.selected.filter(|&s| (s as usize) < COLUMNS),
            cursor: None,
        };
        if let Some(carried) = record.cursor.as_ref().and_then(stack) {
            inventory.cursor = inventory.add(carried, items);
        }
        inventory
    }
}

/// Slots as a sequence (serde has no arrays this long).
mod slots_serde {
    use super::{ItemStack, SLOT_COUNT};
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

    pub fn serialize<S: Serializer>(slots: &[Option<ItemStack>; SLOT_COUNT], s: S) -> Result<S::Ok, S::Error> {
        slots.as_slice().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[Option<ItemStack>; SLOT_COUNT], D::Error> {
        let slots = Vec::<Option<ItemStack>>::deserialize(d)?;
        let len = slots.len();
        slots.try_into().map_err(|_| D::Error::invalid_length(len, &"one entry per slot"))
    }
}

/// A click on `slot` with `cursor` carrying a stack or not.
fn click(slot: &mut Option<ItemStack>, cursor: &mut Option<ItemStack>, button: Click, items: &ItemRegistry) {
    match (*slot, *cursor, button) {
        (None, None, _) => {}
        // Pick up all, or the larger half.
        (Some(s), None, Click::Primary) => (*cursor, *slot) = (Some(s), None),
        (Some(s), None, Click::Secondary) => {
            let (taken, rest) = s.split(s.count.div_ceil(2));
            (*cursor, *slot) = (Some(taken), rest);
        }
        // Put down all, or one.
        (None, Some(c), Click::Primary) => (*slot, *cursor) = (Some(c), None),
        (None, Some(c), Click::Secondary) => {
            let (one, rest) = c.split(1);
            (*slot, *cursor) = (Some(one), rest);
        }
        // Onto the same item: add all that fits, or one if there's room.
        (Some(s), Some(c), button) if s.item == c.item => {
            let room = items.get(s.item).max_stack.saturating_sub(s.count);
            if room > 0 {
                let wanted = if button == Click::Primary { c.count } else { 1 };
                let (moved, rest) = c.split(wanted.min(room));
                *slot = Some(ItemStack { count: s.count + moved.count, ..s });
                *cursor = rest;
            }
        }
        // Different items: swap.
        (Some(s), Some(c), _) => (*slot, *cursor) = (Some(c), Some(s)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::{Content, ItemId};

    fn setup() -> (Content, ItemId, ItemId) {
        let content = Content::load_default().unwrap();
        let dirt = content.items.by_name("dirt").unwrap();
        let sand = content.items.by_name("sand").unwrap();
        (content, dirt, sand)
    }

    #[test]
    fn saved_and_restored_by_name() {
        let (content, dirt, sand) = setup();
        let items = &content.items;
        let mut inventory = Inventory::default();
        inventory.add(ItemStack::new(dirt, 5), items);
        inventory.add(ItemStack::new(sand, 3), items);
        inventory.apply(InventoryAction::Select(Some(4)), items);
        inventory.apply(InventoryAction::Click { slot: 1, button: Click::Primary }, items);
        assert_eq!(inventory.cursor(), Some(ItemStack::new(sand, 3)));

        let mut record = inventory.to_record(items);
        assert_eq!(record.slots[0], Some(StackRecord { item: "dirt".into(), count: 5 }));
        record.slots[2] = Some(StackRecord { item: "unobtainium".into(), count: 1 });
        let restored = Inventory::from_record(&record, items);
        assert_eq!(restored.slot(0), Some(ItemStack::new(dirt, 5)));
        assert_eq!(restored.slot(1), Some(ItemStack::new(sand, 3)), "the carried stack went back");
        assert_eq!((restored.slot(2), restored.cursor(), restored.selected()), (None, None, Some(4)));
    }

    #[test]
    fn adding_stacks_first_then_fills_empty_slots_hotbar_last() {
        let (content, dirt, sand) = setup();
        let items = &content.items;
        let mut inv = Inventory::default();
        assert_eq!(inv.add(ItemStack::new(dirt, 10), items), None);
        assert_eq!(inv.slot(0), Some(ItemStack::new(dirt, 10)));
        assert_eq!(inv.add(ItemStack::new(sand, 1), items), None);
        assert_eq!(inv.slot(1), Some(ItemStack::new(sand, 1)));
        // Tops up the dirt stack to 64, then overflows into the next empty slot.
        assert_eq!(inv.add(ItemStack::new(dirt, 60), items), None);
        assert_eq!(inv.slot(0), Some(ItemStack::new(dirt, 64)));
        assert_eq!(inv.slot(2), Some(ItemStack::new(dirt, 6)));

        // Fill everything above the hotbar; the next item lands in the hotbar's first slot.
        let mut inv = Inventory::default();
        assert_eq!(inv.add(ItemStack::new(dirt, 64 * HOTBAR_START as u16), items), None);
        assert_eq!(inv.slot(HOTBAR_START), None);
        inv.add(ItemStack::new(sand, 3), items);
        assert_eq!(inv.slot(HOTBAR_START), Some(ItemStack::new(sand, 3)));
        assert_eq!(inv.held(), Some(ItemStack::new(sand, 3)), "the first hotbar slot is held");

        // A full inventory returns the rest.
        let mut inv = Inventory::default();
        assert_eq!(inv.add(ItemStack::new(dirt, 64 * SLOT_COUNT as u16 - 2), items), None);
        assert_eq!(inv.add(ItemStack::new(dirt, 5), items), Some(ItemStack::new(dirt, 3)));
        assert_eq!(inv.add(ItemStack::new(sand, 1), items), Some(ItemStack::new(sand, 1)));
    }

    #[test]
    fn selecting_and_dropping_the_held_stack() {
        let (content, dirt, _) = setup();
        let items = &content.items;
        let mut inv = Inventory::default();
        inv.slots[HOTBAR_START + 4] = Some(ItemStack::new(dirt, 3));
        assert_eq!(inv.apply(InventoryAction::DropHeld { whole_stack: false }, items), None, "slot 0 is empty");
        inv.apply(InventoryAction::Select(Some(4)), items);
        assert_eq!(inv.apply(InventoryAction::DropHeld { whole_stack: false }, items), Some(ItemStack::new(dirt, 1)));
        assert_eq!(inv.held(), Some(ItemStack::new(dirt, 2)));
        assert_eq!(inv.apply(InventoryAction::DropHeld { whole_stack: true }, items), Some(ItemStack::new(dirt, 2)));
        assert_eq!(inv.held(), None);
        inv.apply(InventoryAction::Select(None), items);
        assert_eq!(inv.selected(), None);
        inv.apply(InventoryAction::Select(Some(9)), items);
        assert_eq!(inv.selected(), None, "out-of-range selections are ignored");
    }

    #[test]
    fn clicking_moves_stacks_through_the_cursor() {
        let (content, dirt, sand) = setup();
        let items = &content.items;
        let click = |slot, button| InventoryAction::Click { slot, button };
        let mut inv = Inventory::default();
        inv.slots[0] = Some(ItemStack::new(dirt, 5));
        inv.slots[1] = Some(ItemStack::new(sand, 2));

        // Pick up the larger half, put one down elsewhere, then the rest back.
        inv.apply(click(0, Click::Secondary), items);
        assert_eq!((inv.slot(0), inv.cursor()), (Some(ItemStack::new(dirt, 2)), Some(ItemStack::new(dirt, 3))));
        inv.apply(click(5, Click::Secondary), items);
        assert_eq!((inv.slot(5), inv.cursor()), (Some(ItemStack::new(dirt, 1)), Some(ItemStack::new(dirt, 2))));
        inv.apply(click(0, Click::Primary), items);
        assert_eq!((inv.slot(0), inv.cursor()), (Some(ItemStack::new(dirt, 4)), None));

        // Swap different items.
        inv.apply(click(1, Click::Primary), items);
        inv.apply(click(0, Click::Primary), items);
        assert_eq!((inv.slot(0), inv.cursor()), (Some(ItemStack::new(sand, 2)), Some(ItemStack::new(dirt, 4))));

        // Merging stops at the stack limit.
        inv.slots[2] = Some(ItemStack::new(dirt, 62));
        inv.apply(click(2, Click::Primary), items);
        assert_eq!((inv.slot(2), inv.cursor()), (Some(ItemStack::new(dirt, 64)), Some(ItemStack::new(dirt, 2))));
        inv.apply(click(2, Click::Secondary), items);
        assert_eq!(inv.cursor(), Some(ItemStack::new(dirt, 2)), "no room for one more");

        // Throwing from the cursor, and closing puts the rest back.
        assert_eq!(inv.apply(InventoryAction::DropCursor { whole_stack: false }, items), Some(ItemStack::new(dirt, 1)));
        assert_eq!(inv.apply(InventoryAction::Close, items), None);
        assert_eq!(inv.cursor(), None);
        assert_eq!(inv.slot(5), Some(ItemStack::new(dirt, 2)), "merged into the first dirt stack with room");
        assert_eq!(inv.apply(click(200, Click::Primary), items), None, "bad slots are ignored");
    }
}
