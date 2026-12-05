//! Build script for `orla`:
//! 1. Exports the D3D12 Agility SDK opt-in symbols (`D3D12SDKVersion`,
//!    `D3D12SDKPath`, defined in `src/main.rs`) from `orla.exe` and
//!    delay-loads `d3d12.dll`, so `agility::init()` runs before `d3d12.dll`
//!    loads and picks up a local `D3D12\D3D12Core.dll` on Windows 10 without
//!    breaking Windows 11 hosts where the folder is absent.
//! 2. Compresses the bundled FidelityFX and Streamline DLLs with `zlib-rs`
//!    (level 9) into `OUT_DIR` and generates `bundled_dlls.rs`, shrinking the
//!    standalone single-file executable while verifying integrity via BLAKE3.
//! 3. Writes `Orla.stamp` beside the executable: a fingerprint of the source
//!    it is built from, so packaging can refuse two engines of different source.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const FIDELITYFX_DIR: &str = "../../bin/fidelityfx-2.4.0";
const FIDELITYFX_FILES: [&str; 4] = [
    "LICENSE.txt",
    "amd_fidelityfx_loader_dx12.dll",
    "amd_fidelityfx_upscaler_dx12.dll",
    "amd_fidelityfx_framegeneration_dx12.dll",
];

const STREAMLINE_DIR: &str = "../../bin/streamline";
const STREAMLINE_FILES: [&str; 8] = [
    "sl.interposer.dll",
    "sl.common.dll",
    "sl.dlss.dll",
    "sl.dlss_g.dll",
    "sl.pcl.dll",
    "sl.reflex.dll",
    "nvngx_dlss.dll",
    "nvngx_dlssg.dll",
];

struct PackedEntry {
    name: &'static str,
    raw_len: usize,
    hash: [u8; 32],
    out_file: String,
}

fn pack_group(manifest_dir: &Path, out_dir: &Path, prefix: &str, rel_dir: &str, files: &[&'static str]) -> Vec<PackedEntry> {
    let mut entries = Vec::with_capacity(files.len());
    for &name in files {
        let rel = format!("{rel_dir}/{name}");
        println!("cargo:rerun-if-changed={rel}");
        let src_path = manifest_dir.join(&rel);
        let raw = std::fs::read(&src_path).unwrap_or_else(|e| panic!("reading {}: {e}", src_path.display()));
        let hash = *blake3::hash(&raw).as_bytes();
        let hex = blake3::Hash::from_bytes(hash).to_hex();

        let safe = format!("{prefix}_{name}.zlib");
        let zpath: PathBuf = out_dir.join(&safe);
        let mpath: PathBuf = out_dir.join(format!("{safe}.meta"));
        let expected_meta = format!("{hex} {}", raw.len());

        let cached_ok = zpath.is_file()
            && std::fs::read_to_string(&mpath).is_ok_and(|m| m.trim() == expected_meta);

        if !cached_ok {
            let mut buf = vec![0u8; zlib_rs::compress_bound(raw.len())];
            let (packed, rc) = zlib_rs::compress_slice(&mut buf, &raw, zlib_rs::DeflateConfig::new(9));
            assert_eq!(rc, zlib_rs::ReturnCode::Ok, "zlib compress failed for {name}");
            std::fs::write(&zpath, packed)
                .unwrap_or_else(|e| panic!("writing {}: {e}", zpath.display()));
            std::fs::write(&mpath, &expected_meta)
                .unwrap_or_else(|e| panic!("writing {}: {e}", mpath.display()));
        }

        entries.push(PackedEntry {
            name,
            raw_len: raw.len(),
            hash,
            out_file: safe,
        });
    }
    entries
}

fn emit_array(out: &mut String, const_name: &str, entries: &[PackedEntry]) {
    let _ = writeln!(out, "const {const_name}: [BundledFile; {}] = [", entries.len());
    for e in entries {
        let _ = writeln!(out, "    BundledFile {{");
        let _ = writeln!(out, "        name: {:?},", e.name);
        let _ = writeln!(out, "        raw_len: {},", e.raw_len);
        let _ = writeln!(out, "        hash: {:?},", e.hash);
        let _ = writeln!(
            out,
            "        compressed: include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{}\")),",
            e.out_file
        );
        let _ = writeln!(out, "    }},");
    }
    let _ = writeln!(out, "];");
}

/// Folders and files whose content decides what the engine is built from.
const STAMP_SOURCES: [&str; 4] = ["../../crates", "../../apps", "../../Cargo.toml", "../../Cargo.lock"];
const STAMP_SKIP_DIRS: [&str; 5] = ["target", "tests", "benches", "node_modules", ".git"];

fn collect_source(path: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if path.is_file() {
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            out.push(path.to_path_buf());
        }
        return Ok(());
    }
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        if entry.file_type()?.is_dir() && STAMP_SKIP_DIRS.iter().any(|d| name == *d) {
            continue;
        }
        collect_source(&entry.path(), out)?;
    }
    Ok(())
}

/// Registers every stamp source for rerun before any of them is read, so a walk that fails
/// part way still leaves the build script watching all of them.
fn watch_stamp_sources() {
    for source in STAMP_SOURCES {
        println!("cargo:rerun-if-changed={source}");
    }
}

/// BLAKE3 over the sorted source files, paths and content with carriage returns removed
/// so a checkout with Windows line endings gives the same fingerprint.
fn source_fingerprint(manifest_dir: &Path) -> std::io::Result<String> {
    let mut files = Vec::new();
    for source in STAMP_SOURCES {
        collect_source(&manifest_dir.join(source), &mut files)?;
    }
    files.sort();
    let mut hasher = blake3::Hasher::new();
    for file in &files {
        let relative = file.strip_prefix(manifest_dir).unwrap_or(file);
        hasher.update(relative.to_string_lossy().replace('\\', "/").as_bytes());
        let content: Vec<u8> = std::fs::read(file)?.into_iter().filter(|b| *b != b'\r').collect();
        hasher.update(&(content.len() as u64).to_le_bytes());
        hasher.update(&content);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Writes the stamp into the profile folder that holds the executable (`OUT_DIR` is three levels below it).
/// A failure only warns, and removes the old stamp so the packaging check reports it missing
/// instead of trusting a stamp that no longer matches the source.
fn write_stamp(manifest_dir: &Path, out_dir: &Path) {
    let Some(profile_dir) = out_dir.ancestors().nth(3) else {
        println!("cargo:warning=build stamp not written: unexpected OUT_DIR {}", out_dir.display());
        return;
    };
    let result = source_fingerprint(manifest_dir).and_then(|hash| {
        let text = format!("orla-build-stamp 1 {hash}
");
        let path = profile_dir.join("Orla.stamp");
        if std::fs::read_to_string(&path).ok().as_deref() == Some(text.as_str()) {
            return Ok(());
        }
        std::fs::write(&path, text)
    });
    if let Err(e) = result {
        println!("cargo:warning=build stamp not written: {e}");
        remove_stamp(profile_dir);
    }
}

fn remove_stamp(profile_dir: &Path) {
    match std::fs::remove_file(profile_dir.join("Orla.stamp")) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => println!("cargo:warning=old build stamp could not be removed: {e}"),
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if windows && msvc {
        println!("cargo:rustc-link-arg-bin=Orla=/EXPORT:D3D12SDKVersion,DATA");
        println!("cargo:rustc-link-arg-bin=Orla=/EXPORT:D3D12SDKPath,DATA");
        // Delay-load `d3d12.dll` so `agility::init()` at the top of `main()`
        // runs BEFORE `d3d12.dll` loads and reads `D3D12SDKVersion`.
        println!("cargo:rustc-link-arg-bin=Orla=/DELAYLOAD:d3d12.dll");
        println!("cargo:rustc-link-arg-bin=Orla=delayimp.lib");
        // Debug builds (the test profile) give the command line parser frames
        // that fill the default 1 MiB stack; more commands made it overflow.
        if std::env::var("PROFILE").as_deref() == Ok("debug") {
            println!("cargo:rustc-link-arg-bin=Orla=/STACK:8388608");
        }
    }

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    watch_stamp_sources();
    write_stamp(&manifest_dir, &out_dir);

    let ffx = pack_group(&manifest_dir, &out_dir, "ffx", FIDELITYFX_DIR, &FIDELITYFX_FILES);
    let sl = pack_group(&manifest_dir, &out_dir, "sl", STREAMLINE_DIR, &STREAMLINE_FILES);

    let mut code = String::new();
    code.push_str(
        "struct BundledFile {\n    name: &'static str,\n    raw_len: usize,\n    hash: [u8; 32],\n    compressed: &'static [u8],\n}\n\n",
    );
    emit_array(&mut code, "FIDELITYFX", &ffx);
    code.push('\n');
    emit_array(&mut code, "STREAMLINE", &sl);

    let gen_path = out_dir.join("bundled_dlls.rs");
    if std::fs::read_to_string(&gen_path).ok().as_deref() != Some(code.as_str()) {
        std::fs::write(&gen_path, code)
            .unwrap_or_else(|e| panic!("writing {}: {e}", gen_path.display()));
    }
}
