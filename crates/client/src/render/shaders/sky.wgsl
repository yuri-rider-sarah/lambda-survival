// Sky: a full-screen triangle drawn behind everything.

struct VertexOut {
    @invariant @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VertexOut {
    let xy = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
    var out: VertexOut;
    out.clip = vec4<f32>(xy, 0.0, 1.0);
    out.ndc = xy;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    // Point on the near plane (depth 1 with reversed z), seen from the camera at the origin.
    let p = g.inv_view_proj * vec4<f32>(in.ndc, 1.0, 1.0);
    let d = normalize(p.xyz / p.w);
    if camera_in_water() {
        return vec4<f32>(underwater_background(d), 1.0);
    }
    return vec4<f32>(sky_with_sun(d), 1.0);
}
