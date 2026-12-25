//! The map's textures, drawn on worker threads: a whole-world one per layer, one pixel per
//! planet cell, and a detailed one of the view when zoomed in (`Drawer`, which also draws the
//! cross-section).

use crate::layer::Layer;
use crate::{Loaded, picture};
use eframe::egui;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

/// Draws the whole-world pictures of layers, each once.
pub struct WorldTextures {
    loaded: Arc<Loaded>,
    ctx: egui::Context,
    done: HashMap<Layer, egui::TextureHandle>,
    pending: HashMap<Layer, Receiver<egui::ColorImage>>,
}

impl WorldTextures {
    pub fn new(loaded: Arc<Loaded>, ctx: egui::Context) -> Self {
        WorldTextures { loaded, ctx, done: HashMap::new(), pending: HashMap::new() }
    }

    /// The layer's texture, if drawn yet (it starts drawing if it hasn't).
    pub fn get(&mut self, layer: Layer) -> Option<&egui::TextureHandle> {
        if !self.done.contains_key(&layer) {
            let rx = self.pending.entry(layer).or_insert_with(|| {
                let (tx, rx) = channel();
                let (loaded, ctx) = (self.loaded.clone(), self.ctx.clone());
                std::thread::spawn(move || {
                    let (size, pixels) = picture::world(&loaded, layer);
                    let _ = tx.send(egui::ColorImage::from_rgb(size, &pixels));
                    ctx.request_repaint();
                });
                rx
            });
            let image = rx.try_recv().ok()?;
            self.pending.remove(&layer);
            let texture = self.ctx.load_texture(layer.name(), image, egui::TextureOptions::LINEAR);
            self.done.insert(layer, texture);
        }
        self.done.get(&layer)
    }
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

/// Draws pictures on a worker thread, always the latest one asked for. `R` says what to draw,
/// `T` is what else comes with a picture.
pub struct Drawer<R, T = ()> {
    name: &'static str,
    requests: Sender<R>,
    done: Receiver<(R, egui::ColorImage, T)>,
    /// The latest picture, as a texture.
    pub shown: Option<(R, egui::TextureHandle, T)>,
    asked: Option<R>,
}

impl<R: Copy + PartialEq + Send + 'static, T: Send + 'static> Drawer<R, T> {
    pub fn new(
        ctx: &egui::Context,
        name: &'static str,
        mut draw: impl FnMut(R) -> (egui::ColorImage, T) + Send + 'static,
    ) -> Self {
        let ctx = ctx.clone();
        let (requests, inbox) = channel::<R>();
        let (outbox, done) = channel();
        std::thread::spawn(move || {
            while let Ok(mut r) = inbox.recv() {
                // Only the latest request matters.
                while let Ok(newer) = inbox.try_recv() {
                    r = newer;
                }
                let (image, more) = draw(r);
                if outbox.send((r, image, more)).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Drawer { name, requests, done, shown: None, asked: None }
    }

    /// Asks for a picture (if it isn't the one asked for last), and takes any that is ready.
    pub fn update(&mut self, ctx: &egui::Context, wanted: Option<R>) {
        if let Some(r) = wanted
            && self.asked != Some(r)
        {
            self.asked = Some(r);
            let _ = self.requests.send(r);
        }
        while let Ok((r, image, more)) = self.done.try_recv() {
            let texture = ctx.load_texture(self.name, image, egui::TextureOptions::NEAREST);
            self.shown = Some((r, texture, more));
        }
    }
}

/// Draws detailed pictures of the map.
pub fn detail(loaded: Arc<Loaded>, ctx: &egui::Context) -> Drawer<Request> {
    Drawer::new(ctx, "detail", move |r| (detail_image(&loaded, r), ()))
}

fn detail_image(loaded: &Loaded, r: Request) -> egui::ColorImage {
    // The first pixel's centre.
    let first = [r.corner[0] + 0.5 * r.scale, r.corner[1] - 0.5 * r.scale];
    egui::ColorImage::from_rgb(r.size, &picture::area(loaded, r.layer, r.size, first, r.scale))
}
