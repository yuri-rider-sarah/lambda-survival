//! Drawing models lit like terrain: loose items lying in the world, other players (see
//! `figures`) and what they hold, and the item in the player's hand.
//!
//! Vertices are built on the CPU each frame (there are few), camera-relative, each model lit
//! with the light levels of the block it is in (like terrain, see `shaders/models.wgsl`).

use super::Scene;
use super::figures::{Figures, Hand};
use super::item_models::{ItemModel, ItemModels, ModelQuad};
use super::textures::Atlas;
use crate::camera::Camera;
use glam::{DVec3, Mat3, Quat, Vec3};
use lambda_engine::World;
use lambda_engine::physics::PLAYER_HEIGHT;
use lambda_engine::physics::{BlockSource, ITEM_HALF_SIZE};
use lambda_engine::world::MAX_LIGHT;
use lambda_world::time::TICKS_PER_SECOND;
use lambda_world::{BlockPos, ItemId};
use std::f32::consts::{PI, TAU};
use std::ops::Range;
use std::sync::Arc;

/// Size of a loose block in the world: its physics box.
const LOOSE_BLOCK_SIZE: f32 = 2.0 * ITEM_HALF_SIZE as f32;
/// Size of a loose flat item (a sprite stands taller than the physics box).
const LOOSE_SPRITE_SIZE: f32 = 0.4;
/// Loose items turn about the vertical and bob up and down, so they catch the eye: turns per
/// second, bob height (blocks) and bobs per second.
const LOOSE_SPIN_RATE: f32 = 0.25;
const LOOSE_BOB_HEIGHT: f32 = 0.05;
const LOOSE_BOB_RATE: f32 = 0.4;
/// How far away loose items are still drawn (blocks): small things vanish long before the
/// terrain does.
const LOOSE_VIEW_DISTANCE: f64 = 64.0;
/// How far away other players are still drawn (blocks).
const FIGURE_VIEW_DISTANCE: f64 = 256.0;
/// Size of an item in another player's hand: a block, and a flat item.
const FIGURE_HELD_BLOCK_SIZE: f32 = 0.25;
const FIGURE_HELD_SPRITE_SIZE: f32 = 0.45;
/// A flat item in another player's hand points this far (radians) from along the arm towards
/// the front of the hand, like a tool held out, and is held this fraction of its size below its
/// middle.
const FIGURE_HELD_SPRITE_TILT: f32 = 2.0;
const FIGURE_HELD_SPRITE_GRIP: f32 = 0.3;
/// Deepest water above an item looked through for its depth (blocks).
const MAX_WATER_SEARCH: i32 = 64;

/// The held item, in view space (x right, y forward, z up, metres from the eyes): where it sits
/// at rest, and its size for blocks and for flat items.
const HELD_OFFSET: Vec3 = Vec3::new(0.6, 1.0, -0.42);
const HELD_BLOCK_SIZE: f32 = 0.35;
const HELD_SPRITE_SIZE: f32 = 0.5;
/// A held block is turned this far about the vertical (radians), so two sides show: it sits
/// about 30° right of the view axis, so its left side faces the eye at about 30° and its right
/// side at about 60°.
const HELD_BLOCK_TURN: f32 = PI / 6.0;
/// A held flat item is turned this far about the vertical and leaned this far back (radians),
/// like a tool held in the right hand.
const HELD_SPRITE_TURN: f32 = -0.5;
const HELD_SPRITE_LEAN: f32 = 0.35;
/// A swing of the arm: how far the item dips forward (radians) and drops (metres) at its
/// deepest point.
const SWING_ANGLE: f32 = 0.9;
const SWING_DROP: f32 = 0.18;

/// Set in a vertex's layer when it is a layer of the skin array rather than the block array
/// (`SKIN_LAYER` in `shaders/models.wgsl`).
const SKIN_LAYER: u32 = 1 << 16;

/// Vertex of `shaders/models.wgsl`.
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct ItemVertex {
    pos: [f32; 3],
    uv: [f32; 2],
    normal: [f32; 3],
    levels: [f32; 2],
    water_depth: f32,
    layer: u32,
}

/// The item in the player's hand.
#[derive(Copy, Clone, Debug)]
pub struct HeldItem {
    pub item: ItemId,
    /// How far through a swing of the arm (0–1), if swinging.
    pub swing: Option<f32>,
}

pub struct ModelPass {
    pipeline: wgpu::RenderPipeline,
    models: Arc<ItemModels>,
    figures: Figures,
    buffer: wgpu::Buffer,
    capacity: usize,
    /// Vertices of the models in the world, and of the held item.
    world: Range<u32>,
    held: Range<u32>,
}

impl ModelPass {
    pub fn new(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        shader: &wgpu::ShaderModule,
        format: wgpu::TextureFormat,
        models: Arc<ItemModels>,
        figures: Figures,
    ) -> Self {
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("models"),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<ItemVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x3, 1 => Float32x2, 2 => Float32x3, 3 => Float32x2, 4 => Float32, 5 => Uint32
                    ],
                })],
            },
            // Sprites are seen from both sides; models are small, so culling saves little.
            primitive: wgpu::PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: super::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let capacity = 4096;
        Self { pipeline, models, figures, buffer: vertex_buffer(device, capacity), capacity, world: 0..0, held: 0..0 }
    }

    /// Builds this frame's vertices.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        world: &World,
        camera: &Camera,
        scene: &Scene,
    ) {
        let mut vertices = Vec::new();
        let shape = world.shape();
        let seconds = (scene.clock / TICKS_PER_SECOND as f64) as f32;
        for (_, item) in scene.loose_items.iter() {
            let pos = item.pos();
            let rel = DVec3::new(shape.delta_x_f64(camera.pos.x, pos.x), pos.y - camera.pos.y, pos.z - camera.pos.z);
            if rel.length_squared() > LOOSE_VIEW_DISTANCE * LOOSE_VIEW_DISTANCE {
                continue;
            }
            let size = match self.models.get(item.stack.item) {
                ItemModel::Cube { .. } => LOOSE_BLOCK_SIZE,
                ItemModel::Sprite { .. } => LOOSE_SPRITE_SIZE,
            };
            // Spread the animations out so items lying together don't move in step.
            let phase = (item.seed().wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) as f32 / (1u64 << 24) as f32 * TAU;
            let spin = Quat::from_rotation_z(seconds * LOOSE_SPIN_RATE * TAU + phase);
            let bob = LOOSE_BOB_HEIGHT * (0.5 + 0.5 * (seconds * LOOSE_BOB_RATE * TAU + phase).sin());
            let center = rel.as_vec3() + Vec3::Z * (size / 2.0 + bob);
            let light = Lighting::at(world, pos + DVec3::Z * ITEM_HALF_SIZE);
            self.push_model(&mut vertices, item.stack.item, Mat3::from_quat(spin) * size, center, light);
        }
        self.push_figures(&mut vertices, world, camera, scene);
        let world_end = vertices.len() as u32;
        if let Some(held) = scene.held {
            let (transform, offset) = held_transform(camera, self.models.get(held.item), held.swing);
            let light = Lighting::at(world, camera.pos);
            self.push_model(&mut vertices, held.item, transform, offset, light);
        }
        self.world = 0..world_end;
        self.held = world_end..vertices.len() as u32;
        if vertices.len() > self.capacity {
            self.capacity = vertices.len().next_power_of_two();
            self.buffer = vertex_buffer(device, self.capacity);
        }
        queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(&vertices));
    }

    /// Other players, and what they hold.
    fn push_figures(&mut self, out: &mut Vec<ItemVertex>, world: &World, camera: &Camera, scene: &Scene) {
        let shape = world.shape();
        let seconds = scene.clock / TICKS_PER_SECOND as f64;
        self.figures.retain(|id| scene.players.iter().any(|(p, _)| *p == id));
        for (id, appearance) in &scene.players {
            let feet = appearance.pose.feet;
            let rel = DVec3::new(shape.delta_x_f64(camera.pos.x, feet.x), feet.y - camera.pos.y, feet.z - camera.pos.z);
            if rel.length_squared() > FIGURE_VIEW_DISTANCE * FIGURE_VIEW_DISTANCE {
                continue;
            }
            let light = Lighting::at(world, feet + DVec3::Z * (PLAYER_HEIGHT / 2.0));
            let (parts, hand) = self.figures.pose(*id, appearance, camera.pos, seconds, shape);
            for part in parts {
                push_quads(out, part.quads, part.linear, part.offset, light);
            }
            if let Some(item) = appearance.held {
                let (linear, offset) = self.held_by_figure(item, &hand);
                self.push_model(out, item, linear, offset, light);
            }
        }
    }

    /// Where an item in a figure's hand is: its linear transform and position.
    fn held_by_figure(&self, item: ItemId, hand: &Hand) -> (Mat3, Vec3) {
        match self.models.get(item) {
            ItemModel::Cube { .. } => (hand.rotation * FIGURE_HELD_BLOCK_SIZE, hand.pos),
            ItemModel::Sprite { .. } => {
                // Edge-on to the front, pointing out from the hand.
                let turn = hand.rotation
                    * Mat3::from_rotation_x(-FIGURE_HELD_SPRITE_TILT)
                    * Mat3::from_rotation_z(std::f32::consts::FRAC_PI_2);
                let up = turn * Vec3::Z;
                let size = FIGURE_HELD_SPRITE_SIZE;
                (turn * size, hand.pos + up * size * FIGURE_HELD_SPRITE_GRIP)
            }
        }
    }

    /// An item's model, transformed by `linear` and moved to `offset` (camera-relative).
    fn push_model(&self, out: &mut Vec<ItemVertex>, item: ItemId, linear: Mat3, offset: Vec3, light: Lighting) {
        push_quads(out, self.models.quads(item), linear, offset, light);
    }

    /// Draws the models in the world (in the main pass, with the terrain).
    pub fn draw_world<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        self.draw(pass, self.world.clone());
    }

    /// Draws the held item (in its own pass, over everything, with a cleared depth buffer).
    pub fn draw_held<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        self.draw(pass, self.held.clone());
    }

    fn draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, range: Range<u32>) {
        if range.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_vertex_buffer(0, self.buffer.slice(..));
        pass.draw(range, 0..1);
    }
}

/// Two triangles per quad, transformed by `linear` and moved to `offset` (camera-relative).
fn push_quads(out: &mut Vec<ItemVertex>, quads: &[ModelQuad], linear: Mat3, offset: Vec3, light: Lighting) {
    for quad in quads {
        let normal = (linear * quad.normal).normalize();
        let vertex = |c: usize| ItemVertex {
            pos: (linear * quad.corners[c] + offset).to_array(),
            uv: quad.uvs[c].to_array(),
            normal: normal.to_array(),
            levels: light.levels,
            water_depth: light.water_depth,
            layer: match quad.atlas {
                Atlas::Blocks => quad.layer as u32,
                Atlas::Skins => quad.layer as u32 | SKIN_LAYER,
            },
        };
        out.extend([0, 1, 2, 2, 3, 0].map(vertex));
    }
}

/// The light on a model: the light engine's levels where it is, and how deep in water.
#[derive(Copy, Clone)]
struct Lighting {
    /// Sky and block light (0–1).
    levels: [f32; 2],
    /// Depth below a liquid's surface (blocks), or -1 out of liquids.
    water_depth: f32,
}

impl Lighting {
    fn at(world: &World, pos: DVec3) -> Self {
        let cell = BlockPos::new(pos.x.floor() as i32, pos.y.floor() as i32, pos.z.floor() as i32);
        let packed = world.light(cell);
        let max = MAX_LIGHT as f32;
        let levels = [(packed >> 8) as f32 / max, (packed & 0xFF) as f32 / max];
        let blocks = world.blocks();
        let is_liquid = |p: BlockPos| world.block_at(p).is_some_and(|s| blocks.is_liquid(s));
        let water_depth = if is_liquid(cell) {
            let surface = (1..=MAX_WATER_SEARCH).map(|dz| cell.offset(0, 0, dz)).find(|&p| !is_liquid(p));
            surface.map_or(MAX_WATER_SEARCH as f64, |p| p.z as f64 - pos.z) as f32
        } else {
            -1.0
        };
        Self { levels, water_depth }
    }
}

/// The held item's linear transform (model space to camera-relative world space) and position.
fn held_transform(camera: &Camera, model: ItemModel, swing: Option<f32>) -> (Mat3, Vec3) {
    // View space: x right, y forward, z up.
    let forward = camera.forward();
    let right = forward.cross(Vec3::Z).normalize();
    let up = right.cross(forward);
    let view = Mat3::from_cols(right, forward, up);

    let local = match model {
        ItemModel::Cube { .. } => Mat3::from_rotation_z(HELD_BLOCK_TURN) * HELD_BLOCK_SIZE,
        ItemModel::Sprite { .. } => {
            Mat3::from_rotation_z(HELD_SPRITE_TURN) * Mat3::from_rotation_x(HELD_SPRITE_LEAN) * HELD_SPRITE_SIZE
        }
    };
    // A swing dips the item forward and down along a half sine.
    let dip = swing.map_or(0.0, |s| (s.clamp(0.0, 1.0) * PI).sin());
    let swing_rotation = Mat3::from_rotation_x(-SWING_ANGLE * dip);
    let offset = HELD_OFFSET - Vec3::Z * SWING_DROP * dip;
    (view * swing_rotation * local, view * offset)
}

fn vertex_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("item vertices"),
        size: (capacity * std::mem::size_of::<ItemVertex>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
