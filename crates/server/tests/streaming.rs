//! End-to-end tests of chunk streaming and persistence through the public server API.

use lambda_core::{BlockPos, ChunkPos, Content, WorldShape};
use lambda_save::{WorldMeta, WorldSave};
use lambda_server::{Server, ServerConfig, Ticket};
use std::path::Path;
use std::time::{Duration, Instant};

fn config() -> ServerConfig {
    ServerConfig { spawn_radius: 0, io_threads: 2, ..ServerConfig::default() }
}

fn open(dir: &Path) -> Server {
    let content = Content::load_default().unwrap();
    let (save, meta) = if WorldSave::exists(dir) {
        WorldSave::open(dir).unwrap()
    } else {
        let meta = WorldMeta::new("Test", 3, WorldShape::new(32, 16).unwrap(), "dev");
        (WorldSave::create(dir, &meta).unwrap(), meta)
    };
    Server::new(content, save, meta, config()).unwrap()
}

fn tick_until_idle(server: &mut Server) {
    let start = Instant::now();
    loop {
        server.tick();
        if server.is_idle() {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "server did not settle");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn chunks_stream_in_and_out_and_keep_edits() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = open(dir.path());
    let granite = server.content().blocks.default_state_of("granite");
    let ticket = server.add_ticket(Ticket { center: ChunkPos::new(0, 0), radius: 2 });
    tick_until_idle(&mut server);
    assert_eq!(server.world().loaded_count(), 13);

    // Edit a block near the seam (x = -1 wraps to the last column).
    let pos = BlockPos::new(-1, 5, 100);
    server.world_mut().set_block(pos, granite).unwrap();

    // Move away: the original area unloads and is saved.
    server.update_ticket(ticket, Ticket { center: ChunkPos::new(16, 0), radius: 2 });
    tick_until_idle(&mut server);
    assert!(!server.world().is_loaded(ChunkPos::new(31, 0)));
    assert_eq!(server.world().loaded_count(), 13);

    // Come back: the edit is still there.
    server.update_ticket(ticket, Ticket { center: ChunkPos::new(0, 0), radius: 2 });
    tick_until_idle(&mut server);
    assert_eq!(server.world().block(pos), Ok(granite));
    server.shutdown().unwrap();
}

#[test]
fn shutdown_persists_to_disk() {
    let dir = tempfile::tempdir().unwrap();
    let pos = BlockPos::new(10, -20, 50);
    let time;
    {
        let mut server = open(dir.path());
        server.add_ticket(Ticket { center: ChunkPos::new(0, -1), radius: 1 });
        tick_until_idle(&mut server);
        let glass = server.content().blocks.default_state_of("glass");
        server.world_mut().set_block(pos, glass).unwrap();
        time = server.meta().game_time;
        server.shutdown().unwrap();
    }
    let mut server = open(dir.path());
    assert_eq!(server.meta().game_time, time);
    server.add_ticket(Ticket { center: ChunkPos::new(0, -1), radius: 1 });
    tick_until_idle(&mut server);
    let state = server.world().block(pos).unwrap();
    assert_eq!(server.content().blocks.state_name(state), "glass");
    assert!(server.world().chunk(ChunkPos::new(0, -1)).unwrap().is_modified(pos.local()));
}
