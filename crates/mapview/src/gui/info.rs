//! What the viewer says about a place.

use crate::Loaded;
use lambda_worldgen::{Surface, Water};

/// A place on the map, with what's there.
pub struct Place {
    /// Block coordinates (X canonical).
    pub x: i32,
    pub y: i32,
    pub surface: Surface,
    /// Label and value pairs.
    pub lines: Vec<(&'static str, String)>,
}

impl Place {
    pub fn at(loaded: &Loaded, x: f64, y: f64) -> Option<Place> {
        let planet = &loaded.planet;
        let shape = planet.shape();
        let (x, y) = (shape.wrap_x_f64(x).floor() as i32, y.floor() as i32);
        if y < shape.min_block_y() || y >= shape.max_block_y() {
            return None;
        }
        let surface = loaded.generator.surface(x, y);
        let (cx, cy) = planet.cell_at(x as f64 + 0.5, y as f64 + 0.5);
        let c = planet.cell(cx, cy);
        let latitude = shape.latitude_degrees(y as f64);
        let water = match surface.body {
            _ if surface.water <= surface.ground => "none".to_owned(),
            Water::Sea => format!("sea, {} deep", surface.water - surface.ground),
            Water::Lake => {
                format!("{}lake, {} deep", if c.salt { "salt " } else { "" }, surface.water - surface.ground)
            }
            Water::River => format!("river, {} deep", surface.water - surface.ground),
            Water::None => "none".to_owned(),
        };
        let block = loaded.blocks.state_name(surface.block);
        let lines = vec![
            ("Ground", format!("z = {} (top block {})", surface.ground, surface.ground - 1)),
            ("Surface block", block),
            ("Water", water),
            ("Latitude", format!("{latitude:.1}°")),
            ("Cell", format!("{cx}, {cy}")),
            ("Cell elevation", format!("{:.1} m", c.elevation)),
            ("Rock", format!("{:?}", c.rock)),
            ("Soil", format!("{:?}", c.soil)),
            ("Sediment", format!("{:.1} m", c.sediment)),
            ("Temperature", format!("{:.1} °C ± {:.1}", c.temperature, c.swing)),
            ("Precipitation", format!("{:.0} mm/yr", c.precipitation)),
            (
                "Discharge",
                if c.has_river() {
                    format!("{:.2} m³/s (river)", c.discharge)
                } else {
                    format!("{:.3} m³/s", c.discharge)
                },
            ),
            (
                "In gravel",
                format!(
                    "gold {:.0} %, tin {:.0} %, flint {:.0} % of the richest",
                    100.0 * c.gold,
                    100.0 * c.tin,
                    100.0 * c.flint
                ),
            ),
            ("Plate", c.plate.to_string()),
        ];
        Some(Place { x, y, surface, lines })
    }

    /// `--pos` for the game: at height `z`, or standing on the surface (or the water).
    pub fn game_position(&self, z: Option<i32>) -> String {
        let z = z.unwrap_or(self.surface.ground.max(self.surface.water) + EYE_ABOVE_SURFACE);
        format!("{}.5,{}.5,{z}", self.x, self.y)
    }
}

/// The game's `--pos` is the eye's position: this high above the surface, in blocks.
const EYE_ABOVE_SURFACE: i32 = 2;
