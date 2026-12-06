//! Map layers: what each pixel shows.

use lambda_worldgen::planet::Planet;

/// Hypsometric tints of the elevation layer: (metres, colour), interpolated between.
const ELEVATION_TINTS: [(f64, [u8; 3]); 9] = [
    (-400.0, [8, 24, 72]),
    (-100.0, [24, 72, 140]),
    (-1.0, [70, 140, 200]),
    (0.0, [222, 208, 150]),
    (10.0, [96, 160, 72]),
    (150.0, [150, 180, 90]),
    (350.0, [170, 140, 90]),
    (600.0, [130, 110, 100]),
    (900.0, [245, 245, 245]),
];

#[derive(Copy, Clone, Debug)]
pub enum Layer {
    /// Ground height (sea floor under the sea), as hypsometric tints.
    Elevation,
}

impl std::str::FromStr for Layer {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> anyhow::Result<Self> {
        match s {
            "elevation" => Ok(Layer::Elevation),
            _ => anyhow::bail!("unknown layer `{s}`"),
        }
    }
}

impl Layer {
    /// The colour of the layer at a world position (blocks).
    pub fn color(self, planet: &Planet, x: f64, y: f64) -> [u8; 3] {
        match self {
            Layer::Elevation => ramp(&ELEVATION_TINTS, planet.elevation(x, y)),
        }
    }
}

/// Interpolates a colour ramp, clamping at its ends.
fn ramp(stops: &[(f64, [u8; 3])], v: f64) -> [u8; 3] {
    let i = stops.iter().position(|&(at, _)| v < at).unwrap_or(stops.len());
    if i == 0 {
        return stops[0].1;
    }
    if i == stops.len() {
        return stops[i - 1].1;
    }
    let ((a, ca), (b, cb)) = (stops[i - 1], stops[i]);
    let t = (v - a) / (b - a);
    std::array::from_fn(|k| (ca[k] as f64 + (cb[k] as f64 - ca[k] as f64) * t).round() as u8)
}
