//! Layout of the 2D interface (hotbar and inventory screen): where things are on screen, for
//! drawing them and for finding what the mouse is over.
//!
//! The interface is pixel art. Sizes are in interface pixels, each drawn as a square of
//! [`Layout::scale`] screen pixels, the largest whole number that fits the window (see
//! [`MIN_SCREEN`]).

use lambda_engine::inventory::{COLUMNS, HOTBAR_START, ROWS, SLOT_COUNT};

/// Smallest screen the interface is designed for (interface pixels); the scale is the largest
/// that still gives at least this much room.
const MIN_SCREEN: (f32, f32) = (320.0, 240.0);
/// Size of an item icon (interface pixels).
pub const ICON: f32 = 16.0;
/// A hotbar cell: the icon with a 1-pixel border, like an inventory slot.
pub const HOTBAR_CELL: f32 = 18.0;
/// Gap between the hotbar and the bottom of the screen.
const HOTBAR_MARGIN: f32 = 2.0;
/// An inventory slot: the icon with a 1-pixel border.
pub const SLOT: f32 = 18.0;
/// Inventory panel: padding around the slots, height of the title line, and the gap between
/// the main rows and the hotbar row.
const PANEL_PADDING: f32 = 7.0;
pub const TITLE_HEIGHT: f32 = 11.0;
const HOTBAR_GAP: f32 = 4.0;

/// A rectangle in screen pixels (y down).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, (px, py): (f32, f32)) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }

    /// Shrunk by `by` on every side.
    pub fn inset(&self, by: f32) -> Rect {
        Rect { x: self.x + by, y: self.y + by, w: self.w - 2.0 * by, h: self.h - 2.0 * by }
    }
}

#[derive(Copy, Clone, Debug)]
pub struct Layout {
    /// Screen size (pixels).
    pub screen: (f32, f32),
    /// Screen pixels per interface pixel.
    pub scale: f32,
}

impl Layout {
    pub fn new((w, h): (u32, u32)) -> Self {
        let (w, h) = (w as f32, h as f32);
        let scale = (w / MIN_SCREEN.0).min(h / MIN_SCREEN.1).floor().max(1.0);
        Self { screen: (w, h), scale }
    }

    /// The cell of hotbar slot `i` (0 to `COLUMNS` − 1).
    pub fn hotbar_cell(&self, i: usize) -> Rect {
        let s = self.scale;
        let width = COLUMNS as f32 * HOTBAR_CELL * s;
        let x = ((self.screen.0 - width) / 2.0).round() + i as f32 * HOTBAR_CELL * s;
        let y = self.screen.1 - (HOTBAR_CELL + HOTBAR_MARGIN) * s;
        Rect { x, y, w: HOTBAR_CELL * s, h: HOTBAR_CELL * s }
    }

    /// The inventory screen's panel, centred.
    pub fn panel(&self) -> Rect {
        let s = self.scale;
        let w = COLUMNS as f32 * SLOT + 2.0 * PANEL_PADDING;
        let h = TITLE_HEIGHT + ROWS as f32 * SLOT + HOTBAR_GAP + 2.0 * PANEL_PADDING;
        let (w, h) = (w * s, h * s);
        Rect { x: ((self.screen.0 - w) / 2.0).round(), y: ((self.screen.1 - h) / 2.0).round(), w, h }
    }

    /// Where the panel's title goes (its top left).
    pub fn title(&self) -> (f32, f32) {
        let p = self.panel();
        (p.x + (PANEL_PADDING + 1.0) * self.scale, p.y + PANEL_PADDING * self.scale)
    }

    /// Inventory slot `slot` (numbered row by row from the top left; the hotbar is the bottom
    /// row, set apart by a gap).
    pub fn slot(&self, slot: usize) -> Rect {
        let s = self.scale;
        let p = self.panel();
        let (row, column) = (slot / COLUMNS, slot % COLUMNS);
        let gap = if slot >= HOTBAR_START { HOTBAR_GAP } else { 0.0 };
        let x = p.x + (PANEL_PADDING + column as f32 * SLOT) * s;
        let y = p.y + (PANEL_PADDING + TITLE_HEIGHT + row as f32 * SLOT + gap) * s;
        Rect { x, y, w: SLOT * s, h: SLOT * s }
    }

    /// The inventory slot under a point, if any.
    pub fn slot_at(&self, point: (f32, f32)) -> Option<usize> {
        (0..SLOT_COUNT).find(|&i| self.slot(i).contains(point))
    }

    /// The icon area centred in a cell.
    pub fn icon_in(&self, cell: Rect) -> Rect {
        let size = ICON * self.scale;
        Rect { x: cell.x + (cell.w - size) / 2.0, y: cell.y + (cell.h - size) / 2.0, w: size, h: size }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_and_hit_testing() {
        assert_eq!(Layout::new((1280, 720)).scale, 3.0);
        assert_eq!(Layout::new((1920, 1080)).scale, 4.0);
        assert_eq!(Layout::new((200, 100)).scale, 1.0);

        let layout = Layout::new((1280, 720));
        for i in 0..SLOT_COUNT {
            let r = layout.slot(i);
            assert_eq!(layout.slot_at((r.x + r.w / 2.0, r.y + r.h / 2.0)), Some(i));
            assert!(layout.panel().contains((r.x, r.y)) && layout.panel().contains((r.x + r.w - 1.0, r.y + r.h - 1.0)));
        }
        let gap = layout.slot(HOTBAR_START).y - (layout.slot(0).y + 3.0 * SLOT * layout.scale);
        assert_eq!(gap, HOTBAR_GAP * layout.scale, "the hotbar row is set apart");
        assert_eq!(layout.slot_at((0.0, 0.0)), None);
        let last = layout.hotbar_cell(COLUMNS - 1);
        assert!(last.x + last.w <= 1280.0 && last.y + last.h <= 720.0);
    }
}
