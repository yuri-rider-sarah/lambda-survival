//! Embeds every PNG in `assets/textures/block/` into the binary.

use std::fmt::Write;
use std::path::Path;

fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/textures/block");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .expect("assets/textures/block exists")
        .map(|e| e.expect("readable directory entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "png"))
        .collect();
    entries.sort();
    let mut code = String::from("pub static BLOCK_TEXTURES: &[(&str, &[u8])] = &[\n");
    for path in entries {
        println!("cargo:rerun-if-changed={}", path.display());
        let name = path.file_stem().expect("file name").to_str().expect("UTF-8 file name");
        let abs = path.canonicalize().expect("canonical path");
        writeln!(code, "    ({name:?}, include_bytes!({:?})),", abs.to_str().expect("UTF-8 path")).unwrap();
    }
    code.push_str("];\n");
    std::fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("block_textures.rs"), code).unwrap();
}
