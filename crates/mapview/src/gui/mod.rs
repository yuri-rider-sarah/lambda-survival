//! The interactive viewer: the map with a side panel to pick the layer, a legend, and what is
//! under the pointer or at a pinned place, with its position for the game's `--pos`.
//!
//! Drag to pan, scroll to zoom, click to pin a place, Shift+drag to draw a line whose
//! cross-section shows under the map (Esc closes it); keys 1–9 and 0 pick the first ten
//! layers, R toggles rivers. The exposed layer marks where deposits show on the surface.
//!
//! - `render`: the map's pictures.
//! - `info`: what the viewer says about a place.
//! - `section`: the cross-section under the map.

mod info;
mod render;
mod section;

use crate::caves::{self, Caves, Depths};
use crate::exposed::{self, Counts, Filter, Mark};
use crate::layer::{Layer, Legend};
use crate::rivers::{self, Segment};
use crate::survey::{Survey, View};
use crate::{Loaded, Source, picture};
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use info::Place;
use lambda_worldgen::planet::CELL_SIZE;
use lambda_worldgen::{Exposures, WorldGenerator};
use render::{Drawer, Request, WorldTextures};
use section::SectionView;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// Width of the side panel, in points.
const PANEL_WIDTH: f32 = 300.0;
/// Height of the cross-section's panel at first, in points.
const SECTION_HEIGHT: f32 = 300.0;
/// Zoom limits, in blocks per point.
const ZOOM_RANGE: (f64, f64) = (0.25, 256.0);
/// Zoom per point of scrolling.
const ZOOM_PER_SCROLL: f64 = 0.004;
/// Most river segments drawn at once (the largest rivers first).
const MAX_RIVER_SEGMENTS: usize = 40_000;
/// Rivers narrower than this on screen (points) are drawn this wide.
const MIN_RIVER_WIDTH: f32 = 1.2;
/// How often the map shows what the survey of deposits found since, while it runs.
const SURVEY_REPAINT: Duration = Duration::from_millis(100);
/// Radius of a deposit's mark, and from how far the pointer finds it, in points.
const MARK_RADIUS: f32 = 3.0;
const MARK_REACH: f32 = 8.0;
/// From how far the pointer finds a cave, in points.
const CAVE_REACH: f32 = 4.0;
/// Colour of the pin marker.
const PIN_COLOR: Color32 = Color32::from_rgb(255, 60, 40);
/// Colour of the cross-section's line.
const LINE_COLOR: Color32 = Color32::from_rgb(255, 230, 60);

/// Where the view starts (by default: at the spawn, one planet cell per point).
#[derive(Copy, Clone, Debug)]
pub struct StartView {
    pub layer: Layer,
    /// Centre, in blocks.
    pub at: Option<[f64; 2]>,
    /// Blocks per point.
    pub zoom: Option<f64>,
    /// The ends of a line to show the cross-section of, in blocks.
    pub section: Option<[[f64; 2]; 2]>,
    /// The deposits the exposed layer marks.
    pub deposits: Filter,
    /// The depths the caves layer shows.
    pub depths: Depths,
}

impl Default for StartView {
    fn default() -> Self {
        StartView {
            layer: Layer::Elevation,
            at: None,
            zoom: None,
            section: None,
            deposits: Filter::ALL,
            depths: Depths::ALL,
        }
    }
}

pub fn run(source: Source, start: StartView) -> anyhow::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1400.0, 900.0]).with_title("Lambda Survival map"),
        ..Default::default()
    };
    eframe::run_native(
        "lambda_mapview",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(&cc.egui_ctx, source, start)))),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}

struct App {
    source: String,
    loading: Option<Receiver<anyhow::Result<Loaded>>>,
    error: Option<String>,
    map: Option<Map>,
    layer: Layer,
    rivers: bool,
    /// The deposits the exposed layer marks.
    deposits: Filter,
    /// The depths the caves layer shows.
    depths: Depths,
    /// The centre of the view, in blocks.
    centre: [f64; 2],
    /// Blocks per point.
    scale: f64,
    /// Where the map was in the window last, and the window's area.
    map_rect: Option<(Rect, Rect)>,
    /// Centre the view on the spawn once loaded.
    start_at_spawn: bool,
    /// Where the pointer is on the map, in blocks.
    hover: Option<[f64; 2]>,
    pin: Option<Pin>,
    section: Option<SectionView>,
    /// The line to show the cross-section of once loaded.
    start_section: Option<[[f64; 2]; 2]>,
    /// Where the line being drawn starts, in blocks.
    line_start: Option<[f64; 2]>,
    goto: String,
}

/// A pinned place.
#[derive(Copy, Clone)]
struct Pin {
    /// Position, in blocks.
    at: [f64; 2],
    /// Height, if it was pinned in the cross-section.
    z: Option<i32>,
}

/// A loaded world and its pictures.
struct Map {
    loaded: Arc<Loaded>,
    rivers: Vec<Segment>,
    textures: WorldTextures,
    detail: Drawer<Request>,
    exposed: Survey<Exposures>,
    /// How common deposits are in view, as of a version of the survey.
    counts: (u64, Counts),
    caves: Survey<Caves>,
    /// The caves in view, and what the picture is of.
    caves_shown: Option<(CavesShown, egui::TextureHandle)>,
}

/// What a picture of the caves is of: the view's corner and size, the scale, the depths, and the
/// survey's version.
type CavesShown = ([f64; 2], [usize; 2], f64, Depths, u64);

impl App {
    fn new(ctx: &egui::Context, source: Source, start: StartView) -> Self {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        let label = match &source {
            Source::World(dir) => format!("world {}", dir.display()),
            Source::Seed(seed, shape) => {
                format!("seed {seed}, {} × {} chunks", shape.circumference_chunks(), shape.y_span_chunks())
            }
        };
        std::thread::spawn(move || {
            let _ = tx.send(source.load());
            ctx.request_repaint();
        });
        let at = start.at.or(start.section.map(|[a, b]| [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]));
        App {
            source: label,
            loading: Some(rx),
            error: None,
            map: None,
            layer: start.layer,
            rivers: true,
            deposits: start.deposits,
            depths: start.depths,
            centre: at.unwrap_or_default(),
            start_at_spawn: at.is_none(),
            scale: start.zoom.unwrap_or(CELL_SIZE as f64).clamp(ZOOM_RANGE.0, ZOOM_RANGE.1),
            map_rect: None,
            hover: None,
            pin: None,
            section: None,
            start_section: start.section,
            line_start: None,
            goto: String::new(),
        }
    }

    fn take_loaded(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.loading else { return };
        let Ok(result) = rx.try_recv() else { return };
        self.loading = None;
        match result {
            Ok(loaded) => {
                if self.start_at_spawn {
                    let spawn = loaded.generator.spawn_point();
                    self.centre = [spawn.x as f64 + 0.5, spawn.y as f64 + 0.5];
                }
                let loaded = Arc::new(loaded);
                // (So that the view stays centred if the section's panel opens with it.)
                self.map_rect = None;
                self.section =
                    self.start_section.and_then(|[from, to]| SectionView::new(loaded.clone(), ctx, from, to));
                // (Not for every chunk by itself.)
                let changed = {
                    let ctx = ctx.clone();
                    move || ctx.request_repaint_after(SURVEY_REPAINT)
                };
                self.map = Some(Map {
                    rivers: rivers::segments(&loaded.planet),
                    textures: WorldTextures::new(loaded.clone(), ctx.clone()),
                    detail: render::detail(loaded.clone(), ctx),
                    exposed: Survey::new(loaded.clone(), changed.clone()),
                    counts: (0, Counts::default()),
                    caves: Survey::new(loaded.clone(), changed),
                    caves_shown: None,
                    loaded,
                });
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

impl App {
    fn show(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.take_loaded(&ctx);
        self.keys(&ctx);
        egui::Panel::left("side").exact_size(PANEL_WIDTH).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.side_panel(ui));
        });
        if let Some(section) = &mut self.section {
            let panel = egui::Panel::bottom("section").resizable(true).default_size(SECTION_HEIGHT);
            let clicked = panel.frame(egui::Frame::NONE).show(ui, |ui| section.show(ui)).inner;
            if let Some(p) = clicked {
                self.pin = Some(Pin { at: p.at, z: Some(p.z) });
            }
        }
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| self.map_view(ui));
    }
}

impl App {
    fn keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        use egui::Key::*;
        let keys = [Num1, Num2, Num3, Num4, Num5, Num6, Num7, Num8, Num9, Num0];
        ctx.input(|i| {
            for (key, layer) in keys.iter().zip(Layer::ALL) {
                if i.key_pressed(*key) {
                    self.layer = layer;
                }
            }
            if i.key_pressed(R) {
                self.rivers = !self.rivers;
            }
            if i.key_pressed(Escape) {
                self.section = None;
            }
        });
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Map");
        ui.weak(&self.source);
        if let Some(e) = &self.error {
            ui.colored_label(Color32::RED, e);
            return;
        }
        if self.map.is_none() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading the planet…");
            });
            return;
        }
        ui.separator();
        ui.label("Layer");
        for (k, layer) in Layer::ALL.into_iter().enumerate() {
            let key = if k < 10 { format!("{}", (k + 1) % 10) } else { " ".to_owned() };
            ui.radio_value(&mut self.layer, layer, format!("{key}  {}", layer.name()));
        }
        ui.checkbox(&mut self.rivers, "Rivers (R)");
        ui.separator();
        let map = self.map.as_ref().expect("loaded");
        match self.layer {
            Layer::Exposed => deposits(ui, &mut self.deposits, &map.counts.1),
            layer => legend(ui, layer.legend()),
        }
        if self.layer == Layer::Caves {
            cave_depths(ui, &mut self.depths);
        }
        let (searched, wanted) = match self.layer {
            Layer::Exposed => map.exposed.progress,
            Layer::Caves => map.caves.progress,
            _ => (0, 0),
        };
        if searched < wanted {
            ui.add(egui::ProgressBar::new(searched as f32 / wanted as f32).text("Searching…"));
        }
        ui.separator();

        ui.strong("Under the pointer");
        match self.hover.and_then(|[x, y]| Place::at(&map.loaded, x, y)) {
            Some(place) => place_info(ui, &place),
            None => {
                ui.weak("—");
            }
        }
        ui.separator();
        ui.strong("Pinned (click the map)");
        if let Some(place) = self.pin.and_then(|p| Place::at(&map.loaded, p.at[0], p.at[1])) {
            place_info(ui, &place);
            let pos = place.game_position(self.pin.and_then(|p| p.z));
            ui.horizontal(|ui| {
                ui.monospace(format!("--pos {pos}"));
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(pos.clone());
                }
            });
            if ui.button("Centre the view here").clicked() {
                self.centre = [place.x as f64 + 0.5, place.y as f64 + 0.5];
            }
        } else {
            ui.weak("—");
        }
        ui.separator();
        ui.strong("Go to");
        ui.horizontal(|ui| {
            let edit = ui.add(egui::TextEdit::singleline(&mut self.goto).hint_text("x, y").desired_width(140.0));
            let go = ui.button("Go").clicked() || edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if go {
                let v: Vec<f64> = self.goto.split([',', ' ']).filter_map(|s| s.trim().parse().ok()).collect();
                if let [x, y, ..] = v[..] {
                    self.centre = [x, y];
                    self.pin = Some(Pin { at: [x, y], z: None });
                }
            }
        });
        if ui.button("Go to the spawn").clicked() {
            let spawn = map.loaded.generator.spawn_point();
            self.centre = [spawn.x as f64 + 0.5, spawn.y as f64 + 0.5];
            self.pin = Some(Pin { at: self.centre, z: None });
        }
        ui.separator();
        ui.weak(format!("Zoom: {:.2} blocks per point", self.scale));
        ui.weak("Drag to pan, scroll to zoom, click to pin. Keys 1–0 pick layers, R toggles rivers.");
        ui.weak("Shift+drag on the map draws a line to see its cross-section; Esc closes it.");
    }

    fn map_view(&mut self, ui: &mut egui::Ui) {
        let rect = ui.available_rect_before_wrap();
        // (An id of its own: one from the layout would change, ending a drag, when the
        // cross-section's panel appears.)
        let response = ui.interact(rect, egui::Id::unique("map"), Sense::click_and_drag());
        // The map stays in place as that panel appears or changes (when the window is resized,
        // its centre does).
        let window = ui.ctx().content_rect();
        if let Some((before, in_window)) = self.map_rect.replace((rect, window))
            && in_window == window
        {
            let moved = rect.center() - before.center();
            self.centre[0] += moved.x as f64 * self.scale;
            self.centre[1] -= moved.y as f64 * self.scale;
        }
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, Color32::from_gray(20));
        let Some(map) = &mut self.map else { return };
        let ctx = ui.ctx().clone();
        let shape = map.loaded.planet.shape();
        let circumference = shape.circumference_blocks() as f64;

        // A line for the cross-section, or pan; and zoom.
        if response.drag_started() && ui.input(|i| i.modifiers.shift) {
            // (From where the button went down: a drag starts a little later.)
            let start = ui.input(|i| i.pointer.press_origin());
            self.line_start = start.map(|p| to_world(rect, self.centre, self.scale, p));
        }
        if !response.dragged() {
            self.line_start = None;
        }
        if let Some(from) = self.line_start {
            if let Some(p) = response.interact_pointer_pos() {
                let to = to_world(rect, self.centre, self.scale, p);
                match &mut self.section {
                    Some(section) => section.set_line(from, to),
                    None => self.section = SectionView::new(map.loaded.clone(), &ctx, from, to),
                }
            }
        } else if response.dragged() {
            let d = response.drag_delta();
            self.centre[0] -= d.x as f64 * self.scale;
            self.centre[1] += d.y as f64 * self.scale;
        }
        if let Some(pointer) = response.hover_pos() {
            let factor = zoom_factor(ui);
            if factor != 1.0 {
                let before = to_world(rect, self.centre, self.scale, pointer);
                self.scale = (self.scale * factor).clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
                let after = to_world(rect, self.centre, self.scale, pointer);
                self.centre[0] += before[0] - after[0];
                self.centre[1] += before[1] - after[1];
            }
        }
        self.centre[0] = self.centre[0].rem_euclid(circumference);
        self.centre[1] = self.centre[1].clamp(shape.min_block_y() as f64, shape.max_block_y() as f64);
        let hover = response.hover_pos().map(|p| to_world(rect, self.centre, self.scale, p));
        self.hover = hover;
        if response.clicked()
            && let Some(p) = hover
        {
            self.pin = Some(Pin { at: p, z: None });
        }

        // The whole world, once per copy around the cylinder in view.
        let (south, north) = (shape.min_block_y() as f64, shape.max_block_y() as f64);
        let left = to_world(rect, self.centre, self.scale, rect.left_top())[0];
        let right = to_world(rect, self.centre, self.scale, rect.right_top())[0];
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        match map.textures.get(self.layer) {
            Some(texture) => {
                for k in (left / circumference).floor() as i64..=(right / circumference).floor() as i64 {
                    let x0 = k as f64 * circumference;
                    let r = Rect::from_min_max(
                        to_screen(rect, self.centre, self.scale, [x0, north]),
                        to_screen(rect, self.centre, self.scale, [x0 + circumference, south]),
                    );
                    painter.image(texture.id(), r, uv, Color32::WHITE);
                }
            }
            None => {
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "Drawing the map…",
                    egui::FontId::proportional(18.0),
                    Color32::WHITE,
                );
            }
        }

        // Zoomed in: a detailed picture of the view.
        let wanted = (self.scale < CELL_SIZE as f64).then(|| {
            let ppp = ctx.pixels_per_point() as f64;
            let corner = to_world(rect, self.centre, self.scale, rect.left_top());
            Request {
                layer: self.layer,
                corner: [corner[0].round(), corner[1].round()],
                scale: self.scale / ppp,
                size: [(rect.width() as f64 * ppp) as usize, (rect.height() as f64 * ppp) as usize],
            }
        });
        map.detail.update(&ctx, wanted);
        if let Some((r, texture, ())) = &map.detail.shown
            && wanted.is_some_and(|w| w.layer == r.layer)
        {
            let top_left = [r.corner[0], r.corner[1]];
            let bottom_right = [r.corner[0] + r.size[0] as f64 * r.scale, r.corner[1] - r.size[1] as f64 * r.scale];
            // Nearest to the view across the seam.
            let shift =
                ((self.centre[0] - (top_left[0] + bottom_right[0]) / 2.0) / circumference).round() * circumference;
            let area = Rect::from_min_max(
                to_screen(rect, self.centre, self.scale, [top_left[0] + shift, top_left[1]]),
                to_screen(rect, self.centre, self.scale, [bottom_right[0] + shift, bottom_right[1]]),
            );
            painter.image(texture.id(), area, uv, Color32::WHITE);
        }

        if self.rivers && picture::draws_rivers(self.layer, self.scale / ctx.pixels_per_point() as f64) {
            draw_rivers(&painter, rect, self.centre, self.scale, &map.rivers, circumference);
        }
        let [nw, se] = [rect.left_top(), rect.right_bottom()].map(|p| to_world(rect, self.centre, self.scale, p));
        let view = View::new(&map.loaded, [nw[0], se[1]], [se[0], nw[1]], self.scale);
        let caves_view = (self.layer == Layer::Caves).then_some(view);
        map.caves.update(caves_view);
        if caves_view.is_some() {
            let ppp = ctx.pixels_per_point() as f64;
            let size = [(rect.width() as f64 * ppp) as usize, (rect.height() as f64 * ppp) as usize];
            let wanted = (nw, size, self.scale / ppp, self.depths, map.caves.version);
            if map.caves_shown.as_ref().is_none_or(|(shown, _)| *shown != wanted) {
                let pixels =
                    caves::picture(&map.loaded, &map.caves.found, view, self.depths, size, nw, self.scale / ppp);
                let image = egui::ColorImage::from_rgba_unmultiplied(size, &pixels);
                let texture = ctx.load_texture("caves", image, egui::TextureOptions::NEAREST);
                map.caves_shown = Some((wanted, texture));
            }
            if let Some((_, texture)) = &map.caves_shown {
                painter.image(texture.id(), rect, uv, Color32::WHITE);
            }
            // What lies under the pointer, or a little beside it.
            if let Some((p, [x, y])) = response.hover_pos().zip(hover) {
                let reach = (CAVE_REACH as f64 * self.scale) as i32;
                let (x, y) = (x.floor() as i32, y.floor() as i32);
                let near = (0..=reach).flat_map(|r| [(0, 0), (r, 0), (-r, 0), (0, r), (0, -r)]);
                let mut caves = near.map(|(dx, dy)| caves::under(&map.loaded, &map.caves.found, x + dx, y + dy));
                if let Some(caves) = caves.find(|c| c.iter().any(|c| self.depths.shows(c))) {
                    let line = |c: &lambda_worldgen::Cave| {
                        format!("cave z = {} to {}, {} deep", c.floor, c.top, (c.ground - c.top).max(0))
                    };
                    let lines: Vec<String> = caves.iter().filter(|c| self.depths.shows(c)).map(line).collect();
                    tooltip(&painter, p, lines.join("\n"));
                }
            }
        }
        let view = (self.layer == Layer::Exposed).then_some(view);
        map.exposed.update(view);
        if let Some(view) = view {
            let blocks = self.scale <= exposed::BLOCK_SCALE;
            if map.counts.0 != map.exposed.version {
                map.counts = (map.exposed.version, Counts::of(&map.loaded, &map.exposed.found, view));
            }
            let marks = exposed::all_marks(&map.loaded, &map.exposed.found, view, blocks, &self.deposits);
            let at = |e: &Mark, d: f64| to_screen(rect, self.centre, self.scale, [e.x as f64 + d, e.y as f64 + d]);
            for e in &marks {
                let [r, g, b] = exposed::color(e.kind);
                if blocks {
                    painter.rect_filled(Rect::from_two_pos(at(e, 0.0), at(e, 1.0)), 0.0, Color32::from_rgb(r, g, b));
                } else {
                    let outline = Stroke::new(1.0, Color32::from_gray(60));
                    painter.circle(at(e, 0.5), MARK_RADIUS, Color32::from_rgb(r, g, b), outline);
                }
            }
            // The mark under the pointer: what it is, and clicking pins it exactly.
            let nearest = response.hover_pos().and_then(|p| {
                let distance = |e: &Mark| at(e, 0.5).distance(p);
                let near = marks.iter().min_by(|a, b| distance(a).total_cmp(&distance(b)))?;
                (distance(near) <= MARK_REACH).then_some((p, near))
            });
            if let Some((p, e)) = nearest {
                let place = [e.x as f64 + 0.5, e.y as f64 + 0.5];
                self.hover = Some(place);
                if response.clicked() {
                    self.pin = Some(Pin { at: place, z: None });
                }
                let wet = if e.under_water { ", under water" } else { "" };
                let height = e.z.map_or(String::new(), |z| format!(" at z = {z}"));
                let text = format!("{}{height}{wet}", exposed::name(e.kind));
                tooltip(&painter, p, text);
            }
        }
        if let Some(section) = &self.section {
            let [a, b] = section.ends();
            let hover = section.hover.map(|p| p.at);
            let k0 = ((left - a[0].max(b[0])) / circumference).ceil() as i64;
            let k1 = ((right - a[0].min(b[0])) / circumference).floor() as i64;
            for k in k0..=k1 {
                let at =
                    |p: [f64; 2]| to_screen(rect, self.centre, self.scale, [p[0] + k as f64 * circumference, p[1]]);
                painter.line_segment([at(a), at(b)], Stroke::new(2.0, LINE_COLOR));
                // The left end of the section, and the place under the pointer in it.
                painter.circle_filled(at(a), 4.0, LINE_COLOR);
                if let Some(p) = hover {
                    painter.circle_stroke(at(p), 5.0, Stroke::new(2.0, Color32::WHITE));
                }
            }
        }
        if let Some(Pin { at: p, .. }) = self.pin {
            let k0 = ((left - p[0]) / circumference).floor() as i64;
            let k1 = ((right - p[0]) / circumference).ceil() as i64;
            for k in k0..=k1 {
                let x = p[0] + k as f64 * circumference;
                if x < left - self.scale * 20.0 || x > right + self.scale * 20.0 {
                    continue;
                }
                let at = to_screen(rect, self.centre, self.scale, [x, p[1]]);
                painter.circle_stroke(at, 6.0, Stroke::new(2.0, PIN_COLOR));
                painter
                    .line_segment([at - Vec2::new(10.0, 0.0), at + Vec2::new(10.0, 0.0)], Stroke::new(1.0, PIN_COLOR));
                painter
                    .line_segment([at - Vec2::new(0.0, 10.0), at + Vec2::new(0.0, 10.0)], Stroke::new(1.0, PIN_COLOR));
            }
        }
        if let Some([x, y]) = hover {
            let text = format!("{}, {}", shape.wrap_x_f64(x).floor(), y.floor());
            painter.text(
                rect.left_bottom() + Vec2::new(8.0, -8.0),
                egui::Align2::LEFT_BOTTOM,
                text,
                egui::FontId::monospace(14.0),
                Color32::WHITE,
            );
        }
    }
}

/// How much the pointer's scrolling or pinching zooms out this frame.
fn zoom_factor(ui: &egui::Ui) -> f64 {
    let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta.y as f64, i.zoom_delta() as f64));
    (-scroll * ZOOM_PER_SCROLL).exp() / zoom
}

fn draw_rivers(
    painter: &egui::Painter,
    rect: Rect,
    centre: [f64; 2],
    scale: f64,
    rivers: &[Segment],
    circumference: f64,
) {
    let (min, max) =
        (to_world(rect, centre, scale, rect.left_top()), to_world(rect, centre, scale, rect.right_bottom()));
    let colour = Color32::from_rgb(rivers::COLOR[0], rivers::COLOR[1], rivers::COLOR[2]);
    let margin = CELL_SIZE as f64;
    let mut drawn = 0;
    'outer: for s in rivers {
        let (lo_raw, hi_raw) = s.points.iter().fold(([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]), |(lo, hi), p| {
            ([lo[0].min(p[0]), lo[1].min(p[1])], [hi[0].max(p[0]), hi[1].max(p[1])])
        });
        if hi_raw[1] < max[1] - margin || lo_raw[1] > min[1] + margin {
            continue;
        }
        let k0 = ((min[0] - margin - hi_raw[0]) / circumference).floor() as i64;
        let k1 = ((max[0] + margin - lo_raw[0]) / circumference).ceil() as i64;
        let width = ((s.width / scale) as f32).max(MIN_RIVER_WIDTH);
        for k in k0..=k1 {
            let shift = k as f64 * circumference;
            if hi_raw[0] + shift < min[0] - margin || lo_raw[0] + shift > max[0] + margin {
                continue;
            }
            let points = s.points.iter().map(|p| to_screen(rect, centre, scale, [p[0] + shift, p[1]])).collect();
            painter.add(egui::Shape::line(points, Stroke::new(width, colour)));
            drawn += 1;
            if drawn >= MAX_RIVER_SEGMENTS {
                break 'outer;
            }
        }
    }
}

/// Text beside the pointer.
fn tooltip(painter: &egui::Painter, pointer: Pos2, text: String) {
    let label = painter.layout_no_wrap(text, egui::FontId::proportional(14.0), Color32::WHITE);
    let corner = pointer + Vec2::new(12.0, -8.0 - label.size().y);
    painter.rect_filled(Rect::from_min_size(corner, label.size()).expand(3.0), 3.0, Color32::from_black_alpha(200));
    painter.galley(corner, label, Color32::WHITE);
}

/// The caves layer's choice of depths.
fn cave_depths(ui: &mut egui::Ui, depths: &mut Depths) {
    ui.weak("Depth under the ground of the highest cave shown. Point at one to see all under it.");
    let slider = |v, text| egui::Slider::new(v, 0..=caves::DEEPEST).logarithmic(true).text(text);
    ui.add(slider(&mut depths.0, "from"));
    ui.add(slider(&mut depths.1, "to"));
    depths.1 = depths.1.max(depths.0);
}

/// The exposed layer's legend: which deposits to mark, and how many of the land's chunks in view
/// show each.
fn deposits(ui: &mut egui::Ui, filter: &mut Filter, counts: &Counts) {
    ui.weak("Cave entrances, and deposits with a side open to air or water. Point at a mark to see what it is, click to pin it.");
    ui.horizontal(|ui| {
        if ui.button("All").clicked() {
            *filter = Filter::ALL;
        }
        if ui.button("None").clicked() {
            *filter = Filter::NONE;
        }
    });
    egui::Grid::new("deposits").num_columns(3).show(ui, |ui| {
        for (k, on) in filter.0.iter_mut().enumerate() {
            let (r, _) = ui.allocate_exact_size(Vec2::new(18.0, 12.0), Sense::hover());
            let [red, green, blue] = exposed::color(k);
            ui.painter().rect_filled(r, 2.0, Color32::from_rgb(red, green, blue));
            ui.checkbox(on, exposed::name(k));
            if counts.land > 0 {
                ui.label(format!("{:.2} % ({})", counts.percent(k), counts.shown[k]));
            }
            ui.end_row();
        }
    });
    ui.weak(format!("Share of the {} land chunks searched in view that show some.", counts.land));
}

fn legend(ui: &mut egui::Ui, legend: Legend) {
    let swatch = |ui: &mut egui::Ui, c: [u8; 3], label: String| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::new(18.0, 12.0), Sense::hover());
            ui.painter().rect_filled(r, 2.0, Color32::from_rgb(c[0], c[1], c[2]));
            ui.label(label);
        });
    };
    match legend {
        Legend::Ramp(stops, unit) => {
            for &(v, c) in stops.iter().rev() {
                swatch(ui, c, format!("{v} {unit}"));
            }
        }
        Legend::Note(note) => {
            ui.weak(note);
        }
        Legend::Classes(classes) if classes.is_empty() => {
            ui.weak("Each plate in its own colour");
        }
        Legend::Classes(classes) => {
            for (name, c) in classes {
                swatch(ui, c, name.to_owned());
            }
        }
    }
}

fn place_info(ui: &mut egui::Ui, place: &Place) {
    ui.monospace(format!("x {}, y {}", place.x, place.y));
    egui::Grid::new(("place", place.x, place.y)).num_columns(2).striped(true).show(ui, |ui| {
        for (label, value) in &place.lines {
            ui.label(*label);
            ui.label(value);
            ui.end_row();
        }
    });
}

/// The world position (blocks) at a screen point.
fn to_world(rect: Rect, centre: [f64; 2], scale: f64, p: Pos2) -> [f64; 2] {
    let c = rect.center();
    [centre[0] + (p.x - c.x) as f64 * scale, centre[1] - (p.y - c.y) as f64 * scale]
}

/// The screen point of a world position (blocks).
fn to_screen(rect: Rect, centre: [f64; 2], scale: f64, w: [f64; 2]) -> Pos2 {
    let c = rect.center();
    Pos2::new(c.x + ((w[0] - centre[0]) / scale) as f32, c.y - ((w[1] - centre[1]) / scale) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton};
    use lambda_world::WorldShape;

    /// Runs one frame with the given events, a tenth of a second after the last.
    fn frame(app: &mut App, ctx: &egui::Context, modifiers: Modifiers, mut events: Vec<Event>) {
        events.insert(0, Event::ModifiersChanged(modifiers));
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 800.0))),
            time: Some(ctx.input(|i| i.time) + 0.1),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, |ui| app.show(ui)).textures_delta.clear();
    }

    #[test]
    fn shift_dragging_draws_a_section_and_plain_dragging_pans() {
        let ctx = egui::Context::default();
        let source = Source::Seed(2, WorldShape::new(64, 32).unwrap());
        let view = StartView { at: Some([1000.0, 0.0]), zoom: Some(2.0), ..StartView::default() };
        let mut app = App::new(&ctx, source, view);
        while app.map.is_none() {
            assert!(app.error.is_none(), "{:?}", app.error);
            std::thread::sleep(std::time::Duration::from_millis(10));
            frame(&mut app, &ctx, Modifiers::NONE, vec![]);
        }
        let (a, b) = (Pos2::new(500.0, 200.0), Pos2::new(700.0, 300.0));
        let drag = |app: &mut App, modifiers| {
            let button =
                |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
            for events in [
                vec![Event::PointerMoved(a)],
                vec![button(a, true)],
                vec![Event::PointerMoved(a + (b - a) / 2.0)],
                vec![Event::PointerMoved(b)],
                vec![button(b, false)],
            ] {
                frame(app, &ctx, modifiers, events);
            }
        };

        let start = |app: &App| to_world(app.map_rect.unwrap().0, app.centre, app.scale, a);
        let before = start(&app);
        drag(&mut app, Modifiers::SHIFT);
        assert_eq!(start(&app), before, "the map stays in place as the section's panel appears");
        let [from, to] = app.section.as_ref().expect("a section").ends();
        assert_eq!(from, before);
        assert_eq!([to[0] - from[0], to[1] - from[1]], [400.0, -200.0], "the whole drag, at 2 blocks per point");

        drag(&mut app, Modifiers::NONE);
        let after = start(&app);
        assert_eq!([after[0] - before[0], after[1] - before[1]], [-400.0, 200.0]);
        assert_eq!(app.section.as_ref().unwrap().ends(), [from, to], "panning leaves the line");

        let key = Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        frame(&mut app, &ctx, Modifiers::NONE, vec![key]);
        assert!(app.section.is_none());
    }

    #[test]
    fn the_exposed_layer_marks_deposits_which_can_be_pinned() {
        let ctx = egui::Context::default();
        let source = Source::Seed(3, WorldShape::new(256, 128).unwrap());
        let view =
            StartView { layer: Layer::Exposed, at: Some([4600.0, 1800.0]), zoom: Some(2.0), ..StartView::default() };
        let mut app = App::new(&ctx, source, view);
        let done = |app: &App| {
            app.map.as_ref().is_some_and(|m| m.exposed.progress.1 > 0 && m.exposed.progress.0 == m.exposed.progress.1)
        };
        while !done(&app) {
            assert!(app.error.is_none(), "{:?}", app.error);
            std::thread::sleep(std::time::Duration::from_millis(10));
            frame(&mut app, &ctx, Modifiers::NONE, vec![]);
        }
        let rect = app.map_rect.unwrap().0;
        let map = app.map.as_ref().unwrap();
        let (min, max) = ([4400.0, 1700.0], [4800.0, 1900.0]);
        let marks = {
            let view = View::new(&map.loaded, min, max, 2.0);
            exposed::all_marks(&map.loaded, &map.exposed.found, view, false, &Filter::ALL)
        };
        let mark = marks.first().expect("a deposit in the middle of the view");
        let at = [mark.x as f64 + 0.5, mark.y as f64 + 0.5];
        // A little beside it, and none nearer.
        let pos = to_screen(rect, app.centre, app.scale, at) + Vec2::new(1.0, 0.0);
        let modifiers = Modifiers::NONE;
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
        for events in [vec![Event::PointerMoved(pos)], vec![button(true)], vec![button(false)]] {
            frame(&mut app, &ctx, modifiers, events);
        }
        assert_eq!(app.pin.expect("pinned").at, at);

        // The caves layer draws, too, and finds what the generator has.
        app.layer = Layer::Caves;
        let done = |app: &App| {
            let (searched, wanted) = app.map.as_ref().unwrap().caves.progress;
            wanted > 0 && searched == wanted
        };
        while !done(&app) {
            std::thread::sleep(std::time::Duration::from_millis(10));
            frame(&mut app, &ctx, Modifiers::NONE, vec![]);
        }
        let map = app.map.as_ref().unwrap();
        let chunk = lambda_world::ChunkPos::new(4600 / 32, 1800 / 32);
        for cave in map.loaded.generator.caves(chunk) {
            assert!(caves::under(&map.loaded, &map.caves.found, cave.x, cave.y).contains(&cave));
        }
        assert!(map.caves_shown.is_some());
    }
}
