//! Per-state rendering data derived from block definitions and textures.

use super::textures::TextureSet;
use lambda_world::block::{BlockShape, BlockTextures, RenderLayer};
use lambda_world::{BlockRegistry, BlockState};

#[derive(Copy, Clone, Debug)]
pub struct BlockModel {
    pub shape: BlockShape,
    pub layer: RenderLayer,
    pub opaque: bool,
    /// Liquids also get inner faces, for their surface seen from inside.
    pub liquid: bool,
    /// Texture layer per face, in the order east, west, north, south, up, down.
    pub textures: [u16; 6],
    /// Quarter turns applied to each face's texture.
    pub rotations: [u8; 6],
}

/// Rendering data for every block state, indexed by state.
pub struct BlockModels {
    models: Vec<BlockModel>,
}

impl BlockModels {
    pub fn new(blocks: &BlockRegistry, textures: &TextureSet) -> Self {
        let models = (0..blocks.state_count())
            .map(|i| {
                let state = BlockState::from_raw(i as u16);
                let def = blocks.def_of(state);
                let axis = blocks.property(state, "axis").unwrap_or("z");
                let (textures, rotations) = face_textures(&def.textures, axis, textures);
                BlockModel {
                    shape: def.shape,
                    layer: def.render_layer(),
                    opaque: blocks.is_opaque(state),
                    liquid: blocks.is_liquid(state),
                    textures,
                    rotations,
                }
            })
            .collect();
        Self { models }
    }

    #[inline]
    pub fn get(&self, state: BlockState) -> &BlockModel {
        &self.models[state.index()]
    }
}

fn face_textures(spec: &BlockTextures, axis: &str, set: &TextureSet) -> ([u16; 6], [u8; 6]) {
    let layer = |name: &str| set.layer(&format!("block/{name}"));
    match spec {
        BlockTextures::None => ([0; 6], [0; 6]),
        BlockTextures::All(t) => ([layer(t); 6], [0; 6]),
        BlockTextures::TopBottomSide { top, bottom, side } => {
            let (t, b, s) = (layer(top), layer(bottom), layer(side));
            ([s, s, s, s, t, b], [0; 6])
        }
        BlockTextures::Column { end, side } => {
            let (e, s) = (layer(end), layer(side));
            // Ends face along the axis; side textures are turned so their grain follows it.
            match axis {
                "x" => ([e, e, s, s, s, s], [0, 0, 1, 1, 1, 1]),
                "y" => ([s, s, e, e, s, s], [1, 1, 0, 0, 0, 0]),
                _ => ([s, s, s, s, e, e], [0; 6]),
            }
        }
    }
}
