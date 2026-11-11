// Sky: a full-screen triangle drawn behind everything.

// Half the side of the square sun, as a fraction of the distance to it (about 2.6°).
const SUN_HALF_SIZE: f32 = 0.045;
const SUN_COLOR: vec3<f32> = vec3<f32>(1.0, 0.97, 0.88);
// The glow around the sun: colour, intensity and tightness (higher = smaller).
const SUN_GLOW_COLOR: vec3<f32> = vec3<f32>(1.0, 0.8, 0.55);
const SUN_GLOW_STRENGTH: f32 = 0.35;
const SUN_GLOW_TIGHTNESS: f32 = 48.0;
// Sun elevation range over which it fades in at sunrise and out at sunset.
const SUN_FADE_ELEVATION: f32 = 0.05;

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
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
    var color = sky_color(d);
    let sun = g.sun.xyz;
    let s = dot(d, sun);
    let sun_up = smoothstep(-SUN_FADE_ELEVATION, SUN_FADE_ELEVATION, sun.z);
    color += SUN_GLOW_COLOR * pow(max(s, 0.0), SUN_GLOW_TIGHTNESS) * SUN_GLOW_STRENGTH * sun_up;
    // A square sun: edges parallel and perpendicular to its path across the sky.
    let along = normalize(cross(g.pole.xyz, sun));
    let across = cross(sun, along);
    if s > 0.0 && max(abs(dot(d, along)), abs(dot(d, across))) < SUN_HALF_SIZE {
        color = mix(color, SUN_COLOR, sun_up);
    }
    return vec4<f32>(color, 1.0);
}
