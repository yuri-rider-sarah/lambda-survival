//! The block the player aims at, outlined, and cracks spreading over blocks being broken (by
//! anyone).

use super::item_models::face_uv;
use super::mesh::CORNERS;
use crate::camera::Camera;
use glam::{DVec3, Vec3};
use lambda_engine::World;
use lambda_world::BlockPos;

/// How far the outline and the cracks stand off the block's faces (blocks), so they aren't
/// hidden in its depth.
const OUTLINE_GAP: f32 = 0.002;
const CRACK_GAP: f32 = 0.001;
/// Box edges as pairs of corners (bit 0 = x, bit 1 = y, bit 2 = z).
const EDGES: [(usize, usize); 12] =
    [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)];

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct CrackVertex {
    pos: [f32; 3],
    uv: [f32; 2],
    layer: u32,
    progress: f32,
}

const OUTLINE_VERTICES: usize = EDGES.len() * 2;
/// Vertices of one block's cracks.
const CRACK_VERTICES: usize = 6 * 6;
/// Blocks with cracks the buffer first has room for (it grows as needed).
const INITIAL_CRACK_CAPACITY: usize = 4;

pub struct SelectionPass {
    outline: wgpu::RenderPipeline,
    cracks: wgpu::RenderPipeline,
    outline_buffer: wgpu::Buffer,
    crack_buffer: wgpu::Buffer,
    /// How many blocks' cracks the buffer has room for.
    crack_capacity: usize,
    /// Texture layer of the crack pattern.
    crack_layer: u16,
    /// What was prepared: an outline, and how many blocks' cracks.
    outline_drawn: bool,
    cracks_drawn: usize,
}

impl SelectionPass {
    pub fn new(
        device: &wgpu::Device,
        layout: &wgpu::PipelineLayout,
        shader: &wgpu::ShaderModule,
        format: wgpu::TextureFormat,
        crack_layer: u16,
    ) -> Self {
        let pipeline = |label: &str,
                        vs: &str,
                        fs: &str,
                        buffer: wgpu::VertexBufferLayout,
                        topology: wgpu::PrimitiveTopology,
                        blend: wgpu::BlendState| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: &[Some(buffer)],
                },
                primitive: wgpu::PrimitiveState { topology, ..Default::default() },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: super::DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let outline = pipeline(
            "outline",
            "vs_outline",
            "fs_outline",
            wgpu::VertexBufferLayout {
                array_stride: 12,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x3],
            },
            wgpu::PrimitiveTopology::LineList,
            wgpu::BlendState::ALPHA_BLENDING,
        );
        // Multiplies what's behind: out = src × dst.
        let multiply = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Dst,
                dst_factor: wgpu::BlendFactor::Zero,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let cracks = pipeline(
            "cracks",
            "vs_cracks",
            "fs_cracks",
            wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<CrackVertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Uint32, 3 => Float32],
            },
            wgpu::PrimitiveTopology::TriangleList,
            multiply,
        );
        Self {
            outline,
            cracks,
            outline_buffer: vertex_buffer(device, "outline", OUTLINE_VERTICES * 12),
            crack_buffer: crack_buffer(device, INITIAL_CRACK_CAPACITY),
            crack_capacity: INITIAL_CRACK_CAPACITY,
            crack_layer,
            outline_drawn: false,
            cracks_drawn: 0,
        }
    }

    /// Prepares an outline around `selection`, and cracks over each block in `cracks` (with
    /// how far breaking it is along, 0–1).
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        world: &World,
        camera: &Camera,
        selection: Option<BlockPos>,
        cracks: &[(BlockPos, f32)],
    ) {
        let corner = |p: BlockPos| {
            DVec3::new(
                world.shape().delta_x_f64(camera.pos.x, p.x as f64),
                p.y as f64 - camera.pos.y,
                p.z as f64 - camera.pos.z,
            )
            .as_vec3()
        };
        self.outline_drawn = selection.is_some();
        if let Some(pos) = selection {
            let corner = corner(pos);
            let (lo, hi) = (corner - OUTLINE_GAP, corner + 1.0 + OUTLINE_GAP);
            let at = |i: usize| {
                let pick = |bit: usize, axis: usize| if i >> bit & 1 == 0 { lo[axis] } else { hi[axis] };
                [pick(0, 0), pick(1, 1), pick(2, 2)]
            };
            let outline: Vec<[f32; 3]> = EDGES.iter().flat_map(|&(a, b)| [at(a), at(b)]).collect();
            queue.write_buffer(&self.outline_buffer, 0, bytemuck::cast_slice(&outline));
        }

        self.cracks_drawn = cracks.len();
        if cracks.is_empty() {
            return;
        }
        let layer = self.crack_layer as u32;
        let vertices: Vec<CrackVertex> = cracks
            .iter()
            .flat_map(|&(pos, progress)| {
                let center = corner(pos) + 0.5;
                CORNERS.iter().flat_map(move |corners| {
                    let vertex = move |c: usize| {
                        let (x, y, z) = corners[c];
                        let offset = Vec3::new(x as f32, y as f32, z as f32) - 0.5;
                        CrackVertex {
                            pos: (center + offset * (1.0 + 2.0 * CRACK_GAP)).to_array(),
                            uv: face_uv(c, 0).to_array(),
                            layer,
                            progress,
                        }
                    };
                    [0, 1, 2, 2, 3, 0].map(vertex)
                })
            })
            .collect();
        if cracks.len() > self.crack_capacity {
            self.crack_capacity = cracks.len().next_power_of_two();
            self.crack_buffer = crack_buffer(device, self.crack_capacity);
        }
        queue.write_buffer(&self.crack_buffer, 0, bytemuck::cast_slice(&vertices));
    }

    pub fn draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        if self.cracks_drawn > 0 {
            pass.set_pipeline(&self.cracks);
            pass.set_vertex_buffer(0, self.crack_buffer.slice(..));
            pass.draw(0..(self.cracks_drawn * CRACK_VERTICES) as u32, 0..1);
        }
        if self.outline_drawn {
            pass.set_pipeline(&self.outline);
            pass.set_vertex_buffer(0, self.outline_buffer.slice(..));
            pass.draw(0..OUTLINE_VERTICES as u32, 0..1);
        }
    }
}

fn vertex_buffer(device: &wgpu::Device, label: &str, size: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// Room for `blocks` blocks' cracks.
fn crack_buffer(device: &wgpu::Device, blocks: usize) -> wgpu::Buffer {
    vertex_buffer(device, "cracks", blocks * CRACK_VERTICES * std::mem::size_of::<CrackVertex>())
}
