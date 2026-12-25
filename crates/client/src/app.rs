//! The windowed client: window, input events and the frame loop.
//!
//! While playing, the mouse is captured: it turns the view, its buttons break and place blocks.
//! The inventory screen releases it: it then points, and its buttons move stacks around.

use crate::game::{FrameInput, Game, Interface};
use crate::input::{Action, Controls, Input};
use crate::render::{self, Renderer};
use crate::ui::Layout;
use lambda_engine::inventory::{COLUMNS, Click, InventoryAction};
use lambda_engine::player::{HandInput, MoveInput, MoveMode};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::PhysicalKey;
use winit::window::{CursorGrabMode, Window, WindowId};

/// Radians of rotation per pixel of mouse movement.
const MOUSE_SENSITIVITY: f32 = 0.0025;
/// Initial window size, in logical pixels.
const WINDOW_SIZE: (u32, u32) = (1280, 720);
/// Trackpad pixel-scroll distance per hotbar step.
const PIXEL_SCROLL_STEP: f64 = 24.0;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum InputMode {
    /// Mouse captured for looking, breaking, and placing.
    Playing,
    /// Mouse released (e.g. Escape pressed or focus lost); left-click recaptures.
    Released,
    /// Inventory screen open; mouse moves stacks, gameplay keys are ignored.
    Inventory,
}

struct Running {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: Renderer,
    minimized: bool,
}

struct App {
    game: Game,
    view_distance: f32,
    running: Option<Running>,
    controls: Controls,
    mode: InputMode,
    /// Mouse pointer position in the window (pixels).
    mouse: (f32, f32),
    /// Fractional trackpad pixel scroll accumulator.
    scroll_accum: f64,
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
        controls: Controls::default(),
        mode: InputMode::Released,
        mouse: (0.0, 0.0),
        scroll_accum: 0.0,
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
        let renderer = Renderer::new(
            device,
            queue,
            format,
            (config.width, config.height),
            self.game.content(),
            self.view_distance,
        );
        let minimized = size.width == 0 || size.height == 0;
        self.running = Some(Running { window, surface, config, renderer, minimized });
        // Reset frame timers so GPU initialization doesn't count as a huge first-frame delta.
        let now = Instant::now();
        self.last_frame = now;
        self.last_title = now;
        Ok(())
    }

    fn set_cursor_grab(&self, grab: bool) -> bool {
        let Some(r) = &self.running else { return false };
        if grab {
            let ok = r
                .window
                .set_cursor_grab(CursorGrabMode::Locked)
                .or_else(|_| r.window.set_cursor_grab(CursorGrabMode::Confined));
            if ok.is_err() {
                return false;
            }
        } else {
            let _ = r.window.set_cursor_grab(CursorGrabMode::None);
        }
        r.window.set_cursor_visible(!grab);
        true
    }

    fn set_mode(&mut self, next: InputMode) {
        if next == self.mode {
            return;
        }
        let prev = self.mode;
        match next {
            InputMode::Playing => {
                if prev == InputMode::Inventory {
                    self.game.inventory_action(InventoryAction::Close);
                }
                if self.set_cursor_grab(true) {
                    self.mode = InputMode::Playing;
                } else {
                    self.mode = InputMode::Released;
                }
            }
            InputMode::Released => {
                if prev == InputMode::Inventory {
                    self.game.inventory_action(InventoryAction::Close);
                }
                self.set_cursor_grab(false);
                self.mode = InputMode::Released;
            }
            InputMode::Inventory => {
                // Nothing keeps moving or digging while the screen is open.
                self.controls.release_all();
                self.set_cursor_grab(false);
                self.mode = InputMode::Inventory;
                // Centre the pointer where the crosshair was (if the platform allows warping).
                if let Some(r) = &self.running {
                    let size = r.window.inner_size();
                    let centre = winit::dpi::PhysicalPosition::new(size.width as f64 / 2.0, size.height as f64 / 2.0);
                    if r.window.set_cursor_position(centre).is_ok() {
                        self.mouse = (centre.x as f32, centre.y as f32);
                    }
                }
            }
        }
    }

    fn frame_input(&self) -> FrameInput {
        if self.mode == InputMode::Inventory {
            return FrameInput::default();
        }
        let c = &self.controls;
        FrameInput {
            movement: MoveInput {
                forward: c.axis(Action::Forward, Action::Back),
                right: c.axis(Action::Right, Action::Left),
                vertical: c.up_down(),
                fast: c.held(Action::Fast),
                // (Flight is toggled; the game keeps track.)
                ..MoveInput::default()
            },
            hands: HandInput { breaking: c.held(Action::Break), placing: c.held(Action::Place) },
        }
    }

    fn interface(&self) -> Interface {
        if self.mode == InputMode::Inventory { Interface::Inventory { mouse: self.mouse } } else { Interface::Playing }
    }

    /// An action's key or button went down.
    fn pressed(&mut self, action: Action) {
        if self.mode == InputMode::Inventory {
            if matches!(action, Action::ReleaseMouse | Action::Inventory) {
                self.set_mode(InputMode::Playing);
            }
            return;
        }
        if let Some(slot) = action.hotbar_slot() {
            self.game.inventory_action(InventoryAction::Select(slot));
            return;
        }
        match action {
            Action::ReleaseMouse => self.set_mode(InputMode::Released),
            Action::ToggleFlight => self.game.toggle_flight(),
            Action::Inventory => self.set_mode(InputMode::Inventory),
            Action::Drop => {
                let whole_stack = self.controls.held(Action::Fast);
                self.game.inventory_action(InventoryAction::DropHeld { whole_stack });
            }
            _ => {}
        }
    }

    /// A click in the inventory screen: on a slot, or outside the panel to throw the carried
    /// stack away.
    fn click_inventory(&mut self, button: MouseButton) {
        let button = match button {
            MouseButton::Left => Click::Primary,
            MouseButton::Right => Click::Secondary,
            _ => return,
        };
        let Some(r) = &self.running else { return };
        let size = r.window.inner_size();
        let layout = Layout::new((size.width, size.height));
        let action = match layout.slot_at(self.mouse) {
            Some(slot) => InventoryAction::Click { slot: slot as u8, button },
            None if !layout.panel().contains(self.mouse) => {
                InventoryAction::DropCursor { whole_stack: button == Click::Primary }
            }
            None => return,
        };
        self.game.inventory_action(action);
    }

    /// The mouse wheel steps through the hotbar (an empty hand selects the first or last slot).
    fn scroll_hotbar(&mut self, steps: i32) {
        if steps == 0 || self.mode != InputMode::Playing {
            return;
        }
        let n = COLUMNS as i32;
        let next = match self.game.player().inventory().selected() {
            Some(s) => (s as i32 - steps).rem_euclid(n),
            None if steps > 0 => n - 1,
            None => 0,
        };
        self.game.inventory_action(InventoryAction::Select(Some(next as u8)));
    }

    fn reconfigure_surface(r: &mut Running) {
        let size = r.window.inner_size();
        if size.width == 0 || size.height == 0 {
            r.minimized = true;
            return;
        }
        r.minimized = false;
        r.config.width = size.width;
        r.config.height = size.height;
        r.surface.configure(r.renderer.device(), &r.config);
        r.renderer.resize((size.width, size.height));
    }

    fn frame(&mut self) -> anyhow::Result<()> {
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        self.game.update(dt, self.frame_input())?;

        let interface = self.interface();
        let Some(r) = &mut self.running else { return Ok(()) };
        if r.minimized {
            return Ok(());
        }
        let changes = self.game.take_changes();
        r.renderer.update(self.game.world(), &changes, &self.game.camera);
        let (frame, suboptimal) = match r.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) => (f, false),
            wgpu::CurrentSurfaceTexture::Suboptimal(f) => (f, true),
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                Self::reconfigure_surface(r);
                return Ok(());
            }
            _ => return Ok(()),
        };
        let view = frame.texture.create_view(&Default::default());
        let sky = self.game.sky();
        let scene = self.game.scene(interface);
        r.renderer.render(&view, self.game.world(), &self.game.camera, &sky, &scene);
        r.window.pre_present_notify();
        r.renderer.queue().present(frame);
        if suboptimal {
            Self::reconfigure_surface(r);
        }

        self.frames += 1;
        let elapsed = self.last_title.elapsed().as_secs_f32();
        if elapsed >= 1.0 {
            let fps = (self.frames as f32 / elapsed).round() as u32;
            let p = self.game.camera.pos;
            let world = self.game.world();
            let lat = world.shape().latitude_degrees(p.y);
            log::debug!(
                "{fps} fps, {} columns ({} unlit), {} sections, mesh queue {:?}",
                world.loaded_count(),
                world.unlit_count(),
                r.renderer.section_count(),
                r.renderer.mesh_queue(),
            );
            r.window.set_title(&format!(
                "Lambda Survival — {fps} fps — ({:.0}, {:.0}, {:.0}) lat {lat:.1}°{} — {} columns, {} sections",
                p.x,
                p.y,
                p.z,
                if self.game.player().mode() == MoveMode::Fly { " — flying" } else { "" },
                world.loaded_count(),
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
                if let Some(r) = &mut self.running {
                    if size.width == 0 || size.height == 0 {
                        r.minimized = true;
                        event_loop.set_control_flow(ControlFlow::Wait);
                    } else {
                        r.minimized = false;
                        event_loop.set_control_flow(ControlFlow::Poll);
                        r.config.width = size.width;
                        r.config.height = size.height;
                        r.surface.configure(r.renderer.device(), &r.config);
                        r.renderer.resize((size.width, size.height));
                    }
                }
            }
            WindowEvent::KeyboardInput {
                event: KeyEvent { physical_key: PhysicalKey::Code(code), state, .. }, ..
            } => match state {
                ElementState::Pressed => {
                    if let Some(action) = self.controls.press(Input::Key(code)) {
                        self.pressed(action);
                    }
                }
                ElementState::Released => self.controls.release(Input::Key(code)),
            },
            WindowEvent::MouseInput { state: ElementState::Pressed, button, .. } => match self.mode {
                InputMode::Inventory => self.click_inventory(button),
                InputMode::Released => {
                    // This click only captures the mouse.
                    if button == MouseButton::Left {
                        self.set_mode(InputMode::Playing);
                    }
                }
                InputMode::Playing => {
                    if let Some(action) = self.controls.press(Input::Mouse(button)) {
                        self.pressed(action);
                    }
                }
            },
            WindowEvent::MouseInput { state: ElementState::Released, button, .. } => {
                self.controls.release(Input::Mouse(button));
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if self.mode != InputMode::Playing {
                    return;
                }
                let steps = match delta {
                    MouseScrollDelta::LineDelta(_, y) => {
                        self.scroll_accum = 0.0;
                        if y == 0.0 { 0 } else { y.signum() as i32 }
                    }
                    MouseScrollDelta::PixelDelta(p) => {
                        self.scroll_accum += p.y;
                        let steps = (self.scroll_accum / PIXEL_SCROLL_STEP) as i32;
                        self.scroll_accum -= steps as f64 * PIXEL_SCROLL_STEP;
                        steps
                    }
                };
                self.scroll_hotbar(steps);
            }
            WindowEvent::CursorMoved { position, .. } => self.mouse = (position.x as f32, position.y as f32),
            WindowEvent::Focused(false) => {
                self.controls.release_all();
                if self.mode == InputMode::Playing {
                    self.set_mode(InputMode::Released);
                }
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
            && self.mode == InputMode::Playing
        {
            self.game.camera.rotate(-dx as f32 * MOUSE_SENSITIVITY, -dy as f32 * MOUSE_SENSITIVITY);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.quit.load(Ordering::Relaxed) {
            event_loop.exit();
        }
        if let Some(r) = &self.running
            && !r.minimized
        {
            r.window.request_redraw();
        }
    }
}
