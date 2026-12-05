//! Identifies the local files considered by the full offline shader scan.
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::time::UNIX_EPOCH;

use walkdir::WalkDir;

/// Directory enumeration order may vary. Include absolute names, lengths and
/// modification times so switching installations or replacing an asset makes a
/// previous population estimate ineligible for early entry. Never read the
/// contents of multi-gigabyte archives during a cache check.
pub(crate) fn fingerprint(roots: &[PathBuf]) -> io::Result<String> {
    let mut files = BTreeMap::new();
    for root in roots {
        let canonical = root.canonicalize()?;
        for entry in WalkDir::new(canonical) {
            let entry = entry?;
            if !entry.file_type().is_file() {
                continue;
            }
            let meta = entry.metadata()?;
            if meta.len() <= super::MAX_FILE {
                let modified = meta.modified()?.duration_since(UNIX_EPOCH).map_err(io::Error::other)?;
                files.insert(entry.into_path(), (meta.len(), modified.as_nanos()));
            }
        }
    }
    let mut hash = blake3::Hasher::new();
    hash.update(b"Orla shader inputs v1");
    for (path, (len, modified)) in files {
        let name = path.as_os_str().as_encoded_bytes();
        hash.update(&(name.len() as u64).to_le_bytes());
        hash.update(name);
        hash.update(&len.to_le_bytes());
        hash.update(&modified.to_le_bytes());
    }
    Ok(hash.finalize().to_hex().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn warm_inventory_tracks_added_modified_removed_and_relocated_inputs() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("a");
        let second = root.path().join("b");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        let original = first.join("shaders.bin");
        fs::write(&original, b"shader").unwrap();
        let both = [first.clone(), second.clone()];
        let start = fingerprint(&both).unwrap();
        assert_eq!(fingerprint(&[second.clone(), first.clone()]).unwrap(), start);
        let new = second.join("more.bin");
        fs::write(&new, b"new").unwrap();
        assert_ne!(fingerprint(&both).unwrap(), start);
        fs::remove_file(new).unwrap();
        assert_eq!(fingerprint(&both).unwrap(), start);
        fs::rename(&original, second.join("shaders.bin")).unwrap();
        let moved = fingerprint(&both).unwrap();
        assert_ne!(moved, start);
        let file = fs::OpenOptions::new().write(true).open(second.join("shaders.bin")).unwrap();
        file.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)).unwrap();
        assert_ne!(fingerprint(&both).unwrap(), moved);
        assert!(fingerprint(&[root.path().join("missing")]).is_err());
    }
}
