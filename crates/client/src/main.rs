//! The game client. Runs single-player with an integrated server.
//!
//! `lambda_client [--world <dir>] [--seed <u64>] [--view-radius <chunks>]`
//!
//! Controls: WASD walk, Space jump / swim up, Shift crawl / dive (Space drops off ledges while
//! crawling), mouse look (click to capture, Esc to release), F toggles free flight (Space/Shift up and down, Ctrl faster).
//!
//! Off-screen capture for development: `--screenshot <file.png>` renders one frame once the
//! view has loaded, then exits. Combine with `--pos x,y,z`, `--look yaw,pitch` (degrees),
//! `--time-of-day <0–1>` (0.5 = noon), `--day-of-year <0–80>` (0 = northern spring equinox) and
//! `--size <w>x<h>`.

mod app;
mod camera;
mod game;
mod headless;
mod input;
mod player;
mod render;
mod session;
mod sky;
mod world;

use anyhow::{Context, bail};
use game::Game;
use glam::DVec3;
use lambda_core::Content;
use lambda_core::coords::CHUNK_SIZE;
use session::Session;
use std::path::PathBuf;

const USAGE: &str = "usage: lambda_client [--world <dir>] [--seed <u64>] [--view-radius <chunks>] \
[--screenshot <png> [--pos x,y,z] [--look yaw,pitch] [--time-of-day t] [--day-of-year d] [--size WxH]]";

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
    };
    let floats = |s: String, n: usize| -> anyhow::Result<Vec<f64>> {
        let v: Vec<f64> = s.split(',').map(str::parse).collect::<Result<_, _>>()?;
        if v.len() != n {
            bail!("expected {n} comma-separated numbers, got `{s}`");
        }
        Ok(v)
    };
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
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => bail!("unknown argument `{other}`\n{USAGE}"),
        }
    }
    Ok(a)
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,wgpu_core=warn,wgpu_hal=warn"))
        .init();
    let args = parse_args()?;
    let content = Content::load_default().context("loading content")?;
    let load_radius = args.view_radius + world::LOAD_MARGIN;
    let (session, welcome) = Session::singleplayer(&content, &args.world, args.seed, "Player", load_radius)?;
    let mut game = Game::new(session, welcome, &content);
    if let Some(p) = args.pos {
        game.player.place_eye(p);
    }
    if let Some((yaw, pitch)) = args.look {
        game.camera.yaw = yaw.to_radians();
        game.camera.pitch = pitch.to_radians();
    }
    game.time_of_day_override = args.time_of_day;
    game.day_of_year_override = args.day_of_year;
    let view_distance = (args.view_radius * CHUNK_SIZE) as f32;

    let game = match &args.screenshot {
        Some(path) => headless::screenshot(game, load_radius, args.size, view_distance, path)?,
        None => app::run(game, view_distance)?,
    };
    game.close()
}
