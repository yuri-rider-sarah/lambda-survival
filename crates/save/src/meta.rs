//! World metadata (`world.ron`).

use crate::SaveError;
use lambda_world::WorldShape;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Current world format version. Bump (and add a migration in [`WorldMeta::read`]) whenever
/// the layout of the world directory or of this struct changes incompatibly.
pub const WORLD_FORMAT_VERSION: u32 = 2;

/// Per-world settings and global state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorldMeta {
    pub format_version: u32,
    pub name: String,
    pub seed: u64,
    pub shape: WorldShape,
    /// Version of the world generator whose output the world holds (it was created with it, or
    /// upgraded to it). 0 for worlds from before versioned generation (the throwaway `dev`
    /// generator).
    pub generator_version: u32,
    /// Game time since world creation, in ticks (see `lambda_world::time`).
    #[serde(default)]
    pub game_time: u64,
}

impl WorldMeta {
    pub fn new(name: impl Into<String>, seed: u64, shape: WorldShape, generator_version: u32) -> Self {
        Self { format_version: WORLD_FORMAT_VERSION, name: name.into(), seed, shape, generator_version, game_time: 0 }
    }

    pub(crate) fn read(path: &Path) -> Result<Self, SaveError> {
        let text = std::fs::read_to_string(path)?;
        let error = |e: ron::error::SpannedError| SaveError::Meta(format!("{}: {e}", path.display()));
        let Versioned { format_version } = ron::from_str(&text).map_err(error)?;
        match format_version {
            WORLD_FORMAT_VERSION => ron::from_str(&text).map_err(error),
            1 => Ok(ron::from_str::<WorldMetaV1>(&text).map_err(error)?.migrate()),
            v => Err(SaveError::UnsupportedVersion { what: "world format", version: v }),
        }
    }

    /// Writes atomically (temp file + fsync + rename).
    pub(crate) fn write(&self, path: &Path) -> Result<(), SaveError> {
        use std::io::Write;
        let text = ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())
            .map_err(|e| SaveError::Meta(e.to_string()))?;
        let tmp = path.with_extension("ron.tmp");
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

/// Just the version, read first to choose the layout.
#[derive(Deserialize)]
struct Versioned {
    format_version: u32,
}

/// Version 1: a generator id instead of its version.
#[derive(Deserialize)]
struct WorldMetaV1 {
    name: String,
    seed: u64,
    shape: WorldShape,
    #[serde(default)]
    game_time: u64,
}

impl WorldMetaV1 {
    /// Version 1 worlds were made by the throwaway `dev` generator: generator version 0.
    fn migrate(self) -> WorldMeta {
        WorldMeta { game_time: self.game_time, ..WorldMeta::new(self.name, self.seed, self.shape, 0) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_v1() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("world.ron");
        std::fs::write(
            &path,
            r#"(format_version: 1, name: "Old", seed: 5, shape: (circumference_chunks: 8, y_span_chunks: 4),
                generator: "dev", game_time: 99)"#,
        )
        .unwrap();
        let meta = WorldMeta::read(&path).unwrap();
        assert_eq!(meta.format_version, WORLD_FORMAT_VERSION);
        assert_eq!((meta.name.as_str(), meta.seed, meta.generator_version, meta.game_time), ("Old", 5, 0, 99));
        meta.write(&path).unwrap();
        assert_eq!(WorldMeta::read(&path).unwrap(), meta);
    }
}
