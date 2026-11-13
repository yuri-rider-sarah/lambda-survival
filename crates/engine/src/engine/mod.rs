//! The engine: owns the world and everything in it, and advances it one tick at a time.
//!
//! Whoever drives the engine (the client's frame loop, or the dedicated server's tick loop)
//! calls [`Engine::tick`] 60 times per second of game time, setting each player's controls
//! beforehand. Each tick returns what changed in the world.
//!
//! - `command`: administrative commands (console, debugging).

mod command;

pub use command::Command;

use crate::action::{Action, Refusal, Sim};
use crate::inventory::InventoryAction;
use crate::io::{ChunkIo, LoadOutcome};
use crate::items::LooseItems;
use crate::player::{Player, PlayerId, PlayerInput, Pose};
use crate::streaming::{Streamer, Ticket, TicketId};
use crate::world::{Changes, World};
use anyhow::bail;
use glam::DVec3;
use lambda_save::{WorldMeta, WorldSave};
use lambda_world::coords::CHUNK_SHIFT;
use lambda_world::{ChunkPos, Content, WorldShape};
use lambda_worldgen::GenParams;
use rustc_hash::FxHashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Default interval between autosaves.
const DEFAULT_AUTOSAVE_INTERVAL: Duration = Duration::from_secs(60);
/// Default radius, in chunks, of the always-loaded area around spawn.
const DEFAULT_SPAWN_RADIUS: i32 = 4;
/// Time per tick spent lighting newly loaded columns (lighting a column takes about 3 ms).
const LIGHT_BUDGET: Duration = Duration::from_millis(4);
/// Largest load radius a player may have, in chunks.
pub const MAX_LOAD_RADIUS: i32 = 36;
/// Where new players appear (until spawn selection exists): their feet.
const SPAWN: DVec3 = DVec3::new(16.0, 16.0, 40.0);

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub autosave_interval: Duration,
    /// Radius, in chunks, of the area around spawn kept loaded at all times. 0 disables it.
    pub spawn_radius: i32,
    /// Chunk loading/generation threads.
    pub io_threads: usize,
}

impl Default for EngineConfig {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        Self {
            autosave_interval: DEFAULT_AUTOSAVE_INTERVAL,
            spawn_radius: DEFAULT_SPAWN_RADIUS,
            io_threads: cores.saturating_sub(1).max(1),
        }
    }
}

pub struct Engine {
    content: Content,
    meta: WorldMeta,
    save: Arc<WorldSave>,
    world: World,
    streamer: Streamer,
    io: ChunkIo,
    items: LooseItems,
    players: Vec<Player>,
    next_player_id: u32,
    config: EngineConfig,
    /// Chunks that failed to load; not retried until restart.
    failed: FxHashSet<ChunkPos>,
    last_autosave: Instant,
    /// Why the engine must stop, if it must.
    fatal: Option<String>,
}

impl Engine {
    pub fn new(content: Content, save: WorldSave, meta: WorldMeta, config: EngineConfig) -> anyhow::Result<Self> {
        let params = GenParams { seed: meta.seed, shape: meta.shape };
        let generator: Arc<_> = lambda_worldgen::create(&meta.generator, params, &content)?.into();
        let save = Arc::new(save);
        let io = ChunkIo::new(save.clone(), generator, content.blocks.clone(), config.io_threads);
        let mut streamer = Streamer::new(meta.shape);
        if config.spawn_radius > 0 {
            streamer.add_ticket(Ticket { center: ChunkPos::new(0, 0), radius: config.spawn_radius });
        }
        Ok(Self {
            world: World::new(meta.shape, content.blocks.clone()),
            items: LooseItems::default(),
            players: Vec::new(),
            next_player_id: 0,
            content,
            meta,
            save,
            streamer,
            io,
            config,
            failed: FxHashSet::default(),
            last_autosave: Instant::now(),
            fatal: None,
        })
    }

    pub fn world(&self) -> &World {
        &self.world
    }

    pub fn world_mut(&mut self) -> &mut World {
        &mut self.world
    }

    pub fn content(&self) -> &Content {
        &self.content
    }

    pub fn meta(&self) -> &WorldMeta {
        &self.meta
    }

    /// Game time in ticks.
    pub fn game_time(&self) -> u64 {
        self.meta.game_time
    }

    pub fn loose_items(&self) -> &LooseItems {
        &self.items
    }

    pub fn add_ticket(&mut self, ticket: Ticket) -> TicketId {
        self.streamer.add_ticket(ticket)
    }

    pub fn update_ticket(&mut self, id: TicketId, ticket: Ticket) {
        self.streamer.update_ticket(id, ticket)
    }

    pub fn remove_ticket(&mut self, id: TicketId) {
        self.streamer.remove_ticket(id)
    }

    /// Whether all wanted chunks are loaded and lit, and no I/O is outstanding.
    pub fn is_idle(&self) -> bool {
        self.streamer.is_settled()
            && self.world.unlit_count() == 0
            && self.io.requested_count() == 0
            && self.io.pending_saves() == 0
    }

    // --- players ------------------------------------------------------------------------------

    /// Adds a player at the spawn point, keeping the chunks within `load_radius` of them loaded
    /// (clamped to [`MAX_LOAD_RADIUS`]).
    pub fn join(&mut self, name: &str, load_radius: i32) -> PlayerId {
        let id = PlayerId(self.next_player_id);
        self.next_player_id += 1;
        let load_radius = load_radius.clamp(1, MAX_LOAD_RADIUS);
        let ticket = self.streamer.add_ticket(Ticket { center: self.chunk_at(SPAWN), radius: load_radius });
        log::info!("{name} joined (load radius {load_radius})");
        self.players.push(Player::new(id, name.to_owned(), SPAWN, ticket, load_radius));
        id
    }

    pub fn leave(&mut self, id: PlayerId) {
        if let Some(i) = self.players.iter().position(|p| p.id() == id) {
            let player = self.players.remove(i);
            self.streamer.remove_ticket(player.ticket);
            log::info!("{} left", player.name());
        }
    }

    pub fn player(&self, id: PlayerId) -> Option<&Player> {
        self.players.iter().find(|p| p.id() == id)
    }

    pub fn player_mut(&mut self, id: PlayerId) -> Option<&mut Player> {
        self.players.iter_mut().find(|p| p.id() == id)
    }

    /// Sets the state of a player's controls, used from the next tick on.
    pub fn set_input(&mut self, id: PlayerId, input: PlayerInput) {
        if let Some(player) = self.player_mut(id) {
            player.set_input(input);
        }
    }

    /// Checks an action by a player and carries it out at once.
    pub fn act(&mut self, id: PlayerId, action: Action) -> Result<(), Refusal> {
        let poses = self.poses();
        let Some(player) = self.players.iter_mut().find(|p| p.id() == id) else { return Err(Refusal::Unexpected) };
        let mut sim = Sim { world: &mut self.world, items: &mut self.items, content: &self.content, poses: &poses };
        player.act(action, &mut sim)
    }

    /// Does something with a player's inventory, as it is now.
    pub fn inventory_action(&mut self, id: PlayerId, action: InventoryAction) -> Result<(), Refusal> {
        let Some(player) = self.player(id) else { return Err(Refusal::Unexpected) };
        let action = player.inventory_action(action);
        self.act(id, action)
    }

    fn poses(&self) -> Vec<(PlayerId, Pose)> {
        self.players.iter().map(|p| (p.id(), p.pose())).collect()
    }

    fn chunk_at(&self, pos: DVec3) -> ChunkPos {
        chunk_at(self.world.shape(), pos)
    }

    // --- tick ---------------------------------------------------------------------------------

    /// Advances the game by one tick. Returns what changed in the world since the last tick
    /// (including changes made between ticks), or an error if the engine must stop.
    pub fn tick(&mut self) -> anyhow::Result<Changes> {
        let poses = self.poses();
        let mut sim = Sim { world: &mut self.world, items: &mut self.items, content: &self.content, poses: &poses };
        for player in &mut self.players {
            player.tick(&mut sim);
        }
        let shape = self.world.shape();
        for player in &self.players {
            let ticket = Ticket { center: chunk_at(shape, player.body().pos), radius: player.load_radius };
            self.streamer.update_ticket(player.ticket, ticket);
        }
        self.stream_chunks();
        self.items.tick(&self.world, &self.content, &mut self.players);
        self.world.light_pending(Instant::now() + LIGHT_BUDGET);
        self.meta.game_time += 1;
        if self.last_autosave.elapsed() >= self.config.autosave_interval {
            self.autosave();
        }
        if let Some(e) = &self.fatal {
            bail!("{e}");
        }
        Ok(self.world.take_changes())
    }

    /// Saves everything and stops background threads.
    pub fn shutdown(mut self) -> anyhow::Result<()> {
        log::info!("shutting down");
        self.autosave();
        let unsaved = self.io.shutdown();
        if unsaved > 0 {
            bail!("{unsaved} chunks could not be saved");
        }
        if let Some(e) = self.fatal {
            bail!(e);
        }
        log::info!("world saved");
        Ok(())
    }

    /// Queues all modified chunks for saving and writes the world metadata.
    pub fn autosave(&mut self) {
        self.last_autosave = Instant::now();
        let dirty = self.world.take_dirty();
        log::debug!("autosave: {} chunks", dirty.len());
        for column in dirty {
            self.io.save(column);
        }
        if let Err(e) = self.save.write_meta(&self.meta) {
            log::error!("writing world metadata failed: {e}");
        }
    }

    fn stream_chunks(&mut self) {
        self.io.poll_saved();

        for result in self.io.poll_loaded() {
            let pos = result.pos;
            let (column, dirty) = match result.outcome {
                LoadOutcome::Stored(c) => (c, false),
                LoadOutcome::Generated(c) => (c, true),
                LoadOutcome::Failed(e) => {
                    log::error!("chunk {pos} failed to load: {e}");
                    self.failed.insert(pos);
                    continue;
                }
                LoadOutcome::Fatal(e) => {
                    log::error!("{e}");
                    self.fatal = Some(e);
                    continue;
                }
            };
            // A chunk that is no longer wanted is dropped. Generation is deterministic, so a
            // freshly generated one loses nothing.
            if self.streamer.should_keep(pos) {
                self.world.insert(Arc::new(column), dirty);
            }
        }

        if self.streamer.take_changed() {
            let unwanted: Vec<_> = self.world.loaded_positions().filter(|&p| !self.streamer.should_keep(p)).collect();
            for pos in unwanted {
                let (column, dirty) = self.world.remove(pos).expect("listed as loaded");
                if dirty {
                    self.io.save(column);
                }
            }
        }

        let in_flight_limit = self.config.io_threads * 2;
        let budget = in_flight_limit.saturating_sub(self.io.requested_count());
        if budget > 0 && self.fatal.is_none() {
            let (world, io, failed) = (&self.world, &self.io, &self.failed);
            let next = self.streamer.next_to_load(
                budget,
                |p| world.is_loaded(p),
                |p| io.is_requested(p) || failed.contains(&p),
            );
            for pos in next {
                if let Some(column) = self.io.request(pos) {
                    self.world.insert(column, false);
                }
            }
        }
    }
}

/// The column containing a horizontal position.
fn chunk_at(shape: WorldShape, pos: DVec3) -> ChunkPos {
    shape.canonical_chunk(ChunkPos::new((pos.x.floor() as i32) >> CHUNK_SHIFT, (pos.y.floor() as i32) >> CHUNK_SHIFT))
}
