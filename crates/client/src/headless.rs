//! Running without a window: loading the view and capturing it to a file.

use crate::game::{Game, Interface};
use crate::player::MoveMode;
use crate::render::{self, Renderer};
use lambda_core::ChunkPos;
use lambda_core::coords::CHUNK_SHIFT;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long the view must stay fully loaded before capturing.
const SETTLE_TIME: Duration = Duration::from_millis(300);
/// Capture anyway after this long.
const LOAD_TIMEOUT: Duration = Duration::from_secs(120);
/// Pause between update steps while waiting.
const POLL_INTERVAL: Duration = Duration::from_millis(2);

/// What to capture.
pub struct Shot<'a> {
    pub path: &'a Path,
    pub size: (u32, u32),
    /// Show the interface (hotbar, held item, block aimed at).
    pub hud: bool,
    /// Show the inventory screen (implies `hud`), with the mouse in the middle.
    pub inventory: bool,
}

/// Waits until the view around the camera has loaded and been meshed, then captures a frame.
pub fn screenshot(mut game: Game, load_radius: i32, view_distance: f32, shot: Shot) -> anyhow::Result<Game> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let (_, device, queue) = render::create_device(&instance, None)?;
    let size = shot.size;
    let mut renderer = Renderer::new(device, queue, render::screenshot::FORMAT, size, game.content(), view_distance);
    // Columns the server will send: the view disc, clipped at the polar walls.
    let r = load_radius;
    let shape = game.world.shape();
    let center_y = (game.camera.pos.y.floor() as i32) >> CHUNK_SHIFT;
    let expected = (-r..=r)
        .flat_map(|y| (-r..=r).map(move |x| (x, y)))
        .filter(|&(x, y)| x * x + y * y <= r * r && shape.contains_chunk(ChunkPos::new(0, center_y + y)))
        .count();
    // Hold the camera where it was placed.
    game.player.mode = MoveMode::Fly;
    let start = Instant::now();
    let mut quiet_since = Instant::now();
    loop {
        game.update(1.0 / 60.0, Default::default())?;
        renderer.update(&mut game.world, &game.camera);
        let settled = game.world.column_count() >= expected && game.is_caught_up() && renderer.is_idle();
        if !settled {
            quiet_since = Instant::now();
        }
        if quiet_since.elapsed() > SETTLE_TIME {
            break;
        }
        if start.elapsed() > LOAD_TIMEOUT {
            log::warn!("view did not finish loading; capturing anyway");
            break;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    log::info!(
        "captured after {:.1?}: {} columns, {} sections",
        start.elapsed(),
        game.world.column_count(),
        renderer.section_count()
    );
    let sky = game.sky();
    let interface = if shot.inventory {
        Interface::Inventory { mouse: (size.0 as f32 / 2.0, size.1 as f32 / 2.0) }
    } else if shot.hud {
        Interface::Playing
    } else {
        Interface::Hidden
    };
    let scene = game.scene(interface);
    render::screenshot::capture(&mut renderer, &game.world, &game.camera, &sky, &scene, shot.path)?;
    Ok(game)
}
