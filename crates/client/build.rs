//! Embeds every PNG in `assets/textures/{block,item,misc}/` (as `TEXTURES`) and
//! `assets/textures/skin/` (as `SKINS`) into the binary, named `<dir>/<file stem>` (e.g.
//! `block/granite`, `skin/default`).

use std::fmt::Write;
use std::path::Path;

/// Texture folders under `assets/textures/`, by the list they go into: 16×16 textures, and
/// 64×64 player skins.
const LISTS: [(&str, &[&str]); 2] = [("TEXTURES", &["block", "item", "misc"]), ("SKINS", &["skin"])];

fn main() {
    let mut code = String::new();
    for (list, dirs) in LISTS {
        embed(&mut code, list, dirs);
    }
    std::fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("textures.rs"), code).unwrap();
}

fn embed(code: &mut String, list: &str, dirs: &[&str]) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/textures");
    writeln!(code, "pub static {list}: &[(&str, &[u8])] = &[").unwrap();
    for &dir_name in dirs {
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
            let file_name = path.file_name().expect("file name").to_str().expect("UTF-8 file name");
            let name = format!("{dir_name}/{stem}");
            let rel = format!("/../../assets/textures/{dir_name}/{file_name}");
            writeln!(code, "    ({name:?}, include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), {rel:?}))),").unwrap();
        }
    }
    code.push_str("];\n");
}
