//! A client connected in-process receives chunks, block changes and unloads.

use glam::DVec3;
use lambda_core::physics::BodyState;
use lambda_core::{BlockPos, ChunkPos, Content, WorldShape};
use lambda_protocol::{ClientEnd, ClientMessage, Poll, Pose, ServerMessage};
use lambda_save::{WorldMeta, WorldSave};
use lambda_server::{Server, ServerConfig};
use std::collections::HashSet as Set;
use std::time::{Duration, Instant};

fn drain(conn: &ClientEnd, chunks: &mut Set<ChunkPos>, changes: &mut Vec<BlockPos>) {
    while let Poll::Message(m) = conn.poll() {
        match m {
            ServerMessage::Chunk(c) => assert!(chunks.insert(c.pos()), "chunk sent twice"),
            ServerMessage::UnloadChunk(p) => assert!(chunks.remove(&p), "unload of unsent chunk"),
            ServerMessage::BlockChanged { pos, .. } => changes.push(pos),
            _ => {}
        }
    }
}

#[test]
fn client_receives_world() {
    let content = Content::load_default().unwrap();
    let meta = WorldMeta::new("T", 1, WorldShape::new(64, 32).unwrap(), "dev");
    let config = ServerConfig { spawn_radius: 0, io_threads: 2, ..ServerConfig::default() };
    let mut server = Server::new(content.clone(), WorldSave::in_memory(), meta, config).unwrap();
    let conn = server.handle().connect_local();
    conn.send(ClientMessage::Hello { name: "tester".into(), load_radius: 2 });

    let (mut chunks, mut changes) = (Set::new(), Vec::new());
    let run_until = |server: &mut Server,
                     chunks: &mut Set<ChunkPos>,
                     changes: &mut Vec<BlockPos>,
                     done: &dyn Fn(&Set<ChunkPos>) -> bool| {
        let start = Instant::now();
        while !done(chunks) {
            server.tick();
            drain(&conn, chunks, changes);
            assert!(start.elapsed() < Duration::from_secs(20), "timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
    };

    run_until(&mut server, &mut chunks, &mut changes, &|c| c.len() == 13);
    assert!(chunks.contains(&ChunkPos::new(0, 0)));

    let pos = BlockPos::new(3, 3, 10);
    server.world_mut().set_block(pos, content.blocks.default_state_of("glass")).unwrap();
    run_until(&mut server, &mut chunks, &mut changes, &|_| true);
    server.tick();
    drain(&conn, &mut chunks, &mut changes);
    assert_eq!(changes, vec![pos]);

    let feet = DVec3::new(40.0 * 32.0, 0.0, 0.0);
    conn.send(ClientMessage::Pose(Pose { feet, body: BodyState::Standing, eye: feet, yaw: 0.0, pitch: 0.0 }));
    run_until(&mut server, &mut chunks, &mut changes, &|c| c.len() == 13 && c.contains(&ChunkPos::new(40, 0)));
    assert!(!chunks.contains(&ChunkPos::new(0, 0)));
    server.shutdown().unwrap();
}
