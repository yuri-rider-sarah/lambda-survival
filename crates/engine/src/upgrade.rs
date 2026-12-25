//! World upgrades (design doc §7): when a world from an older, compatible generator version is
//! opened, every stored column is generated afresh with the current generator and keeps the
//! blocks players changed.
//!
//! The whole world is upgraded at once, before anyone plays, so every column's features are
//! checked against the same snapshot of the players' blocks, and columns sharing a feature
//! agree on it. The ring of columns immediately around player-modified columns is generated and
//! stored too: features reach less than a chunk from their anchor chunk, so every feature
//! touching a modified column is decided here, never later by fresh generation. Computing the
//! ring only around modified columns keeps interrupted upgrades idempotent on resume.

use anyhow::Context;
use lambda_save::{SaveError, WorldSave};
use lambda_world::{BlockPos, BlockRegistry, BlockState, ChunkColumn, ChunkPos, LocalPos, WorldShape};
use lambda_worldgen::{PlayerBlocks, WorldGenerator};
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

/// Upgraded columns written per transaction.
const BATCH: usize = 64;

/// The blocks players changed, across the stored world.
struct Snapshot {
    shape: WorldShape,
    chunks: FxHashMap<ChunkPos, FxHashMap<(u8, u8, i32), BlockState>>,
}

impl PlayerBlocks for Snapshot {
    fn get(&self, p: BlockPos) -> Option<BlockState> {
        let p = self.shape.canonical_block(p);
        let l = p.local();
        self.chunks.get(&p.chunk())?.get(&(l.x, l.y, l.z)).copied()
    }
}

/// What the upgrade found stored at a position.
enum Stored {
    /// A column of this generator version.
    Column(u32),
    /// Unreadable (quarantined): regenerated as if missing.
    Corrupt,
}

/// Upgrades every stored column (and the ring around player-modified columns) to `generator`'s
/// version.
pub(crate) fn upgrade_world(
    save: &WorldSave,
    generator: &dyn WorldGenerator,
    blocks: &BlockRegistry,
    shape: WorldShape,
    threads: usize,
) -> anyhow::Result<()> {
    let start = Instant::now();
    let positions = save.store().chunk_positions()?;
    log::info!("upgrading the world to generator version {}: reading {} columns", generator.version(), positions.len());

    // Pass 1: collect all player-modified blocks and each column's version.
    let snapshot = Mutex::new(Snapshot { shape, chunks: FxHashMap::default() });
    let stored = Mutex::new(FxHashMap::default());
    parallel(&positions, threads, |&pos| {
        let found = match save.load_chunk(pos, blocks) {
            Ok(Some(column)) => {
                let modified: FxHashMap<_, _> = column.modified_blocks().map(|(l, s)| ((l.x, l.y, l.z), s)).collect();
                if !modified.is_empty() {
                    snapshot.lock().expect("poisoned").chunks.insert(pos, modified);
                }
                Stored::Column(column.generator_version)
            }
            Ok(None) => return Ok(()),
            Err(SaveError::Corrupt(_)) => Stored::Corrupt,
            Err(e) => return Err(e).with_context(|| format!("reading chunk {pos}")),
        };
        stored.lock().expect("poisoned").insert(pos, found);
        Ok(())
    })?;
    let (snapshot, stored) = (snapshot.into_inner().expect("poisoned"), stored.into_inner().expect("poisoned"));

    // Outdated columns, plus the ring of missing columns adjacent to player-modified columns
    // (unmodified wilderness columns cannot affect features in adjacent unexplored chunks, and
    // ring chunks themselves have no modified blocks, so resuming an interrupted upgrade is
    // idempotent).
    let mut targets: Vec<ChunkPos> = stored
        .iter()
        .filter(|(_, s)| !matches!(s, Stored::Column(v) if *v == generator.version()))
        .map(|(&p, _)| p)
        .collect();
    let ring: FxHashSet<ChunkPos> = snapshot
        .chunks
        .keys()
        .flat_map(|p| (-1..=1).flat_map(move |dy| (-1..=1).map(move |dx| ChunkPos::new(p.x + dx, p.y + dy))))
        .map(|p| shape.canonical_chunk(p))
        .filter(|p| shape.contains_chunk(*p) && !stored.contains_key(p))
        .collect();
    targets.extend(ring);
    targets.sort_unstable();
    log::info!("upgrading {} columns", targets.len());

    let done = AtomicUsize::new(0);
    let pending = Mutex::new(Vec::new());
    let flush = |columns: Vec<ChunkColumn>| {
        if columns.is_empty() {
            return Ok(());
        }
        save.save(&columns, [], blocks).context("saving upgraded columns")
    };
    parallel(&targets, threads, |&pos| {
        let mut column = generator.regenerate(pos, &snapshot);
        // Apply player-modified blocks directly from the in-memory snapshot (no second DB read).
        if let Some(modified) = snapshot.chunks.get(&pos) {
            for (&(x, y, z), &state) in modified {
                column.set(LocalPos::new(x, y, z), state);
            }
            column.compact();
        }
        let batch = {
            let mut pending = pending.lock().expect("poisoned");
            pending.push(column);
            (pending.len() >= BATCH).then(|| std::mem::take(&mut *pending))
        };
        if let Some(batch) = batch {
            flush(batch)?;
        }
        let n = done.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_multiple_of(1000) {
            log::info!("upgraded {n} of {} columns", targets.len());
        }
        Ok(())
    })?;
    flush(pending.into_inner().expect("poisoned"))?;
    log::info!("upgraded the world in {:.1} s", start.elapsed().as_secs_f64());
    Ok(())
}

/// Runs `f` on every item, on `threads` threads. Stops at the first error.
fn parallel<T: Sync>(items: &[T], threads: usize, f: impl Fn(&T) -> anyhow::Result<()> + Sync) -> anyhow::Result<()> {
    let next = AtomicUsize::new(0);
    let aborted = AtomicBool::new(false);
    let failed = Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..threads.max(1) {
            scope.spawn(|| {
                while !aborted.load(Ordering::Relaxed)
                    && let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed))
                {
                    if let Err(e) = f(item) {
                        aborted.store(true, Ordering::Relaxed);
                        failed.lock().expect("poisoned").get_or_insert(e);
                        return;
                    }
                }
            });
        }
    });
    match failed.into_inner().expect("poisoned") {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lambda_world::coords::{CHUNK_SIZE, MIN_Z};
    use lambda_world::{Content, LocalPos};
    use lambda_worldgen::NoPlayerBlocks;

    struct TestGenerator {
        version: u32,
        fill: BlockState,
        feature: BlockState,
    }

    const FEATURE: [BlockPos; 2] = [BlockPos::new(CHUNK_SIZE - 1, 0, 5), BlockPos::new(CHUNK_SIZE, 0, 5)];

    impl WorldGenerator for TestGenerator {
        fn version(&self) -> u32 {
            self.version
        }
        fn generate(&self, pos: ChunkPos) -> ChunkColumn {
            self.regenerate(pos, &NoPlayerBlocks)
        }
        fn regenerate(&self, pos: ChunkPos, player: &dyn PlayerBlocks) -> ChunkColumn {
            let mut c = ChunkColumn::empty(pos);
            c.sections_mut()[0].fill(self.fill);
            if FEATURE.iter().all(|&p| player.get(p).is_none()) {
                for p in FEATURE.iter().filter(|p| p.chunk() == pos) {
                    c.set_natural(p.local(), self.feature);
                }
            }
            c.generator_version = self.version;
            c
        }
        fn spawn_point(&self) -> BlockPos {
            BlockPos::new(0, 0, 0)
        }
    }

    #[test]
    fn regenerates_keeps_players_blocks_and_adds_the_ring() {
        let content = Content::load_default().unwrap();
        let b = &content.blocks;
        let (granite, dirt, glass, torch) = (
            b.default_state_of("granite"),
            b.default_state_of("dirt"),
            b.default_state_of("glass"),
            b.default_state_of("torch"),
        );
        let shape = WorldShape::new(8, 8).unwrap();
        let save = WorldSave::in_memory();
        let old = TestGenerator { version: 1, fill: granite, feature: glass };
        let mut a = old.generate(ChunkPos::new(0, 0));
        let mut c = old.generate(ChunkPos::new(1, 0));
        a.set(LocalPos::new(0, 0, MIN_Z), dirt);
        c.set(FEATURE[1].local(), torch);
        save.save([&a, &c], [], b).unwrap();

        let new = TestGenerator { version: 2, fill: dirt, feature: glass };
        upgrade_world(&save, &new, b, shape, 2).unwrap();

        let load = |x, y| save.load_chunk(ChunkPos::new(x, y), b).unwrap().unwrap();
        let a = load(0, 0);
        assert_eq!(a.generator_version, 2);
        assert_eq!(a.get(LocalPos::new(1, 1, MIN_Z)), dirt, "natural blocks regenerated");
        assert_eq!(a.get(LocalPos::new(0, 0, MIN_Z)), dirt);
        assert!(a.is_modified(LocalPos::new(0, 0, MIN_Z)), "players' blocks kept");
        assert_eq!(a.get(FEATURE[0].local()), BlockState::AIR, "the feature is refused on both sides");
        assert_eq!(load(1, 0).get(FEATURE[1].local()), torch);
        // The ring: 2 modified columns have 10 neighbours (wrapping in X).
        assert_eq!(save.store().chunk_count().unwrap(), 12);
        assert_eq!(load(7, -1).generator_version, 2);
        assert_eq!(load(2, 1).generator_version, 2);
    }
}
