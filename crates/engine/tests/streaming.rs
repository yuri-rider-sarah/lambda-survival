//! End-to-end tests of chunk streaming and persistence through the public engine API.

use lambda_engine::{Engine, EngineConfig, Ticket};
use lambda_save::{WorldMeta, WorldSave};
use lambda_world::{BlockPos, ChunkPos, Content, WorldShape};
use std::path::Path;
use std::time::{Duration, Instant};

fn config() -> EngineConfig {
    EngineConfig { spawn_radius: 0, io_threads: 2, ..EngineConfig::default() }
}

fn open(dir: &Path) -> Engine {
    let content = Content::load_default().unwrap();
    let (save, meta) = if WorldSave::exists(dir) {
        WorldSave::open(dir).unwrap()
    } else {
        let meta = WorldMeta::new("Test", 3, WorldShape::new(32, 16).unwrap(), "dev");
        (WorldSave::create(dir, &meta).unwrap(), meta)
    };
    Engine::new(content, save, meta, config()).unwrap()
}

fn tick_until_idle(engine: &mut Engine) {
    let start = Instant::now();
    loop {
        engine.tick().unwrap();
        if engine.is_idle() {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "engine did not settle");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn chunks_stream_in_and_out_and_keep_edits() {
    let dir = tempfile::tempdir().unwrap();
    let mut engine = open(dir.path());
    let granite = engine.content().blocks.default_state_of("granite");
    let ticket = engine.add_ticket(Ticket { center: ChunkPos::new(0, 0), radius: 2 });
    tick_until_idle(&mut engine);
    assert_eq!(engine.world().loaded_count(), 13);

    // Edit a block near the seam (x = -1 wraps to the last column).
    let pos = BlockPos::new(-1, 5, 100);
    engine.world_mut().set_block(pos, granite).unwrap();

    // Move away: the original area unloads and is saved.
    engine.update_ticket(ticket, Ticket { center: ChunkPos::new(16, 0), radius: 2 });
    tick_until_idle(&mut engine);
    assert!(!engine.world().is_loaded(ChunkPos::new(31, 0)));
    assert_eq!(engine.world().loaded_count(), 13);

    // Come back: the edit is still there.
    engine.update_ticket(ticket, Ticket { center: ChunkPos::new(0, 0), radius: 2 });
    tick_until_idle(&mut engine);
    assert_eq!(engine.world().block(pos), Ok(granite));
    engine.shutdown().unwrap();
}

#[test]
fn shutdown_persists_to_disk() {
    let dir = tempfile::tempdir().unwrap();
    let pos = BlockPos::new(10, -20, 50);
    let time;
    {
        let mut engine = open(dir.path());
        engine.add_ticket(Ticket { center: ChunkPos::new(0, -1), radius: 1 });
        tick_until_idle(&mut engine);
        let glass = engine.content().blocks.default_state_of("glass");
        engine.world_mut().set_block(pos, glass).unwrap();
        time = engine.meta().game_time;
        engine.shutdown().unwrap();
    }
    let mut engine = open(dir.path());
    assert_eq!(engine.meta().game_time, time);
    engine.add_ticket(Ticket { center: ChunkPos::new(0, -1), radius: 1 });
    tick_until_idle(&mut engine);
    let state = engine.world().block(pos).unwrap();
    assert_eq!(engine.content().blocks.state_name(state), "glass");
    assert!(engine.world().chunk(ChunkPos::new(0, -1)).unwrap().is_modified(pos.local()));
}
