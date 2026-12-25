//! The 2D interface, drawn over the frame: rectangles, item icons and text, batched into one
//! draw per frame.
//!
//! - `font`: the pixel font and its atlas.
//! - `hud`: what is drawn: crosshair, hotbar, inventory screen.

mod font;
mod hud;

pub use hud::Hud;

use super::buffer::DynamicBuffer;
use super::item_models::ItemModels;
use crate::ui::{Layout, Rect};
use font::{Font, GLYPH_HEIGHT};
use glam::Vec2;
use lambda_world::ItemRegistry;
use std::sync::Arc;

/// Kinds of quad, as `shaders/ui.wgsl` knows them.
const KIND_COLOR: u32 = 0;
const KIND_TEXTURE: u32 = 1;
const KIND_TEXT: u32 = 2;
const KIND_TRANSLUCENT_TEXTURE: u32 = 3;

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
struct UiVertex {
    /// Clip space.
    pos: [f32; 2],
    uv: [f32; 2],
    /// Linear RGBA.
    color: [f32; 4],
    kind: u32,
    layer: u32,
}

/// Exact IEC 61966-2-1 sRGB byte to linear `[0, 1]` lookup table, computed at compile time.
const SRGB_TO_LINEAR: [f32; 256] = {
    let mut table = [0.0f32; 256];
    let mut i = 0;
    while i < 256 {
        let s = i as f64 / 255.0;
        let lin = if s <= 0.04045 {
            s / 12.92
        } else {
            // Evaluate `base^2.4 = base^2 * (base^2)^(1/5)` via Newton's method for `y^5 = base^2`.
            let base = (s + 0.055) / 1.055;
            let b2 = base * base;
            let mut y = 1.0f64;
            let mut k = 0;
            while k < 16 {
                let y4 = y * y * y * y;
                y = (4.0 * y + b2 / y4) * 0.2;
                k += 1;
            }
            b2 * y
        };
        table[i] = lin as f32;
        i += 1;
    }
    table
};

/// An sRGB colour (as `0xRRGGBB`) with an alpha, as exact linear RGBA for the shader.
pub const fn color(rgb: u32, alpha: f32) -> [f32; 4] {
    [
        SRGB_TO_LINEAR[((rgb >> 16) & 0xFF) as usize],
        SRGB_TO_LINEAR[((rgb >> 8) & 0xFF) as usize],
        SRGB_TO_LINEAR[(rgb & 0xFF) as usize],
        alpha,
    ]
}

/// Quads for one frame, in screen pixels.
pub struct Batch<'a> {
    vertices: &'a mut DynamicBuffer<UiVertex>,
    /// Drawn last, inverting what's behind them (see [`Batch::invert`]).
    inverting: &'a mut Vec<UiVertex>,
    screen: (f32, f32),
    font: &'a Font,
    font_size: (f32, f32),
}

impl Batch<'_> {
    fn push(&mut self, corners: [(f32, f32); 4], uvs: [Vec2; 4], color: [f32; 4], kind: u32, layer: u32) {
        let quad = self.quad(corners, uvs, color, kind, layer);
        self.vertices.extend(quad);
    }

    fn quad(&self, corners: [(f32, f32); 4], uvs: [Vec2; 4], color: [f32; 4], kind: u32, layer: u32) -> [UiVertex; 6] {
        let (w, h) = self.screen;
        let vertex = |i: usize| UiVertex {
            pos: [corners[i].0 / w * 2.0 - 1.0, 1.0 - corners[i].1 / h * 2.0],
            uv: uvs[i].to_array(),
            color,
            kind,
            layer,
        };
        [0, 1, 2, 2, 3, 0].map(vertex)
    }

    /// A filled rectangle.
    pub fn rect(&mut self, r: Rect, color: [f32; 4]) {
        let corners = [(r.x, r.y), (r.x + r.w, r.y), (r.x + r.w, r.y + r.h), (r.x, r.y + r.h)];
        self.push(corners, [Vec2::ZERO; 4], color, KIND_COLOR, 0);
    }

    /// A rectangle that inverts the colour behind it, so it shows against anything.
    pub fn invert(&mut self, r: Rect) {
        let corners = [(r.x, r.y), (r.x + r.w, r.y), (r.x + r.w, r.y + r.h), (r.x, r.y + r.h)];
        let quad = self.quad(corners, [Vec2::ZERO; 4], [1.0; 4], KIND_COLOR, 0);
        self.inverting.extend(quad);
    }

    /// The outline of a rectangle, `width` pixels thick, inside it.
    pub fn frame(&mut self, r: Rect, width: f32, color: [f32; 4]) {
        self.rect(Rect { h: width, ..r }, color);
        self.rect(Rect { y: r.y + r.h - width, h: width, ..r }, color);
        self.rect(Rect { y: r.y + width, w: width, h: r.h - 2.0 * width, ..r }, color);
        self.rect(Rect { x: r.x + r.w - width, y: r.y + width, w: width, h: r.h - 2.0 * width }, color);
    }

    /// A quad of a texture layer, any shape (corners and texture coordinates go round it),
    /// tinted by `color`. Set `translucent` for alpha-blended items (glass, water).
    pub fn texture(
        &mut self,
        corners: [(f32, f32); 4],
        uvs: [Vec2; 4],
        layer: u16,
        color: [f32; 4],
        translucent: bool,
    ) {
        let kind = if translucent { KIND_TRANSLUCENT_TEXTURE } else { KIND_TEXTURE };
        self.push(corners, uvs, color, kind, layer as u32);
    }

    /// A line of text with its top left at `(x, y)`, each font pixel `scale` screen pixels.
    /// Returns its width.
    pub fn text(&mut self, (x, y): (f32, f32), scale: f32, text: &str, color: [f32; 4]) -> f32 {
        let (aw, ah) = self.font_size;
        let mut pen = x;
        for c in text.chars() {
            let g = self.font.glyph(c);
            let (gw, gh) = (g.width as f32, GLYPH_HEIGHT as f32);
            let r = Rect { x: pen, y, w: gw * scale, h: gh * scale };
            let (u0, v0) = (g.x as f32 / aw, g.y as f32 / ah);
            let (u1, v1) = (u0 + gw / aw, v0 + gh / ah);
            let corners = [(r.x, r.y), (r.x + r.w, r.y), (r.x + r.w, r.y + r.h), (r.x, r.y + r.h)];
            let uvs = [Vec2::new(u0, v0), Vec2::new(u1, v0), Vec2::new(u1, v1), Vec2::new(u0, v1)];
            self.push(corners, uvs, color, KIND_TEXT, 0);
            pen += (gw + font::SPACING) * scale;
        }
        (pen - x - font::SPACING * scale).max(0.0)
    }

    /// Width of a line of text in screen pixels.
    pub fn text_width(&self, text: &str, scale: f32) -> f32 {
        self.font.width(text) * scale
    }
}

pub struct UiPass {
    pipeline: wgpu::RenderPipeline,
    /// Draws white as `1 − background`.
    inverting_pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    buffer: DynamicBuffer<UiVertex>,
    inverting_tmp: Vec<UiVertex>,
    count: u32,
    /// Vertices after the first `count` that invert the background.
    inverting_count: u32,
    font: Font,
    font_size: (f32, f32),
    models: Arc<ItemModels>,
    items: Arc<ItemRegistry>,
}

impl UiPass {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        textures: &wgpu::TextureView,
        models: Arc<ItemModels>,
        items: Arc<ItemRegistry>,
    ) -> Self {
        let (font, pixels, fw, fh) = Font::new();
        let font_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("font"),
            size: wgpu::Extent3d { width: fw, height: fh, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            font_texture.as_image_copy(),
            &pixels,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(fw * 4), rows_per_image: Some(fh) },
            wgpu::Extent3d { width: fw, height: fh, depth_or_array_layers: 1 },
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ui"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        let texture_entry = |binding, view_dimension| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension,
                multisampled: false,
            },
            count: None,
        };
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ui"),
            entries: &[
                texture_entry(0, wgpu::TextureViewDimension::D2Array),
                texture_entry(1, wgpu::TextureViewDimension::D2),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let font_view = font_texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui"),
            layout: &bind_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(textures) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&font_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ui"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ui"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/ui.wgsl").into()),
        });
        let pipeline = |label: &str, blend: wgpu::BlendState| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<UiVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![
                            0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Uint32, 4 => Uint32
                        ],
                    })],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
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
        // out = src × (1 − dst) + dst × (1 − src): white gives 1 − dst.
        let invert = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::OneMinusDst,
                dst_factor: wgpu::BlendFactor::OneMinusSrc,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        Self {
            pipeline: pipeline("ui", wgpu::BlendState::ALPHA_BLENDING),
            inverting_pipeline: pipeline("ui inverting", invert),
            bind_group,
            buffer: DynamicBuffer::new(device, "ui vertices", wgpu::BufferUsages::VERTEX, 4096),
            inverting_tmp: Vec::new(),
            count: 0,
            inverting_count: 0,
            font,
            font_size: (fw as f32, fh as f32),
            models,
            items,
        }
    }

    /// Builds this frame's interface for a screen of `size` pixels.
    pub fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, size: (u32, u32), hud: Option<&Hud>) {
        self.count = 0;
        self.inverting_count = 0;
        let Some(hud) = hud else { return };
        let layout = Layout::new(size);
        self.buffer.clear();
        self.inverting_tmp.clear();
        {
            let mut batch = Batch {
                vertices: &mut self.buffer,
                inverting: &mut self.inverting_tmp,
                screen: layout.screen,
                font: &self.font,
                font_size: self.font_size,
            };
            hud::build(&mut batch, &layout, hud, &self.models, &self.items);
        }
        let count = self.buffer.len() as u32;
        let inverting_count = self.inverting_tmp.len() as u32;
        self.buffer.extend(self.inverting_tmp.iter().copied());
        self.buffer.upload(device, queue);
        self.count = count;
        self.inverting_count = inverting_count;
    }

    pub fn draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        if self.count == 0 && self.inverting_count == 0 {
            return;
        }
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, self.buffer.slice());
        if self.count > 0 {
            pass.set_pipeline(&self.pipeline);
            pass.draw(0..self.count, 0..1);
        }
        if self.inverting_count > 0 {
            pass.set_pipeline(&self.inverting_pipeline);
            pass.draw(self.count..self.count + self.inverting_count, 0..1);
        }
    }
}
