//! Debug map viewer for world generation (design doc §7): an interactive window showing the
//! planet's layers, or (with `--out` or `--probe`) PNGs and cell values from the command line.
//!
//! - `layer`: the layers and their colours.
//! - `rivers`: rivers as line segments.
//! - `gui`: the interactive viewer.

mod gui;
mod layer;
mod rivers;

use anyhow::{Context, bail};
use lambda_save::WorldSave;
use lambda_world::{Content, WorldShape};
use lambda_worldgen::planet::{CELL_SIZE, Planet};
use lambda_worldgen::{GenParams, Generator};
use layer::{Layer, layer_names};
use std::path::PathBuf;
use std::sync::Arc;

const USAGE: &str = "usage: lambda_mapview (--world <dir> | --seed <u64> [--shape <circumference>,<span>]) \
[--out <png> [--layer <name>[,<name>…]] [--scale <blocks per pixel>] [--window <x0>,<y0>,<x1>,<y1>]] \
[--probe <x>,<y>]… [--at <x>,<y>] [--zoom <blocks per point>]
  Without --out or --probe, opens the interactive viewer (at the spawn, or --at a place, showing
  the first --layer).
  --shape    world size in chunks (default: the default world)
  --out      write PNGs instead; with several layers, each goes to <png> with the layer's name added
  --scale    default: one pixel per planet cell
  --window   the area to draw, in blocks (default: the whole world)
  --probe    print everything about the cell at a position (blocks); repeatable
  layers:    ";

/// Where the planet comes from.
#[derive(Clone, Debug)]
pub enum Source {
    World(PathBuf),
    Seed(u64, WorldShape),
}

/// A planet and the generator over it (for the surface's exact heights).
pub struct Loaded {
    pub planet: Arc<Planet>,
    pub generator: Generator,
}

impl Source {
    pub fn load(&self) -> anyhow::Result<Loaded> {
        let content = Content::load_default()?;
        let (planet, params) = match self {
            Source::World(dir) => {
                let (save, meta) = WorldSave::open(dir)?;
                let bytes = save.read_planet()?.context("the world has no planet data")?;
                (Planet::decode(&bytes, meta.shape)?, GenParams { seed: meta.seed, shape: meta.shape })
            }
            &Source::Seed(seed, shape) => {
                let params = GenParams { seed, shape };
                (Planet::simulate(params)?, params)
            }
        };
        let planet = Arc::new(planet);
        let generator = Generator::new(params, planet.clone(), &content.blocks)?;
        Ok(Loaded { planet, generator })
    }
}

struct Args {
    source: Source,
    layers: Vec<Layer>,
    scale: f64,
    window: Option<[f64; 4]>,
    probes: Vec<[f64; 2]>,
    out: Option<PathBuf>,
    view: gui::StartView,
}

fn numbers<T: std::str::FromStr, const N: usize>(s: &str, what: &str) -> anyhow::Result<[T; N]> {
    let parts: Vec<T> = s.split(',').map(|p| p.trim().parse().ok()).collect::<Option<_>>().context(what.to_owned())?;
    parts.try_into().map_err(|_| anyhow::anyhow!("{what}: expected {N} numbers"))
}

fn parse_args() -> anyhow::Result<Args> {
    let mut args = std::env::args().skip(1);
    let (mut world, mut seed, mut shape, mut layers, mut scale, mut window, mut out) =
        (None, None, None, None, CELL_SIZE as f64, None, None);
    let mut probes = Vec::new();
    let mut view = gui::StartView::default();
    while let Some(arg) = args.next() {
        let mut value = || args.next().with_context(|| format!("{arg} needs a value\n{USAGE}"));
        match arg.as_str() {
            "--world" => world = Some(PathBuf::from(value()?)),
            "--seed" => seed = Some(value()?.parse().context("--seed")?),
            "--shape" => {
                let [c, s] = numbers(&value()?, "--shape")?;
                shape = Some(WorldShape::new(c, s)?);
            }
            "--layer" => layers = Some(value()?.split(',').map(str::parse).collect::<anyhow::Result<Vec<_>>>()?),
            "--scale" => scale = value()?.parse().context("--scale")?,
            "--window" => window = Some(numbers(&value()?, "--window")?),
            "--probe" => probes.push(numbers(&value()?, "--probe")?),
            "--out" => out = Some(PathBuf::from(value()?)),
            "--at" => view.at = Some(numbers(&value()?, "--at")?),
            "--zoom" => view.zoom = Some(value()?.parse().context("--zoom")?),
            "-h" | "--help" => {
                println!("{USAGE}{}", layer_names());
                std::process::exit(0);
            }
            other => bail!("unknown argument `{other}`\n{USAGE}"),
        }
    }
    let source = match (world, seed) {
        (Some(dir), None) => Source::World(dir),
        (None, Some(seed)) => Source::Seed(seed, shape.unwrap_or_default()),
        _ => bail!("give either --world or --seed\n{USAGE}"),
    };
    if scale <= 0.0 {
        bail!("--scale must be positive");
    }
    Ok(Args { source, layers: layers.unwrap_or(vec![Layer::Elevation]), scale, window, probes, out, view })
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = parse_args()?;
    if args.out.is_none() && args.probes.is_empty() {
        let view = gui::StartView { layer: args.layers[0], ..args.view };
        return gui::run(args.source, view);
    }
    let loaded = args.source.load()?;
    let planet = &loaded.planet;
    for [x, y] in &args.probes {
        let (cx, cy) = planet.cell_at(*x, *y);
        println!("cell ({cx}, {cy}) at ({x}, {y}): {:#?}", planet.cell(cx, cy));
        println!("surface: {:?}", loaded.generator.surface(x.floor() as i32, y.floor() as i32));
    }
    let Some(out) = &args.out else { return Ok(()) };
    let shape = planet.shape();
    let [x0, y0, x1, y1] = args.window.unwrap_or([
        0.0,
        shape.min_block_y() as f64,
        shape.circumference_blocks() as f64,
        shape.max_block_y() as f64,
    ]);
    let (width, height) = (((x1 - x0) / args.scale).ceil() as u32, ((y1 - y0) / args.scale).ceil() as u32);
    if width == 0 || height == 0 || width > 1 << 15 || height > 1 << 15 {
        bail!("the image would be {width} × {height} pixels");
    }
    let rivers = rivers::segments(planet);
    for layer in &args.layers {
        let mut pixels = Vec::with_capacity((width * height * 3) as usize);
        // North at the top.
        for row in 0..height {
            let y = y1 - (row as f64 + 0.5) * args.scale;
            for col in 0..width {
                let x = x0 + (col as f64 + 0.5) * args.scale;
                pixels.extend_from_slice(&layer.color(planet, x, y));
            }
        }
        if layer.shows_rivers() {
            let circumference = shape.circumference_blocks() as f64;
            rivers::draw(&mut pixels, (width, height), [x0, y0, x1, y1], args.scale, &rivers, circumference);
        }
        let out = if args.layers.len() == 1 {
            out.clone()
        } else {
            let stem = out.file_stem().unwrap_or_default().to_string_lossy();
            out.with_file_name(format!("{stem}-{}.png", layer.name()))
        };
        let file = std::fs::File::create(&out).with_context(|| format!("creating {}", out.display()))?;
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.write_header()?.write_image_data(&pixels)?;
        println!("wrote {} ({width} × {height})", out.display());
    }
    Ok(())
}
