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
/// Maximum number of layers supported by the 12-bit texture index in `mesh.rs`.
const MAX_TEXTURE_LAYERS: usize = 4096;
/// Alpha threshold matching `CUTOUT_THRESHOLD` (0.5) for alpha-coverage preservation in mipmaps.
const CUTOUT_ALPHA: u8 = 128;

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
                    assert!(
                        set.mips.len() < MAX_TEXTURE_LAYERS,
                        "texture count exceeds 12-bit vertex limit ({MAX_TEXTURE_LAYERS})"
                    );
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
    let data = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => {
            data.as_chunks::<2>().0.iter().flat_map(|p| [p[0], p[0], p[0], p[1]]).collect()
        }
        png::ColorType::Grayscale => data.iter().flat_map(|&g| [g, g, g, 255]).collect(),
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

/// IEC 61966-2-1 sRGB byte to linear `[0, 1]`.
fn srgb_to_linear(v: u8) -> f32 {
    let s = v as f32 / 255.0;
    if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
}

/// Linear `[0, 1]` to IEC 61966-2-1 sRGB byte.
fn linear_to_srgb(l: f32) -> u8 {
    let l = l.clamp(0.0, 1.0);
    let s = if l <= 0.0031308 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round() as u8
}

/// Gamma-correct box-filtered mip chain.
///
/// RGB channels are averaged in linear light weighted by alpha so transparent texels do not
/// darken cutout edges. For binary cutout textures (leaves, grass, saplings), each mip's alpha
/// is rescaled to preserve the base level's coverage at [`CUTOUT_ALPHA`] so foliage does not
/// thin out and vanish in the distance.
fn mip_chain(base: Vec<u8>, size: u32) -> Vec<Vec<u8>> {
    let base_pixels = base.as_chunks::<4>().0;
    let is_cutout = base_pixels.iter().any(|p| p[3] == 0) && base_pixels.iter().all(|p| p[3] == 0 || p[3] == 255);
    let base_coverage = if is_cutout {
        base_pixels.iter().filter(|p| p[3] >= CUTOUT_ALPHA).count() as f32 / base_pixels.len() as f32
    } else {
        0.0
    };

    let mut levels = vec![base];
    let mut size = size as usize;
    while size > 1 {
        let prev = levels.last().expect("non-empty");
        let half = size / 2;
        let mut next = vec![0u8; half * half * 4];
        for y in 0..half {
            for x in 0..half {
                let mut sum_rgb = [0.0f32; 3];
                let mut sum_a = 0.0f32;
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let i = ((y * 2 + dy) * size + x * 2 + dx) * 4;
                    let a = prev[i + 3] as f32 / 255.0;
                    for c in 0..3 {
                        sum_rgb[c] += srgb_to_linear(prev[i + c]) * a;
                    }
                    sum_a += a;
                }
                let o = (y * half + x) * 4;
                if sum_a > 0.0 {
                    for c in 0..3 {
                        next[o + c] = linear_to_srgb(sum_rgb[c] / sum_a);
                    }
                }
                next[o + 3] = ((sum_a / 4.0) * 255.0).round() as u8;
            }
        }
        if is_cutout && base_coverage > 0.0 {
            preserve_alpha_coverage(&mut next, base_coverage);
        }
        levels.push(next);
        size = half;
    }
    levels
}

/// Scales mip alpha values by a uniform factor (found by binary search) so the fraction of
/// texels passing [`CUTOUT_ALPHA`] matches `target_coverage`.
fn preserve_alpha_coverage(pixels: &mut [u8], target_coverage: f32) {
    let rgba = pixels.as_chunks_mut::<4>().0;
    let count = rgba.len() as f32;
    let coverage_for = |scale: f32| -> f32 {
        let passed = rgba.iter().filter(|p| ((p[3] as f32 * scale).min(255.0) as u8) >= CUTOUT_ALPHA).count();
        passed as f32 / count
    };
    let (mut lo, mut hi) = (0.25f32, 4.0f32);
    for _ in 0..10 {
        let mid = 0.5 * (lo + hi);
        if coverage_for(mid) < target_coverage {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let scale = 0.5 * (lo + hi);
    for p in rgba {
        p[3] = (p[3] as f32 * scale).round().clamp(0.0, 255.0) as u8;
    }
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
