// Models (loose items, other players and what they hold, the item in the player's hand): quads
// facing any direction, lit like terrain from the light engine's levels where the model is.

@group(0) @binding(1) var block_textures: texture_2d_array<f32>;
@group(0) @binding(2) var block_sampler: sampler;
@group(0) @binding(3) var skin_textures: texture_2d_array<f32>;

// Set in a vertex's layer when it is a layer of the skin array (`SKIN_LAYER` in
// `render/model_pass.rs`).
const SKIN_LAYER: u32 = 0x10000u;

struct VertexIn {
    // Camera-relative position.
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    // Unit normal in world space.
    @location(2) normal: vec3<f32>,
    // Sky and block light levels (0–1) where the item is.
    @location(3) levels: vec2<f32>,
    // Depth below a liquid surface (blocks), or -1 if the item is not in a liquid.
    @location(4) water_depth: f32,
    // Texture layer, with SKIN_LAYER set for the skin array.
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

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    // Both sampled, so the sampling stays in uniform control flow.
    let layer = in.layer & (SKIN_LAYER - 1u);
    let block = textureSample(block_textures, block_sampler, in.uv, layer);
    let skin = textureSample(skin_textures, block_sampler, in.uv, layer);
    let c = select(block, skin, (in.layer & SKIN_LAYER) != 0u);
    if c.a < CUTOUT_THRESHOLD {
        discard;
    }
    let n = normalize(in.normal);
    let facing_sun = max(dot(n, sun_direction(in.water_depth >= 0.0)), 0.0);
    let light = illumination(
        in.levels.x, in.levels.y, sky_dome_towards(n), face_shade_towards(n), facing_sun, in.water_depth,
    );
    let rgb = fog_and_water(c.rgb * light, in.rel_pos, in.water_depth, in.levels.x, in.levels.y);
    return vec4<f32>(rgb, 1.0);
}
