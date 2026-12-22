//! Embeds in the binary everything found in `examples_qr2/` (`.qr2` or
//! OpenQASM `.qasm` lessons, and their `.html` panels). Adding a lesson means dropping files in that
//! folder: no Rust code needs to change. The same goes for the exercises
//! (`exercises/*.qr2`).

use std::{env, fs, path::Path};

fn main() {
    embed("examples_qr2", &[".qr2", ".qasm", ".html"], "lessons.rs");
    embed("exercises", &[".qr2"], "exercises.rs");
}

/// Writes `pub const FILES: &[(name, contents)]` with the files of `folder`.
fn embed(folder: &str, extensions: &[&str], target: &str) {
    let dir = Path::new(&env::var("CARGO_MANIFEST_DIR").unwrap()).join(folder);
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("the {folder} folder is missing: {e}"))
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| extensions.iter().any(|x| n.ends_with(x)))
        .collect();
    names.sort();
    let mut out = String::from("pub const FILES: &[(&str, &str)] = &[\n");
    for name in &names {
        println!("cargo:rerun-if-changed={}", dir.join(name).display());
        out += &format!("    ({name:?}, include_str!({:?})),\n", dir.join(name).display().to_string());
    }
    out += "];\n";
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join(target), out).unwrap();
}
