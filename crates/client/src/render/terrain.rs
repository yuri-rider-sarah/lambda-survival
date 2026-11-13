//! Terrain on the GPU: section meshes, their scheduling, and drawing.
//!
//! Which sections need (re)meshing follows from the engine's [`Changes`]. A section is meshed
//! only when its column and all 8 neighbouring columns are lit, so each column is marked once,
//! when it becomes meshable, after all the light that can reach it from its neighbours has
//! arrived.
//!
//! Each section's vertices are drawn with a per-instance origin relative to the camera, so
//! coordinates stay small (and the X wrap-around is invisible).

use super::mesh::{SectionMesh, Vertex};
use super::meshing::MeshWorkers;
use super::models::BlockModels;
use super::padded::{MAX_WATER_DEPTH, padded_section};
use crate::camera::Camera;
use glam::{Mat4, Vec3, Vec4};
use lambda_engine::physics::BlockSource;
use lambda_engine::{Changes, World};
use lambda_world::coords::{CHUNK_SIZE, MIN_Z, SECTION_VOLUME};
use lambda_world::{BlockPos, BlockState, ChunkPos, SectionPos};
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;
use wgpu::util::DeviceExt;

/// Most quads a section can have (every other block solid).
const MAX_QUADS: u32 = SECTION_VOLUME as u32 * 3;
/// Sections snapshotted and sent for meshing per frame at most (snapshots cost ~0.1 ms).
const MESH_SUBMITS_PER_FRAME: usize = 48;
/// Meshing jobs queued or running at most; enough to keep the workers busy between frames.
const MAX_IN_FLIGHT: usize = 96;

pub const LAYER_COUNT: usize = 3;

/// Columns loaded beyond the view radius so that everything within it can be meshed.
///
/// A column is meshed only once its 8 neighbours are loaded (up to √2 chunks further out), and
/// columns are selected by the distance between chunk centres, which can differ from block
/// distances by up to √2/2 chunks at each end. 2 + √2 ≈ 2.83 rounds up to 3.
pub const LOAD_MARGIN: i32 = 3;

struct GpuSection {
    /// Vertex buffer and quad count per render layer.
    layers: [Option<(wgpu::Buffer, u32)>; LAYER_COUNT],
}

struct Draw {
    pos: SectionPos,
    instance: u32,
    distance: f32,
}

pub struct Terrain {
    pipelines: [wgpu::RenderPipeline; LAYER_COUNT],
    index_buffer: wgpu::Buffer,
    instance_buffer: wgpu::Buffer,
    instance_capacity: usize,
    sections: FxHashMap<SectionPos, GpuSection>,
    /// Latest submitted version per section; older results are discarded.
    versions: FxHashMap<SectionPos, u64>,
    next_version: u64,
    pending: FxHashSet<SectionPos>,
    in_flight: usize,
    workers: MeshWorkers,
    draws: Vec<Draw>,
}

impl Terrain {
    pub fn new(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        shader: &wgpu::ShaderModule,
        format: wgpu::TextureFormat,
        models: Arc<BlockModels>,
    ) -> Self {
        let pipeline = |fs: &str, blend: Option<wgpu::BlendState>, depth_write: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fs),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[
                        Some(wgpu::VertexBufferLayout {
                            array_stride: std::mem::size_of::<Vertex>() as u64,
                            step_mode: wgpu::VertexStepMode::Vertex,
                            attributes: &wgpu::vertex_attr_array![0 => Uint32x2],
                        }),
                        Some(wgpu::VertexBufferLayout {
                            array_stride: 16,
                            step_mode: wgpu::VertexStepMode::Instance,
                            attributes: &wgpu::vertex_attr_array![1 => Float32x3],
                        }),
                    ],
                },
                primitive: wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Back), ..Default::default() },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: super::DEPTH_FORMAT,
                    depth_write_enabled: Some(depth_write),
                    depth_compare: Some(wgpu::CompareFunction::Greater),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipelines = [
            pipeline("fs_solid", None, true),
            pipeline("fs_cutout", None, true),
            pipeline("fs_translucent", Some(wgpu::BlendState::ALPHA_BLENDING), false),
        ];

        let indices: Vec<u32> = (0..MAX_QUADS).flat_map(|q| [0, 1, 2, 2, 3, 0].map(|i| q * 4 + i)).collect();
        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("quad indices"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let instance_capacity = 4096;
        Self {
            pipelines,
            index_buffer,
            instance_buffer: instance_buffer(device, instance_capacity),
            instance_capacity,
            sections: FxHashMap::default(),
            versions: FxHashMap::default(),
            next_version: 0,
            pending: FxHashSet::default(),
            in_flight: 0,
            workers: MeshWorkers::new(models),
            draws: Vec::new(),
        }
    }

    /// Whether no meshing work is pending or in progress.
    pub fn is_idle(&self) -> bool {
        self.pending.is_empty() && self.in_flight == 0
    }

    pub fn section_count(&self) -> usize {
        self.sections.len()
    }

    /// (pending, in flight) meshing jobs.
    pub fn queue_stats(&self) -> (usize, usize) {
        (self.pending.len(), self.in_flight)
    }

    /// Notes which sections need remeshing after the world changed.
    pub fn changed(&mut self, world: &World, changes: &Changes) {
        self.pending.extend(changes.sections.iter().copied());
        let shape = world.shape();
        for change in &changes.blocks {
            // Meshes record the depth of water above each face, so water further down may
            // change.
            let below = change.pos.offset(0, 0, -1);
            if world.block_at(below).is_some_and(|s| world.blocks().is_liquid(s)) {
                let lowest = (below.z - MAX_WATER_DEPTH as i32).max(MIN_Z);
                // One position per section in the range (plus the lowest).
                for z in (lowest..=below.z).rev().step_by(CHUNK_SIZE as usize).chain([lowest]) {
                    SectionPos::for_each_touching(shape, BlockPos::new(below.x, below.y, z), |s| {
                        self.pending.insert(s);
                    });
                }
            }
        }
        // Columns next to a newly lit one may have just become meshable (they needed it).
        for &pos in &changes.lit {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let p = shape.canonical_chunk(ChunkPos::new(pos.x + dx, pos.y + dy));
                    if !is_meshable(world, p) {
                        continue;
                    }
                    let Some(column) = world.chunk(p) else { continue };
                    for (i, s) in column.sections().iter().enumerate() {
                        if s.as_uniform() != Some(BlockState::AIR) {
                            self.pending.insert(SectionPos { chunk: p, index: i as u8 });
                        }
                    }
                }
            }
        }
    }

    /// Schedules remeshing of changed sections, uploads finished meshes and drops meshes of
    /// unloaded columns.
    pub fn update(&mut self, device: &wgpu::Device, world: &World, camera: &Camera) {
        self.sections.retain(|pos, _| world.is_lit(pos.chunk));
        self.versions.retain(|pos, _| world.is_lit(pos.chunk));

        for done in self.workers.poll().collect::<Vec<_>>() {
            self.in_flight -= 1;
            if self.versions.get(&done.pos) != Some(&done.version) {
                continue;
            }
            if done.mesh.is_empty() {
                self.sections.remove(&done.pos);
            } else {
                self.sections.insert(done.pos, upload(device, &done.mesh));
            }
        }

        if self.pending.is_empty() || self.in_flight >= MAX_IN_FLIGHT {
            return;
        }
        let shape = world.shape();
        let camera_section = section_center_distance_key(camera, shape);
        let mut candidates: Vec<SectionPos> = self.pending.iter().copied().collect();
        candidates.sort_by_key(|&p| camera_section(p));
        let mut submitted = 0;
        for pos in candidates {
            if submitted == MESH_SUBMITS_PER_FRAME || self.in_flight >= MAX_IN_FLIGHT {
                break;
            }
            self.pending.remove(&pos);
            if !is_meshable(world, pos.chunk) {
                continue; // will be marked again once its neighbourhood is lit
            }
            let version = self.next_version;
            self.next_version += 1;
            self.versions.insert(pos, version);
            self.workers.submit(padded_section(world, pos), version);
            self.in_flight += 1;
            submitted += 1;
        }
    }

    /// Culls sections against the view and uploads per-section origins.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        world: &World,
        camera: &Camera,
        view_proj: Mat4,
    ) {
        let shape = world.shape();
        let planes = frustum_planes(view_proj);
        let size = CHUNK_SIZE as f32;
        let cam_chunk_x = (camera.pos.x.floor() as i32) >> lambda_world::coords::CHUNK_SHIFT;
        let mut origins: Vec<[f32; 4]> = Vec::with_capacity(self.sections.len());
        self.draws.clear();
        for &pos in self.sections.keys() {
            // Camera-relative origin, taking the shortest way around the cylinder.
            let dx_chunks = shape.delta_chunk_x(cam_chunk_x, pos.chunk.x);
            let x = ((cam_chunk_x + dx_chunks) as f64 * size as f64 - camera.pos.x) as f32;
            let y = (pos.chunk.y as f64 * size as f64 - camera.pos.y) as f32;
            let z = ((MIN_Z + pos.index as i32 * CHUNK_SIZE) as f64 - camera.pos.z) as f32;
            let min = Vec3::new(x, y, z);
            if !aabb_visible(&planes, min, min + Vec3::splat(size)) {
                continue;
            }
            let center = min + Vec3::splat(size / 2.0);
            self.draws.push(Draw { pos, instance: origins.len() as u32, distance: center.length() });
            origins.push([x, y, z, 0.0]);
        }
        if origins.len() > self.instance_capacity {
            self.instance_capacity = origins.len().next_power_of_two();
            self.instance_buffer = instance_buffer(device, self.instance_capacity);
        }
        queue.write_buffer(&self.instance_buffer, 0, bytemuck::cast_slice(&origins));
        // Front to back helps early depth rejection; translucent sections are drawn in reverse.
        self.draws.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    }

    /// Draws the solid and cutout layers, front to back.
    pub fn draw_opaque<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        for layer in 0..LAYER_COUNT - 1 {
            self.draw_layer(pass, layer, self.draws.iter());
        }
    }

    /// Draws the translucent layer, back to front.
    pub fn draw_translucent<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        self.draw_layer(pass, LAYER_COUNT - 1, self.draws.iter().rev());
    }

    fn draw_layer<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, layer: usize, draws: impl Iterator<Item = &'a Draw>) {
        pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_vertex_buffer(1, self.instance_buffer.slice(..));
        pass.set_pipeline(&self.pipelines[layer]);
        for d in draws {
            if let Some((buffer, quads)) = &self.sections[&d.pos].layers[layer] {
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw_indexed(0..quads * 6, 0, d.instance..d.instance + 1);
            }
        }
    }
}

/// Whether a column's mesh can be built: it and its eight neighbours are lit (positions beyond
/// the polar walls count as lit).
fn is_meshable(world: &World, pos: ChunkPos) -> bool {
    let shape = world.shape();
    (-1..=1).all(|dy| {
        (-1..=1).all(|dx| {
            let p = shape.canonical_chunk(ChunkPos::new(pos.x + dx, pos.y + dy));
            !shape.contains_chunk(p) || world.is_lit(p)
        })
    })
}

fn instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("section origins"),
        size: (capacity * 16) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn upload(device: &wgpu::Device, mesh: &SectionMesh) -> GpuSection {
    GpuSection {
        layers: std::array::from_fn(|i| {
            let v = &mesh.layers[i];
            (!v.is_empty()).then(|| {
                let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("section"),
                    contents: bytemuck::cast_slice(v),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                (buffer, (v.len() / 4) as u32)
            })
        }),
    }
}

/// Sort key: squared distance in sections from the camera, wrap-aware.
fn section_center_distance_key(camera: &Camera, shape: lambda_world::WorldShape) -> impl Fn(SectionPos) -> i64 {
    let s = CHUNK_SIZE as f64;
    let cx = (camera.pos.x / s).floor() as i32;
    let cy = (camera.pos.y / s).floor() as i32;
    let cz = ((camera.pos.z - MIN_Z as f64) / s).floor() as i32;
    move |p| {
        let dx = shape.delta_chunk_x(cx, p.chunk.x) as i64;
        let dy = (p.chunk.y - cy) as i64;
        let dz = (p.index as i32 - cz) as i64;
        dx * dx + dy * dy + dz * dz
    }
}

/// Left, right, bottom and top clip planes (the reversed infinite projection has no useful
/// far plane, and the near plane is negligible).
fn frustum_planes(m: Mat4) -> [Vec4; 4] {
    let (r0, r1, r3) = (m.row(0), m.row(1), m.row(3));
    [r3 + r0, r3 - r0, r3 + r1, r3 - r1]
}

fn aabb_visible(planes: &[Vec4; 4], min: Vec3, max: Vec3) -> bool {
    planes.iter().all(|p| {
        let v = Vec3::new(
            if p.x >= 0.0 { max.x } else { min.x },
            if p.y >= 0.0 { max.y } else { min.y },
            if p.z >= 0.0 { max.z } else { min.z },
        );
        p.truncate().dot(v) + p.w >= 0.0
    })
}

#[cfg(test)]
#[path = "terrain_tests.rs"]
mod tests;
