//! Terrain on the GPU: section meshes, their scheduling, and drawing.
//!
//! Which sections need (re)meshing follows from the engine's [`Changes`]. A section is meshed
//! only when its column and all 8 neighbouring columns are lit, so each column is marked once,
//! when it becomes meshable, after all the light that can reach it from its neighbours has
//! arrived.
//!
//! Each section's vertices are drawn with a per-instance origin relative to the camera, so
//! coordinates stay small (and the X wrap-around is invisible).

use super::buffer::DynamicBuffer;
use super::mesh::{SectionMesh, Vertex};
use super::meshing::MeshWorkers;
use super::models::BlockModels;
use super::padded::{MAX_WATER_DEPTH, padded_section};
use crate::camera::Camera;
use glam::{Mat4, Vec3, Vec4};
use lambda_engine::physics::BlockSource;
use lambda_engine::{Changes, World};
use lambda_world::coords::{CHUNK_SHIFT, CHUNK_SIZE, MIN_Z};
use lambda_world::{BlockPos, BlockState, ChunkPos, SectionPos};
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;
use wgpu::util::DeviceExt;

/// Initial capacity (in quads) of the shared quad index buffer; grows lazily if any section
/// exceeds it.
const INITIAL_INDEX_QUADS: u32 = 16_384;
/// Vertices per sub-allocated GPU vertex arena slab (262,144 vertices = 2 MiB per slab).
const ARENA_SLAB_VERTICES: u32 = 262_144;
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

/// A sub-allocation inside a [`VertexArena`] slab.
#[derive(Copy, Clone)]
struct ArenaSlice {
    slab: u32,
    offset: u32,
    len: u32,
    quads: u32,
}

struct Slab {
    buffer: wgpu::Buffer,
    /// Free `(offset, len)` ranges in vertices, kept sorted by `offset` and coalesced on free.
    free: Vec<(u32, u32)>,
}

/// Sub-allocating vertex arena for one render layer so sections share a handful of GPU buffers
/// instead of allocating one `wgpu::Buffer` per section.
#[derive(Default)]
struct VertexArena {
    slabs: Vec<Slab>,
}

impl VertexArena {
    fn alloc(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, vertices: &[Vertex]) -> ArenaSlice {
        let len = vertices.len() as u32;
        let quads = len / 4;
        // First-fit in existing slabs.
        for (slab_idx, slab) in self.slabs.iter_mut().enumerate() {
            if let Some(i) = slab.free.iter().position(|&(_, free_len)| free_len >= len) {
                let (offset, free_len) = slab.free[i];
                if free_len == len {
                    slab.free.remove(i);
                } else {
                    slab.free[i] = (offset + len, free_len - len);
                }
                queue.write_buffer(
                    &slab.buffer,
                    offset as u64 * std::mem::size_of::<Vertex>() as u64,
                    bytemuck::cast_slice(vertices),
                );
                return ArenaSlice { slab: slab_idx as u32, offset, len, quads };
            }
        }
        // Allocate a new slab (larger than `ARENA_SLAB_VERTICES` only if a single huge section demands it).
        let cap = ARENA_SLAB_VERTICES.max(len.next_power_of_two());
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("terrain vertex slab"),
            size: cap as u64 * std::mem::size_of::<Vertex>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&buffer, 0, bytemuck::cast_slice(vertices));
        let mut free = Vec::new();
        if cap > len {
            free.push((len, cap - len));
        }
        let slab = self.slabs.len() as u32;
        self.slabs.push(Slab { buffer, free });
        ArenaSlice { slab, offset: 0, len, quads }
    }

    fn free(&mut self, slice: ArenaSlice) {
        let slab = &mut self.slabs[slice.slab as usize];
        let pos = slab.free.partition_point(|&(off, _)| off < slice.offset);
        slab.free.insert(pos, (slice.offset, slice.len));
        // Coalesce with next range.
        if pos + 1 < slab.free.len() && slab.free[pos].0 + slab.free[pos].1 == slab.free[pos + 1].0 {
            slab.free[pos].1 += slab.free[pos + 1].1;
            slab.free.remove(pos + 1);
        }
        // Coalesce with previous range.
        if pos > 0 && slab.free[pos - 1].0 + slab.free[pos - 1].1 == slab.free[pos].0 {
            slab.free[pos - 1].1 += slab.free[pos].1;
            slab.free.remove(pos);
        }
    }
}

struct GpuSection {
    layers: [Option<ArenaSlice>; LAYER_COUNT],
}

#[derive(Copy, Clone)]
struct LayerDraw {
    slab: u32,
    base_vertex: i32,
    quads: u32,
    instance: u32,
}

pub struct Terrain {
    pipelines: [wgpu::RenderPipeline; LAYER_COUNT],
    index_buffer: wgpu::Buffer,
    index_quad_capacity: u32,
    instances: DynamicBuffer<[f32; 4]>,
    arenas: [VertexArena; LAYER_COUNT],
    sections: FxHashMap<SectionPos, GpuSection>,
    /// Latest submitted version per section; older results are discarded.
    versions: FxHashMap<SectionPos, u64>,
    next_version: u64,
    /// High-priority sections (player block edits) meshed ahead of bulk chunk streaming.
    priority_pending: FxHashSet<SectionPos>,
    /// Bulk streaming sections awaiting meshing.
    pending: FxHashSet<SectionPos>,
    in_flight: usize,
    workers: MeshWorkers,
    /// Per-layer draw lists populated in `prepare` (front-to-back order; translucent iterates in reverse).
    layer_draws: [Vec<LayerDraw>; LAYER_COUNT],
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

        Self {
            pipelines,
            index_buffer: build_index_buffer(device, INITIAL_INDEX_QUADS),
            index_quad_capacity: INITIAL_INDEX_QUADS,
            instances: DynamicBuffer::new(device, "section origins", wgpu::BufferUsages::VERTEX, 4096),
            arenas: std::array::from_fn(|_| VertexArena::default()),
            sections: FxHashMap::default(),
            versions: FxHashMap::default(),
            next_version: 0,
            priority_pending: FxHashSet::default(),
            pending: FxHashSet::default(),
            in_flight: 0,
            workers: MeshWorkers::new(models),
            layer_draws: std::array::from_fn(|_| Vec::new()),
        }
    }

    /// Whether no meshing work is pending or in progress.
    pub fn is_idle(&self) -> bool {
        self.priority_pending.is_empty() && self.pending.is_empty() && self.in_flight == 0
    }

    /// Whether every in-bounds chunk within `view_distance` of `camera` is meshable (it and
    /// its 8 neighbours are lit).
    pub fn view_ready(&self, world: &World, camera: &Camera, view_distance: f32) -> bool {
        let shape = world.shape();
        let center = shape.chunk_at(camera.pos.x, camera.pos.y);
        let radius = (view_distance / CHUNK_SIZE as f32).ceil() as i32;
        let r2 = radius * radius;
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                if dx * dx + dy * dy > r2 {
                    continue;
                }
                let p = shape.canonical_chunk(ChunkPos::new(center.x + dx, center.y + dy));
                if shape.contains_chunk(p) && !is_meshable(world, p) {
                    return false;
                }
            }
        }
        true
    }

    pub fn section_count(&self) -> usize {
        self.sections.len()
    }

    /// (pending, in flight) meshing jobs.
    pub fn queue_stats(&self) -> (usize, usize) {
        (self.priority_pending.len() + self.pending.len(), self.in_flight)
    }

    /// Notes which sections need remeshing after the world changed.
    pub fn changed(&mut self, world: &World, changes: &Changes) {
        // Direct section edits (block changes / relighting) jump ahead of bulk streaming.
        for &s in &changes.sections {
            self.pending.remove(&s);
            self.priority_pending.insert(s);
        }
        let shape = world.shape();
        let blocks = world.blocks();
        for change in &changes.blocks {
            // Only invalidate water depths below when liquid or opaque (roof) status changed.
            let affects_water = blocks.is_liquid(change.old) != blocks.is_liquid(change.new)
                || blocks.is_opaque(change.old) != blocks.is_opaque(change.new);
            if !affects_water {
                continue;
            }
            let below = change.pos.offset(0, 0, -1);
            if !world.block_at(below).is_some_and(|s| blocks.is_liquid(s)) {
                continue;
            }
            // Walk downward only while the liquid column continues (up to `MAX_WATER_DEPTH + 1`).
            let lowest_limit = (below.z - MAX_WATER_DEPTH as i32 - 1).max(MIN_Z);
            let mut z = below.z;
            let mut last_section = None;
            while z >= lowest_limit
                && world.block_at(BlockPos::new(below.x, below.y, z)).is_some_and(|s| blocks.is_liquid(s))
            {
                let sec_idx = (z - MIN_Z) >> CHUNK_SHIFT;
                if last_section != Some(sec_idx) {
                    last_section = Some(sec_idx);
                    SectionPos::for_each_touching(shape, BlockPos::new(below.x, below.y, z), |s| {
                        self.pending.remove(&s);
                        self.priority_pending.insert(s);
                    });
                }
                z -= 1;
            }
            // Include the floor block immediately beneath the liquid column if it's in another section.
            if z >= lowest_limit {
                SectionPos::for_each_touching(shape, BlockPos::new(below.x, below.y, z), |s| {
                    self.pending.remove(&s);
                    self.priority_pending.insert(s);
                });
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
                            let sec = SectionPos { chunk: p, index: i as u8 };
                            if !self.priority_pending.contains(&sec) {
                                self.pending.insert(sec);
                            }
                        }
                    }
                }
            }
        }
    }

    fn free_section(&mut self, gpu: GpuSection) {
        for (layer, slice) in gpu.layers.into_iter().enumerate() {
            if let Some(slice) = slice {
                self.arenas[layer].free(slice);
            }
        }
    }

    /// Schedules remeshing of changed sections, uploads finished meshes and drops meshes of
    /// unloaded columns.
    pub fn update(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, world: &World, camera: &Camera) {
        // Free arena slices for unloaded sections and prune stale pending entries.
        let unloaded: Vec<SectionPos> = self.sections.keys().copied().filter(|pos| !world.is_lit(pos.chunk)).collect();
        for pos in unloaded {
            if let Some(old) = self.sections.remove(&pos) {
                self.free_section(old);
            }
        }
        self.versions.retain(|pos, _| world.is_lit(pos.chunk));
        self.priority_pending.retain(|pos| world.is_lit(pos.chunk));
        self.pending.retain(|pos| world.is_lit(pos.chunk));

        for done in self.workers.poll().collect::<Vec<_>>() {
            self.in_flight -= 1;
            if self.versions.get(&done.pos) != Some(&done.version) {
                continue;
            }
            if let Some(old) = self.sections.remove(&done.pos) {
                self.free_section(old);
            }
            if !done.mesh.is_empty() {
                let max_quads = done.mesh.layers.iter().map(|v| (v.len() / 4) as u32).max().unwrap_or(0);
                if max_quads > self.index_quad_capacity {
                    self.index_quad_capacity = max_quads.next_power_of_two();
                    self.index_buffer = build_index_buffer(device, self.index_quad_capacity);
                }
                let gpu = self.upload_mesh(device, queue, &done.mesh);
                self.sections.insert(done.pos, gpu);
            }
        }

        if (self.priority_pending.is_empty() && self.pending.is_empty()) || self.in_flight >= MAX_IN_FLIGHT {
            return;
        }
        let shape = world.shape();
        let dist_key = section_center_distance_key(camera, shape);
        let mut submitted = 0;
        let max_submits = MESH_SUBMITS_PER_FRAME.min(MAX_IN_FLIGHT - self.in_flight);

        // Drain high-priority edits first, then bulk streaming.
        let submit_from = |queue_set: &mut FxHashSet<SectionPos>,
                           sections: &mut FxHashMap<SectionPos, GpuSection>,
                           arenas: &mut [VertexArena; LAYER_COUNT],
                           versions: &mut FxHashMap<SectionPos, u64>,
                           next_version: &mut u64,
                           in_flight: &mut usize,
                           submitted: &mut usize| {
            let need = max_submits.saturating_sub(*submitted);
            if need == 0 || queue_set.is_empty() {
                return;
            }
            let mut candidates: Vec<SectionPos> = queue_set.iter().copied().collect();
            if candidates.len() > need {
                candidates.select_nth_unstable_by_key(need, |&p| dist_key(p));
                candidates.truncate(need);
            }
            candidates.sort_unstable_by_key(|&p| dist_key(p));
            for pos in candidates {
                if *submitted >= max_submits {
                    break;
                }
                queue_set.remove(&pos);
                if !is_meshable(world, pos.chunk) {
                    continue; // will be marked again once its neighbourhood is lit
                }
                // Fast-path uniform air sections without copying a 158 KiB padded snapshot.
                if world
                    .chunk(pos.chunk)
                    .is_some_and(|col| col.sections()[pos.index as usize].as_uniform() == Some(BlockState::AIR))
                {
                    let version = *next_version;
                    *next_version += 1;
                    versions.insert(pos, version);
                    if let Some(old) = sections.remove(&pos) {
                        for (layer, slice) in old.layers.into_iter().enumerate() {
                            if let Some(slice) = slice {
                                arenas[layer].free(slice);
                            }
                        }
                    }
                    continue;
                }
                let version = *next_version;
                *next_version += 1;
                versions.insert(pos, version);
                self.workers.submit(padded_section(world, pos), version);
                *in_flight += 1;
                *submitted += 1;
            }
        };

        submit_from(
            &mut self.priority_pending,
            &mut self.sections,
            &mut self.arenas,
            &mut self.versions,
            &mut self.next_version,
            &mut self.in_flight,
            &mut submitted,
        );
        submit_from(
            &mut self.pending,
            &mut self.sections,
            &mut self.arenas,
            &mut self.versions,
            &mut self.next_version,
            &mut self.in_flight,
            &mut submitted,
        );
    }

    fn upload_mesh(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, mesh: &SectionMesh) -> GpuSection {
        GpuSection {
            layers: std::array::from_fn(|i| {
                let v = &mesh.layers[i];
                (!v.is_empty()).then(|| self.arenas[i].alloc(device, queue, v))
            }),
        }
    }

    /// Culls sections against the frustum and view distance, and uploads per-section origins.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        world: &World,
        camera: &Camera,
        view_proj: Mat4,
        view_distance: f32,
    ) {
        let shape = world.shape();
        let planes = frustum_planes(view_proj);
        let size = CHUNK_SIZE as f32;
        let view_dist_sq = view_distance * view_distance;
        let cam_chunk_x = (camera.pos.x.floor() as i32) >> CHUNK_SHIFT;

        self.instances.clear();
        for draws in &mut self.layer_draws {
            draws.clear();
        }
        let mut visible: Vec<(f32, u32, [Option<ArenaSlice>; LAYER_COUNT])> = Vec::with_capacity(self.sections.len());
        for (&pos, gpu) in &self.sections {
            // Camera-relative origin, taking the shortest way around the cylinder.
            let dx_chunks = shape.delta_chunk_x(cam_chunk_x, pos.chunk.x);
            let x = ((cam_chunk_x + dx_chunks) as f64 * size as f64 - camera.pos.x) as f32;
            let y = (pos.chunk.y as f64 * size as f64 - camera.pos.y) as f32;
            let z = ((MIN_Z + pos.index as i32 * CHUNK_SIZE) as f64 - camera.pos.z) as f32;
            // Reject sections completely beyond the horizontal fog cutoff.
            let near_x = 0.0f32.clamp(x, x + size);
            let near_y = 0.0f32.clamp(y, y + size);
            if near_x * near_x + near_y * near_y > view_dist_sq {
                continue;
            }
            let min = Vec3::new(x, y, z);
            if !aabb_visible(&planes, min, min + Vec3::splat(size)) {
                continue;
            }
            let center = min + Vec3::splat(size / 2.0);
            let instance = self.instances.len() as u32;
            self.instances.push([x, y, z, 0.0]);
            visible.push((center.length_squared(), instance, gpu.layers));
        }
        self.instances.upload(device, queue);
        // Front to back helps early depth rejection; translucent sections iterate in reverse.
        visible.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        for &(_, instance, layers) in &visible {
            for (layer, slice) in layers.into_iter().enumerate() {
                if let Some(s) = slice {
                    self.layer_draws[layer].push(LayerDraw {
                        slab: s.slab,
                        base_vertex: s.offset as i32,
                        quads: s.quads,
                        instance,
                    });
                }
            }
        }
    }

    /// Draws the solid and cutout layers, front to back.
    pub fn draw_opaque<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        for layer in 0..LAYER_COUNT - 1 {
            self.draw_layer(pass, layer, self.layer_draws[layer].iter());
        }
    }

    /// Draws the translucent layer, back to front.
    pub fn draw_translucent<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        self.draw_layer(pass, LAYER_COUNT - 1, self.layer_draws[LAYER_COUNT - 1].iter().rev());
    }

    fn draw_layer<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        layer: usize,
        draws: impl Iterator<Item = &'a LayerDraw>,
    ) {
        if self.layer_draws[layer].is_empty() {
            return;
        }
        pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
        pass.set_vertex_buffer(1, self.instances.slice());
        pass.set_pipeline(&self.pipelines[layer]);
        let mut bound_slab: Option<u32> = None;
        for d in draws {
            if bound_slab != Some(d.slab) {
                pass.set_vertex_buffer(0, self.arenas[layer].slabs[d.slab as usize].buffer.slice(..));
                bound_slab = Some(d.slab);
            }
            pass.draw_indexed(0..d.quads * 6, d.base_vertex, d.instance..d.instance + 1);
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

fn build_index_buffer(device: &wgpu::Device, quads: u32) -> wgpu::Buffer {
    let indices: Vec<u32> = (0..quads).flat_map(|q| [0, 1, 2, 2, 3, 0].map(|i| q * 4 + i)).collect();
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("quad indices"),
        contents: bytemuck::cast_slice(&indices),
        usage: wgpu::BufferUsages::INDEX,
    })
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

/// Left, right, bottom, top, and near clip planes (reversed-Z infinite projection has near at
/// `z_ndc = 1`, i.e. `z <= w` → `r3 - r2 >= 0`, and no finite far plane).
fn frustum_planes(m: Mat4) -> [Vec4; 5] {
    let (r0, r1, r2, r3) = (m.row(0), m.row(1), m.row(2), m.row(3));
    [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r3 - r2]
}

fn aabb_visible(planes: &[Vec4; 5], min: Vec3, max: Vec3) -> bool {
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
