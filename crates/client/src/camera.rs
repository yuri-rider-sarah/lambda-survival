//! First-person camera tracking the player's eyes.

use glam::{DVec3, Mat4, Vec3};

/// Vertical field of view, in degrees.
const FOV_Y_DEGREES: f32 = 70.0;
/// Near clipping distance, in blocks.
const NEAR_PLANE: f32 = 0.05;
/// How close to straight up or down the camera may look, in radians.
const PITCH_MARGIN: f32 = 0.001;
/// Maximum absolute pitch (radians) so `look_to_mat4` with `+Z` up never degenerates.
const MAX_PITCH: f32 = std::f32::consts::FRAC_PI_2 - PITCH_MARGIN;

pub struct Camera {
    /// World position (X may drift outside the canonical range; wrap when converting).
    pub pos: DVec3,
    /// Heading in radians, counter-clockwise from east.
    pub yaw: f32,
    /// Radians above the horizon, always clamped within `[-MAX_PITCH, MAX_PITCH]`.
    pub pitch: f32,
    /// Vertical field of view in radians.
    pub fov_y: f32,
}

impl Camera {
    /// At `pos`, looking towards `yaw` (radians counter-clockwise from east) and `pitch`
    /// (radians above the horizon, clamped away from the zenith/nadir poles).
    pub fn new(pos: DVec3, yaw: f32, pitch: f32) -> Self {
        let mut cam = Self { pos, yaw: 0.0, pitch: 0.0, fov_y: FOV_Y_DEGREES.to_radians() };
        cam.set_look(yaw, pitch);
        cam
    }

    /// Sets the camera's orientation, wrapping `yaw` and clamping `pitch` away from ±90°.
    pub fn set_look(&mut self, yaw: f32, pitch: f32) {
        self.yaw = yaw.rem_euclid(std::f32::consts::TAU);
        self.pitch = pitch.clamp(-MAX_PITCH, MAX_PITCH);
    }

    pub fn forward(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        Vec3::new(cp * cy, cp * sy, sp)
    }

    pub fn rotate(&mut self, d_yaw: f32, d_pitch: f32) {
        self.set_look(self.yaw + d_yaw, self.pitch + d_pitch);
    }

    /// View-projection matrix for camera-relative coordinates (the camera is at the origin).
    /// Uses reversed, infinite depth: near = 1, infinity = 0.
    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        let proj = glam::camera::rh::proj::directx::perspective_infinite_reverse(self.fov_y, aspect, NEAR_PLANE);
        let view = glam::camera::rh::view::look_to_mat4(Vec3::ZERO, self.forward(), Vec3::Z);
        proj * view
    }
}
