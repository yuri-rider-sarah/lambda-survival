//! Reusable CPU-staged dynamic GPU buffers and camera-relative coordinate helpers.

use glam::{DVec3, Vec3};
use lambda_world::WorldShape;

/// Camera-relative offset from `camera` to `pos`, taking the shortest way around the X seam.
#[inline]
pub fn camera_relative_dvec3(shape: WorldShape, camera: DVec3, pos: DVec3) -> DVec3 {
    DVec3::new(shape.delta_x_f64(camera.x, pos.x), pos.y - camera.y, pos.z - camera.z)
}

/// Single-precision camera-relative offset from `camera` to `pos`, wrap-aware in X.
#[inline]
pub fn camera_relative(shape: WorldShape, camera: DVec3, pos: DVec3) -> Vec3 {
    camera_relative_dvec3(shape, camera, pos).as_vec3()
}

/// A CPU staging `Vec<T>` paired with a power-of-two growing `wgpu::Buffer`.
///
/// Reuses its CPU allocation across frames and only recreates the GPU buffer when capacity grows.
pub struct DynamicBuffer<T: bytemuck::Pod> {
    label: &'static str,
    usage: wgpu::BufferUsages,
    data: Vec<T>,
    buffer: wgpu::Buffer,
    capacity: usize,
}

impl<T: bytemuck::Pod> DynamicBuffer<T> {
    pub fn new(device: &wgpu::Device, label: &'static str, usage: wgpu::BufferUsages, initial_capacity: usize) -> Self {
        let capacity = initial_capacity.max(1);
        let buffer = create_buffer::<T>(device, label, usage, capacity);
        Self { label, usage, data: Vec::with_capacity(capacity), buffer, capacity }
    }

    pub fn clear(&mut self) {
        self.data.clear();
    }

    pub fn push(&mut self, item: T) {
        self.data.push(item);
    }

    pub fn extend(&mut self, iter: impl IntoIterator<Item = T>) {
        self.data.extend(iter);
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Uploads the staged elements to the GPU, growing the underlying buffer if needed.
    /// Returns the number of uploaded elements.
    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> u32 {
        if self.data.is_empty() {
            return 0;
        }
        if self.data.len() > self.capacity {
            self.capacity = self.data.len().next_power_of_two();
            self.buffer = create_buffer::<T>(device, self.label, self.usage, self.capacity);
        }
        queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(&self.data));
        self.data.len() as u32
    }

    pub fn slice(&self) -> wgpu::BufferSlice<'_> {
        self.buffer.slice(..)
    }
}

fn create_buffer<T>(
    device: &wgpu::Device,
    label: &'static str,
    usage: wgpu::BufferUsages,
    capacity: usize,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (capacity * std::mem::size_of::<T>()) as u64,
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
