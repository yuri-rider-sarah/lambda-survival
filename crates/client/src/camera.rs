//! A free-flying first-person camera.

use glam::{DVec3, Mat4, Vec3};

pub struct Camera {
    /// World position (X may drift outside the canonical range; wrap when converting).
    pub pos: DVec3,
    /// Heading in radians, counter-clockwise from east.
    pub yaw: f32,
    /// Radians above the horizon.
    pub pitch: f32,
    /// Vertical field of view in radians.
    pub fov_y: f32,
}

impl Camera {
    pub fn new(pos: DVec3) -> Self {
        Self { pos, yaw: std::f32::consts::FRAC_PI_4, pitch: -0.3, fov_y: 70f32.to_radians() }
    }

    pub fn forward(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        Vec3::new(cp * cy, cp * sy, sp)
    }

    /// Unit vector to the right, in the horizontal plane.
    pub fn right(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        Vec3::new(sy, -cy, 0.0)
    }

    pub fn rotate(&mut self, d_yaw: f32, d_pitch: f32) {
        self.yaw = (self.yaw + d_yaw).rem_euclid(std::f32::consts::TAU);
        let limit = std::f32::consts::FRAC_PI_2 - 0.001;
        self.pitch = (self.pitch + d_pitch).clamp(-limit, limit);
    }

    /// View-projection matrix for camera-relative coordinates (the camera is at the origin).
    /// Uses reversed, infinite depth: near = 1, infinity = 0.
    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        let proj = glam::camera::rh::proj::directx::perspective_infinite_reverse(self.fov_y, aspect, 0.05);
        let view = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, self.forward(), Vec3::Z);
        proj * view
    }
}
