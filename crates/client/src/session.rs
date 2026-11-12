//! The connection to a server. For single-player, the server runs on a background thread.

use anyhow::{Context, bail};
use lambda_core::{Content, WorldShape};
use lambda_protocol::{ClientEnd, ClientMessage, Poll, ServerMessage};
use lambda_server::{Command, Server, ServerConfig, ServerHandle};
use std::path::Path;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What the server told us when we joined.
pub struct Welcome {
    pub shape: WorldShape,
    pub game_time: u64,
    pub spawn: [f64; 3],
}

pub struct Session {
    conn: ClientEnd,
    /// The integrated server, if we started one.
    server: Option<(ServerHandle, JoinHandle<anyhow::Result<()>>)>,
}

impl Session {
    /// Opens (or creates) a world and starts an integrated server for it.
    pub fn singleplayer(
        content: &Content,
        dir: &Path,
        seed: Option<u64>,
        name: &str,
        load_radius: i32,
    ) -> anyhow::Result<(Self, Welcome)> {
        let (save, meta) = lambda_server::open_or_create_world(dir, seed)?;
        let config = ServerConfig { spawn_radius: 0, ..ServerConfig::default() };
        let server = Server::new(content.clone(), save, meta, config)?;
        let handle = server.handle();
        let conn = handle.connect_local();
        let thread = std::thread::Builder::new().name("server".into()).spawn(move || server.run())?;
        let mut session = Session { conn, server: Some((handle, thread)) };
        let welcome = session.join(name, load_radius)?;
        Ok((session, welcome))
    }

    fn join(&mut self, name: &str, load_radius: i32) -> anyhow::Result<Welcome> {
        self.conn.send(ClientMessage::Hello { name: name.into(), load_radius });
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.conn.poll() {
                Poll::Message(ServerMessage::Welcome { shape, game_time, spawn }) => {
                    return Ok(Welcome { shape, game_time, spawn });
                }
                Poll::Message(other) => bail!("unexpected message before welcome: {other:?}"),
                Poll::Disconnected => bail!("server closed the connection"),
                Poll::Empty if Instant::now() > deadline => bail!("timed out joining the server"),
                Poll::Empty => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    /// The next message from the server, if any. `Err` if the connection was lost.
    pub fn poll(&self) -> anyhow::Result<Option<ServerMessage>> {
        match self.conn.poll() {
            Poll::Message(m) => Ok(Some(m)),
            Poll::Empty => Ok(None),
            Poll::Disconnected => bail!("disconnected from the server"),
        }
    }

    pub fn send(&self, message: ClientMessage) {
        self.conn.send(message);
    }

    /// Sends an administrative command to the integrated server (ignored for a remote one).
    pub fn command(&self, command: Command) {
        if let Some((handle, _)) = &self.server {
            handle.send(command);
        }
    }

    /// Disconnects and, for single-player, stops the server and waits for it to save.
    pub fn close(self) -> anyhow::Result<()> {
        drop(self.conn);
        if let Some((handle, thread)) = self.server {
            handle.stop();
            thread.join().map_err(|_| anyhow::anyhow!("server thread panicked"))?.context("server shutdown")?;
        }
        Ok(())
    }
}
