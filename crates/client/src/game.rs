//! The game as the interface sees it: the engine, the local player in it, the camera and time.
//! Independent of windowing, so it can also drive off-screen rendering.
//!
//! Each frame, the engine runs as many ticks as the time that passed calls for, with the
//! player's controls as they are that frame. The camera follows the player's eyes, interpolated
//! between the last two ticks so movement looks smooth at any frame rate.

use crate::camera::Camera;
use crate::render::{HeldItem, Hud, Scene, Selection};
use crate::sky::{self, Sky, SolarTime};
use glam::DVec3;
use lambda_engine::inventory::InventoryAction;
use lambda_engine::player::{HandInput, MoveInput, MoveMode, Player};
use lambda_engine::{Changes, Command, Engine, PlayerId, PlayerInput, World};
use lambda_world::Content;
use lambda_world::time::TICK_DURATION;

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
    engine: Engine,
    player: PlayerId,
    /// Follows the player's eyes; only its orientation is set from input.
    pub camera: Camera,
    /// The player's eyes at the previous tick, for interpolation.
    previous_eye: DVec3,
    /// Time not yet simulated, in seconds (less than one tick).
    accumulator: f64,
    /// What changed in the world since the renderer last looked.
    changes: Changes,
    /// Fixed local time of day (0–1) overriding the clock, for screenshots.
    pub time_of_day_override: Option<f64>,
    /// Fixed day of the year overriding the calendar, for screenshots.
    pub day_of_year_override: Option<f64>,
}

impl Game {
    /// Plays as `player` in `engine`.
    pub fn new(engine: Engine, player: PlayerId) -> Self {
        let pose = engine.player(player).expect("player in the game").pose();
        Self {
            engine,
            player,
            camera: Camera::new(pose.eye, pose.yaw, pose.pitch),
            previous_eye: pose.eye,
            accumulator: 0.0,
            changes: Changes::default(),
            time_of_day_override: None,
            day_of_year_override: None,
        }
    }

    pub fn content(&self) -> &Content {
        self.engine.content()
    }

    pub fn world(&self) -> &World {
        self.engine.world()
    }

    pub fn player(&self) -> &Player {
        self.engine.player(self.player).expect("player in the game")
    }

    fn player_mut(&mut self) -> &mut Player {
        self.engine.player_mut(self.player).expect("player in the game")
    }

    /// Game time in ticks, fractional between ticks.
    pub fn game_time(&self) -> f64 {
        self.engine.game_time() as f64 + self.accumulator / TICK_DURATION.as_secs_f64()
    }

    /// Whether everything around the player has been loaded and lit.
    pub fn is_loaded(&self) -> bool {
        self.engine.is_idle()
    }

    /// Advances by `dt` seconds of real time with the player's controls as given.
    pub fn update(&mut self, dt: f32, input: FrameInput) -> anyhow::Result<()> {
        let tick = TICK_DURATION.as_secs_f64();
        self.accumulator += dt as f64;
        let mut ticks = 0;
        while self.accumulator >= tick {
            self.accumulator -= tick;
            ticks += 1;
            if ticks > MAX_TICKS_PER_FRAME {
                self.accumulator = 0.0;
                break;
            }
            self.previous_eye = self.player().eye();
            let (yaw, pitch) = (self.camera.yaw, self.camera.pitch);
            let input = PlayerInput { movement: input.movement, hands: input.hands, yaw, pitch };
            self.engine.set_input(self.player, input);
            let changes = self.engine.tick()?;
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
        if let Err(refusal) = self.engine.inventory_action(self.player, action) {
            log::debug!("inventory action {action:?} refused: {refusal}");
        }
    }

    pub fn toggle_flight(&mut self) {
        let player = self.player_mut();
        let mode = if player.mode() == MoveMode::Fly { MoveMode::Walk } else { MoveMode::Fly };
        player.set_mode(mode);
    }

    /// Moves the player so their eyes are at `eye`, in the given movement mode.
    pub fn place_eye(&mut self, eye: DVec3, mode: MoveMode) {
        let player = self.player_mut();
        player.set_mode(mode);
        player.place_eye(eye);
        self.previous_eye = eye;
        self.camera.pos = eye;
    }

    /// Runs an administrative command.
    pub fn execute(&mut self, command: Command) -> anyhow::Result<()> {
        self.engine.execute(command)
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
        let mut scene = Scene {
            loose_items: self.engine.loose_items(),
            selection: None,
            held: None,
            hud: None,
            game_time: self.game_time(),
        };
        if interface == Interface::Hidden {
            return scene;
        }
        let player = self.player();
        let inventory = player.inventory();
        scene.held = inventory.held().map(|stack| HeldItem { item: stack.item, swing: player.swing() });
        let world = self.world();
        scene.selection = player.target().map(|hit| {
            let pos = world.shape().canonical_block(hit.pos);
            Selection { pos, breaking: player.breaking(world).filter(|&(p, _)| p == pos).map(|(_, f)| f) }
        });
        let screen = match interface {
            Interface::Inventory { mouse } => Some(mouse),
            _ => None,
        };
        scene.hud = Some(Hud { inventory, screen });
        scene
    }

    /// Saves the world and stops the engine.
    pub fn close(self) -> anyhow::Result<()> {
        self.engine.shutdown()
    }
}
