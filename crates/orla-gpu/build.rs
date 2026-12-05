//! Fingerprints the shader translator, so that cached translations
//! (`src/shader_cache.rs`) last until the translator itself changes and not
//! only until the next build of anything.

use std::path::{Path, PathBuf};

#[path = "build_support/translator_lock.rs"]
mod translator_lock;

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files(&path, out);
        } else {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name != "tests.rs" && !name.ends_with("_tests.rs") {
                out.push(path);
            }
        }
    }
}

fn main() {
    let here = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let crates = here.join("..");
    let root = crates.join("..");
    // The translator, what it is built from, and the form entries are kept in.
    let mut all = vec![
        crates.join("orla-shader/Cargo.toml"),
        crates.join("orla-shader/build.rs"),
        crates.join("orla-dxil/Cargo.toml"),
        here.join("src/shader_cache.rs"),
        root.join("Cargo.lock"),
        root.join("rust-toolchain.toml"),
    ];
    let source = crates.join("orla-shader/src");
    println!("cargo:rerun-if-changed={}", source.display());
    files(&source, &mut all);
    let dxil_source = crates.join("orla-dxil/src");
    println!("cargo:rerun-if-changed={}", dxil_source.display());
    files(&dxil_source, &mut all);
    all.sort();
    let mut hash = blake3::Hasher::new();
    for path in &all {
        println!("cargo:rerun-if-changed={}", path.display());
        // Names and line endings as they are in every checkout.
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut bytes: Vec<u8> = std::fs::read(path).unwrap_or_default().into_iter().filter(|&b| b != 13).collect();
        if name == "Cargo.lock"
            && let Some(packages) = std::str::from_utf8(&bytes).ok().and_then(translator_lock::relevant_packages)
        {
            bytes = packages.into_bytes();
        }
        hash.update(name.as_bytes());
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(&bytes);
    }
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build_support/translator_lock.rs");
    println!("cargo:rustc-env=ORLA_TRANSLATOR={}", hash.finalize().to_hex());
}
