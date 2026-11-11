//! Client-side game state: the world copy, the player, the camera and time, kept in sync with
//! the server. Independent of windowing, so it can also drive off-screen rendering.

use crate::camera::Camera;
use crate::player::{MoveInput, Player};
use crate::session::{Session, Welcome};
use crate::sky::{self, Sky, SolarTime};
use crate::world::ClientWorld;
use glam::DVec3;
use lambda_core::time::TICKS_PER_SECOND;
use lambda_core::{BlockRegistry, Content};
use lambda_protocol::{ClientMessage, ServerMessage};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Time per frame spent integrating new chunks (lighting is the expensive part).
const CHUNK_TIME_BUDGET: Duration = Duration::from_millis(6);
/// Interval between position updates sent to the server.
const POSITION_INTERVAL: Duration = Duration::from_millis(100);

pub struct Game {
    session: Session,
    pub world: ClientWorld,
    pub player: Player,
    /// Follows the player's eyes; only its orientation is set from input.
    pub camera: Camera,
    /// Game time in ticks (fractional between server updates).
    pub game_time: f64,
    /// Fixed local time of day (0–1) overriding the clock, for screenshots.
    pub time_of_day_override: Option<f64>,
    /// Fixed day of the year overriding the calendar, for screenshots.
    pub day_of_year_override: Option<f64>,
    /// Messages received but not yet applied (chunk integration is time-budgeted).
    backlog: std::collections::VecDeque<ServerMessage>,
    last_position_sent: Instant,
}

impl Game {
    pub fn new(session: Session, welcome: Welcome, content: &Content) -> Self {
        let [x, y, z] = welcome.spawn;
        let player = Player::new(DVec3::new(x, y, z));
        let world = ClientWorld::new(welcome.shape, content.blocks.clone());
        let camera = Camera::new(player.eye(&world));
        Self {
            session,
            world,
            player,
            camera,
            game_time: welcome.game_time as f64,
            time_of_day_override: None,
            day_of_year_override: None,
            backlog: Default::default(),
            last_position_sent: Instant::now() - POSITION_INTERVAL,
        }
    }

    pub fn blocks(&self) -> &Arc<BlockRegistry> {
        self.world.blocks()
    }

    /// Advances by `dt` seconds: applies server messages, moves the player and camera, and
    /// reports the position to the server.
    pub fn update(&mut self, dt: f32, input: MoveInput) -> anyhow::Result<()> {
        self.game_time += dt as f64 * TICKS_PER_SECOND as f64;
        self.receive()?;
        self.player.update(dt as f64, input, self.camera.yaw, &self.world);
        self.camera.pos = self.player.eye(&self.world);
        if self.last_position_sent.elapsed() >= POSITION_INTERVAL {
            self.last_position_sent = Instant::now();
            let p = self.player.body.pos;
            self.session.send(ClientMessage::Position { x: p.x, y: p.y, z: p.z });
        }
        Ok(())
    }

    /// Whether every received message has been applied.
    pub fn is_caught_up(&self) -> bool {
        self.backlog.is_empty()
    }

    pub fn sky(&self) -> Sky {
        let shape = self.world.shape();
        let p = self.camera.pos;
        let mut time = SolarTime::at(self.game_time, p.x, shape);
        if let Some(t) = self.time_of_day_override {
            time.time_of_day = t;
        }
        if let Some(day) = self.day_of_year_override {
            time = time.with_day_of_year(day);
        }
        sky::sky(time, p.y, shape)
    }

    pub fn close(self) -> anyhow::Result<()> {
        self.session.close()
    }

    fn receive(&mut self) -> anyhow::Result<()> {
        while let Some(m) = self.session.poll()? {
            self.backlog.push_back(m);
        }
        let start = Instant::now();
        while start.elapsed() < CHUNK_TIME_BUDGET {
            let Some(m) = self.backlog.pop_front() else { break };
            match m {
                ServerMessage::Chunk(column) => self.world.insert_column(column),
                ServerMessage::UnloadChunk(pos) => self.world.remove_column(pos),
                ServerMessage::BlockChanged { pos, state } => self.world.set_block(pos, state),
                ServerMessage::Time(t) => self.game_time = t as f64,
                ServerMessage::Welcome { .. } => log::warn!("unexpected welcome"),
            }
        }
        Ok(())
    }
}
