// Terrain: packed section vertices (see render/mesh.rs) drawn per section instance.
//
// Liquids also have inner faces, so their surface shows from inside too.

@group(0) @binding(1) var block_textures: texture_2d_array<f32>;
@group(0) @binding(2) var block_sampler: sampler;

// Brightness of unlit surfaces, so caves are dark but not pitch black.
const MIN_BRIGHTNESS: f32 = 0.02;
// Shading of block light per face, so block shapes stay readable in torchlight:
// east, west, north, south, up, down, plants.
const FACE_SHADE: array<f32, 7> = array<f32, 7>(0.8, 0.8, 0.9, 0.9, 1.0, 0.55, 0.92);
// How much sky-dome light reaches each face: the sky is above, so tops get all of it, sides
// see half the dome and bottoms only light reflected from the ground. Same face order.
const SKY_DOME: array<f32, 7> = array<f32, 7>(0.8, 0.8, 0.8, 0.8, 1.0, 0.5, 0.85);
// Outward normals, same face order. Plants (index 6) take sunlight from any direction at a
// fixed fraction instead (see PLANT_SUN).
const NORMALS: array<vec3<f32>, 6> = array<vec3<f32>, 6>(
    vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(-1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0),
    vec3<f32>(0.0, -1.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 0.0, -1.0),
);
// Fraction of direct sunlight that plant quads receive, regardless of the sun's direction.
const PLANT_SUN: f32 = 0.6;
// Ambient occlusion: brightness of a fully occluded vertex, and the gain per open side (0–3).
const AO_MIN: f32 = 0.55;
const AO_STEP: f32 = 0.15;
// Cutout pixels with alpha below this are discarded.
const CUTOUT_THRESHOLD: f32 = 0.5;

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: u32,
    @location(2) light: vec3<f32>,
    @location(3) rel_pos: vec3<f32>,
    // Depth below a liquid surface (blocks), or -1 if the face looks out into no liquid.
    @location(4) water_depth: f32,
    // Sky and block light levels (0–1).
    @location(5) levels: vec2<f32>,
};

@vertex
fn vs_main(@location(0) data: vec2<u32>, @location(1) origin: vec3<f32>) -> VertexOut {
    let w0 = data.x;
    let w1 = data.y;
    let local = vec3<f32>(f32(w0 & 63u), f32((w0 >> 6u) & 63u), f32((w0 >> 12u) & 63u));
    let face = (w0 >> 18u) & 7u;
    let corner = (w0 >> 21u) & 3u;
    let rotation = (w0 >> 23u) & 3u;
    let water = w0 >> 25u;

    var uv = vec2<f32>(select(0.0, 1.0, corner == 1u || corner == 2u), select(0.0, 1.0, corner <= 1u));
    for (var i = 0u; i < rotation; i++) {
        uv = vec2<f32>(1.0 - uv.y, uv.x);
    }

    var face_shade = FACE_SHADE;
    var sky_dome = SKY_DOME;
    var normals = NORMALS;
    let sky = f32((w1 >> 12u) & 255u) / 255.0;
    let block = f32((w1 >> 20u) & 255u) / 255.0;
    let ao = AO_MIN + AO_STEP * f32((w1 >> 28u) & 3u);

    // Under water the sun shines down steeper, refracted at the surface.
    let sun_dir = select(g.sun.xyz, sun_under_water(), water > 0u);
    var facing_sun = PLANT_SUN;
    if face < 6u {
        facing_sun = max(dot(normals[face], sun_dir), 0.0);
    }
    var sky_light: vec3<f32>;
    var block_light: vec3<f32>;
    if water > 0u {
        sky_light = underwater_sky_illumination(sky, sky_dome[face], facing_sun, f32(water - 1u));
        block_light = underwater_block_illumination(block, face_shade[face]);
    } else {
        sky_light = sky_illumination(sky, sky_dome[face], facing_sun);
        block_light = block_illumination(block, face_shade[face]);
    }
    let light = max(max(sky_light, block_light), vec3<f32>(MIN_BRIGHTNESS)) * ao;

    let pos = origin + local;
    var out: VertexOut;
    out.clip = g.view_proj * vec4<f32>(pos, 1.0);
    out.uv = uv;
    out.layer = w1 & 4095u;
    out.light = light;
    out.rel_pos = pos;
    out.water_depth = f32(water) - 1.0;
    out.levels = vec2<f32>(sky, block);
    return out;
}

fn finish(rgb: vec3<f32>, alpha: f32, in: VertexOut) -> vec4<f32> {
    // Fog depends on horizontal distance, matching how chunks are loaded.
    let fog = smoothstep(g.fog.x, g.fog.y, length(in.rel_pos.xy));
    let fog_color = sky_color(normalize(in.rel_pos));
    let color = mix(rgb, fog_color, fog);
    return vec4<f32>(through_water(color, in.rel_pos, in.water_depth, in.levels.x, in.levels.y), alpha);
}

@fragment
fn fs_solid(in: VertexOut) -> @location(0) vec4<f32> {
    let c = textureSample(block_textures, block_sampler, in.uv, in.layer);
    return finish(c.rgb * in.light, 1.0, in);
}

@fragment
fn fs_cutout(in: VertexOut) -> @location(0) vec4<f32> {
    let c = textureSample(block_textures, block_sampler, in.uv, in.layer);
    if c.a < CUTOUT_THRESHOLD {
        discard;
    }
    return finish(c.rgb * in.light, 1.0, in);
}

@fragment
fn fs_translucent(in: VertexOut) -> @location(0) vec4<f32> {
    let c = textureSample(block_textures, block_sampler, in.uv, in.layer);
    return finish(c.rgb * in.light, c.a, in);
}
