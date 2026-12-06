//! Debug map viewer: renders a layer of a world's planet data to a PNG (design doc §7).
//!
//! - `layer`: the layers and their colours.

mod layer;

use anyhow::{Context, bail};
use lambda_save::WorldSave;
use lambda_world::WorldShape;
use lambda_worldgen::GenParams;
use lambda_worldgen::planet::{CELL_SIZE, Planet};
use layer::Layer;
use std::path::PathBuf;

const USAGE: &str = "usage: lambda_mapview (--world <dir> | --seed <u64> [--shape <circumference>,<span>]) \
[--layer <name>] [--scale <blocks per pixel>] [--window <x0>,<y0>,<x1>,<y1>] --out <png>
  --shape    world size in chunks (default: the default world)
  --scale    default: one pixel per planet cell
  --window   the area to draw, in blocks (default: the whole world)
  layers:    elevation";

struct Args {
    world: Option<PathBuf>,
    seed: Option<u64>,
    shape: Option<WorldShape>,
    layer: Layer,
    scale: f64,
    window: Option<[f64; 4]>,
    out: PathBuf,
}

fn numbers<T: std::str::FromStr, const N: usize>(s: &str, what: &str) -> anyhow::Result<[T; N]> {
    let parts: Vec<T> = s.split(',').map(|p| p.trim().parse().ok()).collect::<Option<_>>().context(what.to_owned())?;
    parts.try_into().map_err(|_| anyhow::anyhow!("{what}: expected {N} numbers"))
}

fn parse_args() -> anyhow::Result<Args> {
    let mut args = std::env::args().skip(1);
    let (mut world, mut seed, mut shape, mut layer, mut scale, mut window, mut out) =
        (None, None, None, Layer::Elevation, CELL_SIZE as f64, None, None);
    while let Some(arg) = args.next() {
        let mut value = || args.next().with_context(|| format!("{arg} needs a value\n{USAGE}"));
        match arg.as_str() {
            "--world" => world = Some(PathBuf::from(value()?)),
            "--seed" => seed = Some(value()?.parse().context("--seed")?),
            "--shape" => {
                let [c, s] = numbers(&value()?, "--shape")?;
                shape = Some(WorldShape::new(c, s)?);
            }
            "--layer" => layer = value()?.parse()?,
            "--scale" => scale = value()?.parse().context("--scale")?,
            "--window" => window = Some(numbers(&value()?, "--window")?),
            "--out" => out = Some(PathBuf::from(value()?)),
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => bail!("unknown argument `{other}`\n{USAGE}"),
        }
    }
    if world.is_some() == seed.is_some() {
        bail!("give either --world or --seed\n{USAGE}");
    }
    if scale <= 0.0 {
        bail!("--scale must be positive");
    }
    Ok(Args { world, seed, shape, layer, scale, window, out: out.context(USAGE)? })
}

fn main() -> anyhow::Result<()> {
    let args = parse_args()?;
    let planet = match (&args.world, args.seed) {
        (Some(dir), _) => {
            let (save, meta) = WorldSave::open(dir)?;
            let bytes = save.read_planet()?.context("the world has no planet data")?;
            Planet::decode(&bytes, meta.shape)?
        }
        (None, Some(seed)) => Planet::simulate(GenParams { seed, shape: args.shape.unwrap_or_default() })?,
        (None, None) => unreachable!("checked by parse_args"),
    };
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
    let mut pixels = Vec::with_capacity((width * height * 3) as usize);
    // North at the top.
    for row in 0..height {
        let y = y1 - (row as f64 + 0.5) * args.scale;
        for col in 0..width {
            let x = x0 + (col as f64 + 0.5) * args.scale;
            pixels.extend_from_slice(&args.layer.color(&planet, x, y));
        }
    }
    let file = std::fs::File::create(&args.out).with_context(|| format!("creating {}", args.out.display()))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header()?.write_image_data(&pixels)?;
    println!("wrote {} ({width} × {height})", args.out.display());
    Ok(())
}
