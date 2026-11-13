//! The client's side of a connection: joining a server, and keeping a [`Replica`] in step with
//! it. Each tick applies what the server sent, advances the replica, and sends the player's
//! pose and actions.

use crate::link::{Delivery, Link};
use crate::protocol::{ClientMessage, ItemUpdate, PROTOCOL_VERSION, ServerMessage, Update};
use anyhow::{Context, bail};
use lambda_engine::replica::Outgoing;
use lambda_engine::{Changes, Replica};
use lambda_save::codec;
use lambda_world::Content;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The client's end of a connection.
pub type ClientLink = Link<ClientMessage, ServerMessage>;

/// How long to wait for the server to answer the hello.
const JOIN_TIMEOUT: Duration = Duration::from_secs(10);

pub struct Remote {
    replica: Replica,
    link: ClientLink,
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
                    return Ok(Self { replica, link });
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

    /// Applies an update: the world first, then which actions it includes.
    fn apply(&mut self, update: Update) -> anyhow::Result<()> {
        let r = &mut self.replica;
        for bytes in update.columns {
            let (column, _) = codec::decode(&bytes, &r.content().blocks).context("a column from the server")?;
            r.insert_column(Arc::new(column));
        }
        for pos in update.unloaded {
            r.remove_column(pos);
        }
        for (pos, state) in update.blocks {
            r.server_block(pos, state, update.acknowledged);
        }
        if let Some(inventory) = update.inventory {
            r.server_inventory(inventory, update.acknowledged);
        }
        for item in update.items {
            match item {
                ItemUpdate::Added { id, stack, body } => r.server_item(id, stack, body, update.tick),
                ItemUpdate::Moved { id, body } => r.server_item_motion(id, body, update.tick),
                ItemUpdate::Removed(id) => r.remove_item(id),
            }
        }
        for seq in update.rejected {
            r.reject(seq);
        }
        r.acknowledge(update.acknowledged);
        if let Some((client_tick, server_tick)) = update.pose_applied {
            r.pose_applied(client_tick, server_tick);
        }
        Ok(())
    }
}
