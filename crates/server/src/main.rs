//! Dedicated server entry point.
//!
//! Milestone 1: creates or opens a world and pre-generates the area around spawn, as an
//! end-to-end check of content loading, generation and persistence.

use anyhow::{Context, bail};
use lambda_core::{ChunkPos, Content, WorldShape};
use lambda_save::{WorldMeta, WorldSave};
use lambda_worldgen::GenParams;
use std::path::PathBuf;
use std::time::Instant;

struct Args {
    world: PathBuf,
    seed: Option<u64>,
    radius: i32,
}

fn parse_args() -> anyhow::Result<Args> {
    let mut world = None;
    let mut seed = None;
    let mut radius = 4;
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--world" => world = Some(PathBuf::from(value()?)),
            "--seed" => seed = Some(value()?.parse().context("--seed")?),
            "--radius" => radius = value()?.parse().context("--radius")?,
            "-h" | "--help" => {
                println!("usage: lambda_server --world <dir> [--seed <u64>] [--radius <chunks>]");
                std::process::exit(0);
            }
            other => bail!("unknown argument `{other}`"),
        }
    }
    Ok(Args { world: world.context("--world <dir> is required")?, seed, radius })
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = parse_args()?;
    let content = Content::load_default().context("loading content")?;
    log::info!(
        "loaded {} block types ({} states), {} items",
        content.blocks.types().len(),
        content.blocks.state_count(),
        content.items.len()
    );

    let save = if WorldSave::exists(&args.world) {
        WorldSave::open(&args.world)?
    } else {
        let seed = args.seed.unwrap_or_else(|| {
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64)
        });
        log::info!("creating world at {} (seed {seed})", args.world.display());
        let meta = WorldMeta::new("World", seed, WorldShape::default(), lambda_worldgen::DEFAULT_GENERATOR);
        WorldSave::create(&args.world, meta)?
    };
    let meta = save.meta().clone();
    let generator =
        lambda_worldgen::create(&meta.generator, GenParams { seed: meta.seed, shape: meta.shape }, &content)?;

    // Pre-generate missing chunks around spawn in parallel.
    let r = args.radius;
    let wanted: Vec<ChunkPos> = (-r..=r)
        .flat_map(|x| (-r..=r).map(move |y| meta.shape.canonical_chunk(ChunkPos::new(x, y))))
        .filter(|&p| meta.shape.contains_chunk(p))
        .collect();
    let mut missing = Vec::new();
    for &p in &wanted {
        if save.store().load(p)?.is_none() {
            missing.push(p);
        }
    }
    let start = Instant::now();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let columns: Vec<_> = std::thread::scope(|s| {
        let handles: Vec<_> = missing
            .chunks(missing.len().div_ceil(threads).max(1))
            .map(|part| s.spawn(|| part.iter().map(|&p| generator.generate(p)).collect::<Vec<_>>()))
            .collect();
        handles.into_iter().flat_map(|h| h.join().expect("generator panicked")).collect()
    });
    let generated = start.elapsed();
    save.save_chunks(&columns, &content.blocks)?;
    log::info!(
        "generated {} chunks in {:.2?}, saved in {:.2?}; {} chunks stored",
        columns.len(),
        generated,
        start.elapsed() - generated,
        save.store().chunk_count()?
    );

    // Verify a round trip through the store.
    let start = Instant::now();
    for &p in &wanted {
        save.load_chunk(p, &content.blocks)?.context("chunk missing after save")?;
    }
    log::info!("reloaded {} chunks in {:.2?}", wanted.len(), start.elapsed());
    Ok(())
}
