//! What the interface shows: the crosshair and hotbar while playing, and the inventory screen.

use super::font::{CAP_HEIGHT, GLYPH_HEIGHT};
use super::{Batch, color};
use crate::render::item_models::{ItemModel, ItemModels, face_uv};
use crate::ui::{Layout, Rect, TITLE_HEIGHT};
use lambda_engine::inventory::{COLUMNS, HOTBAR_START, Inventory, SLOT_COUNT};
use lambda_world::ItemStack;
use lambda_world::{Face, ItemRegistry};

/// Crosshair: arm length from the centre and thickness (interface pixels).
const CROSSHAIR_ARM: f32 = 4.0;
const CROSSHAIR_THICKNESS: f32 = 1.0;
/// Width of the frame around the selected hotbar cell (interface pixels).
const SELECTED_FRAME: f32 = 1.0;
/// Shading of a block icon's visible faces: top, left (south) and right (east), like light from
/// above and the front left.
const ICON_SHADE_TOP: f32 = 1.0;
const ICON_SHADE_LEFT: f32 = 0.8;
const ICON_SHADE_RIGHT: f32 = 0.6;
/// The isometric block icon, in icon pixels (16 × 16, y down): corners of the top face (south-
/// west, south-east, north-east, north-west) and how far the sides reach down. A true isometric
/// cube with 8-pixel edges: as tall as the icon (16) and 8√3 ≈ 13.9 wide.
const ICON_EDGE: f32 = 8.0;
const ICON_HALF_WIDTH: f32 = ICON_EDGE * 0.866_025_4; // cos 30°
const ICON_TOP: [(f32, f32); 4] =
    [(8.0 - ICON_HALF_WIDTH, ICON_EDGE / 2.0), (8.0, ICON_EDGE), (8.0 + ICON_HALF_WIDTH, ICON_EDGE / 2.0), (8.0, 0.0)];
const ICON_SIDE_HEIGHT: f32 = ICON_EDGE;
/// Where a stack count's shadow falls, relative to the digits (interface pixels): right, below,
/// and both, so every pixel of the digits is outlined on those sides.
const SHADOW_OFFSETS: [(f32, f32); 3] = [(1.0, 0.0), (0.0, 1.0), (1.0, 1.0)];
/// Tooltip: offset from the mouse and padding around the text (interface pixels).
const TOOLTIP_OFFSET: (f32, f32) = (10.0, -14.0);
const TOOLTIP_PADDING: f32 = 3.0;

/// What the interface shows this frame.
pub struct Hud<'a> {
    pub inventory: &'a Inventory,
    /// The inventory screen is open, with the mouse at this point (screen pixels).
    pub screen: Option<(f32, f32)>,
}

/// Precomputed linear RGBA colours for the interface.
struct Palette;

impl Palette {
    const HOTBAR_CELL: [f32; 4] = color(0x000000, 0.45);
    const SELECTED: [f32; 4] = color(0xFFFFFF, 0.9);
    const DIM: [f32; 4] = color(0x000000, 0.45);
    const PANEL: [f32; 4] = color(0x3A3A42, 0.95);
    const PANEL_EDGE: [f32; 4] = color(0x5C5C68, 1.0);
    const SLOT: [f32; 4] = color(0x1E1E24, 1.0);
    const HOVER: [f32; 4] = color(0xFFFFFF, 0.25);
    const TEXT: [f32; 4] = color(0xF0F0F0, 1.0);
    const TITLE: [f32; 4] = color(0xD8D8E0, 1.0);
    const SHADOW: [f32; 4] = color(0x202020, 1.0);
    const TOOLTIP: [f32; 4] = color(0x141418, 0.95);
}

pub fn build(batch: &mut Batch, layout: &Layout, hud: &Hud, models: &ItemModels, items: &ItemRegistry) {
    let s = layout.scale;
    let inventory = hud.inventory;

    // Hotbar.
    for i in 0..COLUMNS {
        let cell = layout.hotbar_cell(i);
        batch.rect(cell.inset(s), Palette::HOTBAR_CELL);
        if inventory.selected() == Some(i as u8) {
            batch.frame(cell, SELECTED_FRAME * s, Palette::SELECTED);
        }
        if let Some(stack) = inventory.slot(HOTBAR_START + i) {
            stack_icon(batch, layout, layout.icon_in(cell), stack, models);
        }
    }

    let Some(mouse) = hud.screen else {
        crosshair(batch, layout);
        return;
    };

    // The inventory screen.
    batch.rect(Rect { x: 0.0, y: 0.0, w: layout.screen.0, h: layout.screen.1 }, Palette::DIM);
    let panel = layout.panel();
    batch.rect(panel, Palette::PANEL);
    batch.frame(panel, s, Palette::PANEL_EDGE);
    let (tx, ty) = layout.title();
    batch.text((tx, ty + (TITLE_HEIGHT - CAP_HEIGHT) / 2.0 * s - s), s, "Inventory", Palette::TITLE);
    let hovered = layout.slot_at(mouse);
    for i in 0..SLOT_COUNT {
        let cell = layout.slot(i);
        batch.rect(cell.inset(s), Palette::SLOT);
        if let Some(stack) = inventory.slot(i) {
            stack_icon(batch, layout, layout.icon_in(cell), stack, models);
        }
        if hovered == Some(i) {
            batch.rect(cell.inset(s), Palette::HOVER);
        }
    }
    if let Some(stack) = inventory.cursor() {
        let size = layout.icon_in(layout.slot(0)).w;
        let icon = Rect { x: mouse.0 - size / 2.0, y: mouse.1 - size / 2.0, w: size, h: size };
        stack_icon(batch, layout, icon, stack, models);
    } else if let Some(stack) = hovered.and_then(|i| inventory.slot(i)) {
        tooltip(batch, layout, mouse, &items.get(stack.item).name);
    }
}

fn crosshair(batch: &mut Batch, layout: &Layout) {
    let s = layout.scale;
    let (arm, t) = (CROSSHAIR_ARM * s, CROSSHAIR_THICKNESS * s);
    // The centre square, with the four arms the same length around it.
    let x = ((layout.screen.0 - t) / 2.0).floor();
    let y = ((layout.screen.1 - t) / 2.0).floor();
    batch.invert(Rect { x: x - arm, y, w: 2.0 * arm + t, h: t });
    batch.invert(Rect { x, y: y - arm, w: t, h: arm });
    batch.invert(Rect { x, y: y + t, w: t, h: arm });
}

/// An item's icon in `icon` (16 × 16 interface pixels), with the stack's count if above one.
fn stack_icon(batch: &mut Batch, layout: &Layout, icon: Rect, stack: ItemStack, models: &ItemModels) {
    let s = layout.scale;
    let at = |(x, y): (f32, f32)| (icon.x + x * s, icon.y + y * s);
    match models.get(stack.item) {
        ItemModel::Cube { textures, rotations, translucent } => {
            let down = |(x, y): (f32, f32)| (x, y + ICON_SIDE_HEIGHT);
            let [sw, se, ne, nw] = ICON_TOP;
            // Each face's corners in terrain order: bottom-left, bottom-right, top-right, top-left.
            let faces = [
                (Face::Up, [sw, se, ne, nw], ICON_SHADE_TOP),
                (Face::South, [down(sw), down(se), se, sw], ICON_SHADE_LEFT),
                (Face::East, [down(se), down(ne), ne, se], ICON_SHADE_RIGHT),
            ];
            for (face, corners, shade) in faces {
                let f = face as usize;
                let uvs = std::array::from_fn(|c| face_uv(c, rotations[f]));
                batch.texture(corners.map(at), uvs, textures[f], [shade, shade, shade, 1.0], translucent);
            }
        }
        ItemModel::Sprite { layer } => {
            let corners = [(0.0, 16.0), (16.0, 16.0), (16.0, 0.0), (0.0, 0.0)].map(at);
            batch.texture(corners, std::array::from_fn(|c| face_uv(c, 0)), layer, [1.0; 4], false);
        }
    }
    if stack.count > 1 {
        let text = stack.count.to_string();
        let width = batch.text_width(&text, s);
        // In the icon's bottom right corner; the shadow, a pixel to the right, below, and both,
        // reaches into the slot's border and sets the digits off from it.
        let (x, y) = (icon.x + icon.w - width, icon.y + icon.h - CAP_HEIGHT * s);
        for (dx, dy) in SHADOW_OFFSETS {
            batch.text((x + dx * s, y + dy * s), s, &text, Palette::SHADOW);
        }
        batch.text((x, y), s, &text, Palette::TEXT);
    }
}

fn tooltip(batch: &mut Batch, layout: &Layout, mouse: (f32, f32), text: &str) {
    let s = layout.scale;
    let pad = TOOLTIP_PADDING * s;
    let w = batch.text_width(text, s) + 2.0 * pad;
    // Include the descender row so letters like g/p/q/y stay inside the tooltip box.
    let h = GLYPH_HEIGHT as f32 * s + 2.0 * pad;
    let x = (mouse.0 + TOOLTIP_OFFSET.0 * s).clamp(0.0, (layout.screen.0 - w).max(0.0));
    let y = (mouse.1 + TOOLTIP_OFFSET.1 * s).clamp(0.0, (layout.screen.1 - h).max(0.0));
    batch.rect(Rect { x, y, w, h }, Palette::TOOLTIP);
    batch.text((x + pad, y + pad), s, text, Palette::TEXT);
}
