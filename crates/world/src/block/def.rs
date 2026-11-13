//! Block definitions, as written in `assets/content/blocks.ron`.

use serde::Deserialize;

/// How a block is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub enum BlockShape {
    /// Not drawn (air).
    None,
    /// A full cube.
    #[default]
    Cube,
    /// Two crossed quads (grass tufts, flowers, saplings).
    Cross,
}

/// Render pass a block is drawn in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub enum RenderLayer {
    /// Fully opaque pixels.
    #[default]
    Solid,
    /// Pixels are either opaque or fully transparent (leaves, glass, plants).
    Cutout,
    /// Partially transparent (water, ice); blended, drawn after everything else.
    Translucent,
}

/// Texture assignment for a block's faces. Names refer to files in `assets/textures/block/`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub enum BlockTextures {
    #[default]
    None,
    /// Same texture on all faces.
    All(String),
    /// Distinct ends and sides (logs, pillars). Rotated by an `axis` property if present.
    Column { end: String, side: String },
    /// Distinct top, bottom and sides (grass).
    TopBottomSide { top: String, bottom: String, side: String },
}

/// The tool class that mines a block efficiently.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub enum ToolKind {
    Pickaxe,
    Axe,
    Shovel,
}

/// What a block drops when broken.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub enum Drops {
    /// Its own item.
    #[default]
    Itself,
    Nothing,
    Item {
        item: String,
        count: u32,
    },
}

/// A block type as defined in `assets/content/blocks.ron`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockDef {
    /// Stable identifier, persisted in saves.
    pub id: String,
    /// Human-readable name.
    pub name: String,
    /// Former ids that should load as this block.
    #[serde(default)]
    pub aliases: Vec<String>,
    /// `(property name, values)`. The first value is the default.
    #[serde(default)]
    pub properties: Vec<(String, Vec<String>)>,
    #[serde(default)]
    pub shape: BlockShape,
    #[serde(default)]
    pub textures: BlockTextures,
    /// Defaults to `Solid` for opaque blocks and `Cutout` otherwise.
    #[serde(default)]
    pub layer: Option<RenderLayer>,
    /// Blocks light and hides neighbouring faces.
    #[serde(default = "default_true")]
    pub opaque: bool,
    /// Has collision.
    #[serde(default = "default_true")]
    pub solid: bool,
    /// A liquid that can be swum in (must not be solid).
    #[serde(default)]
    pub liquid: bool,
    /// Placing a block here replaces this one (air, liquids, tall grass).
    #[serde(default)]
    pub replaceable: bool,
    /// Emitted light level, 0–15.
    #[serde(default)]
    pub light: u8,
    /// Extra light levels lost per block passed through, 0–15, in steps of
    /// 1/[`LIGHT_STEPS`](super::LIGHT_STEPS) (opaque blocks block all light).
    #[serde(default)]
    pub light_absorption: f32,
    /// Time-to-break scale. Negative means unbreakable.
    #[serde(default = "default_hardness")]
    pub hardness: f32,
    #[serde(default)]
    pub tool: Option<ToolKind>,
    #[serde(default)]
    pub drops: Drops,
    /// Whether an item form is generated for this block.
    #[serde(default = "default_true")]
    pub item: bool,
}

fn default_true() -> bool {
    true
}
fn default_hardness() -> f32 {
    1.0
}

impl BlockDef {
    pub fn render_layer(&self) -> RenderLayer {
        self.layer.unwrap_or(if self.opaque { RenderLayer::Solid } else { RenderLayer::Cutout })
    }

    pub(super) fn builtin_air() -> Self {
        BlockDef {
            id: "air".into(),
            name: "Air".into(),
            aliases: vec![],
            properties: vec![],
            shape: BlockShape::None,
            textures: BlockTextures::None,
            layer: None,
            opaque: false,
            solid: false,
            liquid: false,
            replaceable: true,
            light: 0,
            light_absorption: 0.0,
            hardness: 0.0,
            tool: None,
            drops: Drops::Nothing,
            item: false,
        }
    }

    pub(super) fn builtin_missing() -> Self {
        BlockDef {
            id: "missing".into(),
            name: "Missing Block".into(),
            aliases: vec![],
            properties: vec![],
            shape: BlockShape::Cube,
            textures: BlockTextures::All("missing".into()),
            layer: None,
            opaque: true,
            solid: true,
            liquid: false,
            replaceable: false,
            light: 0,
            light_absorption: 0.0,
            hardness: 1.0,
            tool: None,
            drops: Drops::Nothing,
            item: false,
        }
    }
}
