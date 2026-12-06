//! Pictures of the map: a whole-world texture per layer, one pixel per planet cell, and a
//! detailed picture of the view when zoomed in, drawn on a worker thread.
//!
//! Zoomed in far enough, the elevation and water layers show the surface exactly as the game
//! generates it (river channels, lakes, the terrain's detail), from the generator.

use crate::Loaded;
use crate::layer::{self, Layer};
use eframe::egui;
use lambda_worldgen::Water;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

/// Zoomed in to this many blocks per pixel or fewer, the elevation and water layers show the
/// generated surface rather than the planet's cells.
pub const SURFACE_SCALE: f64 = 8.0;
/// Colour of the generated surface's sea, and how much darker it gets with depth at most.
const SEA: [u8; 3] = [40, 90, 170];
const SEA_DARKENING: i32 = 30;
/// Colour of the polar walls.
const POLAR: [u8; 3] = [235, 240, 250];

/// The whole-world picture of a layer, one pixel per cell, north up.
pub fn world_image(loaded: &Loaded, layer: Layer) -> egui::ColorImage {
    let planet = &loaded.planet;
    let (w, h) = planet.size();
    let pixels = parallel_rows(h, w, |row, out| {
        let cy = h - 1 - row;
        for cx in 0..w {
            let (x, y) = planet.cell_center(cx, cy);
            out.extend_from_slice(&layer.color(planet, x, y));
        }
    });
    egui::ColorImage::from_rgb([w, h], &pixels)
}

/// A detailed picture of part of the map.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Request {
    pub layer: Layer,
    /// The north-west corner, in blocks.
    pub corner: [f64; 2],
    /// Blocks per pixel.
    pub scale: f64,
    pub size: [usize; 2],
}

impl Request {
    /// Whether it shows the generated surface (exact, rivers included).
    pub fn surface(&self) -> bool {
        matches!(self.layer, Layer::Elevation | Layer::Water) && self.scale <= SURFACE_SCALE
    }
}

/// Draws detailed pictures on a worker thread, always the latest one asked for.
pub struct Detail {
    requests: Sender<Request>,
    done: Receiver<(Request, egui::ColorImage)>,
    /// The latest picture, as a texture.
    pub shown: Option<(Request, egui::TextureHandle)>,
    asked: Option<Request>,
}

impl Detail {
    pub fn new(loaded: Arc<Loaded>, ctx: egui::Context) -> Self {
        let (requests, inbox) = channel::<Request>();
        let (outbox, done) = channel();
        std::thread::spawn(move || {
            while let Ok(mut r) = inbox.recv() {
                // Only the latest request matters.
                while let Ok(newer) = inbox.try_recv() {
                    r = newer;
                }
                let image = detail_image(&loaded, r);
                if outbox.send((r, image)).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Detail { requests, done, shown: None, asked: None }
    }

    /// Asks for a picture (if it isn't the one asked for last), and takes any that is ready.
    pub fn update(&mut self, ctx: &egui::Context, wanted: Option<Request>) {
        if let Some(r) = wanted
            && self.asked != Some(r)
        {
            self.asked = Some(r);
            let _ = self.requests.send(r);
        }
        while let Ok((r, image)) = self.done.try_recv() {
            let texture = ctx.load_texture("detail", image, egui::TextureOptions::NEAREST);
            self.shown = Some((r, texture));
        }
    }
}

fn detail_image(loaded: &Loaded, r: Request) -> egui::ColorImage {
    let [w, h] = r.size;
    let at = |col: usize, row: usize| {
        (r.corner[0] + (col as f64 + 0.5) * r.scale, r.corner[1] - (row as f64 + 0.5) * r.scale)
    };
    let pixels = if r.surface() {
        // Heights of the generated surface, with a margin of one pixel for the shading.
        let surfaces = parallel_rows(h + 2, w + 2, |row, out: &mut Vec<_>| {
            for col in 0..w + 2 {
                let (x, y) = (r.corner[0] + (col as f64 - 0.5) * r.scale, r.corner[1] - (row as f64 - 0.5) * r.scale);
                out.push(loaded.generator.surface(x.floor() as i32, y.floor() as i32));
            }
        });
        let stride = w + 2;
        parallel_rows(h, w, |row, out| {
            for col in 0..w {
                let s = surfaces[(row + 1) * stride + col + 1];
                let c = if s.polar {
                    POLAR
                } else if s.water > s.ground {
                    match s.body {
                        // Darker with depth.
                        Water::Sea => {
                            SEA.map(|v| v.saturating_sub(((s.water - s.ground) / 4).min(SEA_DARKENING) as u8))
                        }
                        Water::Lake => layer::LAKE,
                        _ => crate::rivers::COLOR,
                    }
                } else {
                    let g = |dc: usize, dr: usize| surfaces[(row + dr) * stride + col + dc].ground as f64;
                    let gx = (g(2, 1) - g(0, 1)) / (2.0 * r.scale);
                    let gy = (g(1, 0) - g(1, 2)) / (2.0 * r.scale);
                    layer::shaded(layer::elevation_color(s.ground as f64), gx, gy)
                };
                out.extend_from_slice(&c);
            }
        })
    } else {
        parallel_rows(h, w, |row, out| {
            for col in 0..w {
                let (x, y) = at(col, row);
                out.extend_from_slice(&r.layer.color(&loaded.planet, x, y));
            }
        })
    };
    egui::ColorImage::from_rgb([w, h], &pixels)
}

/// Fills rows in parallel: `fill(row, out)` appends one row's values (`width` of them, or
/// their bytes) to `out`.
fn parallel_rows<T: Send>(rows: usize, width: usize, fill: impl Fn(usize, &mut Vec<T>) + Sync) -> Vec<T> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let per = rows.div_ceil(threads).max(1);
    let parts: Vec<Vec<T>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..rows)
            .step_by(per)
            .map(|start| {
                let fill = &fill;
                s.spawn(move || {
                    let mut out = Vec::with_capacity(per * width * 3);
                    for row in start..(start + per).min(rows) {
                        fill(row, &mut out);
                    }
                    out
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().expect("render thread")).collect()
    });
    parts.into_iter().flatten().collect()
}
