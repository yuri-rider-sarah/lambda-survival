//! The windowed client: window, input and the frame loop.

use crate::game::Game;
use crate::player::{MoveInput, MoveMode};
use crate::render::{self, Renderer};
use rustc_hash::FxHashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, ElementState, KeyEvent, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowId};

/// Radians of rotation per pixel of mouse movement.
const MOUSE_SENSITIVITY: f32 = 0.0025;
/// Initial window size, in logical pixels.
const WINDOW_SIZE: (u32, u32) = (1280, 720);

struct Running {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: Renderer,
}

struct App {
    game: Game,
    view_distance: f32,
    running: Option<Running>,
    keys: FxHashSet<KeyCode>,
    grabbed: bool,
    last_frame: Instant,
    frames: u32,
    last_title: Instant,
    error: Option<anyhow::Error>,
    /// Set from the Ctrl+C handler.
    quit: Arc<AtomicBool>,
}

/// Opens the window and runs until it is closed. Returns the game for shutdown.
pub fn run(game: Game, view_distance: f32) -> anyhow::Result<Game> {
    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Poll);
    let quit = Arc::new(AtomicBool::new(false));
    ctrlc::set_handler({
        let quit = quit.clone();
        move || quit.store(true, Ordering::Relaxed)
    })?;
    let mut app = App {
        game,
        view_distance,
        running: None,
        keys: FxHashSet::default(),
        grabbed: false,
        last_frame: Instant::now(),
        frames: 0,
        last_title: Instant::now(),
        error: None,
        quit,
    };
    event_loop.run_app(&mut app)?;
    match app.error {
        Some(e) => {
            let _ = app.game.close();
            Err(e)
        }
        None => Ok(app.game),
    }
}

impl App {
    fn init(&mut self, event_loop: &ActiveEventLoop) -> anyhow::Result<()> {
        let attrs = Window::default_attributes()
            .with_title("Lambda Survival")
            .with_inner_size(winit::dpi::LogicalSize::new(WINDOW_SIZE.0, WINDOW_SIZE.1));
        let window = Arc::new(event_loop.create_window(attrs)?);
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let surface = instance.create_surface(window.clone())?;
        let (adapter, device, queue) = render::create_device(&instance, Some(&surface))?;
        let size = window.inner_size();
        let caps = surface.get_capabilities(&adapter);
        let format = caps.formats.iter().copied().find(|f| f.is_srgb()).unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
        };
        surface.configure(&device, &config);
        let renderer =
            Renderer::new(device, queue, format, (config.width, config.height), self.game.blocks(), self.view_distance);
        self.running = Some(Running { window, surface, config, renderer });
        Ok(())
    }

    fn set_grab(&mut self, grab: bool) {
        let Some(r) = &self.running else { return };
        if grab {
            let ok = r
                .window
                .set_cursor_grab(CursorGrabMode::Locked)
                .or_else(|_| r.window.set_cursor_grab(CursorGrabMode::Confined));
            if ok.is_err() {
                return;
            }
        } else {
            let _ = r.window.set_cursor_grab(CursorGrabMode::None);
        }
        r.window.set_cursor_visible(!grab);
        self.grabbed = grab;
    }

    fn move_input(&self) -> MoveInput {
        let axis = |pos: KeyCode, neg: KeyCode| {
            self.keys.contains(&pos) as i32 as f32 - self.keys.contains(&neg) as i32 as f32
        };
        MoveInput {
            forward: axis(KeyCode::KeyW, KeyCode::KeyS),
            right: axis(KeyCode::KeyD, KeyCode::KeyA),
            up: self.keys.contains(&KeyCode::Space),
            down: self.keys.contains(&KeyCode::ShiftLeft),
            fast: self.keys.contains(&KeyCode::ControlLeft),
        }
    }

    fn frame(&mut self) -> anyhow::Result<()> {
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        self.game.update(dt, self.move_input())?;

        let Some(r) = &mut self.running else { return Ok(()) };
        r.renderer.update(&mut self.game.world, &self.game.camera);
        let frame = match r.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                r.surface.configure(r.renderer.device(), &r.config);
                return Ok(());
            }
            _ => return Ok(()),
        };
        let view = frame.texture.create_view(&Default::default());
        let sky = self.game.sky();
        r.renderer.render(&view, &self.game.world, &self.game.camera, &sky);
        r.window.pre_present_notify();
        r.renderer.queue().present(frame);

        self.frames += 1;
        if self.last_title.elapsed().as_secs_f32() >= 1.0 {
            let p = self.game.camera.pos;
            let lat = self.game.world.shape().latitude_degrees(p.y);
            log::debug!(
                "{} fps, {} columns, {} sections, mesh queue {:?}, backlog caught up: {}",
                self.frames,
                self.game.world.column_count(),
                r.renderer.section_count(),
                r.renderer.mesh_queue(),
                self.game.is_caught_up()
            );
            r.window.set_title(&format!(
                "Lambda Survival — {} fps — ({:.0}, {:.0}, {:.0}) lat {lat:.1}°{} — {} columns, {} sections",
                self.frames,
                p.x,
                p.y,
                p.z,
                if self.game.player.mode == MoveMode::Fly { " — flying" } else { "" },
                self.game.world.column_count(),
                r.renderer.section_count(),
            ));
            self.frames = 0;
            self.last_title = Instant::now();
        }
        Ok(())
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.running.is_none()
            && let Err(e) = self.init(event_loop)
        {
            self.error = Some(e);
            event_loop.exit();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(r) = &mut self.running
                    && size.width > 0
                    && size.height > 0
                {
                    r.config.width = size.width;
                    r.config.height = size.height;
                    r.surface.configure(r.renderer.device(), &r.config);
                    r.renderer.resize((size.width, size.height));
                }
            }
            WindowEvent::KeyboardInput {
                event: KeyEvent { physical_key: PhysicalKey::Code(code), state, repeat, .. },
                ..
            } => match state {
                ElementState::Pressed => {
                    match code {
                        KeyCode::Escape => self.set_grab(false),
                        KeyCode::KeyF if !repeat => self.game.player.toggle_fly(),
                        _ => {}
                    }
                    self.keys.insert(code);
                }
                ElementState::Released => {
                    self.keys.remove(&code);
                }
            },
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Left, .. } => {
                if !self.grabbed {
                    self.set_grab(true);
                }
            }
            WindowEvent::Focused(false) => {
                self.keys.clear();
                self.set_grab(false);
            }
            WindowEvent::RedrawRequested => {
                if let Err(e) = self.frame() {
                    self.error = Some(e);
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta: (dx, dy) } = event
            && self.grabbed
        {
            self.game.camera.rotate(-dx as f32 * MOUSE_SENSITIVITY, -dy as f32 * MOUSE_SENSITIVITY);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.quit.load(Ordering::Relaxed) {
            event_loop.exit();
        }
        if let Some(r) = &self.running {
            r.window.request_redraw();
        }
    }
}
