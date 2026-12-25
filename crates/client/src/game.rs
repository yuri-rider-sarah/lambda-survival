//! The game as the interface sees it: the session (an engine of our own, or a server's), the
//! local player in it, the camera and time. Independent of windowing, so it can also drive
//! off-screen rendering.
//!
//! Each frame, the session runs as many ticks as the time that passed calls for, with the
//! player's controls as they are that frame. The camera follows the player's eyes, interpolated
//! between the last two ticks so movement looks smooth at any frame rate.

use crate::camera::Camera;
use crate::render::{HeldItem, Hud, Scene};
use crate::session::Session;
use crate::sky::{self, Sky, SolarTime};
use glam::DVec3;
use lambda_engine::inventory::InventoryAction;
use lambda_engine::player::{HandInput, MoveInput, MoveMode, Player};
use lambda_engine::{Changes, PlayerInput, World};
use lambda_world::time::TICK_DURATION;
use lambda_world::{BlockPos, Content};
use rustc_hash::FxHashMap;

/// Most ticks run in one frame; after a longer stall the game just slows down rather than
/// freezing to catch up.
const MAX_TICKS_PER_FRAME: u32 = 10;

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
    /// Follows the player's eyes; only its orientation is set from input.
    pub camera: Camera,
    /// The player's eyes at the previous tick, for interpolation.
    previous_eye: DVec3,
    /// Time not yet simulated, in seconds (less than one tick).
    accumulator: f64,
    /// What changed in the world since the renderer last looked.
    changes: Changes,
    /// Whether the player flies (a control, toggled).
    fly: bool,
    /// Fixed local time of day (0–1) overriding the clock, for screenshots.
    pub time_of_day_override: Option<f64>,
    /// Fixed day of the year overriding the calendar, for screenshots.
    pub day_of_year_override: Option<f64>,
}

impl Game {
    pub fn new(session: Session) -> Self {
        let pose = session.player().pose();
        let fly = session.player().mode() == MoveMode::Fly;
        Self {
            fly,
            session,
            camera: Camera::new(pose.eye, pose.yaw, pose.pitch),
            previous_eye: pose.eye,
            accumulator: 0.0,
            changes: Changes::default(),
            time_of_day_override: None,
            day_of_year_override: None,
        }
    }

    pub fn content(&self) -> &Content {
        self.session.content()
    }

    pub fn world(&self) -> &World {
        self.session.world()
    }

    pub fn player(&self) -> &Player {
        self.session.player()
    }

    /// Game time in ticks, fractional between ticks.
    pub fn game_time(&self) -> f64 {
        self.session.game_time() as f64 + self.accumulator / TICK_DURATION.as_secs_f64()
    }

    /// A steady clock in ticks, fractional between ticks, for animations.
    fn clock(&self) -> f64 {
        self.session.clock() as f64 + self.accumulator / TICK_DURATION.as_secs_f64()
    }

    /// Whether everything around the player has been loaded and lit.
    pub fn is_loaded(&self) -> bool {
        self.session.is_loaded()
    }

    /// Advances by `dt` seconds of real time with the player's controls as given.
    pub fn update(&mut self, dt: f32, input: FrameInput) -> anyhow::Result<()> {
        let tick = TICK_DURATION.as_secs_f64();
        self.accumulator += dt as f64 * self.session.pace();
        let due = (self.accumulator / tick) as u64;
        if due > MAX_TICKS_PER_FRAME as u64 {
            let dropped = due - MAX_TICKS_PER_FRAME as u64;
            self.session.skip_ticks(dropped);
            self.accumulator -= dropped as f64 * tick;
        }
        let mut ticks = 0;
        while self.accumulator >= tick && ticks < MAX_TICKS_PER_FRAME {
            self.accumulator -= tick;
            ticks += 1;
            self.previous_eye = self.player().eye();
            let (yaw, pitch) = (self.camera.yaw, self.camera.pitch);
            let movement = MoveInput { fly: self.fly, ..input.movement };
            let input = PlayerInput { movement, hands: input.hands, yaw, pitch };
            let changes = self.session.tick(input)?;
            self.changes.extend(changes);
        }
        self.camera.pos = self.interpolated_eye();
        Ok(())
    }

    /// What changed in the world since the last call.
    pub fn take_changes(&mut self) -> Changes {
        std::mem::take(&mut self.changes)
    }

    /// Eye position for drawing, interpolated between the last two ticks.
    fn interpolated_eye(&self) -> DVec3 {
        let alpha = self.accumulator / TICK_DURATION.as_secs_f64();
        let (previous, current) = (self.previous_eye, self.player().eye());
        let mut p = previous.lerp(current, alpha);
        // The short way round, in case a tick crossed the world seam.
        p.x = previous.x + self.world().shape().delta_x_f64(previous.x, current.x) * alpha;
        p
    }

    /// Does something with the inventory.
    pub fn inventory_action(&mut self, action: InventoryAction) {
        self.session.inventory_action(action);
    }

    /// Switches between walking and flying, from the next tick.
    pub fn toggle_flight(&mut self) {
        self.fly = !self.fly;
    }

    /// Sets whether the player flies from the next tick (used for `--pos` screenshots).
    pub fn set_flight(&mut self, fly: bool) {
        self.fly = fly;
    }

    pub fn sky(&self) -> Sky {
        let shape = self.world().shape();
        let p = self.camera.pos;
        let mut time = SolarTime::at(self.game_time(), p.x, shape);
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
        let clock = self.clock();
        let world = self.world();
        let player = self.player();
        let players = self.session.others(clock);
        // Cracks on every block being broken, deduplicated by canonical block position (taking
        // the furthest progress if multiple players break the same block simultaneously).
        let shape = world.shape();
        let breaking = players.iter().map(|(_, a)| a.pose.breaking).chain([player.breaking()]).flatten();
        let mut crack_map: FxHashMap<BlockPos, f32> = FxHashMap::default();
        for b in breaking {
            if let Some(p) = b.progress(world) {
                let pos = shape.canonical_block(b.pos);
                crack_map.entry(pos).and_modify(|cur| *cur = cur.max(p)).or_insert(p);
            }
        }
        let cracks = crack_map.into_iter().collect();
        let mut scene =
            Scene { items: self.session.items(), players, selection: None, cracks, held: None, hud: None, clock };
        if interface == Interface::Hidden {
            return scene;
        }
        let inventory = player.inventory();
        scene.held = inventory.held().map(|stack| HeldItem { item: stack.item, swing: player.swing() });
        scene.selection = player.target().map(|hit| world.shape().canonical_block(hit.pos));
        let screen = match interface {
            Interface::Inventory { mouse } => Some(mouse),
            _ => None,
        };
        scene.hud = Some(Hud { inventory, screen });
        scene
    }

    /// Saves the world and stops the engine, or leaves the server.
    pub fn close(self) -> anyhow::Result<()> {
        self.session.close()
    }
}
