//! Debug map viewer for world generation (design doc §7): an interactive window showing the
//! planet's layers, or (with `--out` or `--probe`) PNGs and cell values from the command line.
//!
//! - `layer`: the layers and their colours.
//! - `picture`: pictures of the map, for the window and for PNGs.
//! - `survey`: searching the chunks in view for something; `exposed`: where deposits show on the
//!   surface; `caves`: where caves are.
//! - `rivers`: rivers as line segments.
//! - `section`: vertical cross-sections of the generated blocks.
//! - `gui`: the interactive viewer.

mod caves;
mod exposed;
mod gui;
mod layer;
mod picture;
mod rivers;
mod section;
mod survey;

use anyhow::{Context, bail};
use lambda_save::WorldSave;
use lambda_world::block::BlockTextures;
use lambda_world::{BlockRegistry, BlockState, Content, WorldShape};
use lambda_worldgen::planet::{CELL_SIZE, Planet};
use lambda_worldgen::{Exposures, GenParams, Generator};
use layer::{Layer, layer_names};
use section::{Section, Strips};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use survey::{Found, View};

/// The heights a cross-section shows by default, in blocks.
const SECTION_HEIGHTS: [f64; 2] = [-200.0, 300.0];

const USAGE: &str = "usage: lambda_mapview (--world <dir> | --seed <u64> [--shape <circumference>,<span>]) \
[--out <png> [--layer <name>[,<name>…]] [--scale <blocks per pixel>] [--window <x0>,<y0>,<x1>,<y1>]] \
[--section <x0>,<y0>,<x1>,<y1> [--heights <z0>,<z1>]] [--probe <x>,<y>]… [--at <x>,<y>] [--zoom <blocks per point>] \
[--only <deposit>[,<deposit>…]] [--depths <from>,<to>]
  Without --out or --probe, opens the interactive viewer (at the spawn, or --at a place, showing
  the first --layer).
  --shape    world size in chunks (default: the default world)
  --out      write PNGs instead; with several layers, each goes to <png> with the layer's name added
  --scale    default: one pixel per planet cell
  --window   the area to draw, in blocks (default: the whole world)
  --section  show the generated blocks under this line on the map; with --out, instead of a layer
             (default --scale: 1 block per pixel)
  --heights  the heights a section's PNG shows (default: -200,300)
  --only     the deposits the `exposed` layer shows, by block name (default: all)
  --depths   the depths under the ground the `caves` layer shows, in blocks (default: all)
  --probe    print everything about the cell at a position (blocks); repeatable
  layers:    ";

/// Where the planet comes from.
#[derive(Clone, Debug)]
pub enum Source {
    World(PathBuf),
    Seed(u64, WorldShape),
}

/// A planet and the generator over it (for the surface's exact heights and blocks).
pub struct Loaded {
    pub planet: Arc<Planet>,
    pub generator: Generator,
    pub blocks: Arc<BlockRegistry>,
    /// Each block state's colour seen from above (its top face's texture, averaged).
    pub block_colors: Vec<[u8; 3]>,
}

/// Where block textures are (this is a development tool, run from the workspace).
const BLOCK_TEXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/textures/block");
/// Colour of blocks whose texture can't be read.
const MISSING_COLOR: [u8; 3] = [255, 0, 255];

/// Each block state's colour seen from above.
fn block_colors(blocks: &BlockRegistry) -> Vec<[u8; 3]> {
    let mut by_texture = std::collections::HashMap::new();
    (0..blocks.state_count())
        .map(|i| {
            let top = match &blocks.def_of(BlockState::from_raw(i as u16)).textures {
                BlockTextures::All(t)
                | BlockTextures::Column { end: t, .. }
                | BlockTextures::TopBottomSide { top: t, .. } => t,
                BlockTextures::None => return MISSING_COLOR,
            };
            *by_texture
                .entry(top.clone())
                .or_insert_with(|| average_color(&format!("{BLOCK_TEXTURES}/{top}.png")).unwrap_or(MISSING_COLOR))
        })
        .collect()
}

/// The average colour of a PNG's opaque pixels.
fn average_color(path: &str) -> Option<[u8; 3]> {
    let decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).ok()?));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let channels = info.color_type.samples();
    let (mut sum, mut n) = ([0u64; 3], 0u64);
    for px in buf[..info.buffer_size()].chunks(channels) {
        if channels == 4 && px[3] == 0 || channels < 3 {
            continue;
        }
        for k in 0..3 {
            sum[k] += px[k] as u64;
        }
        n += 1;
    }
    (n > 0).then(|| sum.map(|v| (v / n) as u8))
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
        Ok(Loaded { planet, generator, block_colors: block_colors(&content.blocks), blocks: content.blocks })
    }
}

struct Args {
    source: Source,
    layers: Vec<Layer>,
    /// Blocks per pixel, if given.
    scale: Option<f64>,
    window: Option<[f64; 4]>,
    section: Option<Section>,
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
        (None, None, None, None, None, None, None);
    let (mut line, mut heights) = (None, None);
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
            "--scale" => scale = Some(value()?.parse::<f64>().context("--scale")?),
            "--window" => window = Some(numbers(&value()?, "--window")?),
            "--section" => line = Some(numbers(&value()?, "--section")?),
            "--heights" => heights = Some(numbers(&value()?, "--heights")?),
            "--probe" => probes.push(numbers(&value()?, "--probe")?),
            "--out" => out = Some(PathBuf::from(value()?)),
            "--at" => view.at = Some(numbers(&value()?, "--at")?),
            "--depths" => {
                let [from, to] = numbers(&value()?, "--depths")?;
                view.depths = caves::Depths(from, to);
            }
            "--only" => view.deposits = value()?.parse()?,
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
    if scale.is_some_and(|s| s <= 0.0) {
        bail!("--scale must be positive");
    }
    if heights.is_some() && (line.is_none() || out.is_none()) {
        bail!("--heights needs --section and --out\n{USAGE}");
    }
    let section = line.map(|[x0, y0, x1, y1]: [f64; 4]| Section {
        from: [x0, y0],
        to: [x1, y1],
        heights: heights.unwrap_or(SECTION_HEIGHTS),
    });
    Ok(Args { source, layers: layers.unwrap_or(vec![Layer::Elevation]), scale, window, section, probes, out, view })
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = parse_args()?;
    if args.out.is_none() && args.probes.is_empty() {
        let view = gui::StartView { layer: args.layers[0], section: args.section.map(|s| [s.from, s.to]), ..args.view };
        return gui::run(args.source, view);
    }
    let loaded = args.source.load()?;
    let planet = &loaded.planet;
    for [x, y] in &args.probes {
        let (cx, cy) = planet.cell_at(*x, *y);
        println!("cell ({cx}, {cy}) at ({x}, {y}): {:#?}", planet.cell(cx, cy));
        println!("surface: {:?}", loaded.generator.surface(x.floor() as i32, y.floor() as i32));
        for c in planet.river_courses(cx, cy) {
            let ends = (c.points[0], c.points[c.points.len() - 1]);
            println!(
                "river course: from {:?} to {:?}, surface {:?}, in a lake: {}",
                ends.0, ends.1, c.surface, c.in_lake
            );
        }
    }
    let Some(out) = &args.out else { return Ok(()) };
    if let Some(section) = args.section {
        let scale = args.scale.unwrap_or(1.0);
        let size = image_size(section.size(scale).map(|v| v as f64))?;
        return write_png(out, size, &section.draw(&loaded, scale, &mut Strips::default()).pixels);
    }
    let scale = args.scale.unwrap_or(CELL_SIZE as f64);
    let shape = planet.shape();
    let [x0, y0, x1, y1] = args.window.unwrap_or([
        0.0,
        shape.min_block_y() as f64,
        shape.circumference_blocks() as f64,
        shape.max_block_y() as f64,
    ]);
    let (width, height) = image_size([(x1 - x0) / scale, (y1 - y0) / scale])?;
    let rivers = rivers::segments(planet);
    for &layer in &args.layers {
        let first = [x0 + 0.5 * scale, y1 - 0.5 * scale];
        let mut pixels = picture::area(&loaded, layer, [width as usize, height as usize], first, scale);
        if picture::draws_rivers(layer, scale) {
            let circumference = shape.circumference_blocks() as f64;
            rivers::draw(&mut pixels, (width, height), [x0, y0, x1, y1], scale, &rivers, circumference);
        }
        if layer == Layer::Exposed {
            let view = View::new(&loaded, [x0, y0], [x1, y1], scale);
            let found = Found::<Exposures>::all(&loaded, view);
            let marks = exposed::all_marks(&loaded, &found, view, scale <= exposed::BLOCK_SCALE, &args.view.deposits);
            exposed::draw(&mut pixels, (width, height), [x0, y1], scale, &marks);
            let counts = exposed::Counts::of(&loaded, &found, view);
            println!("{} land chunks searched; of them show", counts.land);
            for k in 0..counts.shown.len() {
                println!("  {:20} {:6} ({:.2} %)", exposed::name(k), counts.shown[k], counts.percent(k));
            }
        }
        if layer == Layer::Caves {
            let view = View::new(&loaded, [x0, y0], [x1, y1], scale);
            let found = Found::<caves::Caves>::all(&loaded, view);
            let size = [width as usize, height as usize];
            let over = caves::picture(&loaded, &found, view, args.view.depths, size, [x0, y1], scale);
            for (pixel, over) in pixels.as_chunks_mut::<3>().0.iter_mut().zip(over.as_chunks::<4>().0) {
                if over[3] > 0 {
                    pixel.copy_from_slice(&over[..3]);
                }
            }
        }
        let out = if args.layers.len() == 1 {
            out.clone()
        } else {
            let stem = out.file_stem().unwrap_or_default().to_string_lossy();
            out.with_file_name(format!("{stem}-{}.png", layer.name()))
        };
        write_png(&out, (width, height), &pixels)?;
    }
    Ok(())
}

/// A picture's size in whole pixels, if it is a reasonable one.
fn image_size(size: [f64; 2]) -> anyhow::Result<(u32, u32)> {
    let [width, height] = size.map(|v| v.ceil() as u32);
    if width == 0 || height == 0 || width > 1 << 15 || height > 1 << 15 {
        bail!("the image would be {width} × {height} pixels");
    }
    Ok((width, height))
}

fn write_png(out: &Path, (width, height): (u32, u32), pixels: &[u8]) -> anyhow::Result<()> {
    let file = std::fs::File::create(out).with_context(|| format!("creating {}", out.display()))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header()?.write_image_data(pixels)?;
    println!("wrote {} ({width} × {height})", out.display());
    Ok(())
}
