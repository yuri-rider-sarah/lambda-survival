//! Off-screen rendering to a PNG file.

use super::{Renderer, Scene};
use crate::camera::Camera;
use crate::sky::Sky;
use anyhow::Context;
use lambda_engine::World;
use std::path::Path;

pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

/// Renders one frame at the renderer's size and writes it to `path`.
pub fn capture(
    renderer: &mut Renderer,
    world: &World,
    camera: &Camera,
    sky: &Sky,
    scene: &Scene,
    path: &Path,
) -> anyhow::Result<()> {
    let (w, h) = renderer.size;
    let device = renderer.device().clone();
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("screenshot"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    renderer.render(&texture.create_view(&Default::default()), world, camera, sky, scene);

    let unpadded_row = (w as u64).checked_mul(4).context("screenshot width overflow")?;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as u64;
    let row_u64 = unpadded_row.checked_next_multiple_of(align).context("screenshot row stride overflow")?;
    let row = u32::try_from(row_u64).context("screenshot row stride exceeds u32")?;
    let buffer_size = row_u64.checked_mul(h as u64).context("screenshot buffer size overflow")?;
    let pixel_bytes = usize::try_from(unpadded_row.checked_mul(h as u64).context("screenshot pixel size overflow")?)
        .context("screenshot exceeds address space")?;

    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("screenshot readback"),
        size: buffer_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    renderer.queue().submit([encoder.finish()]);
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(wgpu::PollType::wait_indefinitely()).context("waiting for the GPU")?;
    rx.recv()
        .context("screenshot map callback dropped")?
        .map_err(|e| anyhow::anyhow!("mapping screenshot buffer: {e:?}"))?;
    let data = slice.get_mapped_range().map_err(|e| anyhow::anyhow!("reading screenshot buffer: {e:?}"))?;
    let mut pixels = Vec::with_capacity(pixel_bytes);
    let row_usize = row as usize;
    let unpadded_usize = unpadded_row as usize;
    for y in 0..h as usize {
        pixels.extend_from_slice(&data[y * row_usize..][..unpadded_usize]);
    }

    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut encoder = png::Encoder::new(file, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(())
}
