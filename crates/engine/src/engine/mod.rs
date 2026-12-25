//! The engine: owns the world and everything in it, and advances it one tick at a time.
//!
//! Whoever drives the engine (the client's frame loop, or the dedicated server's tick loop)
//! calls [`Engine::tick`] 60 times per second of game time, setting each local player's
//! controls beforehand (players controlled elsewhere are played back with [`Engine::play`]).
//! Each tick returns what changed in the world.
//!
//! - `command`: administrative commands (console, debugging).

mod command;

pub use command::Command;

use crate::action::{Action, Refusal, Sim};
use crate::entities::{Entities, EntityId};
use crate::inventory::InventoryAction;
use crate::io::{LoadOutcome, WorldIo};
use crate::player::{Control, Player, PlayerId, PlayerInput, Pose};
use crate::streaming::{Streamer, Ticket, TicketId};
use crate::world::{BlockAccessError, Changes, World};
use anyhow::{Context, bail};
use glam::DVec3;
use lambda_save::{PlayerRecord, SaveError, WorldMeta, WorldSave, WorldStateRecord};
use lambda_world::{BlockPos, BlockState, ChunkPos, Content};
use lambda_worldgen::WorldGenerator;
use rustc_hash::FxHashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Default interval between autosaves.
const DEFAULT_AUTOSAVE_INTERVAL: Duration = Duration::from_secs(60);
/// Default radius, in chunks, of the always-loaded area around spawn.
const DEFAULT_SPAWN_RADIUS: i32 = 4;
/// Largest load radius a player may have, in chunks.
pub const MAX_LOAD_RADIUS: i32 = 36;
/// Which way new players look: radians counter-clockwise from east, and above the horizon.
const SPAWN_YAW: f32 = std::f32::consts::FRAC_PI_4;
const SPAWN_PITCH: f32 = -0.3;

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub autosave_interval: Duration,
    /// Radius, in chunks, of the area around spawn kept loaded at all times. 0 disables it.
    pub spawn_radius: i32,
    /// Chunk loading/generation threads (clamped to at least 1).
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

struct PlayerEntry {
    player: Player,
    ticket: TicketId,
    load_radius: i32,
}

pub struct Engine {
    content: Content,
    meta: WorldMeta,
    save: Arc<WorldSave>,
    world: World,
    streamer: Streamer,
    io: WorldIo,
    entities: Entities,
    players: Vec<PlayerEntry>,
    next_player_id: u32,
    config: EngineConfig,
    /// Chunks that failed to load; not retried until restart.
    failed: FxHashSet<ChunkPos>,
    last_autosave: Instant,
    /// Why the engine must stop, if it must.
    fatal: Option<String>,
    /// Where new players appear: their feet (canonical X).
    spawn: DVec3,
}

impl Engine {
    /// An engine for a world whose blocks `generator` generated (as
    /// [`open_or_create_world`](crate::open_or_create_world) provides).
    pub fn new(
        content: Content,
        save: WorldSave,
        mut meta: WorldMeta,
        generator: Arc<dyn WorldGenerator>,
        mut config: EngineConfig,
    ) -> anyhow::Result<Self> {
        if meta.generator_version != generator.version() {
            bail!(
                "the world holds generator version {}, but the generator is version {}",
                meta.generator_version,
                generator.version()
            );
        }
        config.io_threads = config.io_threads.max(1);
        let s = meta.shape.canonical_block(generator.spawn_point());
        let spawn = DVec3::new(s.x as f64 + 0.5, s.y as f64 + 0.5, s.z as f64);

        let world_state = match save.load_world_state() {
            Ok(state) => state,
            Err(e @ SaveError::Corrupt(_)) => {
                log::error!("saved world state is corrupt ({e}); falling back to metadata time and no loose items");
                None
            }
            Err(e) => return Err(e).context("loading world state"),
        };
        if let Some(ws) = &world_state {
            meta.game_time = ws.game_time;
        }
        let mut entities = Entities::new(0, meta.game_time);
        if let Some(ws) = &world_state {
            entities.restore_items(&ws.items, meta.shape, &content.items);
        }

        let save = Arc::new(save);
        let io = WorldIo::new(save.clone(), generator, content.blocks.clone(), config.io_threads);
        let mut streamer = Streamer::new(meta.shape);
        if config.spawn_radius > 0 {
            streamer.add_ticket(Ticket { center: meta.shape.chunk_at(spawn.x, spawn.y), radius: config.spawn_radius });
        }
        Ok(Self {
            world: World::new(meta.shape, content.blocks.clone()),
            entities,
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
            spawn,
        })
    }

    pub fn world(&self) -> &World {
        &self.world
    }

    /// Replaces a block in the loaded world, relighting and marking its column dirty.
    pub fn set_block(&mut self, pos: BlockPos, state: BlockState) -> Result<BlockState, BlockAccessError> {
        self.world.set_block(pos, state)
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

    pub fn entities(&self) -> &Entities {
        &self.entities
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

    /// Adds a player, as they were when last saved, or at the spawn point if they are new.
    /// Keeps the chunks within `load_radius` of them loaded (clamped to [`MAX_LOAD_RADIUS`]).
    ///
    /// Fails if a player of that name is already in the game, or their saved record can't be
    /// read (other than being corrupt: then they start afresh).
    pub fn join(&mut self, name: &str, load_radius: i32, control: Control) -> anyhow::Result<PlayerId> {
        if self.players.iter().any(|e| e.player.name() == name) {
            bail!("{name} is already in the game");
        }
        let record = match self.io.load_player(name) {
            Ok(record) => record,
            Err(e @ SaveError::Corrupt(_)) => {
                log::error!("{name}'s saved data is corrupt ({e}); starting afresh");
                None
            }
            Err(e) => return Err(e).with_context(|| format!("loading {name}")),
        };
        let id = PlayerId(self.next_player_id);
        self.next_player_id += 1;
        let load_radius = load_radius.clamp(1, MAX_LOAD_RADIUS);
        let mut player = Player::new(id, name.to_owned(), control, (self.spawn, SPAWN_YAW, SPAWN_PITCH));
        let overflow = match &record {
            Some(record) => {
                let overflow = player.restore(record, self.world.shape(), self.spawn, &self.content.items);
                log::info!("{name} rejoined (load radius {load_radius})");
                overflow
            }
            None => {
                log::info!("{name} joined for the first time (load radius {load_radius})");
                None
            }
        };
        let center = self.chunk_at(player.body().pos);
        let ticket = self.streamer.add_ticket(Ticket { center, radius: load_radius });
        if let Some(stack) = overflow {
            self.entities.drop_item_at_feet(&self.world, &self.content.blocks, stack, &player.pose());
        }
        self.players.push(PlayerEntry { player, ticket, load_radius });
        Ok(id)
    }

    /// Removes a player, saving them (and the world, so the two agree).
    pub fn leave(&mut self, id: PlayerId) {
        if let Some(i) = self.players.iter().position(|e| e.player.id() == id) {
            let entry = self.players.remove(i);
            self.streamer.remove_ticket(entry.ticket);
            log::info!("{} left", entry.player.name());
            let record = entry.player.record(&self.content.items);
            self.save_all(Some((entry.player.name().to_owned(), record)));
        }
    }

    pub fn players(&self) -> impl Iterator<Item = &Player> {
        self.players.iter().map(|e| &e.player)
    }

    pub fn player(&self, id: PlayerId) -> Option<&Player> {
        self.players.iter().find(|e| e.player.id() == id).map(|e| &e.player)
    }

    pub fn player_mut(&mut self, id: PlayerId) -> Option<&mut Player> {
        self.players.iter_mut().find(|e| e.player.id() == id).map(|e| &mut e.player)
    }

    /// Sets the state of a player's controls ([`Control::Local`]), used from the next tick on.
    pub fn set_input(&mut self, id: PlayerId, input: PlayerInput) {
        if let Some(player) = self.player_mut(id) {
            if player.control() != Control::Local {
                log::debug!("ignoring set_input for remote player {}", player.name());
                return;
            }
            player.set_input(input);
        }
    }

    /// Plays back one tick of a player controlled elsewhere ([`Control::Remote`]): simulates them
    /// with the controls their engine simulated that tick with. The actions their engine took
    /// after it follow through [`act`](Self::act); its breaking and placing are accepted only if
    /// this simulation's hands did the same.
    pub fn play(&mut self, id: PlayerId, input: PlayerInput) {
        let Some(entry) = self.players.iter_mut().find(|e| e.player.id() == id) else { return };
        if entry.player.control() != Control::Remote {
            log::debug!("ignoring play for local player {}", entry.player.name());
            return;
        }
        entry.player.set_input(input);
        let held = entry.player.held_block(&self.content);
        entry.player.simulate(&self.world, held);
        self.entities.pick_up(&mut entry.player, &self.content, self.world.shape());
    }

    /// Checks an action by a player and carries it out at once. Breaking and placing must be
    /// what the player's hands did in their last tick. Returns any entities spawned by the action.
    pub fn act(&mut self, id: PlayerId, action: Action) -> Result<Vec<EntityId>, Refusal> {
        let poses = self.poses();
        let Some(entry) = self.players.iter_mut().find(|e| e.player.id() == id) else {
            return Err(Refusal::Unexpected);
        };
        let mut sim =
            Sim { world: &mut self.world, entities: &mut self.entities, content: &self.content, poses: &poses };
        entry.player.act(action, &mut sim)
    }

    /// Does something with a player's inventory, as it is now.
    pub fn inventory_action(&mut self, id: PlayerId, action: InventoryAction) -> Result<(), Refusal> {
        let Some(player) = self.player(id) else { return Err(Refusal::Unexpected) };
        let action = player.inventory_action(action);
        self.act(id, action).map(|_| ())
    }

    fn poses(&self) -> Vec<(PlayerId, Pose)> {
        self.players.iter().map(|e| (e.player.id(), e.player.pose())).collect()
    }

    fn chunk_at(&self, pos: DVec3) -> ChunkPos {
        self.world.shape().chunk_at(pos.x, pos.y)
    }

    // --- tick ---------------------------------------------------------------------------------

    /// Advances the game by one tick. Returns what changed in the world since the last tick
    /// (including changes made between ticks), or an error if the engine must stop.
    pub fn tick(&mut self) -> anyhow::Result<Changes> {
        let mut poses = self.poses();
        // Simulate each local player and update their pose immediately so block placement
        // checks against their current-tick body box (matching `play` for remote players).
        for i in 0..self.players.len() {
            if self.players[i].player.control() != Control::Local {
                continue;
            }
            let held = self.players[i].player.held_block(&self.content);
            let actions = self.players[i].player.simulate(&self.world, held);
            poses[i].1 = self.players[i].player.pose();
            self.entities.pick_up(&mut self.players[i].player, &self.content, self.world.shape());
            let mut sim =
                Sim { world: &mut self.world, entities: &mut self.entities, content: &self.content, poses: &poses };
            for action in actions {
                // Refusals are logged; the hands simply try again if the button is still held.
                let _ = self.players[i].player.act(action, &mut sim);
            }
        }
        let shape = self.world.shape();
        for entry in &self.players {
            self.streamer.update_ticket(
                entry.ticket,
                Ticket {
                    center: shape.chunk_at(entry.player.body().pos.x, entry.player.body().pos.y),
                    radius: entry.load_radius,
                },
            );
        }
        self.stream_chunks();
        self.entities.step(&self.world, &self.content);
        self.world.light_for_a_tick();
        let tick_run = self.meta.game_time;
        self.meta.game_time += 1;
        if self.fatal.is_none() && self.last_autosave.elapsed() >= self.config.autosave_interval {
            self.autosave();
        }
        if let Some(e) = &self.fatal {
            bail!("{e}");
        }
        let mut changes = self.world.take_changes();
        changes.tick = tick_run;
        Ok(changes)
    }

    /// Saves everything and stops background threads.
    pub fn shutdown(mut self) -> anyhow::Result<()> {
        log::info!("shutting down");
        if self.fatal.is_none() {
            self.autosave();
            if let Err(e) = self.save.write_meta(&self.meta) {
                log::error!("writing world metadata failed: {e}");
            }
        }
        let unsaved = self.io.shutdown();
        if unsaved > 0 {
            bail!("{unsaved} chunks or players could not be saved");
        }
        if let Some(e) = self.fatal {
            bail!(e);
        }
        log::info!("world saved");
        Ok(())
    }

    /// Queues all modified chunks, every player, and world state (tick + loose items) for
    /// atomic saving in the database.
    pub fn autosave(&mut self) {
        self.save_all(None);
    }

    /// Saves as [`autosave`](Self::autosave) does, plus a player who just left.
    fn save_all(&mut self, left: Option<(String, PlayerRecord)>) {
        self.last_autosave = Instant::now();
        let dirty = self.world.take_dirty();
        log::debug!("autosave: {} chunks", dirty.len());
        let mut players = self.player_records();
        players.extend(left);
        self.io.save(dirty, players, Some(self.world_state_record()));
    }

    fn world_state_record(&self) -> WorldStateRecord {
        WorldStateRecord { game_time: self.meta.game_time, items: self.entities.to_item_records(&self.content.items) }
    }

    /// Every player in the game, as saved. Saved with every chunk batch so that saved chunks,
    /// inventories, and loose items always agree.
    fn player_records(&self) -> Vec<(String, PlayerRecord)> {
        self.players.iter().map(|e| (e.player.name().to_owned(), e.player.record(&self.content.items))).collect()
    }

    fn stream_chunks(&mut self) {
        if let Some(e) = self.io.poll_saved() {
            self.fatal = Some(e);
        }

        for result in self.io.poll_loaded() {
            let pos = result.pos;
            let (column, light, dirty) = match result.outcome {
                LoadOutcome::Stored(c, l) => (c, l, false),
                LoadOutcome::Generated(c, l) => (c, l, true),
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
                self.world.insert_prelit(Arc::new(column), Some(light), dirty);
            }
        }

        if self.streamer.take_changed() {
            let unwanted: Vec<_> = self.world.loaded_positions().filter(|&p| !self.streamer.should_keep(p)).collect();
            let mut unsaved = Vec::new();
            for pos in unwanted {
                let (column, dirty) = self.world.remove(pos).expect("listed as loaded");
                if dirty {
                    unsaved.push(column);
                }
            }
            if !unsaved.is_empty() {
                // Flush all currently dirty loaded chunks alongside the unloaded ones so the
                // database transaction holds a consistent snapshot of chunks, players, and items.
                let mut batch = self.world.take_dirty();
                batch.extend(unsaved);
                self.io.save(batch, self.player_records(), Some(self.world_state_record()));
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
