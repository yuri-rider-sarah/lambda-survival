//! Surveys: searching the chunks in view for something, on worker threads, and what was found. For
//! what sampling the ground under each pixel would miss, or that takes whole chunks to find. Where
//! there are too many chunks in view, only some are searched, evenly spread.

use crate::Loaded;
use crate::picture::parallel_rows;
use lambda_world::ChunkPos;
use lambda_world::coords::CHUNK_SIZE;
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};

/// Searched chunks are at least this many pixels apart.
const CHUNK_SPACING: f64 = 5.0;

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

/// Something chunks are searched for.
pub trait Finding: Send + 'static {
    fn search(loaded: &Loaded, chunk: ChunkPos) -> Self;
}

/// Whether a chunk is open sea (as most of the world is).
pub fn is_sea(loaded: &Loaded, chunk: ChunkPos) -> bool {
    let o = chunk.origin(0);
    let (x, y, size) = (o.x as f64, o.y as f64, CHUNK_SIZE as f64);
    [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (0.5, 0.5)].into_iter().all(|(dx, dy)| {
        let (cx, cy) = loaded.planet.cell_at(x + dx * size, y + dy * size);
        loaded.planet.cell(cx, cy).sea
    })
}

/// What was found in the chunks searched.
pub struct Found<T> {
    chunks: HashMap<ChunkPos, T>,
}

impl<T: Finding> Found<T> {
    /// Searches a view's chunks, all at once.
    pub fn all(loaded: &Loaded, view: View) -> Self {
        let chunks: Vec<ChunkPos> = view.canonical(loaded).collect();
        let found = parallel_rows(chunks.len(), 1, |k, out| out.push((chunks[k], T::search(loaded, chunks[k]))));
        Found { chunks: found.into_iter().collect() }
    }

    /// Each chunk of a view: what was found in it, if it was searched, and how far (blocks along X) the
    /// view has it from where the world does.
    pub fn of<'a>(&'a self, loaded: &'a Loaded, view: View) -> impl Iterator<Item = (Option<&'a T>, i32)> {
        let shape = loaded.planet.shape();
        view.chunks().filter_map(move |(x, y)| {
            let canonical = shape.canonical_chunk(ChunkPos::new(x, y));
            shape.contains_chunk(canonical).then(|| (self.chunks.get(&canonical), (x - canonical.x) * CHUNK_SIZE))
        })
    }

    /// What was found in the chunk holding a block column.
    pub fn at(&self, loaded: &Loaded, x: i32, y: i32) -> Option<&T> {
        let chunk = ChunkPos::new(x.div_euclid(CHUNK_SIZE), y.div_euclid(CHUNK_SIZE));
        self.chunks.get(&loaded.planet.shape().canonical_chunk(chunk))
    }
}

/// Chunks still to search, the next last, and the workers' bell.
#[derive(Default)]
struct Queue {
    chunks: Mutex<(Vec<ChunkPos>, bool)>,
    changed: Condvar,
}

/// Searches the chunks in view, on worker threads.
pub struct Survey<T> {
    loaded: Arc<Loaded>,
    pub found: Found<T>,
    queue: Arc<Queue>,
    results: Receiver<(ChunkPos, T)>,
    view: Option<View>,
    /// How many times what is found, or the view, changed.
    pub version: u64,
    /// Of the view's chunks: how many were searched, and how many there are.
    pub progress: (usize, usize),
}

impl<T: Finding> Survey<T> {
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
        let found = Found { chunks: HashMap::new() };
        Survey { loaded, found, queue, results, view: None, version: 0, progress: (0, 0) }
    }

    /// Makes `view` the one to search (`None`: stop), and takes in what was found.
    pub fn update(&mut self, view: Option<View>) {
        let mut news = false;
        while let Ok((chunk, finding)) = self.results.try_recv() {
            self.found.chunks.insert(chunk, finding);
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
            self.version += 1;
            let chunks = || view.into_iter().flat_map(|v| self.found.of(&self.loaded, v));
            self.progress = (chunks().filter(|c| c.0.is_some()).count(), chunks().count());
        }
    }
}

impl<T> Drop for Survey<T> {
    fn drop(&mut self) {
        if let Ok(mut chunks) = self.queue.chunks.lock() {
            *chunks = (Vec::new(), true);
        }
        self.queue.changed.notify_all();
    }
}

/// A worker: searches queued chunks until the survey ends.
fn work<T: Finding>(loaded: &Loaded, queue: &Queue, results: &Sender<(ChunkPos, T)>, changed: impl Fn()) {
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
        if results.send((chunk, T::search(loaded, chunk))).is_err() {
            return;
        }
        changed();
    }
}
