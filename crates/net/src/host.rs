//! The server's side of its connections: players joining and leaving, playing back their
//! inputs and actions (`playback`), and what each client is sent.
//!
//! Each client is sent the columns within its load radius (nearest first, a few per tick while
//! its connection keeps up) and told to drop those beyond the radius plus
//! [`UNLOAD_MARGIN`]. Every tick it gets one [`Update`] with what changed in its view, its
//! inventory if that changed, which of its actions were processed, and how far its ticks have
//! been played back, with the player's state there (for the client to check its prediction).
//!
//! Other players in a client's view are sent as they look (pose and held item) whenever that
//! changes, stamped with the tick of their own client's clock that was last played back (see
//! `lambda_engine::replica`'s `others` for why). A player is shown once a tick of theirs has
//! been played.

use crate::link::{Link, LinkError};
use crate::playback::{Playback, Step};
use crate::protocol::{ClientMessage, PROTOCOL_VERSION, ServerMessage, Update};
use crossbeam_channel::Receiver;
use lambda_engine::inventory::Inventory;
use lambda_engine::items::EntityId;
use lambda_engine::physics::ItemBody;
use lambda_engine::player::{Appearance, PlayerState};
use lambda_engine::replica::{ItemChange, Played, PlayerChange};
use lambda_engine::streaming::{UNLOAD_MARGIN, chunk_at, disc_offsets, in_disc};
use lambda_engine::{Changes, Control, Engine, PlayerId};
use lambda_save::codec;
use lambda_world::{ChunkPos, ItemStack};
use rustc_hash::{FxHashMap, FxHashSet};

/// The server's end of a connection.
pub type ServerLink = Link<ServerMessage, ClientMessage>;

/// Columns sent to one client per tick at most.
const CHUNKS_PER_TICK: usize = 16;
/// No more columns are sent to a client while this many bytes wait to go out to it.
const MAX_BACKLOG: usize = 1 << 20;
/// Ticks between updates of moving items' motion (10 Hz). Clients simulate them in between.
const ITEM_MOTION_INTERVAL: u64 = 6;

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
    /// Columns the client has.
    sent: FxHashSet<ChunkPos>,
    /// Items the client knows about, with the stack and motion it was last sent.
    items: FxHashMap<EntityId, (ItemStack, ItemBody)>,
    /// Items the player's actions spawned that the client hasn't been told about yet, with the
    /// action.
    spawned: FxHashMap<EntityId, u32>,
    /// The inventory the client was last sent.
    inventory: Option<Inventory>,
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
            let result = loop {
                match connection.link.poll() {
                    Ok(None) => break play(connection, engine),
                    Ok(Some(message)) => {
                        if let Err(reason) = handle(connection, message, engine) {
                            break Err(reason);
                        }
                    }
                    Err(e) => {
                        if let LinkError::Malformed(e) = &e {
                            log::warn!("closing a connection: {e}");
                        }
                        leave(connection, engine);
                        return false;
                    }
                }
            };
            if let Err(reason) = result {
                log::warn!("closing a connection: {reason}");
                connection.link.send(&ServerMessage::Refused(reason));
                leave(connection, engine);
                return false;
            }
            true
        });
    }

    /// Sends each client what changed in its view during the tick that made `changes`.
    pub fn send(&mut self, engine: &Engine, changes: &Changes) {
        // Each player's last tick played back, on their client's clock.
        let played_ticks: FxHashMap<PlayerId, u64> = self
            .connections
            .iter()
            .filter_map(|c| c.session.as_ref())
            .filter_map(|s| Some((s.player, s.playback.played()?.tick)))
            .collect();
        for connection in &mut self.connections {
            if let Some(session) = &mut connection.session {
                let update = session.update(engine, changes, &played_ticks, connection.link.backlog());
                connection.link.send(&ServerMessage::Update(Box::new(update)));
            }
        }
    }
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
            let player = engine.join(&name, load_radius, Control::Remote).map_err(|e| format!("{e:#}"))?;
            let record = engine.player(player).expect("just joined").record(&engine.content().items);
            let shape = engine.world().shape();
            // The client's clock starts here.
            let tick = engine.game_time();
            connection.link.send(&ServerMessage::Welcome { shape, tick, player, record });
            let load_radius = load_radius.clamp(1, lambda_engine::MAX_LOAD_RADIUS);
            connection.session = Some(Session {
                player,
                name,
                load_radius,
                offsets: disc_offsets(load_radius),
                sent: FxHashSet::default(),
                items: FxHashMap::default(),
                spawned: FxHashMap::default(),
                inventory: None,
                acknowledged: 0,
                rejected: Vec::new(),
                playback: Playback::new(tick),
                played_sent: None,
                others: FxHashMap::default(),
            });
        }
        (ClientMessage::Input(events), Some(session)) => session.playback.receive(events, engine.game_time())?,
        (ClientMessage::Hello { .. }, Some(_)) => return Err("repeated hello".into()),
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
                let first_item = engine.loose_items().next_id();
                match engine.act(session.player, action) {
                    Ok(()) => {
                        let spawned = first_item..engine.loose_items().next_id();
                        session.spawned.extend(spawned.map(|id| (EntityId(id), seq)));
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
    /// The update for the tick that made `changes`. `played_ticks` has each player's last tick
    /// played back, on their client's clock; `backlog` is how much is still waiting to be sent
    /// to the client (bytes).
    fn update(
        &mut self,
        engine: &Engine,
        changes: &Changes,
        played_ticks: &FxHashMap<PlayerId, u64>,
        backlog: usize,
    ) -> Update {
        let world = engine.world();
        let shape = world.shape();
        let player = engine.player(self.player).expect("a session's player is in the game");
        let feet = player.body().pos;
        let center = chunk_at(shape, feet.x, feet.y);
        let mut update = Update { tick: engine.game_time(), ..Update::default() };

        // Columns.
        let keep_radius = self.load_radius + UNLOAD_MARGIN;
        self.sent.retain(|&p| {
            let keep = world.is_loaded(p) && in_disc(shape, center, p, keep_radius);
            if !keep {
                update.unloaded.push(p);
            }
            keep
        });
        let mut budget = if backlog < MAX_BACKLOG { CHUNKS_PER_TICK } else { 0 };
        for &(dx, dy) in &self.offsets {
            if budget == 0 {
                break;
            }
            let p = shape.canonical_chunk(ChunkPos::new(center.x + dx, center.y + dy));
            if self.sent.contains(&p) {
                continue;
            }
            if let Some(column) = world.chunk(p) {
                update.columns.push(codec::encode(column, &engine.content().blocks));
                self.sent.insert(p);
                budget -= 1;
            }
        }

        // Blocks.
        update.blocks =
            changes.blocks.iter().filter(|c| self.sent.contains(&c.pos.chunk())).map(|c| (c.pos, c.new)).collect();

        // The player's inventory and actions.
        if self.inventory.as_ref() != Some(player.inventory()) {
            self.inventory = Some(player.inventory().clone());
            update.inventory = self.inventory.clone();
        }
        update.rejected = std::mem::take(&mut self.rejected);
        update.acknowledged = self.acknowledged;
        update.played = self.played(player.state());

        // Loose items in view.
        let items = engine.loose_items();
        let visible = |id| items.get(id).filter(|item| self.sent.contains(&item.chunk()));
        self.items.retain(|&id, _| {
            let keep = visible(id).is_some();
            if !keep {
                update.items.push(ItemChange::Removed(id));
            }
            keep
        });
        // Spawned items gone before the client saw them.
        self.spawned.retain(|&id, _| items.get(id).is_some());
        let motion_due = update.tick.is_multiple_of(ITEM_MOTION_INTERVAL);
        for (id, item) in items.iter().filter(|(_, item)| self.sent.contains(&item.chunk())) {
            let (stack, body) = (item.stack, item.body());
            match self.items.get(&id).copied() {
                // New, or a different stack (part of it was picked up): sent whole.
                None => {
                    let cause = self.spawned.remove(&id);
                    update.items.push(ItemChange::Added { id, stack, body, cause });
                }
                Some((old, _)) if old != stack => update.items.push(ItemChange::Added { id, stack, body, cause: None }),
                Some((_, old)) if motion_due && old != body => update.items.push(ItemChange::Moved { id, body }),
                // The client still has the motion it was last sent.
                Some(_) => continue,
            }
            self.items.insert(id, (stack, body));
        }

        update.players = self.players(engine, played_ticks);
        update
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
        Some(Played { tick: played.tick, at: played.at, surplus: played.surplus, state })
    }

    /// What changed about the other players in view.
    fn players(&mut self, engine: &Engine, played_ticks: &FxHashMap<PlayerId, u64>) -> Vec<PlayerChange> {
        let shape = engine.world().shape();
        let visible: FxHashMap<PlayerId, (&str, u64, Appearance)> = engine
            .players()
            .filter(|p| p.id() != self.player)
            .filter(|p| self.sent.contains(&chunk_at(shape, p.body().pos.x, p.body().pos.y)))
            .filter_map(|p| Some((p.id(), (p.name(), *played_ticks.get(&p.id())?, p.appearance()))))
            .collect();
        let mut changes = Vec::new();
        self.others.retain(|id, _| {
            let keep = visible.contains_key(id);
            if !keep {
                changes.push(PlayerChange::Left(*id));
            }
            keep
        });
        for (&id, &(name, tick, appearance)) in &visible {
            match self.others.get(&id) {
                None => changes.push(PlayerChange::Entered { id, name: name.to_owned() }),
                Some(last) if *last == appearance => continue,
                Some(_) => {}
            }
            changes.push(PlayerChange::Seen { id, tick, appearance });
            self.others.insert(id, appearance);
        }
        changes
    }
}
