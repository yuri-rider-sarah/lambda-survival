//! The cross-section under the map: the generated blocks along a line drawn on it.

use super::render::Drawer;
use super::zoom_factor;
use crate::section::{Section, Strip, Strips};
use crate::{Loaded, SECTION_HEIGHTS};
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use lambda_world::coords::{MAX_Z, MIN_Z};
use std::sync::Arc;

/// Zoom limits, in blocks per point.
const ZOOM_RANGE: (f64, f64) = (0.05, 64.0);
/// The view starts with this share of its height below the ground.
const GROUND_LEVEL: f64 = 0.7;
/// Lines shorter than this (blocks) aren't drawn.
const MIN_LENGTH: f64 = 2.0;
/// Colour of the level of the sea.
const SEA_LEVEL_COLOR: Color32 = Color32::from_rgba_premultiplied(60, 60, 60, 60);

/// Part of the section to draw.
#[derive(Copy, Clone, PartialEq)]
struct Request {
    part: Section,
    /// How far along the line the part starts, in blocks.
    start: f64,
    /// Blocks per pixel.
    scale: f64,
}

/// A place in the section.
#[derive(Copy, Clone)]
pub struct Point {
    /// Position on the map, in blocks (X isn't wrapped).
    pub at: [f64; 2],
    pub z: i32,
}

pub struct SectionView {
    loaded: Arc<Loaded>,
    line: Section,
    /// The centre of the view: how far along the line, and the height, in blocks.
    centre: [f64; 2],
    /// Blocks per point.
    scale: f64,
    /// Fit the view to the line when it is next shown.
    fit: bool,
    drawer: Drawer<Request, Vec<Option<Arc<Strip>>>>,
    /// The place under the pointer.
    pub hover: Option<Point>,
}

impl SectionView {
    /// The section along a line, if that is long enough to show.
    pub fn new(loaded: Arc<Loaded>, ctx: &egui::Context, from: [f64; 2], to: [f64; 2]) -> Option<Self> {
        let line = line(from, to)?;
        let mut strips = Strips::default();
        let source = loaded.clone();
        let drawer = Drawer::new(ctx, "section", move |r: Request| {
            let p = r.part.draw(&source, r.scale, &mut strips);
            (egui::ColorImage::from_rgb(p.size, &p.pixels), p.strips)
        });
        Some(SectionView { loaded, line, centre: [0.0; 2], scale: 1.0, fit: true, drawer, hover: None })
    }

    /// Moves the line, and fits the view to it.
    pub fn set_line(&mut self, from: [f64; 2], to: [f64; 2]) {
        if let Some(line) = line(from, to)
            && line != self.line
        {
            self.line = line;
            self.fit = true;
        }
    }

    /// The line's ends on the map, in blocks (X isn't wrapped).
    pub fn ends(&self) -> [[f64; 2]; 2] {
        [self.line.from, self.line.to]
    }

    /// Shows the section in all the space left; returns the place clicked, if any.
    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<Point> {
        let rect = ui.available_rect_before_wrap();
        ui.allocate_rect(rect, Sense::hover());
        let response = ui.interact(rect, egui::Id::unique("section view"), Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, Color32::from_gray(20));
        if rect.width() < 1.0 || rect.height() < 1.0 {
            return None;
        }
        let length = self.line.length();
        if std::mem::take(&mut self.fit) {
            self.scale = (length / rect.width() as f64).clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
            let [x, y] = self.line.at(length / 2.0).map(|v| v.floor() as i32);
            let shape = self.loaded.planet.shape();
            let y = y.clamp(shape.min_block_y(), shape.max_block_y() - 1);
            let ground = self.loaded.generator.surface(x, y).ground as f64;
            self.centre = [length / 2.0, ground + (0.5 - GROUND_LEVEL) * rect.height() as f64 * self.scale];
        }

        // Pan and zoom.
        if response.dragged() {
            let d = response.drag_delta();
            self.centre[0] -= d.x as f64 * self.scale;
            self.centre[1] += d.y as f64 * self.scale;
        }
        if let Some(pointer) = response.hover_pos() {
            let before = self.to_section(rect, pointer);
            self.scale = (self.scale * zoom_factor(ui)).clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
            let after = self.to_section(rect, pointer);
            self.centre = std::array::from_fn(|a| self.centre[a] + before[a] - after[a]);
        }
        self.centre = [self.centre[0].clamp(0.0, length), self.centre[1].clamp(MIN_Z as f64, MAX_Z as f64)];

        // The part in view.
        let ctx = ui.ctx().clone();
        let [left, top] = self.to_section(rect, rect.left_top());
        let [right, bottom] = self.to_section(rect, rect.right_bottom());
        let (start, end) = (left.max(0.0), right.min(length));
        let heights = [bottom.max(MIN_Z as f64), top.min(MAX_Z as f64)];
        let wanted = (start < end && heights[0] < heights[1]).then(|| Request {
            part: Section { from: self.line.at(start), to: self.line.at(end), heights },
            start,
            scale: self.scale / ctx.pixels_per_point() as f64,
        });
        self.drawer.update(&ctx, wanted);
        let hover = response.hover_pos().map(|p| self.to_section(rect, p)).filter(|p| (0.0..length).contains(&p[0]));
        let mut block = None;
        if let Some((r, texture, strips)) = &self.drawer.shown {
            let part = Rect::from_min_max(
                self.to_screen(rect, [r.start, r.part.heights[1]]),
                self.to_screen(rect, [r.start + r.part.length(), r.part.heights[0]]),
            );
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            painter.image(texture.id(), part, uv, Color32::WHITE);
            block = hover.and_then(|[along, z]| {
                let k = (along - r.start) / r.part.length() * strips.len() as f64;
                let strip = strips.get(k.floor() as usize).filter(|_| k >= 0.0)?.as_ref()?;
                strip.block(z.floor() as i32)
            });
        } else {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Drawing the section…",
                egui::FontId::proportional(18.0),
                Color32::WHITE,
            );
        }
        let sea = self.to_screen(rect, [0.0, 0.0]).y;
        painter.hline(rect.x_range(), sea, Stroke::new(1.0, SEA_LEVEL_COLOR));

        self.hover = hover.map(|[along, z]| Point { at: self.line.at(along), z: z.floor() as i32 });
        if let Some(Point { at: [x, y], z }) = self.hover {
            let x = self.loaded.planet.shape().wrap_x_f64(x).floor();
            let block = block.map_or(String::new(), |b| self.loaded.blocks.state_name(b));
            let font = egui::FontId::monospace(14.0);
            let text = painter.layout_no_wrap(format!("{x}, {}, {z}  {block}", y.floor()), font, Color32::WHITE);
            let corner = rect.left_bottom() + Vec2::new(8.0, -8.0 - text.size().y);
            painter.rect_filled(
                Rect::from_min_size(corner, text.size()).expand(4.0),
                2.0,
                Color32::from_black_alpha(160),
            );
            painter.galley(corner, text, Color32::WHITE);
        }
        self.hover.filter(|_| response.clicked())
    }

    /// How far along the line, and the height, at a screen point.
    fn to_section(&self, rect: Rect, p: Pos2) -> [f64; 2] {
        super::to_world(rect, self.centre, self.scale, p)
    }

    /// The screen point of a distance along the line and a height.
    fn to_screen(&self, rect: Rect, p: [f64; 2]) -> Pos2 {
        super::to_screen(rect, self.centre, self.scale, p)
    }
}

fn line(from: [f64; 2], to: [f64; 2]) -> Option<Section> {
    let line = Section { from, to, heights: SECTION_HEIGHTS };
    (line.length() >= MIN_LENGTH).then_some(line)
}
