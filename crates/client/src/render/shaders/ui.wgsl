// The 2D interface: coloured rectangles, item icons (from the block texture array) and text
// (from the font atlas). Positions arrive in clip space.

@group(0) @binding(0) var textures: texture_2d_array<f32>;
@group(0) @binding(1) var font: texture_2d<f32>;
@group(0) @binding(2) var ui_sampler: sampler;

// Kinds of quad (see render/ui/mod.rs).
const KIND_COLOR: u32 = 0u;
const KIND_TEXTURE: u32 = 1u;
const KIND_TEXT: u32 = 2u;
const KIND_TRANSLUCENT_TEXTURE: u32 = 3u;
// Icon pixels with alpha below this are left out, as in the world.
const ICON_CUTOUT: f32 = 0.5;

struct VertexIn {
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) kind: u32,
    @location(4) layer: u32,
};

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) kind: u32,
    @location(3) @interpolate(flat) layer: u32,
};

@vertex
fn vs_main(in: VertexIn) -> VertexOut {
    var out: VertexOut;
    out.clip = vec4<f32>(in.pos, 0.0, 1.0);
    out.uv = in.uv;
    out.color = in.color;
    out.kind = in.kind;
    out.layer = in.layer;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    if in.kind == KIND_TEXTURE {
        let c = textureSampleLevel(textures, ui_sampler, in.uv, in.layer, 0.0);
        if c.a < ICON_CUTOUT {
            discard;
        }
        return vec4<f32>(c.rgb * in.color.rgb, in.color.a);
    }
    if in.kind == KIND_TRANSLUCENT_TEXTURE {
        let c = textureSampleLevel(textures, ui_sampler, in.uv, in.layer, 0.0);
        return vec4<f32>(c.rgb * in.color.rgb, c.a * in.color.a);
    }
    if in.kind == KIND_TEXT {
        let coverage = textureSampleLevel(font, ui_sampler, in.uv, 0.0).a;
        if coverage < 0.5 {
            discard;
        }
        return in.color;
    }
    return in.color;
}
