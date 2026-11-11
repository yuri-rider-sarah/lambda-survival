// Shared by all shaders: per-frame globals.

struct Globals {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    // xyz: direction to the sun.
    sun: vec4<f32>,
    // xyz: direction to the celestial pole (the axis of the sun's path);
    // w: sine of the sun's angular radius (half the side of the square sun).
    pole: vec4<f32>,
    // rgb: colour of the sun disc (zero once it has set).
    sun_color: vec4<f32>,
    // rgb: direct sunlight on a surface facing the sun (zero at night).
    sunlight: vec4<f32>,
    // rgb: light from the sky dome.
    ambient: vec4<f32>,
    zenith: vec4<f32>,
    horizon: vec4<f32>,
    // rgb: sunrise/sunset glow added to the horizon on the sun's side.
    glow: vec4<f32>,
    // x: fog start distance, y: fog end distance.
    fog: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;

// How quickly the sky turns from the horizon colour to the zenith colour (lower = faster).
const SKY_GRADIENT_EXPONENT: f32 = 0.6;
// Below the horizon: how fast the colour darkens with depression angle, and how dark it gets.
const BELOW_HORIZON_FADE: f32 = 3.0;
const BELOW_HORIZON_BRIGHTNESS: f32 = 0.7;
// How tightly the sunset glow is concentrated around the sun's direction (higher = narrower).
const GLOW_FOCUS: f32 = 3.0;
// How quickly the glow fades with angle above or below the horizon (higher = thinner band).
const GLOW_HEIGHT_FALLOFF: f32 = 5.0;

// Sky colour seen in direction `d` (unit vector, z up), without the sun.
fn sky_color(d: vec3<f32>) -> vec3<f32> {
    // Sunset glow, strongest on the horizon in the sun's direction.
    let towards_sun = max(dot(normalize(vec2<f32>(d.xy) + 1e-6), normalize(g.sun.xy + 1e-6)), 0.0);
    let glow_height = pow(1.0 - clamp(abs(d.z), 0.0, 1.0), GLOW_HEIGHT_FALLOFF);
    let horizon = g.horizon.rgb + g.glow.rgb * pow(towards_sun, GLOW_FOCUS) * glow_height;

    let up = max(d.z, 0.0);
    let base = mix(horizon, g.zenith.rgb, pow(up, SKY_GRADIENT_EXPONENT));
    let below = clamp(-d.z * BELOW_HORIZON_FADE, 0.0, 1.0);
    return mix(base, horizon * BELOW_HORIZON_BRIGHTNESS, below);
}
