// Models (loose items, other players and what they hold, the item in the player's hand): quads
// facing any direction, lit like terrain from the light engine's levels where the model is.
// Separate fragment entry points sample either the block/item array or the skin array directly
// so out-of-bounds texture layers are never sampled.

@group(0) @binding(1) var block_textures: texture_2d_array<f32>;
@group(0) @binding(2) var block_sampler: sampler;
@group(0) @binding(3) var skin_textures: texture_2d_array<f32>;

struct VertexIn {
    // Camera-relative position.
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    // Unit normal in world space.
    @location(2) normal: vec3<f32>,
    // Sky and block light levels (0–1) where the model is.
    @location(3) levels: vec2<f32>,
    // Depth below a liquid surface (blocks), or -1 if not in a liquid (>= WATER_ROOFED if roofed).
    @location(4) water_depth: f32,
    // Texture array layer.
    @location(5) layer: u32,
};

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: u32,
    @location(2) normal: vec3<f32>,
    @location(3) rel_pos: vec3<f32>,
    @location(4) levels: vec2<f32>,
    @location(5) water_depth: f32,
};

@vertex
fn vs_main(in: VertexIn) -> VertexOut {
    var out: VertexOut;
    out.clip = g.view_proj * vec4<f32>(in.pos, 1.0);
    out.uv = in.uv;
    out.layer = in.layer;
    out.normal = in.normal;
    out.rel_pos = in.pos;
    out.levels = in.levels;
    out.water_depth = in.water_depth;
    return out;
}

fn shade_model(in: VertexOut, rgb: vec3<f32>) -> vec3<f32> {
    let n = normalize(in.normal);
    let facing_sun = max(dot(n, sun_direction(in.water_depth >= 0.0)), 0.0);
    let light = illumination(
        in.levels.x, in.levels.y, sky_dome_towards(n), face_shade_towards(n), facing_sun, in.water_depth,
    );
    return fog_and_water(rgb * light, in.rel_pos, in.water_depth, in.levels.x, in.levels.y);
}

@fragment
fn fs_block(in: VertexOut) -> @location(0) vec4<f32> {
    let c = textureSample(block_textures, block_sampler, in.uv, in.layer);
    if c.a < CUTOUT_THRESHOLD {
        discard;
    }
    return vec4<f32>(shade_model(in, c.rgb), 1.0);
}

@fragment
fn fs_block_translucent(in: VertexOut) -> @location(0) vec4<f32> {
    let c = textureSample(block_textures, block_sampler, in.uv, in.layer);
    return vec4<f32>(shade_model(in, c.rgb), c.a);
}

@fragment
fn fs_skin(in: VertexOut) -> @location(0) vec4<f32> {
    let c = textureSample(skin_textures, block_sampler, in.uv, in.layer);
    if c.a < CUTOUT_THRESHOLD {
        discard;
    }
    return vec4<f32>(shade_model(in, c.rgb), 1.0);
}
