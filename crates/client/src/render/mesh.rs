//! Section meshing: turns a padded section snapshot into quads per render layer.
//!
//! Each visible face becomes one quad of four packed vertices (two `u32`s each):
//!
//! ```text
//! word 0: x:6 | y:6 | z:6 | face:3 | corner:2 | rotation:2      (position within the section)
//! word 1: texture:12 | sky:8 | block:8 | ao:2                   (light scaled to 0–255)
//! ```
//!
//! Corners are numbered bottom-left, bottom-right, top-right, top-left as seen from outside;
//! the shader derives texture coordinates from them. Light is smoothed per vertex by averaging
//! the four cells around the vertex in front of the face, and ambient occlusion darkens
//! vertices in creases.

use super::models::{BlockModel, BlockModels};
use crate::world::PaddedSection;
use lambda_core::BlockState;
use lambda_core::block::{BlockShape, RenderLayer};
use lambda_core::coords::CHUNK_SIZE;

/// A packed vertex; see the module documentation.
pub type Vertex = [u32; 2];

/// Face index used for the crossed quads of plants (no directional shading).
pub const FACE_CROSS: u32 = 6;

/// Quads for each render layer.
#[derive(Default)]
pub struct SectionMesh {
    pub layers: [Vec<Vertex>; 3],
}

impl SectionMesh {
    pub fn is_empty(&self) -> bool {
        self.layers.iter().all(Vec::is_empty)
    }
}

/// Outward normal of each face.
const NORMALS: [(i32, i32, i32); 6] = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)];

/// Corner offsets of each face (bottom-left, bottom-right, top-right, top-left from outside).
const CORNERS: [[(i32, i32, i32); 4]; 6] = [
    [(1, 0, 0), (1, 1, 0), (1, 1, 1), (1, 0, 1)], // east
    [(0, 1, 0), (0, 0, 0), (0, 0, 1), (0, 1, 1)], // west
    [(1, 1, 0), (0, 1, 0), (0, 1, 1), (1, 1, 1)], // north
    [(0, 0, 0), (1, 0, 0), (1, 0, 1), (0, 0, 1)], // south
    [(0, 0, 1), (1, 0, 1), (1, 1, 1), (0, 1, 1)], // up
    [(1, 0, 0), (0, 0, 0), (0, 1, 0), (1, 1, 0)], // down
];

/// The two crossed planes of a plant, front sides; back sides use reversed corners.
const CROSS: [[(i32, i32, i32); 4]; 2] =
    [[(0, 0, 0), (1, 1, 0), (1, 1, 1), (0, 0, 1)], [(0, 1, 0), (1, 0, 0), (1, 0, 1), (0, 1, 1)]];

pub fn build(section: &PaddedSection, models: &BlockModels) -> SectionMesh {
    let mut mesh = SectionMesh::default();
    if section.is_empty() {
        return mesh;
    }
    for z in 0..CHUNK_SIZE {
        for y in 0..CHUNK_SIZE {
            for x in 0..CHUNK_SIZE {
                let state = section.block(x, y, z);
                if state == BlockState::AIR {
                    continue;
                }
                let model = models.get(state);
                match model.shape {
                    BlockShape::None => {}
                    BlockShape::Cube => cube(section, models, &mut mesh, (x, y, z), state, model),
                    BlockShape::Cross => cross(section, &mut mesh, (x, y, z), model),
                }
            }
        }
    }
    mesh
}

fn layer_index(layer: RenderLayer) -> usize {
    match layer {
        RenderLayer::Solid => 0,
        RenderLayer::Cutout => 1,
        RenderLayer::Translucent => 2,
    }
}

fn cube(
    section: &PaddedSection,
    models: &BlockModels,
    mesh: &mut SectionMesh,
    (x, y, z): (i32, i32, i32),
    state: BlockState,
    model: &BlockModel,
) {
    let out = &mut mesh.layers[layer_index(model.layer)];
    for face in 0..6 {
        let (nx, ny, nz) = NORMALS[face];
        let neighbor = section.block(x + nx, y + ny, z + nz);
        let n_model = models.get(neighbor);
        // Hidden behind an opaque block, or between identical see-through blocks (water, glass).
        if n_model.opaque || (neighbor == state && model.layer != RenderLayer::Solid) {
            continue;
        }
        let opaque_at = |dx: i32, dy: i32, dz: i32| models.get(section.block(x + dx, y + dy, z + dz)).opaque;
        let mut corners = [0u32; 4];
        let mut lights = [(0u32, 0u32); 4];
        let mut aos = [0u32; 4];
        for (c, &(cx, cy, cz)) in CORNERS[face].iter().enumerate() {
            // Tangent offsets towards this corner, in front of the face.
            let s1 = tangent(face, 0, (cx, cy, cz));
            let s2 = tangent(face, 1, (cx, cy, cz));
            let f = (nx, ny, nz);
            let side1 = opaque_at(f.0 + s1.0, f.1 + s1.1, f.2 + s1.2);
            let side2 = opaque_at(f.0 + s2.0, f.1 + s2.1, f.2 + s2.2);
            let diag = opaque_at(f.0 + s1.0 + s2.0, f.1 + s1.1 + s2.1, f.2 + s1.2 + s2.2);
            aos[c] = if side1 && side2 { 0 } else { 3 - (side1 as u32 + side2 as u32 + diag as u32) };

            let mut light = LightSum::default();
            light.add(section.light(x + nx, y + ny, z + nz));
            if !side1 {
                light.add(section.light(x + f.0 + s1.0, y + f.1 + s1.1, z + f.2 + s1.2));
            }
            if !side2 {
                light.add(section.light(x + f.0 + s2.0, y + f.1 + s2.1, z + f.2 + s2.2));
            }
            if !diag && !(side1 && side2) {
                light.add(section.light(x + f.0 + s1.0 + s2.0, y + f.1 + s1.1 + s2.1, z + f.2 + s1.2 + s2.2));
            }
            lights[c] = light.average();
            corners[c] = position(x + cx, y + cy, z + cz);
        }
        // Split the quad along the diagonal with less AO difference to avoid anisotropy.
        let flip = aos[0] + aos[2] < aos[1] + aos[3];
        let order: [usize; 4] = if flip { [1, 2, 3, 0] } else { [0, 1, 2, 3] };
        for c in order {
            let w0 = corners[c] | (face as u32) << 18 | (c as u32) << 21 | (model.rotations[face] as u32) << 23;
            let (sky, block) = lights[c];
            let w1 = model.textures[face] as u32 | sky << 12 | block << 20 | aos[c] << 28;
            out.push([w0, w1]);
        }
    }
}

fn cross(section: &PaddedSection, mesh: &mut SectionMesh, (x, y, z): (i32, i32, i32), model: &BlockModel) {
    let out = &mut mesh.layers[layer_index(model.layer)];
    let mut light = LightSum::default();
    light.add(section.light(x, y, z));
    let (sky, block) = light.average();
    let w1 = model.textures[0] as u32 | sky << 12 | block << 20 | 3 << 28;
    for plane in CROSS {
        for back in [false, true] {
            for c in 0..4 {
                // The back side lists the corners mirrored: BR, BL, TL, TR.
                let src = if back { [1, 0, 3, 2][c] } else { c };
                let (cx, cy, cz) = plane[src];
                let w0 = position(x + cx, y + cy, z + cz) | FACE_CROSS << 18 | (c as u32) << 21;
                out.push([w0, w1]);
            }
        }
    }
}

#[inline]
fn position(x: i32, y: i32, z: i32) -> u32 {
    x as u32 | (y as u32) << 6 | (z as u32) << 12
}

/// Offset along the `which`-th tangent axis of `face` towards a corner (each component of the
/// corner is 0 or 1).
#[inline]
fn tangent(face: usize, which: usize, corner: (i32, i32, i32)) -> (i32, i32, i32) {
    let s = |v: i32| v * 2 - 1;
    let axes: [usize; 2] = match face / 2 {
        0 => [1, 2],
        1 => [0, 2],
        _ => [0, 1],
    };
    let c = [corner.0, corner.1, corner.2];
    let mut out = [0; 3];
    out[axes[which]] = s(c[axes[which]]);
    (out[0], out[1], out[2])
}

/// Accumulates packed light samples for averaging.
#[derive(Default)]
struct LightSum {
    sky: u32,
    block: u32,
    count: u32,
}

impl LightSum {
    #[inline]
    fn add(&mut self, packed: u8) {
        self.sky += (packed >> 4) as u32;
        self.block += (packed & 15) as u32;
        self.count += 1;
    }

    /// (sky, block), each scaled to 0–255.
    #[inline]
    fn average(&self) -> (u32, u32) {
        let n = self.count * 15;
        (self.sky * 255 / n, self.block * 255 / n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::textures::TextureSet;
    use crate::world::SectionPos;
    use lambda_core::{ChunkPos, Content};

    fn setup() -> (Content, BlockModels) {
        let content = Content::load_default().unwrap();
        let models = BlockModels::new(&content.blocks, &TextureSet::load());
        (content, models)
    }

    fn pos() -> SectionPos {
        SectionPos { chunk: ChunkPos::new(0, 0), index: 8 }
    }

    fn quads(mesh: &SectionMesh, layer: usize) -> usize {
        mesh.layers[layer].len() / 4
    }

    #[test]
    fn empty_section_has_no_quads() {
        let (_, models) = setup();
        let s = PaddedSection::from_fn(pos(), |_, _, _| (BlockState::AIR, 0xF0));
        assert!(build(&s, &models).is_empty());
    }

    #[test]
    fn face_culling() {
        let (content, models) = setup();
        let stone = content.blocks.default_state_of("granite");
        let one = PaddedSection::from_fn(pos(), |x, y, z| {
            (if (x, y, z) == (5, 5, 5) { stone } else { BlockState::AIR }, 0xF0)
        });
        assert_eq!(quads(&build(&one, &models), 0), 6);
        let two = PaddedSection::from_fn(pos(), |x, y, z| {
            (if (y, z) == (5, 5) && (5..=6).contains(&x) { stone } else { BlockState::AIR }, 0xF0)
        });
        assert_eq!(quads(&build(&two, &models), 0), 10);
        // A face against the border is culled by an opaque neighbour outside the section.
        let edge = PaddedSection::from_fn(pos(), |x, y, z| {
            (if (y, z) == (5, 5) && (x == 0 || x == -1) { stone } else { BlockState::AIR }, 0xF0)
        });
        assert_eq!(quads(&build(&edge, &models), 0), 5);
    }

    #[test]
    fn layers_and_water_surfaces() {
        let (content, models) = setup();
        let water = content.blocks.default_state_of("water");
        let leaves = content.blocks.default_state_of("oak_leaves");
        let s = PaddedSection::from_fn(pos(), |x, y, z| {
            let b = if z <= 3 && (0..4).contains(&x) && (0..4).contains(&y) {
                water
            } else if (x, y, z) == (10, 10, 10) {
                leaves
            } else {
                BlockState::AIR
            };
            (b, 0xF0)
        });
        let mesh = build(&s, &models);
        assert_eq!(quads(&mesh, 1), 6, "leaves are cutout");
        // A 4×4×4 water body continuing below the section (z = −1 is water too): its four
        // sides and top are drawn, the bottom is hidden by more water.
        assert_eq!(quads(&mesh, 2), 5 * 16);
    }

    #[test]
    fn ambient_occlusion_in_a_corner() {
        let (content, models) = setup();
        let stone = content.blocks.default_state_of("granite");
        // Floor at z = 0 with a wall at x = 6: the floor block at x = 5 has an occluded top
        // edge along the wall.
        let s = PaddedSection::from_fn(pos(), |x, _, z| {
            (if z == 0 || (x == 6 && z == 1) { stone } else { BlockState::AIR }, 0xF0)
        });
        let mesh = build(&s, &models);
        let unpack = |v: &Vertex| (v[0] & 63, (v[0] >> 6) & 63, (v[0] >> 12) & 63, (v[0] >> 18) & 7);
        let top_of_5 = mesh.layers[0].chunks(4).find(|q| {
            q.iter()
                .map(unpack)
                .all(|(x, y, z, face)| face == 4 && z == 1 && (5..=6).contains(&x) && (5..=6).contains(&y))
        });
        let q = top_of_5.expect("top face of the floor block at (5, 5, 0)");
        let ao: Vec<u32> = q.iter().map(|v| v[1] >> 28).collect();
        assert!(ao.contains(&3) && ao.iter().any(|&a| a < 3), "some vertices occluded: {ao:?}");
    }
}
