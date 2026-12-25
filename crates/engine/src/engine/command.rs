//! Administrative commands: from the dedicated server's console, or the client's command line.

use super::Engine;
use anyhow::{Context, bail};
use lambda_world::{BlockPos, ItemStack};

#[derive(Clone, Debug)]
pub enum Command {
    /// Logs a summary of the engine's state.
    Status,
    /// Saves everything now.
    Save,
    GetBlock(BlockPos),
    /// Block state name, e.g. `oak_log[axis=x]`.
    SetBlock(BlockPos, String),
    /// Gives every player `count` of the named item (what doesn't fit is dropped at their feet).
    Give {
        item: String,
        count: u32,
    },
}

impl Engine {
    pub fn execute(&mut self, command: Command) -> anyhow::Result<()> {
        match command {
            Command::Status => log::info!(
                "time {} | {} players | {} entities | chunks: {} loaded, {} unlit, {} dirty, {} loading, \
                 {} saving, {} failed",
                self.meta.game_time,
                self.players.len(),
                self.entities.len(),
                self.world.loaded_count(),
                self.world.unlit_count(),
                self.world.dirty_count(),
                self.io.requested_count(),
                self.io.pending_saves(),
                self.failed.len(),
            ),
            Command::Save => {
                self.autosave();
                log::info!("save queued");
            }
            Command::GetBlock(pos) => {
                let state = self.world.block(pos).with_context(|| format!("block {pos}"))?;
                log::info!("{pos}: {}", self.content.blocks.state_name(state));
            }
            Command::SetBlock(pos, name) => {
                let (state, exact) = self.content.blocks.parse_state(&name);
                if !exact {
                    bail!("unknown block state `{name}`");
                }
                let old = self.world.set_block(pos, state).with_context(|| format!("block {pos}"))?;
                log::info!("{pos}: {} -> {name}", self.content.blocks.state_name(old));
            }
            Command::Give { item, count } => {
                /// Cap per `/give` command so a typo cannot spawn millions of loose items in one tick.
                const MAX_GIVE_COUNT: u32 = 36 * 64 * 4;
                if count > MAX_GIVE_COUNT {
                    bail!("count {count} exceeds maximum {MAX_GIVE_COUNT}");
                }
                let id = self.content.items.by_name(&item).with_context(|| format!("unknown item `{item}`"))?;
                let max = self.content.items.get(id).max_stack as u32;
                for entry in &mut self.players {
                    let mut left = count;
                    while left > 0 {
                        let stack = ItemStack::new(id, left.min(max) as u16);
                        left -= stack.count as u32;
                        entry.player.give_or_drop(stack, &self.world, &mut self.entities, &self.content);
                    }
                }
                log::info!("gave {count} {item}");
            }
        }
        Ok(())
    }
}
