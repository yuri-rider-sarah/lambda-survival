//! The client's side of a connection: joining a server, and keeping a [`Replica`] in step with
//! it. Each tick applies what the server sent, advances the replica, and sends the player's
//! pose and actions.

use crate::link::{Delivery, Link};
use crate::protocol::{ClientMessage, PROTOCOL_VERSION, ServerMessage, Update};
use anyhow::{Context, bail};
use lambda_engine::replica::{Outgoing, ServerUpdate};
use lambda_engine::{Changes, Replica};
use lambda_save::codec;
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
    /// When the client's clock read `clock_start`; it keeps pace with real time from there,
    /// as the server's does.
    clock_epoch: Instant,
    clock_start: u64,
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
        link.send(Delivery::Reliable, &hello);
        let deadline = Instant::now() + JOIN_TIMEOUT;
        loop {
            match link.poll().context("joining")? {
                Some(ServerMessage::Welcome { shape, tick, player, record }) => {
                    log::info!("joined as {name}");
                    let replica = Replica::new(content, shape, tick, player, name, &record);
                    return Ok(Self { replica, link, clock_epoch: Instant::now(), clock_start: tick });
                }
                Some(ServerMessage::Refused(reason)) => bail!("the server refused: {reason}"),
                Some(ServerMessage::Update(_)) => bail!("the server sent an update before welcoming us"),
                None if Instant::now() > deadline => bail!("the server didn't answer"),
                None => std::thread::sleep(Duration::from_millis(2)),
            }
        }
    }

    pub fn replica(&self) -> &Replica {
        &self.replica
    }

    pub fn replica_mut(&mut self) -> &mut Replica {
        &mut self.replica
    }

    /// Applies what the server sent, advances one tick and tells the server what the player did.
    /// Returns what changed in the world. Fails if the connection is lost.
    pub fn tick(&mut self) -> anyhow::Result<Changes> {
        self.keep_pace();
        self.receive()?;
        let changes = self.replica.tick();
        self.flush();
        Ok(changes)
    }

    /// Sends what the replica queued (also call after acting between ticks, to send at once).
    pub fn flush(&mut self) {
        for outgoing in self.replica.take_outgoing() {
            let (delivery, message) = match outgoing {
                Outgoing::Pose { tick, pose } => (Delivery::Unreliable, ClientMessage::Pose { tick, pose }),
                Outgoing::Action { seq, tick, action } => {
                    (Delivery::Reliable, ClientMessage::Action { seq, tick, action })
                }
            };
            self.link.send(delivery, &message);
        }
    }

    /// Skips the client's clock ahead if it fell behind real time (the game stalled, or dropped
    /// ticks to catch up), so it keeps pace with the server's and the lead stays put.
    fn keep_pace(&mut self) {
        let due = self.clock_start + (self.clock_epoch.elapsed().as_nanos() / TICK_DURATION.as_nanos()) as u64;
        let behind = due.saturating_sub(self.replica.clock());
        if behind > MAX_CLOCK_LAG {
            log::debug!("skipping {behind} ticks to keep pace with the server");
            self.replica.skip_ticks(behind);
        }
    }

    fn receive(&mut self) -> anyhow::Result<()> {
        while let Some(message) = self.link.poll().context("connection to the server")? {
            match message {
                ServerMessage::Update(update) => self.apply(*update)?,
                ServerMessage::Refused(reason) => bail!("the server closed the connection: {reason}"),
                ServerMessage::Welcome { .. } => bail!("the server welcomed us twice"),
            }
        }
        Ok(())
    }

    /// Hands an update to the replica, decoding its columns.
    fn apply(&mut self, update: Update) -> anyhow::Result<()> {
        let blocks = &self.replica.content().blocks;
        let columns = update
            .columns
            .iter()
            .map(|bytes| Ok(Arc::new(codec::decode(bytes, blocks).context("a column from the server")?.0)))
            .collect::<anyhow::Result<_>>()?;
        self.replica.apply(ServerUpdate {
            tick: update.tick,
            acknowledged: update.acknowledged,
            rejected: update.rejected,
            columns,
            unloaded: update.unloaded,
            blocks: update.blocks,
            inventory: update.inventory,
            items: update.items,
            pose_applied: update.pose_applied,
            players: update.players,
        });
        Ok(())
    }
}
