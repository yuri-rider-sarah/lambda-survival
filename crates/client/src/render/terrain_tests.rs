use super::*;
use lambda_world::{ChunkColumn, Content, WorldShape};
use std::sync::Arc;

/// Timing of column lighting, padded snapshots and meshing on realistic terrain.
/// Run with `cargo test --release -p lambda_client -- --ignored --nocapture bench`.
#[test]
#[ignore]
fn bench_column_integration() {
    use lambda_worldgen::GenParams;
    let content = Content::load_default().unwrap();
    let shape = WorldShape::default();
    let generator = lambda_worldgen::create("dev", GenParams { seed: 5, shape }, &content).unwrap();
    let columns: Vec<_> = (0..64).map(|i| Arc::new(generator.generate(ChunkPos::new(i % 8, i / 8)))).collect();
    let mut world = World::new(shape, content.blocks.clone());
    let start = std::time::Instant::now();
    for c in columns {
        world.insert_lit(c);
    }
    let per_column = start.elapsed() / 64;
    let sections: Vec<_> = world
        .loaded_positions()
        .filter(|&p| is_meshable(&world, p))
        .flat_map(|chunk| (0..lambda_world::coords::SECTION_COUNT as u8).map(move |index| SectionPos { chunk, index }))
        .collect();
    let start = std::time::Instant::now();
    for &p in &sections {
        std::hint::black_box(padded_section(&world, p));
    }
    let per_snapshot = start.elapsed() / sections.len().max(1) as u32;
    let models = BlockModels::new(&content.blocks, &crate::render::textures::TextureSet::load());
    let start = std::time::Instant::now();
    for &p in &sections {
        std::hint::black_box(crate::render::mesh::build(&padded_section(&world, p), &models));
    }
    let per_mesh = start.elapsed() / sections.len().max(1) as u32 - per_snapshot;
    println!(
        "insert+light: {per_column:?}/column; snapshot: {per_snapshot:?}/section; mesh: {per_mesh:?}/section ({} sections)",
        sections.len()
    );
}

/// With the engine loading a disc of `view radius + LOAD_MARGIN` chunks (by chunk-centre
/// distance), everything within the view distance of the camera must be meshable, wherever the
/// camera is inside its chunk.
#[test]
fn load_margin_covers_view_distance() {
    use lambda_world::coords::CHUNK_SHIFT;
    let content = Content::load_default().unwrap();
    let shape = WorldShape::new(64, 64).unwrap();
    for view_radius in [1, 2, 5] {
        let load_radius = view_radius + LOAD_MARGIN;
        let mut world = World::new(shape, content.blocks.clone());
        for dy in -load_radius..=load_radius {
            for dx in -load_radius..=load_radius {
                if dx * dx + dy * dy <= load_radius * load_radius {
                    let p = shape.canonical_chunk(ChunkPos::new(dx, dy));
                    world.insert_lit(Arc::new(ChunkColumn::empty(p)));
                }
            }
        }
        let view_distance = (view_radius * CHUNK_SIZE) as f64;
        for (cx, cy) in [(0.5, 0.5), (16.0, 16.0), (31.5, 31.5), (0.5, 31.5)] {
            for step in 0..64 {
                let angle = step as f64 / 64.0 * std::f64::consts::TAU;
                let (x, y) = (cx + angle.cos() * view_distance, cy + angle.sin() * view_distance);
                let chunk = shape.canonical_chunk(ChunkPos::new(
                    (x.floor() as i32) >> CHUNK_SHIFT,
                    (y.floor() as i32) >> CHUNK_SHIFT,
                ));
                assert!(
                    is_meshable(&world, chunk),
                    "view radius {view_radius}: camera at ({cx}, {cy}), point ({x:.1}, {y:.1}) in unmeshable {chunk}"
                );
            }
        }
    }
}
