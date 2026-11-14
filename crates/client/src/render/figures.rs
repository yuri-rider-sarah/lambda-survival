//! What other players look like: box figures (head, body, arms, legs) posed from their
//! [`Appearance`]: facing where they look, the head tilted with their gaze, lying down while
//! swimming or crawling, the legs and arms swinging as they move, and the right arm swinging as
//! they break and place blocks.
//!
//! Figures have Minecraft's proportions and are textured with skins in its layout (64×64; the
//! classic model, without the overlay layers), so existing skins can be used. Sizes are in the
//! skin's pixels, which are about the size of a block's (see [`PIXEL`]). Figures are built in
//! their own space (x right, y forward, z up, from the feet) and turned to face their yaw.

use super::item_models::ModelQuad;
use super::textures::{Atlas, SKIN_SIZE, TextureSet};
use glam::{DVec3, Mat3, Vec2, Vec3};
use lambda_engine::PlayerId;
use lambda_engine::physics::{BodyState, PLAYER_HEIGHT, WALK_SPEED};
use lambda_engine::player::Appearance;
use lambda_world::WorldShape;
use rustc_hash::FxHashMap;
use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// Height of a figure in its pixels (Minecraft's).
const FIGURE_PIXELS: f32 = 32.0;
/// Size of a figure's pixel (blocks): the figure is as tall as the player's box. That makes it
/// 0.9 of a block's pixel (1/16), close enough to look alike (Minecraft draws its players at
/// 15/16).
const PIXEL: f32 = PLAYER_HEIGHT as f32 / FIGURE_PIXELS;
/// Sizes of the boxes (width, depth, height; pixels).
const HEAD_SIZE: Vec3 = Vec3::splat(8.0);
const BODY_SIZE: Vec3 = Vec3::new(8.0, 4.0, 12.0);
const LIMB_SIZE: Vec3 = Vec3::new(4.0, 4.0, 12.0);
/// Joints, in the figure's space (pixels): the neck (bottom of the head), right shoulder and
/// right hip (the left ones mirror them).
const NECK: Vec3 = Vec3::new(0.0, 0.0, 24.0);
const SHOULDER: Vec3 = Vec3::new(6.0, 0.0, 22.0);
const HIP: Vec3 = Vec3::new(2.0, 0.0, 12.0);
/// The top of an arm is this far above its shoulder joint (pixels).
const ARM_TOP_ABOVE_SHOULDER: f32 = 2.0;
/// Where the hand holds an item, from the shoulder along the arm (pixels, arm hanging).
const HAND: Vec3 = Vec3::new(0.0, 1.0, -9.0);
/// Where each box's faces are in the skin (the corner its layout unfolds from; pixels).
const HEAD_SKIN: (u32, u32) = (0, 0);
const BODY_SKIN: (u32, u32) = (16, 16);
const RIGHT_ARM_SKIN: (u32, u32) = (40, 16);
const LEFT_ARM_SKIN: (u32, u32) = (32, 48);
const RIGHT_LEG_SKIN: (u32, u32) = (0, 16);
const LEFT_LEG_SKIN: (u32, u32) = (16, 48);
/// The skin every player wears (until players choose their own).
const DEFAULT_SKIN: &str = "skin/default";
/// Height of a lying figure's middle above the feet (blocks): low, as a crawler is on the
/// ground (the lying box, 0.9 tall, approximates a body that doesn't turn).
const LYING_CENTER: f32 = 0.25;
/// Distance covered in one walking cycle (two steps; blocks).
const STRIDE_LENGTH: f64 = 1.6;
/// Widest swing of the legs and arms while walking at full speed (radians from hanging).
const LEG_SWING: f32 = 0.6;
const ARM_WALK_SWING: f32 = 0.45;
/// How quickly the swing follows the speed (s): smooths the start and end of walking.
const STRIDE_SMOOTHING: f64 = 0.12;
/// The right arm is raised this far forward while holding something (radians), and further by
/// [`ARM_SWING`] at the height of a swing (breaking, placing).
const ARM_HOLD_RAISE: f32 = 0.3;
const ARM_SWING: f32 = 1.1;

/// A box of a figure, placed: its quads (a unit cube) taken through `linear` to `offset`
/// (camera-relative).
pub struct Placed<'a> {
    pub quads: &'a [ModelQuad],
    pub linear: Mat3,
    pub offset: Vec3,
}

/// The right hand of a figure: its orientation (the arm's, hanging down its −z, forward +y) and
/// position (camera-relative).
pub struct Hand {
    pub rotation: Mat3,
    pub pos: Vec3,
}

/// Each player's walking cycle.
#[derive(Copy, Clone)]
struct Stride {
    /// Where their feet were when last drawn, and when (s).
    feet: DVec3,
    seconds: f64,
    /// Through the walking cycle (radians).
    phase: f32,
    /// How fast they move, smoothed, as a fraction of walking speed (0–1).
    pace: f32,
}

pub struct Figures {
    head: Vec<ModelQuad>,
    body: Vec<ModelQuad>,
    right_arm: Vec<ModelQuad>,
    left_arm: Vec<ModelQuad>,
    right_leg: Vec<ModelQuad>,
    left_leg: Vec<ModelQuad>,
    strides: FxHashMap<PlayerId, Stride>,
}

impl Figures {
    /// Figures wearing the default skin, from `skins`.
    pub fn new(skins: &TextureSet) -> Self {
        let skin = skins.layer(DEFAULT_SKIN);
        Self {
            head: skin_box(skin, HEAD_SKIN, HEAD_SIZE),
            body: skin_box(skin, BODY_SKIN, BODY_SIZE),
            right_arm: skin_box(skin, RIGHT_ARM_SKIN, LIMB_SIZE),
            left_arm: skin_box(skin, LEFT_ARM_SKIN, LIMB_SIZE),
            right_leg: skin_box(skin, RIGHT_LEG_SKIN, LIMB_SIZE),
            left_leg: skin_box(skin, LEFT_LEG_SKIN, LIMB_SIZE),
            strides: FxHashMap::default(),
        }
    }

    /// Forgets players no longer drawn.
    pub fn retain(&mut self, mut keep: impl FnMut(PlayerId) -> bool) {
        self.strides.retain(|&id, _| keep(id));
    }

    /// The boxes of player `id`'s figure, looking like `appearance`, drawn at `seconds` (a
    /// steady clock) seen from `camera`; and their right hand.
    pub fn pose(
        &mut self,
        id: PlayerId,
        appearance: &Appearance,
        camera: DVec3,
        seconds: f64,
        shape: WorldShape,
    ) -> (Vec<Placed<'_>>, Hand) {
        let pose = appearance.pose;
        let stride = self.stride(id, pose.feet, seconds, shape);
        let feet = DVec3::new(shape.delta_x_f64(camera.x, pose.feet.x), pose.feet.y - camera.y, pose.feet.z - camera.z)
            .as_vec3();

        // The body: facing the yaw, and lying face down (head forward) while lying.
        let facing = Mat3::from_rotation_z(pose.yaw - FRAC_PI_2);
        let lying = matches!(pose.body, BodyState::Swimming | BodyState::Crawling | BodyState::ClimbingOut);
        // `body` scales the figure's pixels too.
        let (body, origin) = if lying {
            let body = facing * Mat3::from_rotation_x(-FRAC_PI_2) * PIXEL;
            // The figure's middle at the lying height.
            let middle = Vec3::Z * FIGURE_PIXELS / 2.0;
            (body, feet + Vec3::Z * LYING_CENTER - body * middle)
        } else {
            (facing * PIXEL, feet)
        };
        let at = |p: Vec3| origin + body * p;

        // Limbs: swinging while moving, the right arm raised to hold and swing.
        let walk = stride.phase.sin() * stride.pace;
        let swing = pose.swing.map_or(0.0, |s| (s.clamp(0.0, 1.0) * PI).sin());
        let holding = if appearance.held.is_some() { ARM_HOLD_RAISE } else { 0.0 };
        let right_arm = Mat3::from_rotation_x(holding + ARM_SWING * swing - ARM_WALK_SWING * walk);
        let left_arm = Mat3::from_rotation_x(ARM_WALK_SWING * walk);
        let right_leg = Mat3::from_rotation_x(LEG_SWING * walk);
        let left_leg = Mat3::from_rotation_x(-LEG_SWING * walk);
        let mirror = Vec3::new(-1.0, 1.0, 1.0);
        let shoulder_to_middle = Vec3::Z * (ARM_TOP_ABOVE_SHOULDER - LIMB_SIZE.z / 2.0);
        let hip_to_middle = Vec3::Z * (-LIMB_SIZE.z / 2.0);

        let limb = |quads, joint: Vec3, turn: Mat3, to_middle: Vec3, size: Vec3| {
            placed(quads, body * turn * Mat3::from_diagonal(size), at(joint) + body * turn * to_middle)
        };
        // The head turns with the gaze, whatever the body does.
        let gaze = facing * Mat3::from_rotation_x(pose.pitch) * PIXEL;
        let head =
            placed(&self.head, gaze * Mat3::from_diagonal(HEAD_SIZE), at(NECK) + gaze * Vec3::Z * (HEAD_SIZE.z / 2.0));
        let torso =
            placed(&self.body, body * Mat3::from_diagonal(BODY_SIZE), at(Vec3::Z * (HIP.z + BODY_SIZE.z / 2.0)));
        let hand = Hand { rotation: body * right_arm / PIXEL, pos: at(SHOULDER) + body * right_arm * HAND };
        let parts = vec![
            head,
            torso,
            limb(&self.right_arm, SHOULDER, right_arm, shoulder_to_middle, LIMB_SIZE),
            limb(&self.left_arm, SHOULDER * mirror, left_arm, shoulder_to_middle, LIMB_SIZE),
            limb(&self.right_leg, HIP, right_leg, hip_to_middle, LIMB_SIZE),
            limb(&self.left_leg, HIP * mirror, left_leg, hip_to_middle, LIMB_SIZE),
        ];
        (parts, hand)
    }

    /// Moves player `id`'s walking cycle on to their feet being at `feet` at `seconds`.
    fn stride(&mut self, id: PlayerId, feet: DVec3, seconds: f64, shape: WorldShape) -> Stride {
        let stride = self.strides.entry(id).or_insert(Stride { feet, seconds, phase: 0.0, pace: 0.0 });
        let dt = seconds - stride.seconds;
        if dt > 0.0 {
            let distance = shape.delta_x_f64(stride.feet.x, feet.x).hypot(feet.y - stride.feet.y);
            let pace = (distance / dt / WALK_SPEED).min(1.0) as f32;
            let follow = 1.0 - (-dt / STRIDE_SMOOTHING).exp() as f32;
            stride.pace += (pace - stride.pace) * follow;
            stride.phase = ((stride.phase as f64 + distance / STRIDE_LENGTH * TAU as f64) % TAU as f64) as f32;
            stride.feet = feet;
            stride.seconds = seconds;
        }
        *stride
    }
}

fn placed(quads: &[ModelQuad], linear: Mat3, offset: Vec3) -> Placed<'_> {
    Placed { quads, linear, offset }
}

/// A box `size` pixels (width, depth, height) as a unit cube centred on the origin, its faces
/// textured from skin `layer` as Minecraft lays them out from the corner `(u, v)`: each face is
/// seen from outside, upright (the top and bottom with the front towards the bottom of the
/// picture).
fn skin_box(layer: u16, (u, v): (u32, u32), size: Vec3) -> Vec<ModelQuad> {
    let (w, d, h) = (size.x as u32, size.y as u32, size.z as u32);
    // Per face: the outward normal, the picture's right and up, and where the picture is in
    // the skin (left, top, width, height).
    let faces = [
        (Vec3::Z, Vec3::NEG_X, Vec3::NEG_Y, (u + d, v, w, d)),
        (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y, (u + d + w, v, w, d)),
        (Vec3::X, Vec3::Y, Vec3::Z, (u, v + d, d, h)),
        (Vec3::Y, Vec3::NEG_X, Vec3::Z, (u + d, v + d, w, h)),
        (Vec3::NEG_X, Vec3::NEG_Y, Vec3::Z, (u + d + w, v + d, d, h)),
        (Vec3::NEG_Y, Vec3::X, Vec3::Z, (u + 2 * d + w, v + d, w, h)),
    ];
    faces
        .into_iter()
        .map(|(normal, right, up, (left, top, width, height))| {
            let corner = |r: f32, u: f32| (normal + right * r + up * u) * 0.5;
            let uv = |x: u32, y: u32| Vec2::new(x as f32, y as f32) / SKIN_SIZE as f32;
            let (x0, y0, x1, y1) = (left, top, left + width, top + height);
            ModelQuad {
                // Bottom left, bottom right, top right, top left.
                corners: [corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0)],
                uvs: [uv(x0, y1), uv(x1, y1), uv(x1, y0), uv(x0, y0)],
                normal,
                atlas: Atlas::Skins,
                layer,
            }
        })
        .collect()
}
