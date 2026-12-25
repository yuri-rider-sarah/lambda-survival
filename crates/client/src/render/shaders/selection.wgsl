// The block the player aims at: its outline, and cracks while it is being broken.
// Reads only `view_proj` from the shared Globals uniform buffer.

struct SelectionGlobals {
    view_proj: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> g: SelectionGlobals;
@group(0) @binding(1) var block_textures: texture_2d_array<f32>;
@group(0) @binding(2) var block_sampler: sampler;

// Colour of the outline (alpha blended).
const OUTLINE_COLOR: vec4<f32> = vec4<f32>(0.0, 0.0, 0.0, 0.6);
// Cracks multiply what's behind them by this, so they read as shadowed gaps in any light.
const CRACK_SHADE: f32 = 0.3;

@vertex
fn vs_outline(@location(0) pos: vec3<f32>) -> @builtin(position) vec4<f32> {
    return g.view_proj * vec4<f32>(pos, 1.0);
}

@fragment
fn fs_outline() -> @location(0) vec4<f32> {
    return OUTLINE_COLOR;
}

struct CrackOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: u32,
    @location(2) @interpolate(flat) progress: f32,
};

@vertex
fn vs_cracks(
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) layer: u32,
    @location(3) progress: f32,
) -> CrackOut {
    var out: CrackOut;
    out.clip = g.view_proj * vec4<f32>(pos, 1.0);
    out.uv = uv;
    out.layer = layer;
    out.progress = progress;
    return out;
}

// The crack texture's alpha says when each pixel appears (see assets/textures/src/misc.txt).
@fragment
fn fs_cracks(in: CrackOut) -> @location(0) vec4<f32> {
    let appears = textureSampleLevel(block_textures, block_sampler, in.uv, in.layer, 0.0).a;
    if appears == 0.0 || appears > in.progress {
        discard;
    }
    return vec4<f32>(vec3<f32>(CRACK_SHADE), 1.0);
}
