// Terrain: packed section vertices (see render/mesh.rs) drawn per section instance.

@group(0) @binding(1) var block_textures: texture_2d_array<f32>;
@group(0) @binding(2) var block_sampler: sampler;

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) layer: u32,
    @location(2) light: vec3<f32>,
    @location(3) rel_pos: vec3<f32>,
};

// Brightness for a light level in 0..1 (roughly 0.8 per level, like classic block games).
fn light_curve(l: f32) -> f32 {
    return pow(0.8, 15.0 * (1.0 - l));
}

@vertex
fn vs_main(@location(0) data: vec2<u32>, @location(1) origin: vec3<f32>) -> VertexOut {
    let w0 = data.x;
    let w1 = data.y;
    let local = vec3<f32>(f32(w0 & 63u), f32((w0 >> 6u) & 63u), f32((w0 >> 12u) & 63u));
    let face = (w0 >> 18u) & 7u;
    let corner = (w0 >> 21u) & 3u;
    let rotation = (w0 >> 23u) & 3u;

    var uv = vec2<f32>(select(0.0, 1.0, corner == 1u || corner == 2u), select(0.0, 1.0, corner <= 1u));
    for (var i = 0u; i < rotation; i++) {
        uv = vec2<f32>(1.0 - uv.y, uv.x);
    }

    // Directional shading: east, west, north, south, up, down, plants.
    var face_shade = array<f32, 7>(0.8, 0.8, 0.9, 0.9, 1.0, 0.55, 0.92);
    let sky = f32((w1 >> 12u) & 255u) / 255.0;
    let block = f32((w1 >> 20u) & 255u) / 255.0;
    let ao = 0.55 + 0.15 * f32((w1 >> 28u) & 3u);

    let sky_light = light_curve(sky) * g.sun.w * vec3<f32>(0.95, 0.97, 1.0);
    let block_light = light_curve(block) * vec3<f32>(1.0, 0.86, 0.68);
    let light = max(max(sky_light, block_light), vec3<f32>(0.02)) * face_shade[face] * ao;

    let pos = origin + local;
    var out: VertexOut;
    out.clip = g.view_proj * vec4<f32>(pos, 1.0);
    out.uv = uv;
    out.layer = w1 & 4095u;
    out.light = light;
    out.rel_pos = pos;
    return out;
}

fn finish(rgb: vec3<f32>, alpha: f32, in: VertexOut) -> vec4<f32> {
    // Fog depends on horizontal distance, matching how chunks are loaded.
    let fog = smoothstep(g.fog.x, g.fog.y, length(in.rel_pos.xy));
    let fog_color = sky_color(normalize(in.rel_pos));
    return vec4<f32>(mix(rgb, fog_color, fog), alpha);
}

@fragment
fn fs_solid(in: VertexOut) -> @location(0) vec4<f32> {
    let c = textureSample(block_textures, block_sampler, in.uv, in.layer);
    return finish(c.rgb * in.light, 1.0, in);
}

@fragment
fn fs_cutout(in: VertexOut) -> @location(0) vec4<f32> {
    let c = textureSample(block_textures, block_sampler, in.uv, in.layer);
    if c.a < 0.5 {
        discard;
    }
    return finish(c.rgb * in.light, 1.0, in);
}

@fragment
fn fs_translucent(in: VertexOut) -> @location(0) vec4<f32> {
    let c = textureSample(block_textures, block_sampler, in.uv, in.layer);
    return finish(c.rgb * in.light, c.a, in);
}
