//! Dedicated server.
//!
//! `lambda_server --world <dir> [--seed <u64>]` opens the world in `<dir>`, creating it if it
//! doesn't exist, and runs until `stop` is typed or Ctrl+C is pressed.

mod console;

use anyhow::{Context, bail};
use lambda_core::{Content, WorldShape};
use lambda_save::{WorldMeta, WorldSave};
use lambda_server::{Server, ServerConfig};
use std::path::PathBuf;

const USAGE: &str = "usage: lambda_server --world <dir> [--seed <u64>]";

struct Args {
    world: PathBuf,
    seed: Option<u64>,
}

fn parse_args() -> anyhow::Result<Args> {
    let mut world = None;
    let mut seed = None;
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--world" => world = Some(PathBuf::from(value()?)),
            "--seed" => seed = Some(value()?.parse().context("--seed")?),
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => bail!("unknown argument `{other}`\n{USAGE}"),
        }
    }
    Ok(Args { world: world.context(USAGE)?, seed })
}

fn open_or_create(args: &Args) -> anyhow::Result<(WorldSave, WorldMeta)> {
    if WorldSave::exists(&args.world) {
        if args.seed.is_some() {
            log::warn!("--seed ignored: the world already exists");
        }
        log::info!("opening world at {}", args.world.display());
        return Ok(WorldSave::open(&args.world)?);
    }
    let seed = args.seed.unwrap_or_else(|| {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64)
    });
    log::info!("creating world at {} (seed {seed})", args.world.display());
    let meta = WorldMeta::new("World", seed, WorldShape::default(), lambda_worldgen::DEFAULT_GENERATOR);
    Ok((WorldSave::create(&args.world, &meta)?, meta))
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = parse_args()?;
    let content = Content::load_default().context("loading content")?;
    let (save, meta) = open_or_create(&args)?;
    let server = Server::new(content, save, meta, ServerConfig::default())?;

    let handle = server.handle();
    ctrlc::set_handler({
        let handle = handle.clone();
        move || handle.stop()
    })
    .context("installing Ctrl+C handler")?;
    console::spawn(handle);

    server.run()
}
