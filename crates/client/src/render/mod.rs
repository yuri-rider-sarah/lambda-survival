//! Rendering: the world, items and the interface into any colour target (a window surface or
//! an off-screen texture).
//!
//! - [`textures`]: block, item and other textures, decoded into a texture array.
//! - [`models`]: per-state face textures and render layers.
//! - `padded`: snapshots of sections with their borders, for meshing.
//! - [`mesh`]: CPU meshing of sections; [`meshing`] runs it on worker threads.
//! - [`terrain`]: section meshes on the GPU, scheduling and drawing.
//! - `item_models`: what items look like (cubes and extruded sprites).
//! - `figures`: what other players look like (box figures).
//! - `model_pass`: drawing models: loose items, other players and what they hold, and the
//!   item in the player's hand.
//! - `selection`: the outline of the block aimed at, and cracks on blocks being broken.
//! - `ui`: the interface (hotbar, inventory screen).
//! - `sky_pass`: the sky background.
//! - `underwater`: the water around the camera, for the underwater view.
//! - [`screenshot`]: off-screen rendering to PNG.

mod buffer;
mod figures;
mod item_models;
pub mod mesh;
pub mod meshing;
mod model_pass;
pub mod models;
mod padded;
pub mod screenshot;
mod selection;
mod sky_pass;
pub mod terrain;
pub mod textures;
mod ui;
mod underwater;

pub use model_pass::HeldItem;
pub use ui::Hud;

use crate::camera::Camera;
use crate::sky::Sky;
use figures::Figures;
use item_models::ItemModels;
use lambda_engine::entities::{EntityId, LooseItem};
use lambda_engine::player::Appearance;
use lambda_engine::{Changes, PlayerId, World};
use lambda_world::block::LIGHT_STEPS;
use lambda_world::{BlockPos, BlockRegistry, BlockState, Content};
use model_pass::ModelPass;
use models::BlockModels;
use selection::SelectionPass;
use sky_pass::SkyPass;
use std::sync::Arc;
use terrain::Terrain;
use textures::TextureSet;
use ui::UiPass;
use underwater::WaterView;

pub const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Fog thickens from fully clear to fully opaque over this distance, ending at the view
/// distance: at most 4 chunks (blocks)...
const FOG_MAX_DEPTH: f32 = 4.0 * lambda_world::coords::CHUNK_SIZE as f32;
/// ...and at most this fraction of the view distance, for short view distances.
const FOG_MAX_DEPTH_FRACTION: f32 = 0.5;

/// Per-frame shader globals; layout matches `Globals` in `shaders/common.wgsl`.
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    sun: [f32; 4],
    pole: [f32; 4],
    sun_color: [f32; 4],
    sunlight: [f32; 4],
    ambient: [f32; 4],
    zenith: [f32; 4],
    horizon: [f32; 4],
    glow: [f32; 4],
    fog: [f32; 4],
    water: [f32; 4],
    water_light: [f32; 4],
}

/// What to draw besides the terrain and sky.
pub struct Scene<'a> {
    pub items: Vec<(EntityId, &'a LooseItem)>,
    /// Other players.
    pub players: Vec<(PlayerId, Appearance)>,
    /// The block aimed at.
    pub selection: Option<BlockPos>,
    /// Blocks being broken (by anyone), and how far along (0–1).
    pub cracks: Vec<(BlockPos, f32)>,
    pub held: Option<HeldItem>,
    /// The interface, if shown.
    pub hud: Option<Hud<'a>>,
    /// A steady clock (ticks) for animations (not the game time, which can jump in multiplayer).
    pub clock: f64,
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    size: (u32, u32),
    depth: wgpu::TextureView,
    globals: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    sky: SkyPass,
    terrain: Terrain,
    models: ModelPass,
    selection: SelectionPass,
    ui: UiPass,
    /// Distance at which terrain is fully hidden by fog.
    view_distance: f32,
    /// Light levels water absorbs per block (see `shaders/water.wgsl`).
    water_absorption: f32,
}

impl Renderer {
    pub fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        format: wgpu::TextureFormat,
        size: (u32, u32),
        content: &Content,
        view_distance: f32,
    ) -> Self {
        let blocks = &content.blocks;
        let textures = TextureSet::load();
        let models = Arc::new(BlockModels::new(blocks, &textures));
        let item_models = Arc::new(ItemModels::new(&content.items, blocks, &models, &textures));
        let texture_view = upload_textures(&device, &queue, &textures);
        let skins = TextureSet::load_skins();
        let skin_view = upload_textures(&device, &queue, &skins);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("blocks"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: std::num::NonZeroU64::new(std::mem::size_of::<Globals>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals"),
            layout: &bind_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&texture_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&skin_view) },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("main"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });

        let common = include_str!("shaders/common.wgsl");
        let water = include_str!("shaders/water.wgsl");
        let shader = |name: &str, src: &str| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(name),
                source: wgpu::ShaderSource::Wgsl(format!("{common}\n{water}\n{src}").into()),
            })
        };
        let terrain_shader = shader("terrain", include_str!("shaders/terrain.wgsl"));
        let sky_shader = shader("sky", include_str!("shaders/sky.wgsl"));
        let models_shader = shader("models", include_str!("shaders/models.wgsl"));
        let selection_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("selection"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/selection.wgsl").into()),
        });
        let sky = SkyPass::new(&device, &layout, &sky_shader, format);
        let terrain = Terrain::new(&device, &layout, &terrain_shader, format, models);
        let figures = Figures::new(&skins);
        let models = ModelPass::new(&device, &layout, &models_shader, format, item_models.clone(), figures);
        let crack_layer = textures.layer("misc/breaking");
        let selection = SelectionPass::new(&device, &layout, &selection_shader, format, crack_layer);
        let ui = UiPass::new(&device, &queue, format, &texture_view, item_models, content.items.clone());
        let depth = depth_view(&device, size);
        let water_absorption = liquid_absorption(blocks);
        Self {
            device,
            queue,
            size,
            depth,
            globals,
            bind_group,
            sky,
            terrain,
            models,
            selection,
            ui,
            view_distance,
            water_absorption,
        }
    }

    fn fog_depth(&self) -> f32 {
        FOG_MAX_DEPTH.min(self.view_distance * FOG_MAX_DEPTH_FRACTION)
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn resize(&mut self, size: (u32, u32)) {
        if size != self.size && size.0 > 0 && size.1 > 0 {
            self.size = size;
            self.depth = depth_view(&self.device, size);
        }
    }

    /// Whether all known changes have been meshed and uploaded.
    pub fn is_idle(&self) -> bool {
        self.terrain.is_idle()
    }

    /// Whether every in-bounds chunk within the view distance of `camera` is meshable.
    pub fn view_ready(&self, world: &World, camera: &Camera) -> bool {
        self.terrain.view_ready(world, camera, self.view_distance)
    }

    pub fn section_count(&self) -> usize {
        self.terrain.section_count()
    }

    /// (pending, in flight) meshing jobs.
    pub fn mesh_queue(&self) -> (usize, usize) {
        self.terrain.queue_stats()
    }

    /// Takes in what changed in the world since the last update: schedules meshing and uploads
    /// finished meshes.
    pub fn update(&mut self, world: &World, changes: &Changes, camera: &Camera) {
        self.terrain.changed(world, changes);
        self.terrain.update(&self.device, &self.queue, world, camera);
    }

    /// Renders a frame into `target`.
    pub fn render(&mut self, target: &wgpu::TextureView, world: &World, camera: &Camera, sky: &Sky, scene: &Scene) {
        let aspect = self.size.0 as f32 / self.size.1 as f32;
        let view_proj = camera.view_proj(aspect);
        let water = WaterView::at(world, camera.pos);
        let globals = Globals {
            view_proj: view_proj.to_cols_array_2d(),
            inv_view_proj: view_proj.inverse().to_cols_array_2d(),
            sun: sky.sun_dir.extend(0.0).to_array(),
            pole: sky.pole.extend(sky.sun_half_size).to_array(),
            sun_color: sky.sun_color.extend(0.0).to_array(),
            sunlight: sky.sunlight.extend(0.0).to_array(),
            ambient: sky.ambient.extend(0.0).to_array(),
            zenith: sky.zenith.extend(1.0).to_array(),
            horizon: sky.horizon.extend(1.0).to_array(),
            glow: sky.glow.extend(0.0).to_array(),
            fog: [self.view_distance - self.fog_depth(), self.view_distance, 0.0, 0.0],
            water: water.globals(),
            water_light: water.light_globals(self.water_absorption),
        };
        self.queue.write_buffer(&self.globals, 0, bytemuck::bytes_of(&globals));
        self.terrain.prepare(&self.device, &self.queue, world, camera, view_proj, self.view_distance);
        self.models.prepare(&self.device, &self.queue, world, camera, scene);
        self.selection.prepare(&self.device, &self.queue, world, camera, scene.selection, &scene.cracks);
        self.ui.prepare(&self.device, &self.queue, self.size, scene.hud.as_ref());

        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = begin_pass(&mut encoder, "main", target, true, Some(&self.depth));
            pass.set_bind_group(0, &self.bind_group, &[]);
            self.terrain.draw_opaque(&mut pass);
            self.models.draw_world_opaque(&mut pass);
            self.selection.draw_cracks(&mut pass);
            // Sky draws after opaque geometry at reversed-Z infinity (z = 0, Equal) so early-Z
            // rejects occluded sky pixels.
            self.sky.draw(&mut pass);
            self.terrain.draw_translucent(&mut pass);
            self.models.draw_world_translucent(&mut pass);
            self.selection.draw_outline(&mut pass);
        }
        {
            // The held item is drawn over everything (with the depth buffer cleared), so it
            // doesn't sink into walls.
            let mut pass = begin_pass(&mut encoder, "held item", target, false, Some(&self.depth));
            pass.set_bind_group(0, &self.bind_group, &[]);
            self.models.draw_held(&mut pass);
        }
        self.ui.draw(&mut begin_pass(&mut encoder, "ui", target, false, None));
        self.queue.submit([encoder.finish()]);
    }
}

/// Light levels water absorbs per block (explicit lookup by name, falling back to any liquid).
fn liquid_absorption(blocks: &BlockRegistry) -> f32 {
    let water = blocks
        .type_by_name("water")
        .map(|id| blocks.block_type(id).default_state())
        .or_else(|| (0..blocks.state_count()).map(|i| BlockState::from_raw(i as u16)).find(|&s| blocks.is_liquid(s)));
    water.map_or(0.0, |s| blocks.light_absorption(s) as f32 / LIGHT_STEPS as f32)
}

/// A render pass into `target`, cleared to black or drawing over what's there, with a cleared
/// depth buffer if one is given.
fn begin_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    label: &str,
    target: &wgpu::TextureView,
    clear: bool,
    depth: Option<&wgpu::TextureView>,
) -> wgpu::RenderPass<'a> {
    let load = if clear { wgpu::LoadOp::Clear(wgpu::Color::BLACK) } else { wgpu::LoadOp::Load };
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
        })],
        depth_stencil_attachment: depth.map(|view| wgpu::RenderPassDepthStencilAttachment {
            view,
            depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Discard }),
            stencil_ops: None,
        }),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

fn depth_view(device: &wgpu::Device, (w, h): (u32, u32)) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("depth"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

/// Uploads a texture set as a texture array.
fn upload_textures(device: &wgpu::Device, queue: &wgpu::Queue, set: &TextureSet) -> wgpu::TextureView {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("textures"),
        size: wgpu::Extent3d { width: set.size(), height: set.size(), depth_or_array_layers: set.len() },
        mip_level_count: set.mip_levels(),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (layer, mips) in set.mips.iter().enumerate() {
        for (level, pixels) in mips.iter().enumerate() {
            let size = set.size() >> level;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: level as u32,
                    origin: wgpu::Origin3d { x: 0, y: 0, z: layer as u32 },
                    aspect: wgpu::TextureAspect::All,
                },
                pixels,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size * 4), rows_per_image: Some(size) },
                wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
            );
        }
    }
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

/// Creates a GPU device, compatible with `surface` if given.
pub fn create_device(
    instance: &wgpu::Instance,
    surface: Option<&wgpu::Surface<'_>>,
) -> anyhow::Result<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: surface,
        ..Default::default()
    }))?;
    log::info!("GPU: {} ({:?})", adapter.get_info().name, adapter.get_info().backend);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("device"),
        required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
        ..Default::default()
    }))?;
    Ok((adapter, device, queue))
}
