//! The game client: the interface on top of an engine of its own (single-player), or of a
//! server's (multiplayer).
//!
//! `lambda_client [--world <dir>] [--seed <u64>] [--view-radius <chunks>]` plays single-player.
//! `lambda_client --connect <host[:port]> [--name <name>] [--simulate-latency <profile>]` joins
//! a server. `--simulate-latency` delays everything sent and received, to try out prediction;
//! `--simulate-upload-latency` and `--simulate-download-latency` set one direction. A profile
//! is a delay in milliseconds, or one that changes over time (see [`lambda_net::latency`]):
//! `50,200@3` alternates between 50 and 200 ms every 3 s, `50~200~50@10` rises and falls.
//!
//! Controls: WASD walk, Space jump / swim up, Shift crawl / dive (Space drops off ledges while
//! crawling), mouse look (click to capture, Esc to release), F toggles free flight (Space/Shift up and down, Ctrl faster).
//! Hold the left button to break blocks, right button to place the held one; 1–9 or the mouse
//! wheel pick the hotbar slot to hold, 0 an empty hand; Q throws one of the held item away
//! (Ctrl+Q the stack); E opens the inventory.
//!
//! Off-screen capture for development: `--screenshot <file.png>` renders one frame once the
//! view has loaded, then exits. Combine with `--pos x,y,z`, `--look yaw,pitch` (degrees),
//! `--time-of-day <0–1>` (0.5 = noon), `--day-of-year <0–80>` (0 = northern spring equinox) and
//! `--size <w>x<h>`. `--hud` draws the interface too, `--inventory` the inventory screen, and
//! `--give <item>[:count]` (repeatable) gives the player items first.

mod app;
mod camera;
mod game;
mod headless;
mod input;
mod render;
mod session;
mod sky;
mod ui;

use anyhow::{Context, bail};
use game::Game;
use glam::DVec3;
use lambda_engine::player::Control;
use lambda_engine::{Command, Engine, EngineConfig};
use lambda_net::{Latency, Remote};
use lambda_world::Content;
use lambda_world::coords::CHUNK_SIZE;
use session::Session;
use std::path::PathBuf;
use std::time::Duration;

const USAGE: &str = "usage: lambda_client [--world <dir>] [--seed <u64>] [--view-radius <chunks>] \
[--connect <host[:port]> [--name <name>] [--simulate-latency <profile>] [--simulate-upload-latency <profile>] \
[--simulate-download-latency <profile>]] [--screenshot <png> [--pos x,y,z] [--look yaw,pitch] [--time-of-day t] [--day-of-year d] [--size WxH] \
[--hud] [--inventory] [--give item[:count]]...]";

/// The player's name in single-player, and in multiplayer unless `--name` says otherwise.
const DEFAULT_NAME: &str = "Player";
/// Default view radius (distance rendered), in chunks.
const DEFAULT_VIEW_RADIUS: i32 = 12;
/// Default off-screen capture size.
const DEFAULT_SCREENSHOT_SIZE: (u32, u32) = (1280, 720);

struct Args {
    world: PathBuf,
    seed: Option<u64>,
    view_radius: i32,
    screenshot: Option<PathBuf>,
    pos: Option<DVec3>,
    look: Option<(f32, f32)>,
    time_of_day: Option<f64>,
    day_of_year: Option<f64>,
    size: (u32, u32),
    hud: bool,
    inventory: bool,
    /// Items to give the player at the start: (item, count).
    give: Vec<(String, u32)>,
    /// The server to join, if not single-player.
    connect: Option<String>,
    name: String,
    /// Simulated network delay from the client to the server, and back.
    upload_latency: Latency,
    download_latency: Latency,
}

fn parse_args() -> anyhow::Result<Args> {
    let mut a = Args {
        world: PathBuf::from("worlds/world"),
        seed: None,
        view_radius: DEFAULT_VIEW_RADIUS,
        screenshot: None,
        pos: None,
        look: None,
        time_of_day: None,
        day_of_year: None,
        size: DEFAULT_SCREENSHOT_SIZE,
        hud: false,
        inventory: false,
        give: Vec::new(),
        connect: None,
        name: DEFAULT_NAME.to_owned(),
        upload_latency: Latency::constant(Duration::ZERO),
        download_latency: Latency::constant(Duration::ZERO),
    };
    let floats = |s: String, n: usize| -> anyhow::Result<Vec<f64>> {
        let v: Vec<f64> = s.split(',').map(str::parse).collect::<Result<_, _>>()?;
        if v.len() != n {
            bail!("expected {n} comma-separated numbers, got `{s}`");
        }
        if v.iter().any(|x| !x.is_finite()) {
            bail!("expected finite numbers, got `{s}`");
        }
        Ok(v)
    };
    let latency = |s: String| s.parse::<Latency>().map_err(|e| anyhow::anyhow!("latency `{s}`: {e}"));
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--world" => a.world = value()?.into(),
            "--seed" => a.seed = Some(value()?.parse()?),
            "--view-radius" => a.view_radius = value()?.parse()?,
            "--screenshot" => a.screenshot = Some(value()?.into()),
            "--pos" => {
                let v = floats(value()?, 3)?;
                a.pos = Some(DVec3::new(v[0], v[1], v[2]));
            }
            "--look" => {
                let v = floats(value()?, 2)?;
                a.look = Some((v[0] as f32, v[1] as f32));
            }
            "--time-of-day" => a.time_of_day = Some(value()?.parse()?),
            "--day-of-year" => a.day_of_year = Some(value()?.parse()?),
            "--size" => {
                let v = value()?;
                let (w, h) = v.split_once('x').context("--size WxH")?;
                a.size = (w.parse()?, h.parse()?);
            }
            "--connect" => a.connect = Some(value()?),
            "--name" => a.name = value()?,
            "--simulate-latency" => {
                a.upload_latency = latency(value()?)?;
                a.download_latency = a.upload_latency.clone();
            }
            "--simulate-upload-latency" => a.upload_latency = latency(value()?)?,
            "--simulate-download-latency" => a.download_latency = latency(value()?)?,
            "--hud" => a.hud = true,
            "--inventory" => a.inventory = true,
            "--give" => {
                let v = value()?;
                let (item, count) = match v.split_once(':') {
                    Some((item, count)) => (item.to_owned(), count.parse()?),
                    None => (v, 1),
                };
                a.give.push((item, count));
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => bail!("unknown argument `{other}`\n{USAGE}"),
        }
    }
    if a.view_radius < 1 {
        bail!("--view-radius must be at least 1, got {}", a.view_radius);
    }
    if a.size.0 == 0 || a.size.1 == 0 {
        bail!("--size must be positive, got {}x{}", a.size.0, a.size.1);
    }
    if a.time_of_day.is_some_and(|t| !t.is_finite()) {
        bail!("--time-of-day must be finite");
    }
    if a.day_of_year.is_some_and(|d| !d.is_finite()) {
        bail!("--day-of-year must be finite");
    }
    if a.connect.is_some() {
        if a.pos.is_some() {
            bail!("--pos cannot be used with --connect (the server decides player position)");
        }
        if !a.give.is_empty() {
            bail!("--give cannot be used with --connect (commands run on the server console)");
        }
    }
    Ok(a)
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,wgpu_core=warn,wgpu_hal=warn"))
        .init();
    let args = parse_args()?;
    let content = Content::load_default().context("loading content")?;
    let load_radius = args.view_radius + render::terrain::LOAD_MARGIN;
    let session = match &args.connect {
        Some(address) => {
            let link = lambda_net::quic::connect(address)?.with_latency(args.upload_latency, args.download_latency);
            Session::Remote(Box::new(Remote::join(link, content, &args.name, load_radius)?))
        }
        None => {
            let world = lambda_engine::open_or_create_world(
                &args.world,
                lambda_engine::NewWorld { seed: args.seed, ..Default::default() },
                &content,
            )?;
            let config = EngineConfig { spawn_radius: 0, ..EngineConfig::default() };
            let mut engine = Engine::new(content, world.save, world.meta, world.generator, config)?;
            let player = engine.join(&args.name, load_radius, Control::Local)?;
            for (item, count) in args.give {
                engine.execute(Command::Give { item, count })?;
            }
            if let Some(p) = args.pos {
                engine.player_mut(player).expect("player in the game").place_eye(p);
            }
            Session::Local { engine: Box::new(engine), player }
        }
    };
    let mut game = Game::new(session);
    if args.pos.is_some() && args.screenshot.is_some() {
        // Screenshots hold the camera where it was placed.
        game.set_flight(true);
    }
    if let Some((yaw, pitch)) = args.look {
        game.camera.set_look(yaw.to_radians(), pitch.to_radians());
    }
    game.time_of_day_override = args.time_of_day;
    game.day_of_year_override = args.day_of_year;
    let view_distance = (args.view_radius * CHUNK_SIZE) as f32;

    let game = match &args.screenshot {
        Some(path) => {
            let shot = headless::Shot { path, size: args.size, hud: args.hud, inventory: args.inventory };
            headless::screenshot(game, view_distance, shot)?
        }
        None => app::run(game, view_distance)?,
    };
    game.close()
}
