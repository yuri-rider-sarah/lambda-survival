// Shared by all shaders: per-frame globals.

struct Globals {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    // xyz: direction to the sun; w: daylight factor.
    sun: vec4<f32>,
    // xyz: direction to the celestial pole (the axis of the sun's path).
    pole: vec4<f32>,
    zenith: vec4<f32>,
    horizon: vec4<f32>,
    // x: fog start distance, y: fog end distance.
    fog: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;

// How quickly the sky turns from the horizon colour to the zenith colour (lower = faster).
const SKY_GRADIENT_EXPONENT: f32 = 0.6;
// Below the horizon: how fast the colour darkens with depression angle, and how dark it gets.
const BELOW_HORIZON_FADE: f32 = 3.0;
const BELOW_HORIZON_BRIGHTNESS: f32 = 0.7;

// Sky colour seen in direction `d` (unit vector, z up), without the sun.
fn sky_color(d: vec3<f32>) -> vec3<f32> {
    let up = max(d.z, 0.0);
    let base = mix(g.horizon.rgb, g.zenith.rgb, pow(up, SKY_GRADIENT_EXPONENT));
    let below = clamp(-d.z * BELOW_HORIZON_FADE, 0.0, 1.0);
    return mix(base, g.horizon.rgb * BELOW_HORIZON_BRIGHTNESS, below);
}
