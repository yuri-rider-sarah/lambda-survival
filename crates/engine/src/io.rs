//! Background world I/O: a worker pool that loads or generates chunks (and computes their local
//! intra-column light), and a save thread that writes chunks, players, and live world state in
//! atomic transactions.
//!
//! All methods are called from the engine's thread. Chunk loads are collected by polling, so
//! the tick never blocks on disk or generation.
//!
//! Consistency:
//! - What is handed to [`WorldIo::save`] in one call is written in one transaction, so saved
//!   chunks, players, and world state always agree.
//! - A chunk or player handed to [`WorldIo::save`] stays in memory until the save thread
//!   confirms the write. Loading it in the meantime returns that copy instead of reading the
//!   (possibly stale) store.

use crate::world::{ColumnLight, compute_local_light};
use crossbeam_channel::{Receiver, Sender, unbounded};
use lambda_save::{Batch, PlayerRecord, SaveError, WorldSave, WorldStateRecord, codec, player, state};
use lambda_world::{BlockRegistry, ChunkColumn, ChunkPos};
use lambda_worldgen::WorldGenerator;
use rustc_hash::{FxHashMap, FxHashSet};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// Chunks gathered into one store transaction, at most (one save's items always go together).
const SAVE_BATCH: usize = 256;
/// Attempts per batch inside the saver thread before reporting failure.
const SAVE_ATTEMPTS: u32 = 3;
/// Maximum consecutive failed save batches before surfacing a fatal save error instead of
/// retrying forever.
const MAX_CONSECUTIVE_SAVE_FAILURES: u32 = 5;

pub(crate) enum LoadOutcome {
    /// Read from the store, with precomputed intra-column light.
    Stored(ChunkColumn, ColumnLight),
    /// Generated (missing or corrupt), with precomputed intra-column light.
    Generated(ChunkColumn, ColumnLight),
    /// Couldn't be loaded; the chunk is unavailable for now.
    Failed(String),
    /// Loading must not continue (e.g. data from a newer game version).
    Fatal(String),
}

pub(crate) struct LoadResult {
    pub pos: ChunkPos,
    pub outcome: LoadOutcome,
}

/// What one call to [`WorldIo::save`] writes, each item with its submission number.
struct SaveJob {
    chunks: Vec<(u64, Arc<ChunkColumn>)>,
    players: Vec<(u64, String, Arc<PlayerRecord>)>,
    world_state: Option<(u64, Arc<WorldStateRecord>)>,
}

enum Saved {
    Chunk(ChunkPos),
    Player(String),
    WorldState,
}

struct SaveDone {
    what: Saved,
    seq: u64,
    ok: bool,
}

pub(crate) struct WorldIo {
    save: Arc<WorldSave>,
    load_tx: Option<Sender<ChunkPos>>,
    loaded_rx: Receiver<LoadResult>,
    save_tx: Option<Sender<SaveJob>>,
    done_rx: Receiver<SaveDone>,
    cancel: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
    saver: Option<JoinHandle<()>>,
    requested: FxHashSet<ChunkPos>,
    /// Chunks, players, and world state handed to the save thread and not yet confirmed.
    saving: FxHashMap<ChunkPos, (u64, Arc<ChunkColumn>)>,
    saving_players: FxHashMap<String, (u64, Arc<PlayerRecord>)>,
    saving_state: Option<(u64, Arc<WorldStateRecord>)>,
    next_seq: u64,
    consecutive_save_failures: u32,
}

impl WorldIo {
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
            .name("saver".into())
            .spawn({
                let save = save.clone();
                move || save_loop(save_rx, done_tx, &save, &blocks)
            })
            .expect("spawn saver");

        Self {
            save,
            load_tx: Some(load_tx),
            loaded_rx,
            save_tx: Some(save_tx),
            done_rx,
            cancel,
            workers,
            saver: Some(saver),
            requested: FxHashSet::default(),
            saving: FxHashMap::default(),
            saving_players: FxHashMap::default(),
            saving_state: None,
            next_seq: 0,
            consecutive_save_failures: 0,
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

    /// A player's saved record: the copy waiting to be written if there is one, else the
    /// stored one.
    pub fn load_player(&self, name: &str) -> Result<Option<PlayerRecord>, SaveError> {
        match self.saving_players.get(name) {
            Some((_, record)) => Ok(Some((**record).clone())),
            None => self.save.load_player(name),
        }
    }

    /// Queues chunk snapshots, player records, and optional world state for atomic saving.
    pub fn save(
        &mut self,
        columns: Vec<Arc<ChunkColumn>>,
        players: Vec<(String, PlayerRecord)>,
        world_state: Option<WorldStateRecord>,
    ) {
        let players: Vec<_> = players.into_iter().map(|(n, r)| (n, Arc::new(r))).collect();
        self.save_arcs(columns, players, world_state.map(Arc::new));
    }

    fn save_arcs(
        &mut self,
        columns: Vec<Arc<ChunkColumn>>,
        players: Vec<(String, Arc<PlayerRecord>)>,
        world_state: Option<Arc<WorldStateRecord>>,
    ) {
        if columns.is_empty() && players.is_empty() && world_state.is_none() {
            return;
        }
        let mut job = SaveJob { chunks: Vec::new(), players: Vec::new(), world_state: None };
        for column in columns {
            let seq = self.next_seq();
            self.saving.insert(column.pos(), (seq, column.clone()));
            job.chunks.push((seq, column));
        }
        for (name, record) in players {
            let seq = self.next_seq();
            self.saving_players.insert(name.clone(), (seq, record.clone()));
            job.players.push((seq, name, record));
        }
        if let Some(ws) = world_state {
            let seq = self.next_seq();
            self.saving_state = Some((seq, ws.clone()));
            job.world_state = Some((seq, ws));
        }
        if let Some(tx) = &self.save_tx {
            let _ = tx.send(job);
        }
    }

    fn next_seq(&mut self) -> u64 {
        self.next_seq += 1;
        self.next_seq
    }

    /// Processes save confirmations; failed saves are resubmitted up to
    /// [`MAX_CONSECUTIVE_SAVE_FAILURES`]. Returns `Some(error)` if saving has failed persistently.
    pub fn poll_saved(&mut self) -> Option<String> {
        let (mut columns, mut players, mut retry_state) = (Vec::new(), Vec::new(), None);
        let mut saw_ok = false;
        let mut saw_fail = false;
        for done in self.done_rx.try_iter().collect::<Vec<_>>() {
            if done.ok {
                saw_ok = true;
            } else {
                saw_fail = true;
            }
            match done.what {
                Saved::Chunk(pos) => {
                    let Some((seq, column)) = self.saving.get(&pos) else { continue };
                    if *seq != done.seq {
                        continue;
                    }
                    if done.ok {
                        self.saving.remove(&pos);
                    } else {
                        columns.push(column.clone());
                    }
                }
                Saved::Player(name) => {
                    let Some((seq, record)) = self.saving_players.get(&name) else { continue };
                    if *seq != done.seq {
                        continue;
                    }
                    if done.ok {
                        self.saving_players.remove(&name);
                    } else {
                        players.push((name, record.clone()));
                    }
                }
                Saved::WorldState => {
                    let Some((seq, ws)) = &self.saving_state else { continue };
                    if *seq != done.seq {
                        continue;
                    }
                    if done.ok {
                        self.saving_state = None;
                    } else {
                        retry_state = Some(ws.clone());
                    }
                }
            }
        }
        if saw_ok {
            self.consecutive_save_failures = 0;
        }
        if saw_fail {
            self.consecutive_save_failures += 1;
            if self.consecutive_save_failures >= MAX_CONSECUTIVE_SAVE_FAILURES {
                return Some(format!("saving failed {MAX_CONSECUTIVE_SAVE_FAILURES} times in a row"));
            }
        }
        if !columns.is_empty() || !players.is_empty() || retry_state.is_some() {
            self.save_arcs(columns, players, retry_state);
        }
        None
    }

    pub fn pending_saves(&self) -> usize {
        self.saving.len() + self.saving_players.len() + usize::from(self.saving_state.is_some())
    }

    /// Stops loading, waits for all queued saves to finish, and returns the number of items
    /// that could not be saved.
    pub fn shutdown(mut self) -> usize {
        self.stop_threads();
        for done in self.done_rx.try_iter().filter(|d| d.ok) {
            match done.what {
                Saved::Chunk(pos) => {
                    if self.saving.get(&pos).is_some_and(|(seq, _)| *seq == done.seq) {
                        self.saving.remove(&pos);
                    }
                }
                Saved::Player(name) => {
                    if self.saving_players.get(&name).is_some_and(|(seq, _)| *seq == done.seq) {
                        self.saving_players.remove(&name);
                    }
                }
                Saved::WorldState => {
                    if self.saving_state.as_ref().is_some_and(|(seq, _)| *seq == done.seq) {
                        self.saving_state = None;
                    }
                }
            }
        }
        self.pending_saves()
    }

    fn stop_threads(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.load_tx = None;
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
        self.save_tx = None;
        if let Some(saver) = self.saver.take() {
            let _ = saver.join();
        }
    }
}

impl Drop for WorldIo {
    fn drop(&mut self) {
        self.stop_threads();
    }
}

fn load_or_generate(
    pos: ChunkPos,
    save: &WorldSave,
    generator: &dyn WorldGenerator,
    blocks: &BlockRegistry,
) -> LoadOutcome {
    let generate = || {
        std::panic::catch_unwind(AssertUnwindSafe(|| {
            let column = generator.generate(pos);
            let light = compute_local_light(&column, blocks);
            (column, light)
        }))
        .map(|(col, light)| LoadOutcome::Generated(col, light))
        .unwrap_or_else(|_| LoadOutcome::Failed("world generator panicked".into()))
    };
    match save.load_chunk(pos, blocks) {
        Ok(Some(column)) => {
            let light = compute_local_light(&column, blocks);
            LoadOutcome::Stored(column, light)
        }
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
        let mut chunks = batch[0].chunks.len();
        while chunks < SAVE_BATCH
            && let Ok(job) = jobs.try_recv()
        {
            chunks += job.chunks.len();
            batch.push(job);
        }
        // Only the newest submission of each chunk, player, and world state needs writing.
        let mut latest_chunks: FxHashMap<ChunkPos, &Arc<ChunkColumn>> = FxHashMap::default();
        let mut latest_players: FxHashMap<&str, &PlayerRecord> = FxHashMap::default();
        let mut latest_state: Option<&WorldStateRecord> = None;
        for job in &batch {
            for (_, column) in &job.chunks {
                latest_chunks.insert(column.pos(), column);
            }
            for (_, name, record) in &job.players {
                latest_players.insert(name, record);
            }
            if let Some((_, ws)) = &job.world_state {
                latest_state = Some(ws);
            }
        }
        let blobs = Batch {
            chunks: latest_chunks.into_iter().map(|(pos, c)| (pos, codec::encode(c, blocks))).collect(),
            players: latest_players.into_iter().map(|(name, r)| (name.to_owned(), player::encode(r))).collect(),
            world_state: latest_state.map(state::encode),
        };

        let ok = (1..=SAVE_ATTEMPTS).any(|attempt| match save.store().save_batch(&blobs) {
            Ok(()) => true,
            Err(e) => {
                log::error!(
                    "saving {} chunks and {} players failed (attempt {attempt}/{SAVE_ATTEMPTS}): {e}",
                    blobs.chunks.len(),
                    blobs.players.len()
                );
                std::thread::sleep(Duration::from_millis(500 * attempt as u64));
                false
            }
        });
        for job in batch {
            for (seq, column) in job.chunks {
                let _ = done.send(SaveDone { what: Saved::Chunk(column.pos()), seq, ok });
            }
            for (seq, name, _) in job.players {
                let _ = done.send(SaveDone { what: Saved::Player(name), seq, ok });
            }
            if let Some((seq, _)) = job.world_state {
                let _ = done.send(SaveDone { what: Saved::WorldState, seq, ok });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::{Content, WorldShape};
    use lambda_worldgen::{GenParams, Hills};

    #[test]
    fn loads_are_served_from_pending_saves() {
        let content = Content::load_default().unwrap();
        let shape = WorldShape::new(8, 8).unwrap();
        let generator: Arc<dyn WorldGenerator> = Arc::new(Hills::new(GenParams { seed: 1, shape }, &content));
        let mut io = WorldIo::new(Arc::new(WorldSave::in_memory()), generator, content.blocks.clone(), 1);
        let column = Arc::new(ChunkColumn::empty(ChunkPos::new(2, 2)));
        io.save(vec![column.clone()], Vec::new(), None);
        let served = io.request(ChunkPos::new(2, 2)).expect("served from memory");
        assert!(Arc::ptr_eq(&served, &column));
        assert!(!io.is_requested(ChunkPos::new(2, 2)));

        let record = PlayerRecord {
            feet: [1.0, 2.0, 3.0],
            yaw: 0.0,
            pitch: 0.0,
            body: "standing".into(),
            flying: true,
            inventory: Default::default(),
        };
        io.save(Vec::new(), vec![("Ann".into(), record.clone())], None);
        assert_eq!(io.load_player("Ann").unwrap(), Some(record), "served before or after the write");
        assert_eq!(io.shutdown(), 0);
    }
}
