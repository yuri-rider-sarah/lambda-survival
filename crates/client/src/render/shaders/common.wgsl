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

// Brightness of unlit surfaces, so caves are dark but not pitch black.
const MIN_BRIGHTNESS: f32 = 0.02;
// Per-face data, in face order: east, west, north, south, up, down, plants (crossed quads).
// Shading of block light, so block shapes stay readable in torchlight.
const FACE_SHADE: array<f32, 7> = array<f32, 7>(0.8, 0.8, 0.9, 0.9, 1.0, 0.55, 0.92);
// How much sky-dome light reaches each face: the sky is above, so tops get all of it, sides
// see half the dome and bottoms only light reflected from the ground.
const SKY_DOME: array<f32, 7> = array<f32, 7>(0.8, 0.8, 0.8, 0.8, 1.0, 0.5, 0.85);
// Cutout pixels with alpha below this are discarded.
const CUTOUT_THRESHOLD: f32 = 0.5;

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
    let d_horiz = length(d.xy);
    let s_horiz = length(g.sun.xy);
    let towards_sun = select(
        0.0,
        max(dot(d.xy / max(d_horiz, 1e-6), g.sun.xy / max(s_horiz, 1e-6)), 0.0),
        d_horiz > 1e-6 && s_horiz > 1e-6,
    );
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

// Direction the sun shines from, as seen at a surface: refracted towards straight up under
// water.
fn sun_direction(in_water: bool) -> vec3<f32> {
    return select(g.sun.xyz, sun_under_water(), in_water);
}

// Light on a surface (before its texture), from the light engine's sky and block levels (0–1)
// there. `dome` and `shade` are its SKY_DOME and FACE_SHADE, `facing_sun` the cosine towards
// `sun_direction`, and `water_depth` how far below a liquid surface it is (negative if not in
// a liquid; >= WATER_ROOFED if the water above is roofed over).
fn illumination(sky: f32, block: f32, dome: f32, shade: f32, facing_sun: f32, water_depth: f32) -> vec3<f32> {
    var sky_light: vec3<f32>;
    var block_light: vec3<f32>;
    if water_depth >= 0.0 {
        sky_light = underwater_sky_illumination(sky, dome, facing_sun, water_depth);
        block_light = underwater_block_illumination(block, shade);
    } else {
        sky_light = sky_illumination(sky, dome, facing_sun);
        block_light = block_illumination(block, shade);
    }
    // Light sources don't add up in this lighting model; the brighter one wins.
    return max(max(sky_light, block_light), vec3<f32>(MIN_BRIGHTNESS));
}

// FACE_SHADE and SKY_DOME for a surface facing any direction `n` (unit vector): the face
// values blended by the squared components of the normal, which sum to 1.
fn face_shade_towards(n: vec3<f32>) -> f32 {
    let up = max(n.z, 0.0);
    let down = max(-n.z, 0.0);
    return FACE_SHADE[0] * n.x * n.x + FACE_SHADE[2] * n.y * n.y + FACE_SHADE[4] * up * up + FACE_SHADE[5] * down * down;
}

fn sky_dome_towards(n: vec3<f32>) -> f32 {
    let up = max(n.z, 0.0);
    let down = max(-n.z, 0.0);
    return SKY_DOME[0] * (n.x * n.x + n.y * n.y) + SKY_DOME[4] * up * up + SKY_DOME[5] * down * down;
}

// Final colour of something of colour `rgb` at `rel` (camera-relative): fog, then any water
// between it and the camera (see water.wgsl for `depth`, `sky` and `block`).
fn fog_and_water(rgb: vec3<f32>, rel: vec3<f32>, depth: f32, sky: f32, block: f32) -> vec3<f32> {
    // Fog depends on horizontal distance, matching how chunks are loaded.
    let fog = smoothstep(g.fog.x, g.fog.y, length(rel.xy));
    var color = rgb;
    if fog > 0.0 {
        let len = length(rel);
        let dir = select(vec3<f32>(0.0, 0.0, 1.0), rel / max(len, 1e-6), len > 1e-6);
        color = mix(rgb, sky_color(dir), fog);
    }
    return through_water(color, rel, depth, sky, block);
}
