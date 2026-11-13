//! Opening worlds for an engine.

use lambda_save::{WorldMeta, WorldSave};
use lambda_world::WorldShape;
use std::path::Path;

/// Opens the world in `dir`, or creates it with `seed` (random if `None`) if it doesn't exist.
pub fn open_or_create_world(dir: &Path, seed: Option<u64>) -> anyhow::Result<(WorldSave, WorldMeta)> {
    if WorldSave::exists(dir) {
        if seed.is_some() {
            log::warn!("seed ignored: the world already exists");
        }
        log::info!("opening world at {}", dir.display());
        return Ok(WorldSave::open(dir)?);
    }
    let seed = seed.unwrap_or_else(|| {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64)
    });
    log::info!("creating world at {} (seed {seed})", dir.display());
    let meta = WorldMeta::new("World", seed, WorldShape::default(), lambda_worldgen::DEFAULT_GENERATOR);
    Ok((WorldSave::create(dir, &meta)?, meta))
}
