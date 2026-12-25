//! Running without a window: loading the view and capturing it to a file.

use crate::game::{Game, Interface};
use crate::render::{self, Renderer};
use anyhow::bail;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Consecutive settled polls required before capturing.
const SETTLE_POLLS: u32 = 3;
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
pub fn screenshot(mut game: Game, view_distance: f32, shot: Shot) -> anyhow::Result<Game> {
    let quit = Arc::new(AtomicBool::new(false));
    let _ = ctrlc::set_handler({
        let quit = quit.clone();
        move || quit.store(true, Ordering::Relaxed)
    });
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let (_, device, queue) = render::create_device(&instance, None)?;
    let size = shot.size;
    let mut renderer = Renderer::new(device, queue, render::screenshot::FORMAT, size, game.content(), view_distance);
    let start = Instant::now();
    let mut settled_polls = 0u32;
    loop {
        if quit.load(Ordering::Relaxed) {
            let _ = game.close();
            bail!("interrupted while waiting for view to load");
        }
        game.update(1.0 / 60.0, Default::default())?;
        let changes = game.take_changes();
        renderer.update(game.world(), &changes, &game.camera);
        let ready = game.is_loaded() && renderer.is_idle() && renderer.view_ready(game.world(), &game.camera);
        if ready {
            settled_polls += 1;
            if settled_polls >= SETTLE_POLLS {
                break;
            }
        } else {
            settled_polls = 0;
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
        game.world().loaded_count(),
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
    render::screenshot::capture(&mut renderer, game.world(), &game.camera, &sky, &scene, shot.path)?;
    Ok(game)
}
