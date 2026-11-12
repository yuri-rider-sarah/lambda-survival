//! Embeds every PNG in `assets/textures/{block,item,misc}/` into the binary, named
//! `<dir>/<file stem>` (e.g. `block/granite`).

use std::fmt::Write;
use std::path::Path;

/// Texture folders under `assets/textures/`.
const DIRS: [&str; 3] = ["block", "item", "misc"];

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/textures");
    let mut code = String::from("pub static TEXTURES: &[(&str, &[u8])] = &[\n");
    for dir_name in DIRS {
        let dir = root.join(dir_name);
        println!("cargo:rerun-if-changed={}", dir.display());
        let mut entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()))
            .map(|e| e.expect("readable directory entry").path())
            .filter(|p| p.extension().is_some_and(|e| e == "png"))
            .collect();
        entries.sort();
        for path in entries {
            println!("cargo:rerun-if-changed={}", path.display());
            let stem = path.file_stem().expect("file name").to_str().expect("UTF-8 file name");
            let abs = path.canonicalize().expect("canonical path");
            let name = format!("{dir_name}/{stem}");
            writeln!(code, "    ({name:?}, include_bytes!({:?})),", abs.to_str().expect("UTF-8 path")).unwrap();
        }
    }
    code.push_str("];\n");
    std::fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("textures.rs"), code).unwrap();
}
