//! What items look like. Blocks are cubes with their faces' textures. Other items, and blocks
//! drawn as crossed quads (torches, plants), are flat sprites of their texture; in the world
//! they are extruded one pixel deep, like a cut-out of the pixel art.
//!
//! Models are made of quads in model space: a unit cube centred on the origin, or a sprite
//! spanning −0.5 to 0.5 in x (right) and z (up), facing −y.

use super::mesh::{CORNERS, NORMALS};
use super::models::BlockModels;
use super::textures::{TEXTURE_SIZE, TextureSet};
use glam::{Vec2, Vec3};
use lambda_world::block::{BlockShape, RenderLayer};
use lambda_world::item::ItemKind;
use lambda_world::{BlockRegistry, ItemId, ItemRegistry};

/// Thickness of an extruded sprite: one texture pixel.
const SPRITE_DEPTH: f32 = 1.0 / TEXTURE_SIZE as f32;
/// Sprite pixels with at least this alpha (0–255) are solid when extruding.
const SOLID_ALPHA: u8 = 128;

#[derive(Copy, Clone, Debug)]
pub enum ItemModel {
    /// A block: texture layer and quarter turns per face, in face order.
    Cube { textures: [u16; 6], rotations: [u8; 6], translucent: bool },
    /// A flat picture.
    Sprite { layer: u16 },
}

impl ItemModel {
    /// Whether this item uses alpha blending rather than opaque/cutout rendering.
    pub fn is_translucent(self) -> bool {
        matches!(self, ItemModel::Cube { translucent: true, .. })
    }
}

/// A quad of a model, in model space. Corners go round the quad.
#[derive(Copy, Clone, Debug)]
pub struct ModelQuad {
    pub corners: [Vec3; 4],
    pub uvs: [Vec2; 4],
    pub normal: Vec3,
    pub layer: u16,
}

pub struct ItemModels {
    models: Vec<ItemModel>,
    /// The 3D mesh of each model.
    quads: Vec<Vec<ModelQuad>>,
}

impl ItemModels {
    pub fn new(
        items: &ItemRegistry,
        blocks: &BlockRegistry,
        block_models: &BlockModels,
        textures: &TextureSet,
    ) -> Self {
        let models: Vec<ItemModel> = items
            .iter()
            .map(|(_, ty)| match &ty.kind {
                ItemKind::Block(block) => {
                    let model = block_models.get(blocks.block_type(*block).default_state());
                    match model.shape {
                        BlockShape::Cross => ItemModel::Sprite { layer: model.textures[0] },
                        _ => ItemModel::Cube {
                            textures: model.textures,
                            rotations: model.rotations,
                            translucent: model.layer == RenderLayer::Translucent,
                        },
                    }
                }
                ItemKind::Plain { texture } => ItemModel::Sprite { layer: textures.layer(&format!("item/{texture}")) },
            })
            .collect();
        let quads = models.iter().map(|m| mesh(m, textures)).collect();
        Self { models, quads }
    }

    pub fn get(&self, item: ItemId) -> ItemModel {
        self.models[item.index()]
    }

    pub fn quads(&self, item: ItemId) -> &[ModelQuad] {
        &self.quads[item.index()]
    }
}

/// Texture coordinates of a face corner (bottom-left, bottom-right, top-right, top-left, as in
/// the terrain), turned `rotation` quarter turns (as the terrain shader does).
pub fn face_uv(corner: usize, rotation: u8) -> Vec2 {
    let mut uv = Vec2::new((corner == 1 || corner == 2) as u8 as f32, (corner <= 1) as u8 as f32);
    for _ in 0..rotation {
        uv = Vec2::new(1.0 - uv.y, uv.x);
    }
    uv
}

fn mesh(model: &ItemModel, textures: &TextureSet) -> Vec<ModelQuad> {
    match *model {
        ItemModel::Cube { textures, rotations, .. } => cube_mesh(textures, rotations),
        ItemModel::Sprite { layer } => sprite_mesh(layer, textures.pixels(layer)),
    }
}

/// A unit cube centred on the origin, with a texture layer and quarter turns per face (in face
/// order: east, west, north, south, up, down).
fn cube_mesh(textures: [u16; 6], rotations: [u8; 6]) -> Vec<ModelQuad> {
    (0..6)
        .map(|face| {
            let (nx, ny, nz) = NORMALS[face];
            ModelQuad {
                corners: CORNERS[face].map(|(x, y, z)| Vec3::new(x as f32, y as f32, z as f32) - 0.5),
                uvs: std::array::from_fn(|c| face_uv(c, rotations[face])),
                normal: Vec3::new(nx as f32, ny as f32, nz as f32),
                layer: textures[face],
            }
        })
        .collect()
}

/// A sprite one pixel deep: front and back, plus a side for every solid pixel edge that faces
/// a transparent pixel or the border.
fn sprite_mesh(layer: u16, rgba: &[u8]) -> Vec<ModelQuad> {
    let n = TEXTURE_SIZE as i32;
    let solid = |x: i32, y: i32| {
        (0..n).contains(&x) && (0..n).contains(&y) && rgba[((y * n + x) * 4 + 3) as usize] >= SOLID_ALPHA
    };
    let (y0, y1) = (-SPRITE_DEPTH / 2.0, SPRITE_DEPTH / 2.0);
    let full = [Vec2::new(0.0, 1.0), Vec2::new(1.0, 1.0), Vec2::new(1.0, 0.0), Vec2::new(0.0, 0.0)];
    let mut quads = vec![
        ModelQuad {
            corners: [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(x, z)| Vec3::new(x, y0, z)),
            uvs: full,
            normal: Vec3::NEG_Y,
            layer,
        },
        ModelQuad {
            corners: [(0.5, -0.5), (-0.5, -0.5), (-0.5, 0.5), (0.5, 0.5)].map(|(x, z)| Vec3::new(x, y1, z)),
            uvs: [full[1], full[0], full[3], full[2]],
            normal: Vec3::Y,
            layer,
        },
    ];
    let pixel = 1.0 / n as f32;
    for py in 0..n {
        for px in 0..n {
            if !solid(px, py) {
                continue;
            }
            let (x0, z1) = (px as f32 * pixel - 0.5, 0.5 - py as f32 * pixel);
            let (x1, z0) = (x0 + pixel, z1 - pixel);
            let uv = Vec2::new((px as f32 + 0.5) * pixel, (py as f32 + 0.5) * pixel);
            let mut side =
                |corners: [Vec3; 4], normal: Vec3| quads.push(ModelQuad { corners, uvs: [uv; 4], normal, layer });
            // Outward CCW winding so backface culling works on extruded sprites.
            if !solid(px - 1, py) {
                side([(y1, z0), (y0, z0), (y0, z1), (y1, z1)].map(|(y, z)| Vec3::new(x0, y, z)), Vec3::NEG_X);
            }
            if !solid(px + 1, py) {
                side([(y0, z0), (y1, z0), (y1, z1), (y0, z1)].map(|(y, z)| Vec3::new(x1, y, z)), Vec3::X);
            }
            if !solid(px, py - 1) {
                side([(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x, y)| Vec3::new(x, y, z1)), Vec3::Z);
            }
            if !solid(px, py + 1) {
                side([(x1, y0), (x0, y0), (x0, y1), (x1, y1)].map(|(x, y)| Vec3::new(x, y, z0)), Vec3::NEG_Z);
            }
        }
    }
    quads
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::Content;

    #[test]
    fn blocks_are_cubes_and_other_items_sprites() {
        let content = Content::load_default().unwrap();
        let textures = TextureSet::load();
        let block_models = BlockModels::new(&content.blocks, &textures);
        let models = ItemModels::new(&content.items, &content.blocks, &block_models, &textures);
        let item = |name| content.items.by_name(name).unwrap();
        assert!(matches!(models.get(item("granite")), ItemModel::Cube { .. }));
        assert_eq!(models.quads(item("granite")).len(), 6);
        assert!(matches!(models.get(item("torch")), ItemModel::Sprite { .. }));
        let ItemModel::Sprite { layer } = models.get(item("stick")) else { panic!("stick is a sprite") };
        assert_eq!(layer, textures.layer("item/stick"));
        // Front, back, and sides around the stick's outline.
        assert!(models.quads(item("stick")).len() > 2 + 20);
    }
}
