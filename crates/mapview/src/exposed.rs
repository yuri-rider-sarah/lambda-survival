//! Where deposits show on the surface, on top or on a side: a survey of the chunks in view, made
//! on worker threads, and how it is marked on the map.
//!
//! Deposits show in few places, often a block or two, so sampling the ground under each pixel
//! would miss nearly all of them. Chunks are searched whole instead, and zoomed out each deposit
//! a chunk shows is one mark. Where there are too many chunks for that, only some are searched,
//! evenly spread.

use crate::Loaded;
use crate::picture::parallel_rows;
use lambda_world::ChunkPos;
use lambda_world::coords::CHUNK_SIZE;
use lambda_worldgen::{DEPOSITS, Exposure, Exposures};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};

/// Searched chunks are at least this many pixels apart.
const CHUNK_SPACING: f64 = 5.0;
/// Zoomed in to this many blocks per pixel or fewer, marks are the blocks themselves.
pub const BLOCK_SCALE: f64 = 1.0;
/// Radius of the marks of a picture, in pixels.
const MARK_RADIUS: i32 = 2;

/// The deposits' names and colours, to tell apart on grey.
const KINDS: [(&str, &str, [u8; 3]); DEPOSITS.len()] = [
    ("coal", "coal", [15, 15, 15]),
    ("ironstone", "ironstone", [255, 120, 0]),
    ("banded_iron", "banded iron", [220, 0, 0]),
    ("bog_iron", "bog iron", [150, 70, 20]),
    ("gold_gravel", "gold gravel", [255, 225, 0]),
    ("tin_gravel", "tin gravel", [0, 230, 140]),
    ("flinty_limestone", "flint in limestone", [40, 90, 255]),
    ("flint_gravel", "flint gravel", [110, 200, 255]),
    ("obsidian", "obsidian", [130, 0, 210]),
    ("rock_salt", "rock salt", [255, 130, 200]),
    ("gypsum", "gypsum", [255, 255, 255]),
    ("fireclay", "fireclay", [200, 180, 130]),
    ("bauxite", "bauxite", [230, 130, 110]),
    ("peat", "peat", [80, 100, 40]),
];

/// The name of a deposit, by its place in [`DEPOSITS`].
pub fn name(deposit: usize) -> &'static str {
    KINDS[deposit].1
}

pub fn color(deposit: usize) -> [u8; 3] {
    KINDS[deposit].2
}

/// Which deposits to mark.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Filter(pub [bool; DEPOSITS.len()]);

impl Filter {
    pub const ALL: Filter = Filter([true; DEPOSITS.len()]);
    pub const NONE: Filter = Filter([false; DEPOSITS.len()]);

    pub fn shows(&self, e: &Exposure) -> bool {
        self.0[e.deposit as usize]
    }
}

impl std::str::FromStr for Filter {
    type Err = anyhow::Error;
    /// From blocks' names, separated by commas.
    fn from_str(s: &str) -> anyhow::Result<Self> {
        let mut filter = Filter::NONE;
        for name in s.split(',') {
            let k = DEPOSITS.iter().position(|d| *d == name.trim());
            let k = k.ok_or_else(|| anyhow::anyhow!("unknown deposit `{name}` (there are {})", DEPOSITS.join(", ")))?;
            filter.0[k] = true;
        }
        Ok(filter)
    }
}

/// The chunks to search for a view of an area: each `step`th, along X and Y.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct View {
    /// The first and the last chunk along X (not wrapped) and Y, multiples of `step`.
    x: (i32, i32),
    y: (i32, i32),
    pub step: i32,
}

impl View {
    /// For the area from `min` to `max` (blocks, X not wrapped) at `scale` blocks per pixel.
    pub fn new(loaded: &Loaded, min: [f64; 2], max: [f64; 2], scale: f64) -> Self {
        let shape = loaded.planet.shape();
        let pixels = (CHUNK_SPACING * scale / CHUNK_SIZE as f64).ceil().max(1.0) as i32;
        // (A power of two, so that what was searched further out counts further in.)
        let step = (pixels as u32).next_power_of_two() as i32;
        let along = |min: f64, max: f64| {
            let chunk = |v: f64| (v / CHUNK_SIZE as f64).floor() as i32;
            (chunk(min).div_euclid(step) * step, chunk(max))
        };
        let (x, y) = (along(min[0], max[0]), along(min[1], max[1]));
        // (At most once around the world.)
        let x = (x.0, x.1.min(x.0 + shape.circumference_chunks() - 1));
        let y = (y.0.max(shape.min_chunk_y().div_euclid(step) * step), y.1.min(shape.max_chunk_y() - 1));
        View { x, y, step }
    }

    /// The chunks, not wrapped.
    fn chunks(self) -> impl Iterator<Item = (i32, i32)> {
        let every = move |(a, b): (i32, i32)| (a..=b).step_by(self.step as usize);
        every(self.y).flat_map(move |y| every(self.x).map(move |x| (x, y)))
    }

    /// The chunks as the world has them.
    fn canonical(self, loaded: &Loaded) -> impl Iterator<Item = ChunkPos> {
        let shape = loaded.planet.shape();
        self.chunks()
            .map(move |(x, y)| shape.canonical_chunk(ChunkPos::new(x, y)))
            .filter(move |&c| shape.contains_chunk(c))
    }
}

fn search(loaded: &Loaded, chunk: ChunkPos) -> Exposures {
    // The open sea is nothing to search (and most of the world).
    let o = chunk.origin(0);
    let (x, y, size) = (o.x as f64, o.y as f64, CHUNK_SIZE as f64);
    let sea = |(dx, dy): (f64, f64)| {
        let (cx, cy) = loaded.planet.cell_at(x + dx * size, y + dy * size);
        loaded.planet.cell(cx, cy).sea
    };
    if [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (0.5, 0.5)].into_iter().all(sea) {
        return Exposures::default();
    }
    loaded.generator.exposed(chunk)
}

/// What was found in the chunks searched.
#[derive(Default)]
pub struct Found {
    chunks: HashMap<ChunkPos, Exposures>,
}

/// How common deposits are in a view.
#[derive(Clone, Debug, PartialEq)]
pub struct Counts {
    /// Chunks in the view to search, how many of them were, and how many of those are land.
    pub wanted: usize,
    pub searched: usize,
    pub land: usize,
    /// Of the land's, how many show each deposit.
    pub shown: [usize; DEPOSITS.len()],
}

impl Counts {
    /// The share of land chunks that show a deposit, in %.
    pub fn percent(&self, deposit: usize) -> f64 {
        100.0 * self.shown[deposit] as f64 / self.land.max(1) as f64
    }
}

impl Found {
    /// Searches a view's chunks, all at once.
    pub fn all(loaded: &Loaded, view: View) -> Self {
        let chunks: Vec<ChunkPos> = view.canonical(loaded).collect();
        let found = parallel_rows(chunks.len(), 1, |k, out| out.push((chunks[k], search(loaded, chunks[k]))));
        Found { chunks: found.into_iter().collect() }
    }

    pub fn counts(&self, loaded: &Loaded, view: View) -> Counts {
        let mut counts = Counts { wanted: 0, searched: 0, land: 0, shown: [0; DEPOSITS.len()] };
        for chunk in view.canonical(loaded) {
            counts.wanted += 1;
            let Some(found) = self.chunks.get(&chunk) else { continue };
            counts.searched += 1;
            if found.land {
                counts.land += 1;
                for (k, n) in counts.shown.iter_mut().enumerate() {
                    *n += found.blocks.iter().any(|e| e.deposit as usize == k) as usize;
                }
            }
        }
        counts
    }

    /// The marks of a view: every block if `blocks`, or else, for each chunk and deposit, one near
    /// the middle of what shows. Their X isn't wrapped: it is where the view has them.
    pub fn marks(&self, loaded: &Loaded, view: View, blocks: bool, filter: &Filter) -> Vec<Exposure> {
        let shape = loaded.planet.shape();
        let mut marks = Vec::new();
        for (x, y) in view.chunks() {
            let canonical = shape.canonical_chunk(ChunkPos::new(x, y));
            let Some(found) = self.chunks.get(&canonical) else { continue };
            let shift = (x - canonical.x) * CHUNK_SIZE;
            let place = |e: &Exposure| Exposure { x: e.x + shift, ..*e };
            let shown = found.blocks.iter().filter(|e| filter.shows(e));
            if blocks {
                marks.extend(shown.map(place));
                continue;
            }
            let mut of_kind: [Vec<&Exposure>; DEPOSITS.len()] = Default::default();
            shown.for_each(|e| of_kind[e.deposit as usize].push(e));
            // (The last is drawn over the others: ores over what lies around them.)
            marks.extend(of_kind.iter().rev().filter_map(|all| all.get(all.len() / 2)).map(|e| place(e)));
        }
        marks
    }
}

/// Marks a picture of `size` pixels, whose north-west corner is at `corner` (blocks).
pub fn draw(pixels: &mut [u8], (w, h): (u32, u32), corner: [f64; 2], scale: f64, marks: &[Exposure]) {
    let (w, h) = (w as i32, h as i32);
    let mut fill = |[x0, x1]: [i32; 2], [y0, y1]: [i32; 2], color: [u8; 3]| {
        for (x, y) in (y0.max(0)..y1.min(h)).flat_map(|y| (x0.max(0)..x1.min(w)).map(move |x| (x, y))) {
            let i = 3 * (y * w + x) as usize;
            pixels[i..i + 3].copy_from_slice(&color);
        }
    };
    for e in marks {
        let color = color(e.deposit as usize);
        let x = |x: f64| ((x - corner[0]) / scale).floor() as i32;
        let y = |y: f64| ((corner[1] - y) / scale).floor() as i32;
        let (bx, by) = (e.x as f64, e.y as f64);
        if scale <= BLOCK_SCALE {
            fill([x(bx), x(bx + 1.0)], [y(by + 1.0), y(by)], color);
        } else {
            let (x, y, r) = (x(bx + 0.5), y(by + 0.5), MARK_RADIUS);
            fill([x - r, x + r + 1], [y - r, y + r + 1], color);
        }
    }
}

/// Chunks still to search, the next last, and the workers' bell.
#[derive(Default)]
struct Queue {
    chunks: Mutex<(Vec<ChunkPos>, bool)>,
    changed: Condvar,
}

/// Searches the chunks in view, on worker threads.
pub struct Survey {
    loaded: Arc<Loaded>,
    pub found: Found,
    queue: Arc<Queue>,
    results: Receiver<(ChunkPos, Exposures)>,
    view: Option<View>,
    /// Those of the view, as of the last change.
    counts: Option<Counts>,
}

impl Survey {
    /// `changed` is called (on a worker) when something new was found.
    pub fn new(loaded: Arc<Loaded>, changed: impl Fn() + Clone + Send + 'static) -> Self {
        let queue = Arc::new(Queue::default());
        let (tx, results) = channel();
        // (One core is left for the window.)
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1).max(1));
        for _ in 0..threads {
            let (loaded, queue, tx, changed) = (loaded.clone(), queue.clone(), tx.clone(), changed.clone());
            std::thread::spawn(move || work(&loaded, &queue, &tx, changed));
        }
        Survey { loaded, found: Found::default(), queue, results, view: None, counts: None }
    }

    /// Makes `view` the one to search (`None`: stop), and takes in what was found.
    pub fn update(&mut self, view: Option<View>) {
        let mut news = false;
        while let Ok((chunk, exposures)) = self.results.try_recv() {
            self.found.chunks.insert(chunk, exposures);
            news = true;
        }
        if view != self.view {
            self.view = view;
            news = true;
            let mut chunks: Vec<ChunkPos> = view.map_or(Vec::new(), |v| v.canonical(&self.loaded).collect());
            chunks.retain(|c| !self.found.chunks.contains_key(c));
            // Coarsely over the whole view first, then finer: the shares are about right early.
            chunks.sort_by_key(|c| (c.x | c.y).trailing_zeros());
            self.queue.chunks.lock().expect("survey").0 = chunks;
            self.queue.changed.notify_all();
        }
        if news {
            self.counts = view.map(|v| self.found.counts(&self.loaded, v));
        }
    }

    pub fn counts(&self) -> Option<&Counts> {
        self.counts.as_ref()
    }
}

impl Drop for Survey {
    fn drop(&mut self) {
        if let Ok(mut chunks) = self.queue.chunks.lock() {
            *chunks = (Vec::new(), true);
        }
        self.queue.changed.notify_all();
    }
}

/// A worker: searches queued chunks until the survey ends.
fn work(loaded: &Loaded, queue: &Queue, results: &Sender<(ChunkPos, Exposures)>, changed: impl Fn()) {
    loop {
        let chunk = {
            let mut chunks = queue.chunks.lock().expect("survey");
            loop {
                if chunks.1 {
                    return;
                }
                if let Some(chunk) = chunks.0.pop() {
                    break chunk;
                }
                chunks = queue.changed.wait(chunks).expect("survey");
            }
        };
        if results.send((chunk, search(loaded, chunk))).is_err() {
            return;
        }
        changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Source;
    use lambda_world::WorldShape;

    #[test]
    fn kinds_are_in_the_deposits_order() {
        assert_eq!(KINDS.map(|k| k.0), DEPOSITS);
    }

    #[test]
    fn a_survey_finds_what_searching_at_once_does() {
        let loaded = Arc::new(Source::Seed(3, WorldShape::new(256, 128).unwrap()).load().unwrap());
        // West of the seam, and past the north wall.
        let (min, max) = ([-4100.0, 1500.0], [-3000.0, 2200.0]);
        for scale in [1.0, 16.0] {
            let view = View::new(&loaded, min, max, scale);
            let all = Found::all(&loaded, view);
            let mut survey = Survey::new(loaded.clone(), || {});
            survey.update(Some(view));
            while survey.counts().is_some_and(|c| c.searched < c.wanted) {
                std::thread::sleep(std::time::Duration::from_millis(5));
                survey.update(Some(view));
            }
            assert_eq!(survey.counts(), Some(&all.counts(&loaded, view)));
            let marks = all.marks(&loaded, view, true, &Filter::ALL);
            assert_eq!(survey.found.marks(&loaded, view, true, &Filter::ALL), marks);
            assert!(!marks.is_empty(), "nothing at {scale}");
            let chunk = CHUNK_SIZE as f64 * view.step as f64;
            assert!(marks.iter().all(|e| (min[0] - chunk..=max[0] + chunk).contains(&(e.x as f64))));
        }
    }
}
