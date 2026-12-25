//! Applying the server's updates to a replica: confirming or correcting its predictions.
//!
//! **The rule:** the server's state in an update is as of the local player's actions up to the
//! update's acknowledgement. The client runs ahead of that (it may show actions the server
//! hasn't seen), so server state is compared with the client's prediction *as of the
//! acknowledged actions*, never with what the client shows:
//!
//! - **Agreement** (the usual case) confirms the prediction and changes nothing.
//! - **Disagreement** (another player got there first, or the server refused one of our
//!   actions) rebuilds the prediction on the server's state, keeping the pending actions'
//!   changes on top where they still fit (the server will refuse the others).
//! - **A rejected action** is undone by the same rebuild, from the state before it.
//!
//! To keep it that way, server state only comes in through [`Replica::apply`], as whole
//! [`ServerUpdate`]s that carry their acknowledgement; every part is applied here, in order.
//!
//! Entities are checked by their own rule (see `entities`).

use super::Replica;
use crate::sync::TickUpdate;
use lambda_world::{BlockPos, BlockState, ChunkColumn};
use std::sync::Arc;

/// What changed in the client's view during one server tick, as of the end of that tick.
pub type ServerUpdate = TickUpdate<Arc<ChunkColumn>>;

impl Replica {
    /// Applies an update from the server and immediately recomputes unconfirmed state.
    #[cfg(test)]
    pub(super) fn apply(&mut self, update: ServerUpdate) {
        self.apply_one(update);
        self.redo_unconfirmed();
    }

    /// Applies one update from the server without redoing unconfirmed state yet (callers batch
    /// `redo_unconfirmed` once after draining all due updates for the tick).
    pub(super) fn apply_one(&mut self, update: ServerUpdate) {
        if let Some(played) = update.played {
            self.timing.played(played.tick, played.at, played.wait, self.tick);
        }
        let changes_before = self.world.block_change_count();
        let columns: Vec<_> = update.columns.iter().map(|c| c.pos()).collect();
        for column in update.columns {
            self.world.insert(column, false);
        }
        for &pos in &update.unloaded {
            self.world.remove(pos);
        }
        for (pos, state) in update.blocks {
            self.server_block(pos, state, update.acknowledged);
        }
        if let Some(delta) = update.inventory {
            delta.apply(&mut self.server_inventory);
        }
        self.server_entities(update.entities, update.tick);
        self.others.next_update();
        for change in update.players {
            self.others.apply(change);
        }
        for seq in update.rejected {
            self.reject(seq);
        }
        self.acknowledge(update.acknowledged);
        // Last, in the world as the update left it: the server simulates the player in it.
        let blocks: Vec<_> = self.world.block_changes_after(changes_before).iter().map(|c| c.pos).collect();
        self.server_own(update.played, &blocks, &columns, &update.unloaded);
    }

    /// The server's state of a block, as of the local player's actions up to `included`.
    fn server_block(&mut self, pos: BlockPos, state: BlockState, included: u32) {
        let pos = self.world.shape().canonical_block(pos);
        // The included actions' changes to the block are settled either way; the last of them
        // is what the client predicted the server would now have.
        let mut confirmed = None;
        for pending in self.pending.iter_mut().take_while(|p| p.seq <= included) {
            confirmed = pending.blocks.iter().rfind(|c| c.pos == pos).map(|c| c.new).or(confirmed);
            pending.blocks.retain(|c| c.pos != pos);
        }
        let mut later = self.pending.iter().flat_map(|p| &p.blocks).filter(|c| c.pos == pos);
        let expected = confirmed.or_else(|| later.next().map(|c| c.old)).or_else(|| self.world.block(pos).ok());
        if expected != Some(state) {
            self.rebuild_block(pos, state);
        }
    }

    /// Rebuilds the prediction of a block on `base`: the pending actions' changes to it are
    /// kept, in order, where they still fit (the block is what they changed), and dropped
    /// otherwise (the server will refuse those actions).
    fn rebuild_block(&mut self, pos: BlockPos, base: BlockState) {
        let mut predicted = base;
        for pending in &mut self.pending {
            pending.blocks.retain(|c| {
                if c.pos != pos {
                    true
                } else if c.old == predicted {
                    predicted = c.new;
                    true
                } else {
                    false
                }
            });
        }
        if self.world.block(pos).is_ok_and(|s| s != predicted) {
            let _ = self.world.set_block(pos, predicted);
        }
    }

    /// The server refused action `seq`: undoes it. Each block it changed is predicted again
    /// from what it was before, and its provisional entities are cleared completely.
    fn reject(&mut self, seq: u32) {
        let Some(i) = self.pending.iter().position(|p| p.seq == seq) else { return };
        let pending = self.pending.remove(i).expect("found");
        for change in &pending.blocks {
            self.rebuild_block(change.pos, change.old);
        }
        for id in pending.entities {
            self.entities.remove(id);
            self.predicted.remove_history(id);
        }
    }

    /// The server has processed the local player's actions up to `seq` (accepting those it
    /// didn't reject). Their provisional entities go: the server's real ones came in the same
    /// update.
    fn acknowledge(&mut self, seq: u32) {
        while let Some(pending) = self.pending.front()
            && pending.seq <= seq
        {
            for &id in &pending.entities {
                self.entities.remove(id);
                self.predicted.remove_history(id);
            }
            self.pending.pop_front();
        }
    }
}
