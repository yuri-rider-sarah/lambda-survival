//! The client's side of a connection: joining a server, and keeping a [`Replica`] in step with
//! it. Each tick hands the replica what the server sent, advances it, and sends what the player
//! did: the tick's controls and actions.
//!
//! The client's clock keeps pace with real time, as the server's does, running a little faster
//! or slower to keep its ticks' wait at the server short but enough for jitter
//! ([`Replica::pace`]). If it falls behind (a stall, or ticks dropped to catch up), it skips
//! ahead, telling the server.

use crate::chunk_codec;
use crate::link::Link;
use crate::protocol::{BulkColumn, ClientMessage, InputEvent, PROTOCOL_VERSION, ServerMessage, Update};
use anyhow::{Context, bail};
use lambda_engine::replica::{Outgoing, ServerUpdate};
use lambda_engine::{Changes, PlayerInput, Replica};
use lambda_world::Content;
use lambda_world::time::TICK_DURATION;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The client's end of a connection.
pub type ClientLink = Link<ClientMessage, ServerMessage>;

/// How long to wait for the server to answer the hello.
const JOIN_TIMEOUT: Duration = Duration::from_secs(10);
/// How far (ticks) the client's clock may fall behind real time before it skips ahead.
const MAX_CLOCK_LAG: u64 = 3;

pub struct Remote {
    replica: Replica,
    link: ClientLink,
    /// Where the client's clock should be by now (ticks, fractional), as of `paced_at`.
    due: f64,
    paced_at: Instant,
    /// The controls last sent (to send "the same" instead).
    sent_controls: Option<PlayerInput>,
}

impl Remote {
    /// Joins the game over `link` as `name`, asking for the world within `load_radius` chunks.
    pub fn join(mut link: ClientLink, content: Content, name: &str, load_radius: i32) -> anyhow::Result<Self> {
        let hello = ClientMessage::Hello {
            protocol: PROTOCOL_VERSION,
            content: content.fingerprint,
            name: name.to_owned(),
            load_radius,
        };
        link.send(&hello);
        match link.recv_timeout(JOIN_TIMEOUT).context("joining")? {
            Some(ServerMessage::Welcome { shape, tick, player, state }) => {
                if !state.is_valid(&content.items) {
                    bail!("the server sent an invalid player state in Welcome");
                }
                log::info!("joined as {name}");
                let replica = Replica::new(content, shape, tick, player, name, *state);
                let paced_at = Instant::now();
                Ok(Self { replica, link, due: tick as f64, paced_at, sent_controls: None })
            }
            Some(ServerMessage::Refused(reason)) => bail!("the server refused: {reason}"),
            Some(ServerMessage::Kicked(reason)) => bail!("the server disconnected us: {reason}"),
            Some(ServerMessage::Update(_)) => bail!("the server sent an update before welcoming us"),
            None => bail!("the server didn't answer"),
        }
    }

    pub fn replica(&self) -> &Replica {
        &self.replica
    }

    pub fn replica_mut(&mut self) -> &mut Replica {
        &mut self.replica
    }

    /// How fast to tick (1 is real time; see the module documentation).
    pub fn pace(&self) -> f64 {
        self.replica.pace()
    }

    /// Tells the server the client skipped `ticks` without simulating them (called by the frame
    /// loop when dropping excess ticks after a stall).
    pub fn skip_ticks(&mut self, ticks: u64) {
        if ticks == 0 {
            return;
        }
        self.replica.skip_ticks(ticks);
        self.due = self.due.max(self.replica.clock() as f64);
        self.paced_at = Instant::now();
    }

    /// Applies what the server sent, advances one tick and tells the server what the player did.
    /// Returns what changed in the world. Fails if the connection is lost. Call at the rate
    /// [`pace`](Self::pace) gives.
    pub fn tick(&mut self) -> anyhow::Result<Changes> {
        self.keep_pace();
        self.receive()?;
        let changes = self.replica.tick();
        self.flush();
        Ok(changes)
    }

    /// Sends what the replica queued (also call after acting between ticks, to send at once).
    pub fn flush(&mut self) {
        let outgoing = self.replica.take_outgoing();
        if outgoing.is_empty() {
            return;
        }
        let events = outgoing
            .into_iter()
            .map(|outgoing| match outgoing {
                Outgoing::Tick(controls) if self.sent_controls == Some(controls) => InputEvent::Same,
                Outgoing::Tick(controls) => {
                    self.sent_controls = Some(controls);
                    InputEvent::Tick(controls)
                }
                Outgoing::Skip(ticks) => InputEvent::Skip(ticks),
                Outgoing::Action { seq, action } => InputEvent::Action { seq, action },
            })
            .collect();
        self.link.send(&ClientMessage::Input(events));
    }

    /// Notifies the server of a graceful disconnect before closing the link.
    pub fn close(mut self) {
        self.flush();
        self.link.send(&ClientMessage::Bye);
    }

    /// Skips the client's clock ahead if it fell behind (a stall when the caller did not call
    /// [`skip_ticks`](Self::skip_ticks) directly), so it keeps pace with the server's.
    fn keep_pace(&mut self) {
        let now = Instant::now();
        self.due += (now - self.paced_at).as_secs_f64() / TICK_DURATION.as_secs_f64() * self.replica.pace();
        self.paced_at = now;
        let behind = (self.due as u64).saturating_sub(self.replica.clock());
        if behind > MAX_CLOCK_LAG {
            log::debug!("skipping {behind} ticks to keep pace with the server");
            self.replica.skip_ticks(behind);
        }
    }

    fn receive(&mut self) -> anyhow::Result<()> {
        // Drain any chunk columns received on the bulk stream first and acknowledge them.
        let mut received_columns = Vec::new();
        while let Some(bulk) = self.link.poll_bulk::<BulkColumn>().context("bulk stream from server")? {
            let shape = self.replica.world().shape();
            let blocks = &self.replica.content().blocks;
            let column = chunk_codec::decode(&bulk.bytes, shape, blocks).context("a bulk column from the server")?;
            received_columns.push(column.pos());
            self.replica.receive_column(bulk.tick, Arc::new(column));
        }
        if !received_columns.is_empty() {
            self.link.send(&ClientMessage::ReceivedColumns(received_columns));
        }

        while let Some(message) = self.link.poll().context("connection to the server")? {
            match message {
                ServerMessage::Update(update) => self.apply(*update)?,
                ServerMessage::Kicked(reason) | ServerMessage::Refused(reason) => {
                    bail!("the server closed the connection: {reason}")
                }
                ServerMessage::Welcome { .. } => bail!("the server welcomed us twice"),
            }
        }
        Ok(())
    }

    /// Validates and hands an update to the replica (which applies it when due).
    fn apply(&mut self, update: Update) -> anyhow::Result<()> {
        let shape = self.replica.world().shape();
        let content = self.replica.content();
        let blocks = &content.blocks;
        let items = &content.items;

        for &pos in &update.unloaded {
            if !shape.contains_chunk(pos) {
                bail!("server sent out-of-bounds unloaded chunk {pos}");
            }
        }
        for &(pos, state) in &update.blocks {
            if !pos.z_in_range() || !blocks.is_valid_state(state) {
                bail!("server sent invalid block change ({pos}, {})", state.raw());
            }
        }
        if let Some(delta) = &update.inventory
            && !delta.is_valid(items)
        {
            bail!("server sent invalid inventory delta");
        }
        for change in &update.entities {
            if !change.is_valid(items) {
                bail!("server sent invalid entity change");
            }
        }
        if let Some(played) = &update.played
            && !played.is_valid()
        {
            bail!("server sent non-finite player state in update");
        }
        for change in &update.players {
            if !change.is_valid(items, blocks) {
                bail!("server sent invalid player change");
            }
        }
        let columns = update
            .columns
            .iter()
            .map(|bytes| Ok(Arc::new(chunk_codec::decode(bytes, shape, blocks).context("a column from the server")?)))
            .collect::<anyhow::Result<_>>()?;

        self.replica.receive(ServerUpdate {
            tick: update.tick,
            acknowledged: update.acknowledged,
            rejected: update.rejected,
            columns,
            unloaded: update.unloaded,
            blocks: update.blocks,
            inventory: update.inventory,
            entities: update.entities,
            played: update.played,
            players: update.players,
        });
        Ok(())
    }
}
