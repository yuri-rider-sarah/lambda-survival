//! Rivers as lines: each river cell's course, as chunk generation carves it.

use lambda_worldgen::planet::Planet;

/// Colour of rivers.
pub const COLOR: [u8; 3] = [30, 90, 230];
/// Drawn width per √(m³/s), in blocks, and the narrowest and widest (the channels' in the game).
const WIDTH_PER_ROOT_DISCHARGE: f64 = 4.0;
const WIDTH: (f64, f64) = (2.0, 24.0);

pub struct Segment {
    /// Points along the course, in blocks (unwrapped next to each other across the seam).
    pub points: Vec<[f64; 2]>,
    /// Discharge, in m³/s.
    pub discharge: f32,
}

impl Segment {
    /// The channel's width, in blocks.
    pub fn width(&self) -> f64 {
        (WIDTH_PER_ROOT_DISCHARGE * (self.discharge as f64).sqrt()).clamp(WIDTH.0, WIDTH.1)
    }
}

/// Every river cell's course (but under lakes), the largest rivers first.
pub fn segments(planet: &Planet) -> Vec<Segment> {
    let (w, h) = planet.size();
    let mut out: Vec<Segment> = (0..h)
        .flat_map(|cy| (0..w).map(move |cx| (cx, cy)))
        .filter_map(|(cx, cy)| planet.river_course(cx, cy))
        .filter(|c| !c.in_lake)
        .map(|c| Segment { points: c.points.to_vec(), discharge: c.discharge as f32 })
        .collect();
    out.sort_by(|a, b| b.discharge.total_cmp(&a.discharge));
    out
}

/// Draws rivers into an RGB image of the window `[x0, y0, x1, y1]` (blocks, north up) at
/// `scale` blocks per pixel.
pub fn draw(pixels: &mut [u8], size: (u32, u32), window: [f64; 4], scale: f64, rivers: &[Segment], circumference: f64) {
    let [x0, _, x1, y1] = window;
    for s in rivers {
        // The copy of the segment nearest the window, across the seam.
        let mid = (x0 + x1) / 2.0;
        let shift = ((mid - s.points[0][0]) / circumference).round() * circumference;
        let radius = (s.width() / 2.0 / scale).max(0.5);
        let to_px = |p: [f64; 2]| ((p[0] + shift - x0) / scale, (y1 - p[1]) / scale);
        for piece in s.points.windows(2) {
            let (a, b) = (to_px(piece[0]), to_px(piece[1]));
            let steps = ((b.0 - a.0).abs().max((b.1 - a.1).abs()) * 2.0).ceil().max(1.0) as usize;
            for k in 0..=steps {
                let t = k as f64 / steps as f64;
                let (px, py) = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                let r = radius.ceil() as i64;
                for oy in -r..=r {
                    for ox in -r..=r {
                        let (ix, iy) = (px.floor() as i64 + ox, py.floor() as i64 + oy);
                        if ix < 0 || iy < 0 || ix >= size.0 as i64 || iy >= size.1 as i64 {
                            continue;
                        }
                        let (dx, dy) = (ix as f64 + 0.5 - px, iy as f64 + 0.5 - py);
                        if dx * dx + dy * dy <= radius * radius {
                            let i = (iy as usize * size.0 as usize + ix as usize) * 3;
                            pixels[i..i + 3].copy_from_slice(&COLOR);
                        }
                    }
                }
            }
        }
    }
}
