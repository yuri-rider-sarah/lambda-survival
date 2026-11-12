//! The block the player aims at: an outline around it, and cracks spreading over it while it
//! is being broken.

use super::item_models::face_uv;
use super::mesh::CORNERS;
use crate::camera::Camera;
use crate::world::ClientWorld;
use glam::Vec3;
use lambda_core::BlockPos;

/// How far the outline and the cracks stand off the block's faces (blocks), so they aren't
/// hidden in its depth.
const OUTLINE_GAP: f32 = 0.002;
const CRACK_GAP: f32 = 0.001;
/// Box edges as pairs of corners (bit 0 = x, bit 1 = y, bit 2 = z).
const EDGES: [(usize, usize); 12] =
    [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)];

/// What to draw on the block aimed at.
#[derive(Copy, Clone, Debug)]
pub struct Selection {
    pub pos: BlockPos,
    /// How far breaking it is along (0–1), if it's being broken.
    pub breaking: Option<f32>,
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct CrackVertex {
    pos: [f32; 3],
    uv: [f32; 2],
    layer: u32,
    progress: f32,
}

const OUTLINE_VERTICES: usize = EDGES.len() * 2;
const CRACK_VERTICES: usize = 6 * 6;

pub struct SelectionPass {
    outline: wgpu::RenderPipeline,
    cracks: wgpu::RenderPipeline,
    outline_buffer: wgpu::Buffer,
    crack_buffer: wgpu::Buffer,
    /// Texture layer of the crack pattern.
    crack_layer: u16,
    /// What was prepared: an outline, and cracks too.
    drawn: Option<bool>,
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
        let buffer = |label: &str, size: usize| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        Self {
            outline,
            cracks,
            outline_buffer: buffer("outline", OUTLINE_VERTICES * 12),
            crack_buffer: buffer("cracks", CRACK_VERTICES * std::mem::size_of::<CrackVertex>()),
            crack_layer,
            drawn: None,
        }
    }

    pub fn prepare(&mut self, queue: &wgpu::Queue, world: &ClientWorld, camera: &Camera, selection: Option<Selection>) {
        self.drawn = None;
        let Some(selection) = selection else { return };
        let p = selection.pos;
        let corner = glam::DVec3::new(
            world.shape().delta_x_f64(camera.pos.x, p.x as f64),
            p.y as f64 - camera.pos.y,
            p.z as f64 - camera.pos.z,
        )
        .as_vec3();

        let (lo, hi) = (corner - OUTLINE_GAP, corner + 1.0 + OUTLINE_GAP);
        let at = |i: usize| {
            let pick = |bit: usize, axis: usize| if i >> bit & 1 == 0 { lo[axis] } else { hi[axis] };
            [pick(0, 0), pick(1, 1), pick(2, 2)]
        };
        let outline: Vec<[f32; 3]> = EDGES.iter().flat_map(|&(a, b)| [at(a), at(b)]).collect();
        queue.write_buffer(&self.outline_buffer, 0, bytemuck::cast_slice(&outline));

        if let Some(progress) = selection.breaking {
            let center = corner + 0.5;
            let vertices: Vec<CrackVertex> = CORNERS
                .iter()
                .flat_map(|corners| {
                    let vertex = |c: usize| {
                        let (x, y, z) = corners[c];
                        let offset = Vec3::new(x as f32, y as f32, z as f32) - 0.5;
                        CrackVertex {
                            pos: (center + offset * (1.0 + 2.0 * CRACK_GAP)).to_array(),
                            uv: face_uv(c, 0).to_array(),
                            layer: self.crack_layer as u32,
                            progress,
                        }
                    };
                    [0, 1, 2, 2, 3, 0].map(vertex)
                })
                .collect();
            queue.write_buffer(&self.crack_buffer, 0, bytemuck::cast_slice(&vertices));
        }
        self.drawn = Some(selection.breaking.is_some());
    }

    pub fn draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        let Some(cracks) = self.drawn else { return };
        if cracks {
            pass.set_pipeline(&self.cracks);
            pass.set_vertex_buffer(0, self.crack_buffer.slice(..));
            pass.draw(0..CRACK_VERTICES as u32, 0..1);
        }
        pass.set_pipeline(&self.outline);
        pass.set_vertex_buffer(0, self.outline_buffer.slice(..));
        pass.draw(0..OUTLINE_VERTICES as u32, 0..1);
    }
}
