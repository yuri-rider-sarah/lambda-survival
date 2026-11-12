//! Connected clients: handshake, message dispatch, and what each client is sent: chunks around
//! the player, block changes, loose items in view and the player's inventory.
//!
//! Each player holds a streaming ticket around their position. Chunks are sent once loaded,
//! nearest first and rate-limited; the client is told to drop chunks that leave its view.
//! Loose items are sent while their column is in the client's view.

use crate::items::LooseItems;
use crate::player::{PlayerState, Sim};
use crate::streaming::{Streamer, Ticket, TicketId, UNLOAD_MARGIN, disc_offsets, in_disc};
use crate::world::World;
use crossbeam_channel::Receiver;
use glam::DVec3;
use lambda_core::coords::CHUNK_SHIFT;
use lambda_core::physics::BodyState;
use lambda_core::time::ticks;
use lambda_core::{BlockPos, BlockState, ChunkPos, Content, WorldShape};
use lambda_protocol::{ClientMessage, EntityId, Poll, Pose, ServerEnd, ServerMessage};
use rustc_hash::{FxHashMap, FxHashSet};

/// Largest load radius a client may request, in chunks.
pub const MAX_LOAD_RADIUS: i32 = 36;
/// Chunks sent to one client per tick at most.
const CHUNKS_PER_TICK: usize = 16;
/// Ticks between time synchronisation messages.
const TIME_SYNC_INTERVAL: u64 = ticks(1.0);
/// Where new players appear (until spawn selection exists): their feet.
const SPAWN: [f64; 3] = [16.0, 16.0, 40.0];

struct Player {
    name: String,
    state: PlayerState,
    ticket: TicketId,
    load_radius: i32,
    center: ChunkPos,
    /// Chunk offsets within the view radius, nearest first.
    offsets: Vec<(i32, i32)>,
    /// Chunks the client currently has.
    sent: FxHashSet<ChunkPos>,
    /// Loose items the client knows about, and where it was last told they are.
    items: FxHashMap<EntityId, DVec3>,
}

struct Client {
    conn: ServerEnd,
    /// `None` until the client has said hello.
    player: Option<Player>,
}

pub(crate) struct Clients {
    shape: WorldShape,
    incoming: Receiver<ServerEnd>,
    clients: Vec<Client>,
    next_player_id: u32,
}

/// What handling client messages acts on.
pub(crate) struct Context<'a> {
    pub streamer: &'a mut Streamer,
    pub world: &'a mut World,
    pub items: &'a mut LooseItems,
    pub content: &'a Content,
    pub game_time: u64,
}

impl Clients {
    pub fn new(shape: WorldShape, incoming: Receiver<ServerEnd>) -> Self {
        Self { shape, incoming, clients: Vec::new(), next_player_id: 0 }
    }

    pub fn count(&self) -> usize {
        self.clients.len()
    }

    /// The players in the game (clients that have said hello).
    pub fn players_mut(&mut self) -> Vec<&mut PlayerState> {
        self.clients.iter_mut().filter_map(|c| c.player.as_mut()).map(|p| &mut p.state).collect()
    }

    /// Accepts new connections and processes all pending client messages.
    pub fn receive(&mut self, cx: Context) {
        self.clients.extend(self.incoming.try_iter().map(|conn| Client { conn, player: None }));

        let poses: Vec<(u32, Pose)> =
            self.clients.iter().filter_map(|c| c.player.as_ref()).map(|p| (p.state.id, p.state.pose)).collect();
        let Context { streamer, world, items, content, game_time } = cx;
        let mut sim = Sim { world, items, content, poses: &poses };
        let shape = self.shape;
        let next_id = &mut self.next_player_id;
        self.clients.retain_mut(|client| {
            loop {
                match client.conn.poll() {
                    Poll::Empty => return true,
                    Poll::Disconnected => {
                        if let Some(p) = &client.player {
                            log::info!("{} left", p.name);
                            streamer.remove_ticket(p.ticket);
                        }
                        return false;
                    }
                    Poll::Message(ClientMessage::Hello { name, load_radius }) if client.player.is_none() => {
                        let id = *next_id;
                        *next_id += 1;
                        client.player = Some(join(shape, &client.conn, id, name, load_radius, streamer, game_time));
                    }
                    Poll::Message(m) => match &mut client.player {
                        Some(player) => handle_message(shape, player, m, streamer, &mut sim),
                        None => log::warn!("message before hello: {m:?}"),
                    },
                }
            }
        });
    }

    /// Sends block changes, chunk loads/unloads, loose items, inventories and time to every
    /// client.
    pub fn sync(&mut self, world: &World, items: &LooseItems, changes: &[(BlockPos, BlockState)], game_time: u64) {
        for client in &mut self.clients {
            let Some(player) = &mut client.player else { continue };
            let conn = &client.conn;

            for &(pos, state) in changes {
                if player.sent.contains(&pos.chunk()) {
                    conn.send(ServerMessage::BlockChanged { pos, state });
                }
            }

            let keep_radius = player.load_radius + UNLOAD_MARGIN;
            player.sent.retain(|&p| {
                let keep = world.is_loaded(p) && in_disc(self.shape, player.center, p, keep_radius);
                if !keep {
                    conn.send(ServerMessage::UnloadChunk(p));
                }
                keep
            });

            let mut budget = CHUNKS_PER_TICK;
            for &(dx, dy) in &player.offsets {
                if budget == 0 {
                    break;
                }
                let p = self.shape.canonical_chunk(ChunkPos::new(player.center.x + dx, player.center.y + dy));
                if player.sent.contains(&p) {
                    continue;
                }
                if let Some(column) = world.snapshot(p) {
                    conn.send(ServerMessage::Chunk(column));
                    player.sent.insert(p);
                    budget -= 1;
                }
            }

            sync_items(conn, player, items);

            if player.state.inventory_changed {
                player.state.inventory_changed = false;
                let inventory = Box::new(player.state.inventory.clone());
                conn.send(ServerMessage::Inventory { seq: player.state.inventory_seq, inventory });
            }

            if game_time.is_multiple_of(TIME_SYNC_INTERVAL) {
                conn.send(ServerMessage::Time(game_time));
            }
        }
    }
}

fn join(
    shape: WorldShape,
    conn: &ServerEnd,
    id: u32,
    name: String,
    load_radius: i32,
    streamer: &mut Streamer,
    game_time: u64,
) -> Player {
    let load_radius = load_radius.clamp(1, MAX_LOAD_RADIUS);
    let center = chunk_at(shape, SPAWN[0], SPAWN[1]);
    let ticket = streamer.add_ticket(Ticket { center, radius: load_radius });
    log::info!("{name} joined (load radius {load_radius})");
    conn.send(ServerMessage::Welcome { shape, game_time, spawn: SPAWN });
    let feet = DVec3::from_array(SPAWN);
    let body = BodyState::Standing;
    let pose = Pose { feet, body, eye: feet + DVec3::Z * body.eye_height(), yaw: 0.0, pitch: 0.0 };
    Player {
        name,
        state: PlayerState::new(id, pose),
        ticket,
        load_radius,
        center,
        offsets: disc_offsets(load_radius),
        sent: FxHashSet::default(),
        items: FxHashMap::default(),
    }
}

fn handle_message(shape: WorldShape, player: &mut Player, m: ClientMessage, streamer: &mut Streamer, sim: &mut Sim) {
    match m {
        ClientMessage::Pose(pose) => {
            player.state.pose = pose;
            let center = chunk_at(shape, pose.feet.x, pose.feet.y);
            if center != player.center {
                player.center = center;
                streamer.update_ticket(player.ticket, Ticket { center, radius: player.load_radius });
            }
        }
        ClientMessage::Inventory { seq, action } => player.state.act_on_inventory(seq, action, sim),
        ClientMessage::BreakBlock(pos) => player.state.break_block(pos, sim),
        ClientMessage::PlaceBlock { target, face } => player.state.place_block(target, face, sim),
        ClientMessage::Hello { .. } => log::warn!("{}: repeated hello", player.name),
    }
}

/// Tells the client about loose items entering, moving within and leaving its view (the
/// chunks it has).
fn sync_items(conn: &ServerEnd, player: &mut Player, items: &LooseItems) {
    let visible = |id| items.get(id).filter(|item| player.sent.contains(&item.chunk()));
    player.items.retain(|&id, _| {
        let keep = visible(id).is_some();
        if !keep {
            conn.send(ServerMessage::ItemRemoved(id));
        }
        keep
    });
    for (id, item) in items.iter().filter(|(_, item)| player.sent.contains(&item.chunk())) {
        let pos = item.body.pos;
        match player.items.insert(id, pos) {
            None => conn.send(ServerMessage::ItemAdded { id, stack: item.stack, pos }),
            Some(old) if old != pos => conn.send(ServerMessage::ItemMoved { id, pos }),
            Some(_) => true,
        };
    }
}

fn chunk_at(shape: WorldShape, x: f64, y: f64) -> ChunkPos {
    shape.canonical_chunk(ChunkPos::new((x.floor() as i32) >> CHUNK_SHIFT, (y.floor() as i32) >> CHUNK_SHIFT))
}
