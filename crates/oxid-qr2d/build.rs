//! Embeds in the binary everything found in `examples_qr2/` (`.qr2` or
//! OpenQASM `.qasm` lessons, and their `.html` panels). Adding a lesson means dropping files in that
//! folder: no Rust code needs to change.

use std::{env, fs, path::Path};

fn main() {
    let dir = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join("examples_qr2");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut names: Vec<String> = fs::read_dir(&dir)
        .expect("the examples_qr2 folder is missing")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".qr2") || n.ends_with(".qasm") || n.ends_with(".html"))
        .collect();
    names.sort();
    let mut out = String::from("pub const FILES: &[(&str, &str)] = &[\n");
    for name in &names {
        println!("cargo:rerun-if-changed={}", dir.join(name).display());
        out += &format!("    ({name:?}, include_str!({:?})),\n", dir.join(name).display().to_string());
    }
    out += "];\n";
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("lessons.rs"), out).unwrap();
}
