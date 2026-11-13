//! Background chunk I/O: a worker pool that loads or generates chunks, and a save thread.
//!
//! All methods are called from the tick thread. Results are collected by polling, so the tick
//! never blocks on disk or generation.
//!
//! Consistency: a chunk handed to [`ChunkIo::save`] stays in memory until the save thread
//! confirms the write. Requesting it in the meantime returns that copy instead of reading
//! the (possibly stale) store.

use crossbeam_channel::{Receiver, Sender, unbounded};
use lambda_save::{SaveError, WorldSave, codec};
use lambda_world::{BlockRegistry, ChunkColumn, ChunkPos};
use lambda_worldgen::WorldGenerator;
use rustc_hash::{FxHashMap, FxHashSet};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// Maximum chunks written in one store transaction.
const SAVE_BATCH: usize = 256;
/// Attempts per batch before reporting failure.
const SAVE_ATTEMPTS: u32 = 3;

pub(crate) enum LoadOutcome {
    /// Read from the store.
    Stored(ChunkColumn),
    /// Generated (it was missing, or the stored copy was corrupt).
    Generated(ChunkColumn),
    /// Couldn't be loaded; the chunk is unavailable for now.
    Failed(String),
    /// Loading must not continue (e.g. data from a newer game version).
    Fatal(String),
}

pub(crate) struct LoadResult {
    pub pos: ChunkPos,
    pub outcome: LoadOutcome,
}

struct SaveJob {
    seq: u64,
    column: Arc<ChunkColumn>,
}

struct SaveDone {
    pos: ChunkPos,
    seq: u64,
    ok: bool,
}

pub(crate) struct ChunkIo {
    load_tx: Option<Sender<ChunkPos>>,
    loaded_rx: Receiver<LoadResult>,
    save_tx: Option<Sender<SaveJob>>,
    done_rx: Receiver<SaveDone>,
    cancel: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
    saver: Option<JoinHandle<()>>,
    requested: FxHashSet<ChunkPos>,
    /// Chunks handed to the save thread and not yet confirmed, with the sequence number of the
    /// latest submission.
    saving: FxHashMap<ChunkPos, (u64, Arc<ChunkColumn>)>,
    next_seq: u64,
}

impl ChunkIo {
    pub fn new(
        save: Arc<WorldSave>,
        generator: Arc<dyn WorldGenerator>,
        blocks: Arc<BlockRegistry>,
        threads: usize,
    ) -> Self {
        let (load_tx, load_rx) = unbounded::<ChunkPos>();
        let (loaded_tx, loaded_rx) = unbounded();
        let (save_tx, save_rx) = unbounded();
        let (done_tx, done_rx) = unbounded();
        let cancel = Arc::new(AtomicBool::new(false));

        let workers = (0..threads.max(1))
            .map(|i| {
                let (rx, tx, cancel) = (load_rx.clone(), loaded_tx.clone(), cancel.clone());
                let (save, generator, blocks) = (save.clone(), generator.clone(), blocks.clone());
                std::thread::Builder::new()
                    .name(format!("chunk-worker-{i}"))
                    .spawn(move || {
                        for pos in rx {
                            if cancel.load(Ordering::Relaxed) {
                                break;
                            }
                            let outcome = load_or_generate(pos, &save, &*generator, &blocks);
                            if tx.send(LoadResult { pos, outcome }).is_err() {
                                break;
                            }
                        }
                    })
                    .expect("spawn chunk worker")
            })
            .collect();

        let saver = std::thread::Builder::new()
            .name("chunk-saver".into())
            .spawn(move || save_loop(save_rx, done_tx, &save, &blocks))
            .expect("spawn chunk saver");

        Self {
            load_tx: Some(load_tx),
            loaded_rx,
            save_tx: Some(save_tx),
            done_rx,
            cancel,
            workers,
            saver: Some(saver),
            requested: FxHashSet::default(),
            saving: FxHashMap::default(),
            next_seq: 0,
        }
    }

    /// Requests a chunk. Returns it immediately if it is still held for saving.
    pub fn request(&mut self, pos: ChunkPos) -> Option<Arc<ChunkColumn>> {
        if let Some((_, column)) = self.saving.get(&pos) {
            return Some(column.clone());
        }
        if self.requested.insert(pos) {
            self.load_tx.as_ref().expect("running").send(pos).expect("workers alive");
        }
        None
    }

    pub fn is_requested(&self, pos: ChunkPos) -> bool {
        self.requested.contains(&pos)
    }

    pub fn requested_count(&self) -> usize {
        self.requested.len()
    }

    /// Finished loads since the last call.
    pub fn poll_loaded(&mut self) -> Vec<LoadResult> {
        let results: Vec<_> = self.loaded_rx.try_iter().collect();
        for r in &results {
            self.requested.remove(&r.pos);
        }
        results
    }

    /// Queues a snapshot for saving.
    pub fn save(&mut self, column: Arc<ChunkColumn>) {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.saving.insert(column.pos(), (seq, column.clone()));
        self.save_tx.as_ref().expect("running").send(SaveJob { seq, column }).expect("saver alive");
    }

    /// Processes save confirmations; failed saves are resubmitted.
    pub fn poll_saved(&mut self) {
        for done in self.done_rx.try_iter().collect::<Vec<_>>() {
            let Some((seq, column)) = self.saving.get(&done.pos) else { continue };
            if *seq != done.seq {
                continue; // a newer snapshot is pending
            }
            if done.ok {
                self.saving.remove(&done.pos);
            } else {
                let column = column.clone();
                self.save(column);
            }
        }
    }

    pub fn pending_saves(&self) -> usize {
        self.saving.len()
    }

    /// Stops loading, waits for all queued saves to finish, and returns the number of chunks
    /// that could not be saved.
    pub fn shutdown(mut self) -> usize {
        self.cancel.store(true, Ordering::Relaxed);
        self.load_tx = None;
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
        self.save_tx = None;
        if let Some(saver) = self.saver.take() {
            let _ = saver.join();
        }
        for done in self.done_rx.try_iter() {
            if done.ok && self.saving.get(&done.pos).is_some_and(|(seq, _)| *seq == done.seq) {
                self.saving.remove(&done.pos);
            }
        }
        self.saving.len()
    }
}

fn load_or_generate(
    pos: ChunkPos,
    save: &WorldSave,
    generator: &dyn WorldGenerator,
    blocks: &BlockRegistry,
) -> LoadOutcome {
    let generate = || {
        std::panic::catch_unwind(AssertUnwindSafe(|| generator.generate(pos)))
            .map(LoadOutcome::Generated)
            .unwrap_or_else(|_| LoadOutcome::Failed("world generator panicked".into()))
    };
    match save.load_chunk(pos, blocks) {
        Ok(Some(column)) => LoadOutcome::Stored(column),
        Ok(None) => generate(),
        // The corrupt data was quarantined by `load_chunk`; regenerating is safe.
        Err(SaveError::Corrupt(_)) => generate(),
        Err(e @ SaveError::UnsupportedVersion { .. }) => LoadOutcome::Fatal(format!("chunk {pos}: {e}")),
        Err(e) => LoadOutcome::Failed(e.to_string()),
    }
}

fn save_loop(jobs: Receiver<SaveJob>, done: Sender<SaveDone>, save: &WorldSave, blocks: &BlockRegistry) {
    while let Ok(first) = jobs.recv() {
        let mut batch = vec![first];
        batch.extend(jobs.try_iter().take(SAVE_BATCH - 1));
        // Only the newest snapshot of each chunk needs writing.
        let mut latest: FxHashMap<ChunkPos, usize> = FxHashMap::default();
        for (i, job) in batch.iter().enumerate() {
            latest.insert(job.column.pos(), i);
        }
        let blobs: Vec<_> =
            latest.values().map(|&i| (batch[i].column.pos(), codec::encode(&batch[i].column, blocks))).collect();

        let ok = (1..=SAVE_ATTEMPTS).any(|attempt| match save.store().save_batch(&blobs) {
            Ok(()) => true,
            Err(e) => {
                log::error!("saving {} chunks failed (attempt {attempt}/{SAVE_ATTEMPTS}): {e}", blobs.len());
                std::thread::sleep(Duration::from_millis(500 * attempt as u64));
                false
            }
        });
        for job in &batch {
            let _ = done.send(SaveDone { pos: job.column.pos(), seq: job.seq, ok });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::{Content, WorldShape};
    use lambda_worldgen::GenParams;

    #[test]
    fn requests_are_served_from_pending_saves() {
        let content = Content::load_default().unwrap();
        let shape = WorldShape::new(8, 8).unwrap();
        let generator: Arc<dyn WorldGenerator> =
            lambda_worldgen::create("dev", GenParams { seed: 1, shape }, &content).unwrap().into();
        let mut io = ChunkIo::new(Arc::new(WorldSave::in_memory()), generator, content.blocks.clone(), 1);
        let column = Arc::new(ChunkColumn::empty(ChunkPos::new(2, 2)));
        io.save(column.clone());
        let served = io.request(ChunkPos::new(2, 2)).expect("served from memory");
        assert!(Arc::ptr_eq(&served, &column));
        assert!(!io.is_requested(ChunkPos::new(2, 2)));
        assert_eq!(io.shutdown(), 0);
    }
}
