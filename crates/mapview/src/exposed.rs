//! Where deposits show on the surface, on top or on a side, and caves open: what a survey of the
//! chunks in view looks for, and how it is marked on the map.
//!
//! Deposits show in few places, often a block or two, so each deposit a chunk shows is one mark when
//! zoomed out.

use crate::Loaded;
use crate::survey::{Finding, Found, View, is_sea};
use lambda_world::ChunkPos;
use lambda_worldgen::{DEPOSITS, Exposure, Exposures};

/// Zoomed in to this many blocks per pixel or fewer, marks are the blocks themselves.
pub const BLOCK_SCALE: f64 = 1.0;
/// Radius of the marks of a picture, in pixels.
const MARK_RADIUS: i32 = 2;

/// How many kinds of things are marked: cave entrances, then the deposits.
pub const COUNT: usize = 1 + DEPOSITS.len();

/// Something found on the surface.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    /// Its place in [`KINDS`].
    pub kind: usize,
    /// Its position. X isn't wrapped: it is where the view has it.
    pub x: i32,
    pub y: i32,
    /// Its height, unless it is a cave entrance.
    pub z: Option<i32>,
    pub under_water: bool,
}

/// The kinds' names (as for `--only`, and to show) and colours, to tell apart on grey.
const KINDS: [(&str, &str, [u8; 3]); COUNT] = [
    ("cave_entrance", "cave entrance", [0, 0, 0]),
    ("coal", "coal", [40, 40, 45]),
    ("ironstone", "ironstone", [255, 120, 0]),
    ("banded_iron", "banded iron", [220, 0, 0]),
    ("bog_iron", "bog iron", [150, 70, 20]),
    ("gold_gravel", "gold gravel", [255, 225, 0]),
    ("tin_gravel", "tin gravel", [0, 230, 140]),
    ("flinty_limestone", "flint in limestone", [40, 90, 255]),
    ("flint_gravel", "flint gravel", [110, 200, 255]),
    ("obsidian", "obsidian", [130, 0, 210]),
    ("rock_salt", "rock salt", [255, 130, 200]),
    ("gypsum", "gypsum", [255, 255, 255]),
    ("fireclay", "fireclay", [200, 180, 130]),
    ("bauxite", "bauxite", [230, 130, 110]),
    ("peat", "peat", [80, 100, 40]),
    ("gossan", "gossan (vein)", [190, 90, 0]),
    ("malachite", "malachite", [0, 160, 70]),
    ("hematite", "hematite", [170, 0, 60]),
    ("copper_ore", "copper ore", [190, 200, 0]),
    ("galena", "galena", [90, 120, 170]),
    ("sphalerite", "sphalerite", [110, 60, 0]),
    ("cinnabar", "cinnabar", [255, 0, 80]),
    ("gold_quartz", "gold quartz", [255, 200, 90]),
    ("quartz", "quartz", [225, 225, 245]),
    ("amethyst", "amethyst", [170, 90, 230]),
];

/// The name of a kind.
pub fn name(kind: usize) -> &'static str {
    KINDS[kind].1
}

pub fn color(kind: usize) -> [u8; 3] {
    KINDS[kind].2
}

/// Which kinds to mark.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Filter(pub [bool; COUNT]);

impl Filter {
    pub const ALL: Filter = Filter([true; COUNT]);
    pub const NONE: Filter = Filter([false; COUNT]);
}

impl std::str::FromStr for Filter {
    type Err = anyhow::Error;
    /// From blocks' names, separated by commas.
    fn from_str(s: &str) -> anyhow::Result<Self> {
        let mut filter = Filter::NONE;
        for name in s.split(',') {
            let k = KINDS.iter().position(|k| k.0 == name.trim());
            let k = k.ok_or_else(|| {
                anyhow::anyhow!("unknown deposit `{name}` (there are {})", KINDS.map(|k| k.0).join(", "))
            })?;
            filter.0[k] = true;
        }
        Ok(filter)
    }
}

/// What a chunk shows.
impl Finding for Exposures {
    fn search(loaded: &Loaded, chunk: ChunkPos) -> Self {
        // (What shows on the sea's floor isn't of use, and it is most of the world.)
        if is_sea(loaded, chunk) { Exposures::default() } else { loaded.generator.exposed(chunk) }
    }
}

/// How common deposits are in a view.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Counts {
    /// How many chunks searched are land.
    pub land: usize,
    /// Of the land's, how many show each kind.
    pub shown: [usize; COUNT],
}

impl Counts {
    /// The share of land chunks that show a kind, in %.
    pub fn percent(&self, kind: usize) -> f64 {
        100.0 * self.shown[kind] as f64 / self.land.max(1) as f64
    }

    /// Of what was found in a view.
    pub fn of(loaded: &Loaded, found: &Found<Exposures>, view: View) -> Self {
        let mut counts = Counts { land: 0, shown: [0; COUNT] };
        for found in found.of(loaded, view).filter_map(|(found, _)| found).filter(|f| f.land) {
            counts.land += 1;
            for (k, n) in counts.shown.iter_mut().enumerate() {
                *n += marks(found).any(|m| m.kind == k) as usize;
            }
        }
        counts
    }
}

/// The marks of a view: every block if `blocks`, or else, for each chunk and kind, one near the middle
/// of what shows.
pub fn all_marks(loaded: &Loaded, found: &Found<Exposures>, view: View, blocks: bool, filter: &Filter) -> Vec<Mark> {
    let mut all = Vec::new();
    for (found, shift) in found.of(loaded, view) {
        let shown = found.into_iter().flat_map(marks).filter(|m| filter.0[m.kind]);
        let shown = shown.map(|m| Mark { x: m.x + shift, ..m });
        if blocks {
            all.extend(shown);
            continue;
        }
        let mut of_kind: [Vec<Mark>; COUNT] = Default::default();
        shown.for_each(|m| of_kind[m.kind].push(m));
        // (The last is drawn over the others: ores over what lies around them.)
        all.extend(of_kind.iter().rev().filter_map(|kind| kind.get(kind.len() / 2)));
    }
    all
}

/// Everything found in a chunk.
fn marks(found: &Exposures) -> impl Iterator<Item = Mark> {
    let entrances = found.entrances.iter().map(|&(x, y)| Mark { kind: 0, x, y, z: None, under_water: false });
    entrances.chain(found.blocks.iter().map(|&Exposure { x, y, z, deposit, under_water }| Mark {
        kind: 1 + deposit as usize,
        x,
        y,
        z: Some(z),
        under_water,
    }))
}

/// Marks a picture of `size` pixels, whose north-west corner is at `corner` (blocks).
pub fn draw(pixels: &mut [u8], (w, h): (u32, u32), corner: [f64; 2], scale: f64, marks: &[Mark]) {
    let (w, h) = (w as i32, h as i32);
    let mut fill = |[x0, x1]: [i32; 2], [y0, y1]: [i32; 2], color: [u8; 3]| {
        for (x, y) in (y0.max(0)..y1.min(h)).flat_map(|y| (x0.max(0)..x1.min(w)).map(move |x| (x, y))) {
            let i = 3 * (y * w + x) as usize;
            pixels[i..i + 3].copy_from_slice(&color);
        }
    };
    for m in marks {
        let color = color(m.kind);
        let x = |x: f64| ((x - corner[0]) / scale).floor() as i32;
        let y = |y: f64| ((corner[1] - y) / scale).floor() as i32;
        let (bx, by) = (m.x as f64, m.y as f64);
        if scale <= BLOCK_SCALE {
            fill([x(bx), x(bx + 1.0)], [y(by + 1.0), y(by)], color);
        } else {
            let (x, y, r) = (x(bx + 0.5), y(by + 0.5), MARK_RADIUS);
            fill([x - r, x + r + 1], [y - r, y + r + 1], color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Source;
    use crate::survey::Survey;
    use lambda_world::WorldShape;
    use lambda_world::coords::CHUNK_SIZE;
    use std::sync::Arc;

    #[test]
    fn kinds_are_in_the_deposits_order() {
        assert_eq!(KINDS.map(|k| k.0)[1..], DEPOSITS);
    }

    #[test]
    fn a_survey_finds_what_searching_at_once_does() {
        let loaded = Arc::new(Source::Seed(3, WorldShape::new(256, 128).unwrap()).load().unwrap());
        // West of the seam, and past the north wall.
        let (min, max) = ([-4100.0, 1500.0], [-3000.0, 2200.0]);
        for scale in [1.0, 16.0] {
            let view = View::new(&loaded, min, max, scale);
            let all = Found::all(&loaded, view);
            let mut survey = Survey::new(loaded.clone(), || {});
            survey.update(Some(view));
            while survey.progress.0 < survey.progress.1 {
                std::thread::sleep(std::time::Duration::from_millis(5));
                survey.update(Some(view));
            }
            assert!(survey.progress.1 > 0);
            assert_eq!(Counts::of(&loaded, &survey.found, view), Counts::of(&loaded, &all, view));
            let marks = all_marks(&loaded, &all, view, true, &Filter::ALL);
            assert_eq!(all_marks(&loaded, &survey.found, view, true, &Filter::ALL), marks);
            assert!(!marks.is_empty(), "nothing at {scale}");
            let chunk = CHUNK_SIZE as f64 * view.step as f64;
            assert!(marks.iter().all(|m| (min[0] - chunk..=max[0] + chunk).contains(&(m.x as f64))));
        }
    }
}
