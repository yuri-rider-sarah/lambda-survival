//! What the local player did that the server hasn't confirmed yet, on top of the server's
//! state (design doc §12, Prediction): the inventory, and the items they picked up.
//!
//! The server's state in an update is as of the local player's actions it acknowledges and
//! the ticks of theirs it has played. The player's pending actions, and what they picked up in
//! the ticks the server hasn't played, are redone on top of it, in the order the server will
//! do them: tick C, then what the player picked up at its end, then the actions that followed
//! it.
//!
//! Pickups aren't kept anywhere: they are derived anew, every tick and after every update,
//! from what they depend on: the player's predicted state in each unplayed tick C, the
//! predicted items at the end of server tick C + lead − 1 (the server plays C in the tick after
//! that, before its entities move), and the inventory as it would be by then. So whatever
//! changes (the player or an item corrected, the lead, an action refused, an item someone else
//! took) the pickups follow at once, and the predicted items themselves stay as the server will
//! have them before it plays the pickups (so its states of them compare equal). Items the
//! player took whole are hidden; what they took goes into the inventory.

use super::{Pending, Replica};
use crate::action::{self, Action};
use crate::entities::{EntityId, EntityState, picks_up, pickup_reach};
use crate::player::PlayerState;
use glam::DVec3;
use lambda_world::ItemStack;
use rustc_hash::FxHashMap;

/// Whether a pending action's inventory effect should still be redone on top of the server's
/// inventory. A `Break` whose block change was invalidated by server disagreement won't drop.
fn should_redo_inventory(pending: &Pending) -> bool {
    !matches!(pending.action, Action::Break { .. }) || !pending.blocks.is_empty()
}

impl Replica {
    /// Redoes the local player's unconfirmed actions and pickups on top of the server's state:
    /// sets the inventory, and which items are hidden as picked up.
    pub(super) fn redo_unconfirmed(&mut self) {
        let shape = self.world.shape();
        let items = &self.content.items;
        let lead = self.timing.lead();
        let mut inventory = self.server_inventory.clone();
        let unplayed: Vec<_> = self.own.unplayed().collect();
        let candidates = self.items_near_path(&unplayed);
        // What is left of each item the player took from.
        let mut left: FxHashMap<EntityId, u16> = FxHashMap::default();
        let mut actions = self.pending.iter().peekable();
        for &(tick, state) in &unplayed {
            while let Some(pending) = actions.next_if(|p| p.before <= tick) {
                if should_redo_inventory(pending) {
                    action::redo_on_inventory(&mut inventory, &pending.action, &self.content);
                }
            }
            // The server tick it will be played in, and the end of the one before.
            let now = tick as i64 + lead;
            let Ok(before) = u64::try_from(now - 1) else { continue };
            for &id in &candidates {
                let Some(Some(EntityState::Item(item))) = self.predicted.at(id, before) else { continue };
                if !picks_up(shape, state.feet(), state.height(), item, now as u64) {
                    continue;
                }
                let count = *left.entry(id).or_insert(item.stack.count);
                if count > 0 {
                    let rest = inventory.add(ItemStack::new(item.stack.item, count), items);
                    left.insert(id, rest.map_or(0, |r| r.count));
                }
            }
        }
        for pending in actions {
            if should_redo_inventory(pending) {
                action::redo_on_inventory(&mut inventory, &pending.action, &self.content);
            }
        }
        self.player.inventory = inventory;
        self.picked_up = left.into_iter().filter(|&(_, n)| n == 0).map(|(id, _)| id).collect();
    }

    /// The items that came within the player's reach anywhere along `path` (their predicted
    /// states in the unplayed ticks), at any time the client predicted for them, in order of id
    /// (the order the server picks them up in).
    fn items_near_path(&self, path: &[(u64, PlayerState)]) -> Vec<EntityId> {
        let Some(&(_, first)) = path.first() else { return Vec::new() };
        // Relative to the first position (so the box doesn't straddle the world's seam).
        let shape = self.world.shape();
        let origin = first.feet();
        let relative = |p: DVec3| DVec3::new(shape.delta_x_f64(origin.x, p.x), p.y - origin.y, p.z - origin.z);
        let (mut min, mut max) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        for (_, state) in path {
            let (reach_min, reach_max) = pickup_reach(state.height());
            let feet = relative(state.feet());
            min = min.min(feet + reach_min);
            max = max.max(feet + reach_max);
        }
        let mut near: Vec<EntityId> = self
            .predicted
            .states()
            .filter(|(_, state)| {
                let EntityState::Item(item) = state;
                let p = relative(item.body.pos);
                p.cmpge(min).all() && p.cmple(max).all()
            })
            .map(|(id, _)| id)
            .collect();
        near.sort_unstable_by_key(|id| id.0);
        near.dedup();
        near
    }
}
