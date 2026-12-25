// Optics of water: the colour of light under water and the water between a surface and the
// viewer. The same physics applies whether the camera is above or below the surface.
//
// - How bright light is under water comes from the light engine, which dims daylight sinking
//   into water and torchlight crossing it by the water's `light_absorption` (a luminance
//   average). Here it only gets its colour: water absorbs red fastest and blue slowest, so the
//   light turns blue-green with the distance it crossed (tinted at constant luminance, so the
//   brightness stays the engine's).
// - Along a view ray, water absorbs and scatters light, so what lies behind dims as
//   exp(-extinction × length) (Beer–Lambert). Light scattered towards the viewer along the ray
//   is added: that is the colour of the water itself. It is brighter near the surface, where
//   the light is stronger.
//
// Lengths are in blocks, taken as metres.

// Refractive index of water relative to air: the sun shines down steeper under water.
const WATER_IOR: f32 = 1.333;
// Absorption coefficient (per block) for red, green, blue. Pure water absorbs about 0.45, 0.06
// and 0.015 per metre; these are a little murkier, like a clear lake. The luminance of light
// that crossed a few blocks of this dims by about 0.1 per block, which is water's
// `light_absorption` (0.45 levels of ×0.8) in blocks.ron.
const WATER_ABSORPTION: vec3<f32> = vec3<f32>(0.35, 0.07, 0.035);
// Scattering coefficient (per block), by suspended particles, which scatter all colours alike.
// Together with absorption it sets how far one can see: contrast drops to 5% after
// 3 / (absorption + scattering) blocks, about 25 blocks in blue.
const WATER_SCATTERING: vec3<f32> = vec3<f32>(0.085, 0.085, 0.085);
const WATER_EXTINCTION: vec3<f32> = WATER_ABSORPTION + WATER_SCATTERING;
// Share of the light falling on a bit of water that it scatters towards a given viewer, per unit
// of scattering. Isotropic scattering of light arriving mostly from above gives about 0.3.
const WATER_SCATTER_TOWARDS_VIEWER: f32 = 0.3;
// Relative luminance of linear RGB.
const LUMINANCE: vec3<f32> = vec3<f32>(0.2126, 0.7152, 0.0722);
// Stands for "no end" in ray lengths through water (blocks).
const WATER_UNBOUNDED: f32 = 1e6;
// Below this, an exponent is treated as zero in closed-form integrals.
const WATER_EPSILON: f32 = 1e-4;
// Sentinel `water_depth` value meaning the liquid column above is roofed over (no open surface):
// matches `ROOFED_WATER - 1` from `render/mesh.rs` (`water == 63u`).
const WATER_ROOFED: f32 = 62.0;
// Mild tint path length used for roofed underwater caves where sky light entered sideways.
const ROOFED_TINT_PATH: f32 = 4.0;

fn camera_in_water() -> bool {
    return g.water.x > 0.5;
}

// Whether the water above the camera has an open surface (else it is roofed over).
fn water_surface_open() -> bool {
    return g.water.z > 0.5;
}

// The colour light takes after crossing `path` blocks of water, at unchanged luminance.
fn water_tint(path: f32) -> vec3<f32> {
    let t = exp(-WATER_ABSORPTION * path);
    return t / dot(t, LUMINANCE);
}

// The sky light level (0–1) just above the surface, from the level `sky` found `depth` blocks
// below it (the engine dims daylight by the water's absorption per block of depth).
fn sky_light_above_water(sky: f32, depth: f32) -> f32 {
    return min(sky + g.water_light.z * depth / 15.0, 1.0);
}

// Direction towards the sun as seen under water: refracted towards straight up.
fn sun_under_water() -> vec3<f32> {
    let sun = normalize(vec3<f32>(g.sun.xy, max(g.sun.z, 1e-3)));
    return -refract(-sun, vec3<f32>(0.0, 0.0, 1.0), 1.0 / WATER_IOR);
}

// Daylight on a surface `depth` blocks under water, with sky light level `sky` (0–1) there,
// seeing `dome` of the sky and facing the refracted sun at cosine `facing_sun`.
fn underwater_sky_illumination(sky: f32, dome: f32, facing_sun: f32, depth: f32) -> vec3<f32> {
    let open = depth < WATER_ROOFED - 0.5;
    // Roofed underwater caves never receive direct sunlight from above.
    let in_sun = select(0.0, sun_share(sky_light_above_water(sky, depth)), open);
    let light = light_curve(sky) * (g.ambient.rgb * dome + g.sunlight.rgb * facing_sun * in_sun);
    let tint_path = select(ROOFED_TINT_PATH, depth, open);
    return light * water_tint(tint_path);
}

// Torchlight at block light level `block` (0–1) on a face with shading `shade` under water. The
// light is taken to have come all the way through water, so the distance it crossed follows
// from how much it has faded (a level plus the water's absorption per block).
fn underwater_block_illumination(block: f32, shade: f32) -> vec3<f32> {
    let distance = (1.0 - block) * 15.0 / (1.0 + g.water_light.z);
    return block_illumination(block, shade) * water_tint(distance);
}

// ∫₀^len exp(−WATER_ABSORPTION × (depth − t·d.z)) × exp(−extinction × t) dt: daylight that
// dims with depth, scattered at distance t along a ray from `depth` in direction `d`, and
// dimmed on its way back along the ray. With `open` false, the light is uniform instead.
fn scatter_integral(d: vec3<f32>, len: f32, depth: f32, open: bool) -> vec3<f32> {
    var dimming = vec3<f32>(0.0);
    if open {
        dimming = WATER_ABSORPTION;
    }
    let k = WATER_EXTINCTION - dimming * d.z;
    let integral = select((1.0 - exp(-k * len)) / k, vec3<f32>(len), abs(k) < vec3<f32>(WATER_EPSILON));
    return exp(-dimming * depth) * integral;
}

// Light scattered towards the viewer along a ray through water in direction `d`, `len` blocks
// long, starting `depth` blocks below an open surface (ignored if not `open`). `sky` is the sky
// light level (0–1) where daylight enters the water (just above an open surface), `block` the
// block light level around.
fn water_inscatter(d: vec3<f32>, len: f32, depth: f32, sky: f32, block: f32, open: bool) -> vec3<f32> {
    let daylight = sky_illumination(sky, 1.0, max(g.sun.z, 0.0));
    let from_sky = daylight * scatter_integral(d, len, depth, open);
    // Torchlight is taken as uniform along the ray.
    let from_torch = block_illumination(block, 1.0) * scatter_integral(d, len, 0.0, false);
    // Light sources don't add up in this lighting model; the brighter one wins.
    return WATER_SCATTERING * WATER_SCATTER_TOWARDS_VIEWER * max(from_sky, from_torch);
}

// What reaches the camera from something of colour `color` at `rel` (camera-relative), through
// any water in between. `depth` is how far the thing is below a water surface (negative if it
// is not in water; >= WATER_ROOFED if roofed over); `sky` and `block` are the light levels there.
fn through_water(color: vec3<f32>, rel: vec3<f32>, depth: f32, sky: f32, block: f32) -> vec3<f32> {
    let dist = length(rel);
    let d = rel / max(dist, 1e-6);
    if camera_in_water() {
        // Through the water around the camera, up to its surface if the ray leaves through it.
        var len = dist;
        if depth < 0.0 && water_surface_open() && rel.z > g.water.y {
            len = dist * g.water.y / rel.z;
        }
        let inscatter = water_inscatter(d, len, g.water.y, g.water_light.x, g.water_light.y, water_surface_open());
        return color * exp(-WATER_EXTINCTION * len) + inscatter;
    }
    if depth < 0.0 {
        return color;
    }
    let open = depth < WATER_ROOFED - 0.5;
    // From above: the ray enters the water at the surface, `depth` above the thing.
    // For roofed water seen horizontally from an air pocket, treat the ray as uniform cave water.
    let len = select(dist, dist * min(1.0, depth / max(-rel.z, 1e-6)), open);
    let sky_above = select(sky, sky_light_above_water(sky, depth), open);
    let inscatter = water_inscatter(d, len, 0.0, sky_above, block, open);
    return color * exp(-WATER_EXTINCTION * len) + inscatter;
}

// The background seen from under water in direction `d`: the sky through an open surface,
// else water to infinity.
fn underwater_background(d: vec3<f32>) -> vec3<f32> {
    if !water_surface_open() || d.z <= 1e-5 {
        return water_inscatter(d, WATER_UNBOUNDED, g.water.y, g.water_light.x, g.water_light.y, water_surface_open());
    }
    let len = min(g.water.y / d.z, WATER_UNBOUNDED);
    let inscatter = water_inscatter(d, len, g.water.y, g.water_light.x, g.water_light.y, true);
    return sky_with_sun(d) * exp(-WATER_EXTINCTION * len) + inscatter;
}
