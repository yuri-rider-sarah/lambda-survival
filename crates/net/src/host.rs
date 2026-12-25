//! The server's side of its connections: players joining and leaving, playing back their
//! inputs and actions (`playback`), and what each client is sent.
//!
//! Each client receives columns within its load radius (nearest first, on the lower-priority
//! bulk stream, respecting per-tick count, byte, and in-flight budgets) and drops those beyond
//! the radius plus [`UNLOAD_MARGIN`]. Every tick it gets one [`Update`] on the control stream
//! with block edits, inventory deltas, action acks/refusals, entity changes, other players, and
//! playback progress (`Played`) for local-player reconciliation.
//!
//! Other players in a client's view are sent as they look (pose and held item) whenever that
//! changes. A player is shown once a tick of theirs has been played.

use crate::chunk_codec;
use crate::link::{Link, LinkError};
use crate::playback::{Playback, Step};
use crate::protocol::{BulkColumn, ClientMessage, PROTOCOL_VERSION, ServerMessage, Update};
use crossbeam_channel::Receiver;
use lambda_engine::entities::{EntityId, EntityState};
use lambda_engine::inventory::Inventory;
use lambda_engine::player::{Appearance, PlayerState};
use lambda_engine::streaming::{UNLOAD_MARGIN, disc_offsets, in_disc};
use lambda_engine::sync::{EntityChange, InventoryDelta, Played, PlayerChange, state_due};
use lambda_engine::{Changes, Control, Engine, PlayerId};
use lambda_world::{BlockPos, BlockState, ChunkPos};
use rustc_hash::{FxHashMap, FxHashSet};

/// The server's end of a connection.
pub type ServerLink = Link<ServerMessage, ClientMessage>;

/// Maximum columns dispatched to one client in a single tick.
const CHUNKS_PER_TICK: usize = 16;
/// Maximum encoded chunk bytes dispatched to one client in a single tick (512 KiB).
const MAX_CHUNK_BYTES_PER_TICK: usize = 512 << 10;
/// No more columns are sent to a client while this many bytes wait to go out to it (1 MiB).
const MAX_BACKLOG: usize = 1 << 20;
/// Maximum columns simultaneously in flight on the bulk stream per client before waiting for acks.
const MAX_IN_FLIGHT_CHUNKS: usize = 64;
/// Maximum player name length (bytes / ASCII characters).
const MAX_NAME_LEN: usize = 32;

struct Connection {
    link: ServerLink,
    /// `None` until the client has said hello.
    session: Option<Session>,
}

/// A joined player's connection.
struct Session {
    player: PlayerId,
    name: String,
    load_radius: i32,
    /// Chunk offsets within the load radius, nearest first.
    offsets: Vec<(i32, i32)>,
    /// Columns the client has acknowledged receiving.
    sent: FxHashSet<ChunkPos>,
    /// Columns dispatched on the bulk stream awaiting [`ClientMessage::ReceivedColumns`],
    /// with any block edits that occurred in them while in flight.
    in_flight: FxHashMap<ChunkPos, FxHashMap<BlockPos, BlockState>>,
    /// Block edits flushed from newly acknowledged in-flight columns, sent in the next [`Update`].
    pending_blocks: Vec<(BlockPos, BlockState)>,
    /// Entities the client knows about, with the state it was last sent.
    entities: FxHashMap<EntityId, EntityState>,
    /// Entities the player's actions spawned that the client hasn't been told about yet, with
    /// the action.
    spawned: FxHashMap<EntityId, u32>,
    /// The inventory the client was last sent.
    inventory: Inventory,
    /// The last action processed.
    acknowledged: u32,
    rejected: Vec<u32>,
    playback: Playback,
    /// The client tick and player state last sent as played.
    played_sent: Option<(u64, PlayerState)>,
    /// Other players the client knows about, with how they looked when last sent.
    others: FxHashMap<PlayerId, Appearance>,
}

pub struct Host {
    incoming: Receiver<ServerLink>,
    connections: Vec<Connection>,
}

impl Host {
    /// A host for the connections arriving on `incoming`.
    pub fn new(incoming: Receiver<ServerLink>) -> Self {
        Self { incoming, connections: Vec::new() }
    }

    /// Takes in new connections and everything clients sent (joins, inputs, leaving), and plays
    /// back each player's next tick and the actions after it. Call before each tick.
    pub fn receive(&mut self, engine: &mut Engine) {
        self.connections.extend(self.incoming.try_iter().map(|link| Connection { link, session: None }));
        self.connections.retain_mut(|connection| {
            let mut graceful_bye = false;
            let result = loop {
                match connection.link.poll() {
                    Ok(None) => break play(connection, engine),
                    Ok(Some(ClientMessage::Bye)) => {
                        graceful_bye = true;
                        break Ok(());
                    }
                    Ok(Some(message)) => {
                        if let Err(reason) = handle(connection, message, engine) {
                            break Err(reason);
                        }
                    }
                    Err(e) => {
                        if !matches!(e, LinkError::Closed) {
                            log::warn!("closing a connection: {e}");
                        }
                        leave(connection, engine);
                        return false;
                    }
                }
            };
            if graceful_bye {
                leave(connection, engine);
                return false;
            }
            if let Err(reason) = result {
                log::warn!("closing a connection: {reason}");
                if connection.session.is_some() {
                    connection.link.send(&ServerMessage::Kicked(reason));
                } else {
                    connection.link.send(&ServerMessage::Refused(reason));
                }
                leave(connection, engine);
                return false;
            }
            true
        });
    }

    /// Sends each client what changed in its view during the tick that made `changes`.
    pub fn send(&mut self, engine: &Engine, changes: &Changes) {
        // Players who may be shown to others: local players plus remote players who have had at
        // least one tick played back.
        let mut played: FxHashSet<PlayerId> =
            engine.players().filter(|p| p.control() == Control::Local).map(|p| p.id()).collect();
        played.extend(
            self.connections
                .iter()
                .filter_map(|c| c.session.as_ref())
                .filter(|s| s.playback.played().is_some())
                .map(|s| s.player),
        );
        // Share wire-encoded columns across clients receiving the same chunk in this tick.
        let mut encoded_cache: FxHashMap<ChunkPos, Vec<u8>> = FxHashMap::default();
        for connection in &mut self.connections {
            if let Some(session) = &mut connection.session {
                let (update, bulk) =
                    session.update(engine, changes, &played, connection.link.backlog(), &mut encoded_cache);
                connection.link.send(&ServerMessage::Update(Box::new(update)));
                for col in bulk {
                    connection.link.send_bulk(&col);
                }
            }
        }
    }

    /// Disconnects every connected player cleanly before shutting down the server.
    pub fn shutdown(&mut self, engine: &mut Engine) {
        for mut connection in self.connections.drain(..) {
            if connection.session.is_some() {
                connection.link.send(&ServerMessage::Kicked("server shutting down".into()));
                leave(&mut connection, engine);
            }
        }
    }
}

fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > MAX_NAME_LEN {
        return Err(format!("player name must be 1–{MAX_NAME_LEN} characters"));
    }
    if name.trim() != name || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b' ')) {
        return Err("player name may only contain ASCII letters, digits, '_', '-', and interior spaces".into());
    }
    Ok(())
}

/// Handles one message. `Err` closes the connection, with the reason.
fn handle(connection: &mut Connection, message: ClientMessage, engine: &mut Engine) -> Result<(), String> {
    match (message, &mut connection.session) {
        (ClientMessage::Hello { protocol, content, name, load_radius }, None) => {
            if protocol != PROTOCOL_VERSION {
                return Err(format!("protocol version {protocol}, but the server speaks {PROTOCOL_VERSION}"));
            }
            if content != engine.content().fingerprint {
                return Err("the client's content (blocks and items) differs from the server's".into());
            }
            validate_name(&name)?;
            let player_id = engine.join(&name, load_radius, Control::Remote).map_err(|e| format!("{e:#}"))?;
            let player = engine.player(player_id).expect("just joined");
            let state = player.welcome();
            let inventory = player.inventory().clone();
            let shape = engine.world().shape();
            // The client's clock starts here.
            let tick = engine.game_time();
            connection.link.send(&ServerMessage::Welcome { shape, tick, player: player_id, state: Box::new(state) });
            let load_radius = load_radius.clamp(1, lambda_engine::MAX_LOAD_RADIUS);
            connection.session = Some(Session {
                player: player_id,
                name,
                load_radius,
                offsets: disc_offsets(load_radius),
                sent: FxHashSet::default(),
                in_flight: FxHashMap::default(),
                pending_blocks: Vec::new(),
                entities: FxHashMap::default(),
                spawned: FxHashMap::default(),
                inventory,
                acknowledged: 0,
                rejected: Vec::new(),
                playback: Playback::new(tick),
                played_sent: None,
                others: FxHashMap::default(),
            });
        }
        (ClientMessage::Input(events), Some(session)) => session.playback.receive(events, engine.game_time())?,
        (ClientMessage::ReceivedColumns(positions), Some(session)) => {
            for pos in positions {
                if let Some(edits) = session.in_flight.remove(&pos) {
                    session.sent.insert(pos);
                    session.pending_blocks.extend(edits);
                }
            }
        }
        (ClientMessage::Hello { .. }, Some(_)) => return Err("repeated hello".into()),
        (ClientMessage::Bye, _) => unreachable!("handled in receive loop"),
        (_, None) => return Err("message before hello".into()),
    }
    Ok(())
}

/// Plays back the player's next tick, if it is due, and the actions after it.
fn play(connection: &mut Connection, engine: &mut Engine) -> Result<(), String> {
    let Some(session) = &mut connection.session else { return Ok(()) };
    for step in session.playback.steps(engine.game_time()) {
        match step {
            Step::Tick(input) => engine.play(session.player, input),
            Step::Action { seq, action } => {
                if seq != session.acknowledged + 1 {
                    return Err(format!("action {seq} after {}", session.acknowledged));
                }
                match engine.act(session.player, action) {
                    Ok(spawned) => {
                        session.spawned.extend(spawned.into_iter().map(|id| (id, seq)));
                    }
                    Err(refusal) => {
                        log::debug!("{}: refused {action:?}: {refusal}", session.name);
                        session.rejected.push(seq);
                    }
                }
                session.acknowledged = seq;
            }
        }
    }
    Ok(())
}

fn leave(connection: &mut Connection, engine: &mut Engine) {
    if let Some(session) = connection.session.take() {
        engine.leave(session.player);
    }
}

impl Session {
    /// Builds the tick update and any bulk chunk columns to dispatch for `changes`.
    fn update(
        &mut self,
        engine: &Engine,
        changes: &Changes,
        played: &FxHashSet<PlayerId>,
        backlog: usize,
        encoded_cache: &mut FxHashMap<ChunkPos, Vec<u8>>,
    ) -> (Update, Vec<BulkColumn>) {
        let world = engine.world();
        let shape = world.shape();
        let player = engine.player(self.player).expect("a session's player is in the game");
        let feet = player.body().pos;
        let center = shape.chunk_at(feet.x, feet.y);
        let tick = changes.tick;
        let mut update = Update { tick, ..Update::default() };

        // Unload acknowledged columns that have left the view. (In-flight columns are unloaded
        // right after the client acknowledges them so a bulk chunk can never outrace its unload.)
        let keep_radius = self.load_radius + UNLOAD_MARGIN;
        self.sent.retain(|&p| {
            let keep = world.is_loaded(p) && in_disc(shape, center, p, keep_radius);
            if !keep {
                update.unloaded.push(p);
            }
            keep
        });

        // Blocks: flush edits buffered for newly-acknowledged columns, record edits for still
        // in-flight columns, and send edits for already-acknowledged columns.
        update.blocks = std::mem::take(&mut self.pending_blocks);
        for c in &changes.blocks {
            let chunk = c.pos.chunk();
            if self.sent.contains(&chunk) {
                update.blocks.push((c.pos, c.new));
            } else if let Some(edits) = self.in_flight.get_mut(&chunk) {
                edits.insert(c.pos, c.new);
            }
        }

        // Dispatch new columns on the lower-priority bulk stream, respecting count, byte, and
        // in-flight budgets.
        let mut bulk = Vec::new();
        let mut count_budget = if backlog < MAX_BACKLOG {
            CHUNKS_PER_TICK.min(MAX_IN_FLIGHT_CHUNKS.saturating_sub(self.in_flight.len()))
        } else {
            0
        };
        let mut byte_budget = MAX_CHUNK_BYTES_PER_TICK;
        for &(dx, dy) in &self.offsets {
            if count_budget == 0 || byte_budget == 0 {
                break;
            }
            let p = shape.canonical_chunk(ChunkPos::new(center.x + dx, center.y + dy));
            if self.sent.contains(&p) || self.in_flight.contains_key(&p) {
                continue;
            }
            if let Some(column) = world.chunk(p) {
                let bytes = encoded_cache.entry(p).or_insert_with(|| chunk_codec::encode(column)).clone();
                let len = bytes.len();
                bulk.push(BulkColumn { tick, bytes });
                self.in_flight.insert(p, FxHashMap::default());
                count_budget -= 1;
                byte_budget = byte_budget.saturating_sub(len);
            }
        }

        // The player's inventory delta and actions.
        if let Some(delta) = InventoryDelta::diff(&self.inventory, player.inventory()) {
            self.inventory = player.inventory().clone();
            update.inventory = Some(delta);
        }
        update.rejected = std::mem::take(&mut self.rejected);
        update.acknowledged = self.acknowledged;
        update.played = self.played(player.state());

        // Entities in view: new ones at once, the others on their ticks (`state_due`) if they
        // changed since last sent.
        let entities = engine.entities();
        let visible = |id| entities.get(id).filter(|entity| self.sent.contains(&entity.chunk(shape)));
        self.entities.retain(|&id, _| {
            let keep = visible(id).is_some();
            if !keep {
                update.entities.push(EntityChange::Removed(id));
            }
            keep
        });
        // Spawned entities gone before the client saw them.
        self.spawned.retain(|&id, _| entities.get(id).is_some());
        for (id, entity) in entities.iter().filter(|(_, entity)| self.sent.contains(&entity.chunk(shape))) {
            let state = entity.state();
            match self.entities.get(&id) {
                None => {}
                Some(sent) if *sent == state => continue,
                Some(_) if !state_due(id, update.tick) => continue,
                Some(_) => {}
            }
            let cause = self.spawned.remove(&id);
            update.entities.push(EntityChange::State { id, state: state.clone(), cause });
            self.entities.insert(id, state);
        }

        update.players = self.players(engine, played);
        (update, bulk)
    }

    /// How far the player's ticks have been played back and their state there (`state`), if
    /// either changed since last sent.
    fn played(&mut self, state: PlayerState) -> Option<Played> {
        let played = self.playback.played()?;
        let last = self.played_sent.replace((played.tick, state));
        if last == Some((played.tick, state)) {
            return None;
        }
        let state = (last.map(|(_, s)| s) != Some(state)).then_some(state);
        Some(Played { tick: played.tick, at: played.at, wait: played.wait, state })
    }

    /// What changed about the other players in view.
    fn players(&mut self, engine: &Engine, played: &FxHashSet<PlayerId>) -> Vec<PlayerChange> {
        let shape = engine.world().shape();
        let visible: FxHashMap<PlayerId, (&str, Appearance)> = engine
            .players()
            .filter(|p| p.id() != self.player)
            .filter(|p| self.sent.contains(&shape.chunk_at(p.body().pos.x, p.body().pos.y)))
            .filter(|p| played.contains(&p.id()))
            .map(|p| (p.id(), (p.name(), p.appearance())))
            .collect();
        let mut changes = Vec::new();
        self.others.retain(|id, _| {
            let keep = visible.contains_key(id);
            if !keep {
                changes.push(PlayerChange::Left(*id));
            }
            keep
        });
        for (&id, &(name, appearance)) in &visible {
            match self.others.get(&id) {
                None => changes.push(PlayerChange::Entered { id, name: name.to_owned() }),
                Some(last) if *last == appearance => continue,
                Some(_) => {}
            }
            changes.push(PlayerChange::Seen { id, appearance });
            self.others.insert(id, appearance);
        }
        changes
    }
}
