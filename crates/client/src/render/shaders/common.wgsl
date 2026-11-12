// Shared by all shaders: per-frame globals, sky colours and the lighting model.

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
    // The water around the camera (see water.wgsl). x: 1 when the camera is in water;
    // y: depth of the camera below the water surface (blocks); z: 1 when that surface is open
    // to the air (else the water is roofed over and y is 0).
    water: vec4<f32>,
    // x: sky light level (0–1) where daylight enters the water: just above an open surface,
    // else at the camera; y: block light level (0–1) at the camera; z: light levels water
    // absorbs per block (its `light_absorption`).
    water_light: vec4<f32>,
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
// The halo around the sun: intensity and tightness (higher = smaller).
const SUN_GLOW_STRENGTH: f32 = 0.35;
const SUN_GLOW_TIGHTNESS: f32 = 48.0;

// Brightness lost per light level (classic block games use about 0.8).
const LIGHT_FALLOFF: f32 = 0.8;
// Tint of block light (torches).
const BLOCK_LIGHT_TINT: vec3<f32> = vec3<f32>(1.0, 0.86, 0.68);
// Direct sunlight stands in for "can see the sun" with "can see the sky straight up", which is
// what full sky light (15) means. Surfaces whose sky light is at or below this level (it arrived
// sideways, or through leaves or water) are in shade; between it and 15 the sun fades in, which
// softens shadow edges where vertex light is averaged over several blocks.
const SHADE_AT_SKY_LIGHT: f32 = 14.0;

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

// Sky colour seen in direction `d`, with the sun and its halo.
fn sky_with_sun(d: vec3<f32>) -> vec3<f32> {
    var color = sky_color(d);
    let sun = g.sun.xyz;
    let s = dot(d, sun);
    color += g.sun_color.rgb * pow(max(s, 0.0), SUN_GLOW_TIGHTNESS) * SUN_GLOW_STRENGTH;
    // A square sun: edges parallel and perpendicular to its path across the sky, hidden below
    // the horizon.
    let along = normalize(cross(g.pole.xyz, sun));
    let across = cross(sun, along);
    if s > 0.0 && d.z > 0.0 && max(abs(dot(d, along)), abs(dot(d, across))) < g.pole.w {
        color = max(color, g.sun_color.rgb);
    }
    return color;
}

// Brightness for a light level in 0..1 (roughly 0.8 per level, like classic block games).
fn light_curve(l: f32) -> f32 {
    return pow(LIGHT_FALLOFF, 15.0 * (1.0 - l));
}

// How much direct sunlight reaches a place with sky light level `sky` (0–1): see
// SHADE_AT_SKY_LIGHT.
fn sun_share(sky: f32) -> f32 {
    return clamp(sky * 15.0 - SHADE_AT_SKY_LIGHT, 0.0, 1.0) / (15.0 - SHADE_AT_SKY_LIGHT);
}

// Daylight on a surface with sky light level `sky` (0–1) that sees `dome` of the sky dome and
// faces the sun at cosine `facing_sun`.
fn sky_illumination(sky: f32, dome: f32, facing_sun: f32) -> vec3<f32> {
    return light_curve(sky) * (g.ambient.rgb * dome + g.sunlight.rgb * facing_sun * sun_share(sky));
}

// Torchlight at block light level `block` (0–1) on a face with shading `shade`.
fn block_illumination(block: f32, shade: f32) -> vec3<f32> {
    return light_curve(block) * BLOCK_LIGHT_TINT * shade;
}
