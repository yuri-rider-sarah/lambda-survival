//! Dedicated server.
//!
//! `lambda_server --world <dir> [--seed <u64>]` opens the world in `<dir>`, creating it if it
//! doesn't exist, and runs until `stop` is typed or Ctrl+C is pressed.

mod console;

use anyhow::{Context, bail};
use lambda_core::Content;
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

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = parse_args()?;
    let content = Content::load_default().context("loading content")?;
    let (save, meta) = lambda_server::open_or_create_world(&args.world, args.seed)?;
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
