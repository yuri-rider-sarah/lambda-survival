//! Dedicated server.
//!
//! `lambda_server --world <dir> [--seed <u64>] [--port <udp port>]` opens the world in `<dir>`,
//! creating it if it doesn't exist, and runs it until `stop` is typed or Ctrl+C is pressed.
//! Players connect over QUIC (`lambda_client --connect <host>`).

mod console;

use anyhow::{Context, bail};
use console::ConsoleCommand;
use crossbeam_channel::Receiver;
use lambda_engine::{Engine, EngineConfig};
use lambda_net::Host;
use lambda_world::Content;
use lambda_world::time::{TICK_DURATION, TICKS_PER_SECOND};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const USAGE: &str = "usage: lambda_server --world <dir> [--seed <u64>] [--port <udp port>]";
/// How far behind schedule the tick loop may fall before it skips ticks instead of catching up.
const MAX_TICK_LAG: Duration = Duration::from_secs(2);

struct Args {
    world: PathBuf,
    seed: Option<u64>,
    port: u16,
}

fn parse_args() -> anyhow::Result<Args> {
    let mut world = None;
    let mut seed = None;
    let mut port = lambda_net::quic::DEFAULT_PORT;
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--world" => world = Some(PathBuf::from(value()?)),
            "--seed" => seed = Some(value()?.parse().context("--seed")?),
            "--port" => port = value()?.parse().context("--port")?,
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => bail!("unknown argument `{other}`\n{USAGE}"),
        }
    }
    Ok(Args { world: world.context(USAGE)?, seed, port })
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = parse_args()?;
    let content = Content::load_default().context("loading content")?;
    let world = lambda_engine::open_or_create_world(
        &args.world,
        lambda_engine::NewWorld { seed: args.seed, ..Default::default() },
        &content,
    )?;
    let engine = Engine::new(content, world.save, world.meta, world.generator, EngineConfig::default())?;

    let stop = Arc::new(AtomicBool::new(false));
    ctrlc::set_handler({
        let stop = stop.clone();
        move || stop.store(true, Ordering::Relaxed)
    })
    .context("installing Ctrl+C handler")?;
    let (incoming, listener) = lambda_net::quic::listen(args.port, Some(&args.world))?;
    let host = Host::new(incoming);
    let commands = console::spawn();
    let result = run(engine, host, &commands, &stop);
    listener.shutdown();
    result
}

/// Ticks at the game's rate until stopped, then saves and shuts down.
fn run(
    mut engine: Engine,
    mut host: Host,
    commands: &Receiver<ConsoleCommand>,
    stop: &AtomicBool,
) -> anyhow::Result<()> {
    let mut next = Instant::now();
    log::info!("server running at {TICKS_PER_SECOND} ticks/s");
    while !stop.load(Ordering::Relaxed) {
        let mut stopping = false;
        for command in commands.try_iter() {
            match command {
                ConsoleCommand::Stop => {
                    stop.store(true, Ordering::Relaxed);
                    stopping = true;
                    break;
                }
                ConsoleCommand::Engine(command) => {
                    if let Err(e) = engine.execute(command) {
                        log::warn!("{e:#}");
                    }
                }
            }
        }
        if stopping {
            break;
        }
        host.receive(&mut engine);
        match engine.tick() {
            Ok(changes) => host.send(&engine, &changes),
            Err(e) => {
                log::error!("{e:#}");
                break;
            }
        }
        next += TICK_DURATION;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else if now - next > MAX_TICK_LAG {
            log::warn!("server is {:.1?} behind; skipping ticks", now - next);
            next = now;
        }
    }
    host.shutdown(&mut engine);
    engine.shutdown()
}
