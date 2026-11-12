//! The server: owns the world, runs the tick loop, and coordinates chunk streaming and saving.

use crate::clients::{Clients, Context as ClientContext};
use crate::io::{ChunkIo, LoadOutcome};
use crate::items::LooseItems;
use crate::streaming::{Streamer, Ticket, TicketId};
use crate::world::World;
use anyhow::{Context, bail};
use crossbeam_channel::{Receiver, Sender, unbounded};
use lambda_core::inventory::ItemStack;
use lambda_core::time::{TICK_DURATION, TICKS_PER_SECOND};
use lambda_core::{BlockPos, ChunkPos, Content};
use lambda_protocol::{ClientEnd, ServerEnd};
use lambda_save::{WorldMeta, WorldSave};
use lambda_worldgen::GenParams;
use rustc_hash::FxHashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Default interval between autosaves.
const DEFAULT_AUTOSAVE_INTERVAL: Duration = Duration::from_secs(60);
/// Default radius, in chunks, of the always-loaded area around spawn.
const DEFAULT_SPAWN_RADIUS: i32 = 4;
/// How far behind schedule the tick loop may fall before it skips ticks instead of catching up.
const MAX_TICK_LAG: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub autosave_interval: Duration,
    /// Radius, in chunks, of the area around spawn kept loaded at all times. 0 disables it.
    pub spawn_radius: i32,
    /// Chunk loading/generation threads.
    pub io_threads: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        Self {
            autosave_interval: DEFAULT_AUTOSAVE_INTERVAL,
            spawn_radius: DEFAULT_SPAWN_RADIUS,
            io_threads: cores.saturating_sub(1).max(1),
        }
    }
}

/// Administrative commands, sent through a [`ServerHandle`] from any thread.
#[derive(Clone, Debug)]
pub enum Command {
    Status,
    Save,
    Stop,
    GetBlock(BlockPos),
    /// Block state name, e.g. `oak_log[axis=x]`.
    SetBlock(BlockPos, String),
    /// Gives every player `count` of the named item (what doesn't fit is dropped at their feet).
    Give {
        item: String,
        count: u32,
    },
}

/// Cloneable, thread-safe handle for controlling a running server.
#[derive(Clone)]
pub struct ServerHandle {
    commands: Sender<Command>,
    connections: Sender<ServerEnd>,
    stop: Arc<AtomicBool>,
}

impl ServerHandle {
    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// Opens an in-process connection (single-player).
    pub fn connect_local(&self) -> ClientEnd {
        let (client, server) = lambda_protocol::local_pair();
        let _ = self.connections.send(server);
        client
    }

    /// Requests a graceful shutdown (safe to call from a signal handler thread).
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub struct Server {
    content: Content,
    meta: WorldMeta,
    save: Arc<WorldSave>,
    world: World,
    streamer: Streamer,
    io: ChunkIo,
    clients: Clients,
    items: LooseItems,
    config: ServerConfig,
    /// Chunks that failed to load; not retried until restart.
    failed: FxHashSet<ChunkPos>,
    commands: Receiver<Command>,
    handle: ServerHandle,
    last_autosave: Instant,
    fatal: Option<String>,
}

impl Server {
    pub fn new(content: Content, save: WorldSave, meta: WorldMeta, config: ServerConfig) -> anyhow::Result<Self> {
        let params = GenParams { seed: meta.seed, shape: meta.shape };
        let generator: Arc<_> = lambda_worldgen::create(&meta.generator, params, &content)?.into();
        let save = Arc::new(save);
        let io = ChunkIo::new(save.clone(), generator, content.blocks.clone(), config.io_threads);
        let mut streamer = Streamer::new(meta.shape);
        if config.spawn_radius > 0 {
            streamer.add_ticket(Ticket { center: ChunkPos::new(0, 0), radius: config.spawn_radius });
        }
        let (tx, commands) = unbounded();
        let (connections, incoming) = unbounded();
        Ok(Self {
            clients: Clients::new(meta.shape, incoming),
            items: LooseItems::default(),
            world: World::new(meta.shape),
            content,
            meta,
            save,
            streamer,
            io,
            config,
            failed: FxHashSet::default(),
            commands,
            handle: ServerHandle { commands: tx, connections, stop: Arc::new(AtomicBool::new(false)) },
            last_autosave: Instant::now(),
            fatal: None,
        })
    }

    pub fn handle(&self) -> ServerHandle {
        self.handle.clone()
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

    pub fn add_ticket(&mut self, ticket: Ticket) -> TicketId {
        self.streamer.add_ticket(ticket)
    }

    pub fn update_ticket(&mut self, id: TicketId, ticket: Ticket) {
        self.streamer.update_ticket(id, ticket)
    }

    pub fn remove_ticket(&mut self, id: TicketId) {
        self.streamer.remove_ticket(id)
    }

    /// Whether all wanted chunks are loaded and no I/O is outstanding.
    pub fn is_idle(&self) -> bool {
        self.streamer.is_settled() && self.io.requested_count() == 0 && self.io.pending_saves() == 0
    }

    // --- tick ---------------------------------------------------------------------------------

    /// Advances the server by one tick.
    pub fn tick(&mut self) {
        self.process_commands();
        self.clients.receive(ClientContext {
            streamer: &mut self.streamer,
            world: &mut self.world,
            items: &mut self.items,
            content: &self.content,
            game_time: self.meta.game_time,
        });
        self.stream_chunks();
        self.items.tick(&self.world, &self.content, &mut self.clients.players_mut());
        self.meta.game_time += 1;
        let changes = self.world.take_changes();
        self.clients.sync(&self.world, &self.items, &changes, self.meta.game_time);
        if self.last_autosave.elapsed() >= self.config.autosave_interval {
            self.autosave();
        }
    }

    /// Runs ticks at the configured rate until stopped, then shuts down.
    pub fn run(mut self) -> anyhow::Result<()> {
        let mut next = Instant::now();
        log::info!("server running at {TICKS_PER_SECOND} ticks/s");
        while !self.handle.stop.load(Ordering::Relaxed) {
            self.tick();
            next += TICK_DURATION;
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            } else if now - next > MAX_TICK_LAG {
                log::warn!("server is {:.1?} behind; skipping ticks", now - next);
                next = now;
            }
        }
        self.shutdown()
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
                    self.handle.stop();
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

    // --- commands -----------------------------------------------------------------------------

    fn process_commands(&mut self) {
        while let Ok(command) = self.commands.try_recv() {
            if let Err(e) = self.execute(command) {
                log::warn!("{e:#}");
            }
        }
    }

    fn execute(&mut self, command: Command) -> anyhow::Result<()> {
        match command {
            Command::Status => log::info!(
                "time {} | {} clients | {} loose items | chunks: {} loaded, {} dirty, {} loading, {} saving, {} failed",
                self.meta.game_time,
                self.clients.count(),
                self.items.len(),
                self.world.loaded_count(),
                self.world.dirty_count(),
                self.io.requested_count(),
                self.io.pending_saves(),
                self.failed.len(),
            ),
            Command::Save => {
                self.autosave();
                log::info!("save queued");
            }
            Command::Stop => self.handle.stop(),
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
                let id = self.content.items.by_name(&item).with_context(|| format!("unknown item `{item}`"))?;
                let max = self.content.items.get(id).max_stack as u32;
                for player in self.clients.players_mut() {
                    let mut left = count;
                    while left > 0 {
                        let stack = ItemStack::new(id, left.min(max) as u16);
                        left -= stack.count as u32;
                        player.give_or_drop(stack, &self.world, &mut self.items, &self.content);
                    }
                }
                log::info!("gave {count} {item}");
            }
        }
        Ok(())
    }
}
