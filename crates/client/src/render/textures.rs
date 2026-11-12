//! Textures (blocks, items, misc): decoding the embedded PNGs into a mipmapped texture array.
//!
//! Textures are named by folder and file stem under `assets/textures/`: `block/granite`,
//! `item/stick`, `misc/breaking`.

use rustc_hash::FxHashMap;

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/textures.rs"));
}

/// Edge length of a texture.
pub const TEXTURE_SIZE: u32 = 16;
/// Mip levels down to 1×1.
pub const MIP_LEVELS: u32 = TEXTURE_SIZE.ilog2() + 1;
/// Layer of the built-in "missing texture" pattern.
pub const MISSING: u16 = 0;

/// Decoded textures, one RGBA8 mip chain per array layer.
pub struct TextureSet {
    layers: FxHashMap<String, u16>,
    /// `mips[layer][level]` = RGBA8 pixels.
    pub mips: Vec<Vec<Vec<u8>>>,
}

impl TextureSet {
    /// Loads all embedded textures. Invalid files are logged and skipped.
    pub fn load() -> Self {
        let mut set = TextureSet { layers: FxHashMap::default(), mips: vec![mip_chain(missing_pattern())] };
        for (name, bytes) in embedded::TEXTURES {
            match decode_png(bytes) {
                Ok(rgba) => {
                    set.layers.insert((*name).to_owned(), set.mips.len() as u16);
                    set.mips.push(mip_chain(rgba));
                }
                Err(e) => log::error!("texture `{name}`: {e}"),
            }
        }
        set
    }

    /// Layer of a named texture, or [`MISSING`].
    pub fn layer(&self, name: &str) -> u16 {
        self.layers.get(name).copied().unwrap_or_else(|| {
            log::warn!("missing texture `{name}`");
            MISSING
        })
    }

    pub fn len(&self) -> u32 {
        self.mips.len() as u32
    }

    /// Full-resolution RGBA8 pixels of a layer, row by row from the top.
    pub fn pixels(&self, layer: u16) -> &[u8] {
        &self.mips[layer as usize][0]
    }
}

fn decode_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("image too large")?];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    if info.width != TEXTURE_SIZE || info.height != TEXTURE_SIZE {
        return Err(format!("must be {TEXTURE_SIZE}×{TEXTURE_SIZE}, is {}×{}", info.width, info.height));
    }
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
        png::ColorType::GrayscaleAlpha => {
            buf[..info.buffer_size()].chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect()
        }
        other => return Err(format!("unsupported colour type {other:?}")),
    };
    Ok(rgba)
}

fn missing_pattern() -> Vec<u8> {
    let s = TEXTURE_SIZE as usize;
    (0..s * s)
        .flat_map(|i| if ((i % s) / 8 + (i / s) / 8).is_multiple_of(2) { [255, 0, 255, 255] } else { [0, 0, 0, 255] })
        .collect()
}

/// Box-filtered mip chain. Colour is averaged weighted by alpha so transparent pixels don't
/// darken edges.
fn mip_chain(base: Vec<u8>) -> Vec<Vec<u8>> {
    let mut levels = vec![base];
    let mut size = TEXTURE_SIZE as usize;
    while size > 1 {
        let prev = levels.last().expect("non-empty");
        let half = size / 2;
        let mut next = vec![0u8; half * half * 4];
        for y in 0..half {
            for x in 0..half {
                let mut sum = [0u32; 4];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let i = ((y * 2 + dy) * size + x * 2 + dx) * 4;
                    let a = prev[i + 3] as u32;
                    for c in 0..3 {
                        sum[c] += prev[i + c] as u32 * a;
                    }
                    sum[3] += a;
                }
                let o = (y * half + x) * 4;
                for c in 0..3 {
                    next[o + c] = sum[c].checked_div(sum[3]).unwrap_or(0) as u8;
                }
                next[o + 3] = (sum[3] / 4) as u8;
            }
        }
        levels.push(next);
        size = half;
    }
    levels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_textures_decode() {
        let set = TextureSet::load();
        assert!(set.len() > 20);
        assert_ne!(set.layer("block/granite"), MISSING);
        assert_ne!(set.layer("item/stick"), MISSING);
        assert_ne!(set.layer("misc/breaking"), MISSING);
        assert_eq!(set.mips[1].len(), MIP_LEVELS as usize);
        assert_eq!(set.mips[1][MIP_LEVELS as usize - 1].len(), 4);
    }
}
