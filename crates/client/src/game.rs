//! Client-side game state: the world copy, the player (body, hands and inventory), loose items,
//! the camera and time, kept in sync with the server. Independent of windowing, so it can also
//! drive off-screen rendering.

use crate::backlog::Backlog;
use crate::camera::Camera;
use crate::hands::{HandInput, Hands};
use crate::inventory::LocalInventory;
use crate::loose_items::LooseItems;
use crate::player::{MoveInput, Player};
use crate::render::{HeldItem, Hud, Scene, Selection};
use crate::session::{Session, Welcome};
use crate::sky::{self, Sky, SolarTime};
use crate::world::ClientWorld;
use glam::DVec3;
use lambda_core::Content;
use lambda_core::inventory::InventoryAction;
use lambda_core::time::TICKS_PER_SECOND;
use lambda_protocol::{ClientMessage, Pose, ServerMessage};
use std::time::{Duration, Instant};

/// Time per frame spent integrating new chunks (lighting is the expensive part).
const CHUNK_TIME_BUDGET: Duration = Duration::from_millis(6);
/// Interval between pose updates sent to the server (besides those sent with actions).
const POSE_INTERVAL: Duration = Duration::from_millis(100);

/// How much of the interface to show.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Interface {
    /// Only the world (screenshots).
    Hidden,
    /// Crosshair, hotbar, held item, the block aimed at.
    Playing,
    /// The inventory screen too, with the mouse at this point (screen pixels).
    Inventory { mouse: (f32, f32) },
}

/// The player's controls for one frame.
#[derive(Copy, Clone, Debug, Default)]
pub struct FrameInput {
    pub movement: MoveInput,
    pub hands: HandInput,
}

pub struct Game {
    session: Session,
    content: Content,
    pub world: ClientWorld,
    pub player: Player,
    pub hands: Hands,
    pub inventory: LocalInventory,
    pub loose_items: LooseItems,
    /// Follows the player's eyes; only its orientation is set from input.
    pub camera: Camera,
    /// Game time in ticks (fractional between server updates).
    pub game_time: f64,
    /// Fixed local time of day (0–1) overriding the clock, for screenshots.
    pub time_of_day_override: Option<f64>,
    /// Fixed day of the year overriding the calendar, for screenshots.
    pub day_of_year_override: Option<f64>,
    /// Messages received but not yet applied (column integration is time-budgeted).
    backlog: Backlog,
    last_pose_sent: Instant,
}

impl Game {
    pub fn new(session: Session, welcome: Welcome, content: &Content) -> Self {
        let [x, y, z] = welcome.spawn;
        let player = Player::new(DVec3::new(x, y, z));
        let world = ClientWorld::new(welcome.shape, content.blocks.clone());
        let camera = Camera::new(player.eye(&world));
        Self {
            session,
            content: content.clone(),
            world,
            player,
            hands: Hands::default(),
            inventory: LocalInventory::default(),
            loose_items: LooseItems::default(),
            camera,
            game_time: welcome.game_time as f64,
            time_of_day_override: None,
            day_of_year_override: None,
            backlog: Default::default(),
            last_pose_sent: Instant::now() - POSE_INTERVAL,
        }
    }

    pub fn content(&self) -> &Content {
        &self.content
    }

    /// Advances by `dt` seconds: applies server messages, moves the player and camera, uses the
    /// player's hands, and keeps the server informed.
    pub fn update(&mut self, dt: f32, input: FrameInput) -> anyhow::Result<()> {
        self.game_time += dt as f64 * TICKS_PER_SECOND as f64;
        self.receive()?;
        self.player.update(dt as f64, input.movement, self.camera.yaw, &self.world);
        self.camera.pos = self.player.eye(&self.world);
        let held_block = self.inventory.get().held().and_then(|s| self.content.items.get(s.item).block());
        let actions =
            self.hands.update(dt as f64, input.hands, &self.camera, &self.world, &self.player.body, held_block);
        for action in actions {
            self.send_action(action);
        }
        if self.last_pose_sent.elapsed() >= POSE_INTERVAL {
            self.send_pose();
        }
        Ok(())
    }

    /// Does something with the inventory (predicted at once, and sent to the server).
    pub fn inventory_action(&mut self, action: InventoryAction) {
        let message = self.inventory.act(action, &self.content.items);
        self.send_action(message);
    }

    /// Sends an action, after the pose it was taken from.
    fn send_action(&mut self, message: ClientMessage) {
        self.send_pose();
        self.session.send(message);
    }

    fn send_pose(&mut self) {
        self.last_pose_sent = Instant::now();
        let body = &self.player.body;
        let (yaw, pitch) = (self.camera.yaw, self.camera.pitch);
        self.session.send(ClientMessage::Pose(Pose {
            feet: body.pos,
            body: body.state,
            eye: self.camera.pos,
            yaw,
            pitch,
        }));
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

    /// What to draw besides the world.
    pub fn scene(&self, interface: Interface) -> Scene<'_> {
        let mut scene =
            Scene { loose_items: &self.loose_items, selection: None, held: None, hud: None, game_time: self.game_time };
        if interface == Interface::Hidden {
            return scene;
        }
        let inventory = self.inventory.get();
        scene.held = inventory.held().map(|stack| HeldItem { item: stack.item, swing: self.hands.swing() });
        scene.selection = self.hands.target().map(|hit| Selection {
            pos: hit.pos,
            breaking: self.hands.breaking(&self.world).filter(|&(pos, _)| pos == hit.pos).map(|(_, f)| f),
        });
        let screen = match interface {
            Interface::Inventory { mouse } => Some(mouse),
            _ => None,
        };
        scene.hud = Some(Hud { inventory, screen });
        scene
    }

    pub fn close(self) -> anyhow::Result<()> {
        self.session.close()
    }

    fn receive(&mut self) -> anyhow::Result<()> {
        while let Some(m) = self.session.poll()? {
            if let Some(m) = self.backlog.admit(m) {
                self.apply(m);
            }
        }
        let start = Instant::now();
        while start.elapsed() < CHUNK_TIME_BUDGET {
            let Some(m) = self.backlog.pop() else { break };
            self.apply(m);
        }
        Ok(())
    }

    fn apply(&mut self, message: ServerMessage) {
        match message {
            ServerMessage::Chunk(column) => self.world.insert_column(column),
            ServerMessage::UnloadChunk(pos) => self.world.remove_column(pos),
            ServerMessage::BlockChanged { pos, state } => self.world.set_block(pos, state),
            ServerMessage::Time(t) => self.game_time = t as f64,
            ServerMessage::Inventory { seq, inventory } => self.inventory.confirm(seq, *inventory, &self.content.items),
            ServerMessage::ItemAdded { id, stack, pos } => self.loose_items.add(id, stack, pos),
            ServerMessage::ItemMoved { id, pos } => self.loose_items.moved(id, pos),
            ServerMessage::ItemRemoved(id) => self.loose_items.remove(id),
            ServerMessage::Welcome { .. } => log::warn!("unexpected welcome"),
        }
    }
}
