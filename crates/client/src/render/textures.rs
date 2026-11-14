//! Textures: decoding the embedded PNGs into mipmapped texture arrays, one per size: the 16×16
//! textures of blocks, items and the like, and 64×64 player skins (laid out as Minecraft's, see
//! `figures`).
//!
//! Textures are named by folder and file stem under `assets/textures/`: `block/granite`,
//! `item/stick`, `misc/breaking`, `skin/default`.

use rustc_hash::FxHashMap;

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/textures.rs"));
}

/// Edge length of a block, item or misc texture: the size of a block's pixel (1/16 block).
pub const TEXTURE_SIZE: u32 = 16;
/// Edge length of a player skin.
pub const SKIN_SIZE: u32 = 64;
/// Layer of the built-in "missing texture" pattern.
pub const MISSING: u16 = 0;

/// Which texture array a layer is in.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Atlas {
    /// 16×16 textures ([`TextureSet::load`]).
    Blocks,
    /// Player skins ([`TextureSet::load_skins`]).
    Skins,
}

/// Decoded textures of one size, one RGBA8 mip chain per array layer.
pub struct TextureSet {
    size: u32,
    layers: FxHashMap<String, u16>,
    /// `mips[layer][level]` = RGBA8 pixels.
    pub mips: Vec<Vec<Vec<u8>>>,
}

impl TextureSet {
    /// Loads the embedded 16×16 textures. Invalid files are logged and skipped.
    pub fn load() -> Self {
        Self::decode(embedded::TEXTURES, TEXTURE_SIZE)
    }

    /// Loads the embedded player skins.
    pub fn load_skins() -> Self {
        Self::decode(embedded::SKINS, SKIN_SIZE)
    }

    fn decode(files: &[(&str, &[u8])], size: u32) -> Self {
        let mut set =
            TextureSet { size, layers: FxHashMap::default(), mips: vec![mip_chain(missing_pattern(size), size)] };
        for (name, bytes) in files {
            match decode_png(bytes, size) {
                Ok(rgba) => {
                    set.layers.insert((*name).to_owned(), set.mips.len() as u16);
                    set.mips.push(mip_chain(rgba, size));
                }
                Err(e) => log::error!("texture `{name}`: {e}"),
            }
        }
        set
    }

    /// Edge length of the textures.
    pub fn size(&self) -> u32 {
        self.size
    }

    /// Mip levels down to 1×1.
    pub fn mip_levels(&self) -> u32 {
        self.size.ilog2() + 1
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

fn decode_png(bytes: &[u8], size: u32) -> Result<Vec<u8>, String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("image too large")?];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    if info.width != size || info.height != size {
        return Err(format!("must be {size}×{size}, is {}×{}", info.width, info.height));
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

/// Magenta and black checks, 8 pixels across.
fn missing_pattern(size: u32) -> Vec<u8> {
    let s = size as usize;
    (0..s * s)
        .flat_map(|i| if ((i % s) / 8 + (i / s) / 8).is_multiple_of(2) { [255, 0, 255, 255] } else { [0, 0, 0, 255] })
        .collect()
}

/// Box-filtered mip chain. Colour is averaged weighted by alpha so transparent pixels don't
/// darken edges.
fn mip_chain(base: Vec<u8>, size: u32) -> Vec<Vec<u8>> {
    let mut levels = vec![base];
    let mut size = size as usize;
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
        assert_eq!(set.mips[1].len(), set.mip_levels() as usize);
        assert_eq!(set.mips[1][set.mip_levels() as usize - 1].len(), 4);

        let skins = TextureSet::load_skins();
        assert_ne!(skins.layer("skin/default"), MISSING);
        assert_eq!(skins.pixels(skins.layer("skin/default")).len(), (SKIN_SIZE * SKIN_SIZE * 4) as usize);
    }
}
