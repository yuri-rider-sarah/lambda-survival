//! The block the player aims at, outlined, and cracks spreading over blocks being broken (by
//! anyone).

use super::buffer::{DynamicBuffer, camera_relative};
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
    outline_buffer: DynamicBuffer<[f32; 3]>,
    crack_buffer: DynamicBuffer<CrackVertex>,
    /// Texture layer of the crack pattern.
    crack_layer: u16,
    /// What was prepared: outline vertex count and crack vertex count.
    outline_count: u32,
    crack_count: u32,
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
                        cull_mode: Option<wgpu::Face>,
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
                primitive: wgpu::PrimitiveState { topology, cull_mode, ..Default::default() },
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
            None,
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
            Some(wgpu::Face::Back),
            multiply,
        );
        Self {
            outline,
            cracks,
            outline_buffer: DynamicBuffer::new(device, "outline", wgpu::BufferUsages::VERTEX, OUTLINE_VERTICES),
            crack_buffer: DynamicBuffer::new(
                device,
                "cracks",
                wgpu::BufferUsages::VERTEX,
                INITIAL_CRACK_CAPACITY * CRACK_VERTICES,
            ),
            crack_layer,
            outline_count: 0,
            crack_count: 0,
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
        let shape = world.shape();
        let corner = |p: BlockPos| camera_relative(shape, camera.pos, DVec3::new(p.x as f64, p.y as f64, p.z as f64));

        self.outline_buffer.clear();
        if let Some(pos) = selection {
            let corner = corner(pos);
            let (lo, hi) = (corner - OUTLINE_GAP, corner + 1.0 + OUTLINE_GAP);
            let at = |i: usize| {
                let pick = |bit: usize, axis: usize| if i >> bit & 1 == 0 { lo[axis] } else { hi[axis] };
                [pick(0, 0), pick(1, 1), pick(2, 2)]
            };
            for &(a, b) in &EDGES {
                self.outline_buffer.push(at(a));
                self.outline_buffer.push(at(b));
            }
        }
        self.outline_count = self.outline_buffer.upload(device, queue);

        self.crack_buffer.clear();
        let layer = self.crack_layer as u32;
        for &(pos, progress) in cracks {
            let center = corner(pos) + 0.5;
            for corners in &CORNERS {
                let vertex = |c: usize| {
                    let (x, y, z) = corners[c];
                    let offset = Vec3::new(x as f32, y as f32, z as f32) - 0.5;
                    CrackVertex {
                        pos: (center + offset * (1.0 + 2.0 * CRACK_GAP)).to_array(),
                        uv: face_uv(c, 0).to_array(),
                        layer,
                        progress,
                    }
                };
                self.crack_buffer.extend([0, 1, 2, 2, 3, 0].map(vertex));
            }
        }
        self.crack_count = self.crack_buffer.upload(device, queue);
    }

    /// Draws breaking cracks (before translucent water so submerged cracks are properly tinted).
    pub fn draw_cracks<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        if self.crack_count > 0 {
            pass.set_pipeline(&self.cracks);
            pass.set_vertex_buffer(0, self.crack_buffer.slice());
            pass.draw(0..self.crack_count, 0..1);
        }
    }

    /// Draws the targeted block wireframe outline.
    pub fn draw_outline<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        if self.outline_count > 0 {
            pass.set_pipeline(&self.outline);
            pass.set_vertex_buffer(0, self.outline_buffer.slice());
            pass.draw(0..self.outline_count, 0..1);
        }
    }
}
