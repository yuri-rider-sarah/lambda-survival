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

// Sky colour seen in direction `d` (unit vector, z up), without the sun disc.
fn sky_color(d: vec3<f32>) -> vec3<f32> {
    let up = max(d.z, 0.0);
    let base = mix(g.horizon.rgb, g.zenith.rgb, pow(up, 0.6));
    // Below the horizon, fade towards a darker horizon tone.
    let below = clamp(-d.z * 3.0, 0.0, 1.0);
    return mix(base, g.horizon.rgb * 0.7, below);
}
