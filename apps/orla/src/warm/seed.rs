//! Source catalogue for offline compute warming. Keep it separate from the
//! append-only gameplay journal: a background warm can overlap the title.
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, ensure};
use orla_hle::known_pipelines as known;

pub(super) const INPUTS: [&str; 3] = ["shaders.rpf", "XboxBvhBuilder.dll", "game_scarlett_master.exe"];

fn sources(game: &Path) -> Result<(String, Vec<PathBuf>)> {
    let mut hash = blake3::Hasher::new();
    hash.update(b"Orla compute PSO sources v1");
    hash.update(crate::shader::SCAN_VERSION.as_bytes());
    let mut files = Vec::new();
    for name in INPUTS {
        let path = game.join(name);
        let meta = match fs::metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("reading {name} metadata")),
        };
        if !meta.is_file() { continue; }
        if meta.len() > crate::shader::MAX_FILE {
            eprintln!("ORLA_PSO_SOURCE_SKIPPED {name} size={} exceeds scanner limit", meta.len());
            continue;
        }
        let modified = meta.modified()?.duration_since(UNIX_EPOCH)?.as_nanos();
        hash.update(path.as_os_str().as_encoded_bytes());
        hash.update(&meta.len().to_le_bytes());
        hash.update(&modified.to_le_bytes());
        files.push(path);
    }
    Ok((hash.finalize().to_hex().to_string(), files))
}

fn receipt(dir: &Path) -> Option<usize> {
    let text = fs::read_to_string(dir.join("complete.txt")).ok()?;
    let mut fields = text.split_whitespace();
    let count = fields.next()?.parse::<usize>().ok()?;
    let lengths = (fields.next()?.parse().ok()?, fields.next()?.parse().ok()?);
    (fields.next().is_none() && lengths == known::seed_lengths(dir).ok()?
        && u64::try_from(count).ok()?.checked_mul(55)? == lengths.1).then_some(count)
}

pub(super) fn catalogue(root: &Path, game: Option<&Path>, discover: bool) -> Result<Option<PathBuf>> {
    let Some(game) = game else { return Ok(None) };
    let (signature, files) = sources(game)?;
    if files.is_empty() { return Ok(None); }
    let dir = root.join("compute-sources").join(&signature);
    if let Some(count) = receipt(&dir) {
        println!("ORLA_PSO_CATALOG cached={count} sources={}", files.len());
        return Ok(Some(dir));
    }
    if !discover { return Ok(None); }
    fs::create_dir_all(&dir)?;
    let lock = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(dir.join("build.lock"))?;
    lock.lock()?;
    if receipt(&dir).is_some() { return Ok(Some(dir)); }
    let stamp = dir.join("complete.txt");
    match fs::remove_file(&stamp) {
        Ok(()) => (),
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let mut seeds = known::ComputeSeeds::create(&dir)?;
    let mut corrupt = 0;
    for path in &files {
        let data = fs::read(path).with_context(|| format!("scanning {}", path.display()))?;
        let mut added = 0;
        for source in crate::shader::sources(&data) {
            let Some(bytes) = source.bytes() else { corrupt += 1; continue };
            if let Some(key) = seeds.add(&bytes)? {
                added += 1;
                if orla_core::session::enabled() {
                    orla_core::session::discovery(orla_core::discovery::Discovery {
                        kind: "pipeline",
                        id: key,
                        fingerprint: signature.clone(),
                        origin: "local_shader_container",
                        state: "compute_recipe_discovered",
                        details: format!("source={}; stage=compute", path.file_name().unwrap_or_default().to_string_lossy()),
                    });
                }
            }
        }
        println!("ORLA_PSO_SOURCE {} recipes={added}", path.file_name().unwrap_or_default().to_string_lossy());
    }
    let count = seeds.finish()?;
    ensure!(sources(game)?.0 == signature, "local shader sources changed during the scan; retry preparation");
    let (shaders, pipelines) = known::seed_lengths(&dir)?;
    let temporary = stamp.with_extension("tmp");
    let mut file = fs::File::create(&temporary)?;
    writeln!(file, "{count} {shaders} {pipelines}")?;
    file.sync_all()?;
    drop(file);
    fs::rename(temporary, stamp)?;
    println!("ORLA_PSO_CATALOG discovered={count} sources={} corrupt={corrupt}", files.len());
    Ok(Some(dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(kind: u16, tag: u8) -> Vec<u8> {
        let mut bytes = vec![0; 48];
        bytes[..4].copy_from_slice(b"DXBC");
        bytes[4] = tag;
        bytes[20] = 1;
        bytes[24..28].copy_from_slice(&48u32.to_le_bytes());
        bytes[28] = 1;
        bytes[32] = 36;
        bytes[36..40].copy_from_slice(b"ACCC");
        bytes[40] = 4;
        bytes[46..48].copy_from_slice(&kind.to_le_bytes());
        bytes
    }

    #[test]
    fn seed_catalogue_handles_first_launch_duplicates_torn_files_and_changed_inputs() {
        let game = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let shader = container(5, 1);
        let archive = game.path().join(INPUTS[0]);
        fs::write(&archive, [&shader[..], &container(1, 0), &shader, b"DXBC"].concat()).unwrap();
        let scan = |discover| catalogue(root.path(), Some(game.path()), discover).unwrap();
        assert!(scan(false).is_none());
        let first = scan(true).unwrap();
        assert_eq!(receipt(&first), Some(1));
        assert_eq!(scan(false).unwrap(), first);
        let groups = known::warm_keys(root.path(), Some(&first));
        let hash = blake3::hash(&shader);
        let mut key = blake3::Hasher::new();
        key.update(b"compute");
        key.update(hash.to_hex()[..16].as_bytes());
        assert_eq!(groups, vec![(key.finalize().to_hex()[..32].into(), *hash.as_bytes(), false)]);
        // Gameplay observed the same shader after a foreground warm.
        fs::copy(first.join("known-pipelines.bin"), root.path().join("known-pipelines.bin")).unwrap();
        assert_eq!(known::warm_keys(root.path(), Some(&first)), groups);
        fs::write(first.join("known-shaders.bin"), b"truncated").unwrap();
        assert!(scan(false).is_none());
        assert_eq!(scan(true).as_ref(), Some(&first));
        assert_eq!(receipt(&first), Some(1));
        fs::write(archive, [shader, container(5, 2)].concat()).unwrap();
        let next = scan(true).unwrap();
        assert_ne!(first, next);
        assert_eq!(receipt(&next), Some(2));
        assert_eq!(known::warm_keys(root.path(), Some(&next)).len(), 2);
    }
}
