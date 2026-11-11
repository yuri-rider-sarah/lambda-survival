//! Connected clients: handshake, per-client chunk streaming and change broadcast.
//!
//! Each player holds a streaming ticket around their position. Chunks are sent once loaded,
//! nearest first and rate-limited; the client is told to drop chunks that leave its view.

use crate::streaming::{Streamer, Ticket, TicketId, UNLOAD_MARGIN, disc_offsets, in_disc};
use crate::world::World;
use crossbeam_channel::Receiver;
use lambda_core::coords::CHUNK_SHIFT;
use lambda_core::time::ticks;
use lambda_core::{BlockPos, BlockState, ChunkPos, WorldShape};
use lambda_protocol::{ClientMessage, Poll, ServerEnd, ServerMessage};
use rustc_hash::FxHashSet;

/// Largest view radius a client may request, in chunks.
pub const MAX_VIEW_RADIUS: i32 = 32;
/// Chunks sent to one client per tick at most.
const CHUNKS_PER_TICK: usize = 16;
/// Ticks between time synchronisation messages.
const TIME_SYNC_INTERVAL: u64 = ticks(1.0);
/// Where new players appear (until spawn selection exists).
const SPAWN: [f64; 3] = [16.0, 16.0, 40.0];

struct Player {
    name: String,
    ticket: TicketId,
    view_radius: i32,
    center: ChunkPos,
    /// Chunk offsets within the view radius, nearest first.
    offsets: Vec<(i32, i32)>,
    /// Chunks the client currently has.
    sent: FxHashSet<ChunkPos>,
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
}

impl Clients {
    pub fn new(shape: WorldShape, incoming: Receiver<ServerEnd>) -> Self {
        Self { shape, incoming, clients: Vec::new() }
    }

    pub fn count(&self) -> usize {
        self.clients.len()
    }

    /// Accepts new connections and processes all pending client messages.
    pub fn receive(&mut self, streamer: &mut Streamer, game_time: u64) {
        self.clients.extend(self.incoming.try_iter().map(|conn| Client { conn, player: None }));

        let shape = self.shape;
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
                    Poll::Message(m) => handle_message(shape, client, m, streamer, game_time),
                }
            }
        });
    }

    /// Sends block changes, chunk loads/unloads and time to every client.
    pub fn sync(&mut self, world: &World, changes: &[(BlockPos, BlockState)], game_time: u64) {
        for client in &mut self.clients {
            let Some(player) = &mut client.player else { continue };
            let conn = &client.conn;

            for &(pos, state) in changes {
                if player.sent.contains(&pos.chunk()) {
                    conn.send(ServerMessage::BlockChanged { pos, state });
                }
            }

            let keep_radius = player.view_radius + UNLOAD_MARGIN;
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

            if game_time.is_multiple_of(TIME_SYNC_INTERVAL) {
                conn.send(ServerMessage::Time(game_time));
            }
        }
    }
}

fn handle_message(shape: WorldShape, client: &mut Client, m: ClientMessage, streamer: &mut Streamer, game_time: u64) {
    match (m, &mut client.player) {
        (ClientMessage::Hello { name, view_radius }, None) => {
            let view_radius = view_radius.clamp(1, MAX_VIEW_RADIUS);
            let center = chunk_at(shape, SPAWN[0], SPAWN[1]);
            let ticket = streamer.add_ticket(Ticket { center, radius: view_radius });
            log::info!("{name} joined (view radius {view_radius})");
            client.conn.send(ServerMessage::Welcome { shape, game_time, spawn: SPAWN });
            client.player = Some(Player {
                name,
                ticket,
                view_radius,
                center,
                offsets: disc_offsets(view_radius),
                sent: FxHashSet::default(),
            });
        }
        (ClientMessage::Position { x, y, .. }, Some(player)) => {
            let center = chunk_at(shape, x, y);
            if center != player.center {
                player.center = center;
                streamer.update_ticket(player.ticket, Ticket { center, radius: player.view_radius });
            }
        }
        (m, _) => log::warn!("unexpected message {m:?}"),
    }
}

fn chunk_at(shape: WorldShape, x: f64, y: f64) -> ChunkPos {
    shape.canonical_chunk(ChunkPos::new((x.floor() as i32) >> CHUNK_SHIFT, (y.floor() as i32) >> CHUNK_SHIFT))
}
