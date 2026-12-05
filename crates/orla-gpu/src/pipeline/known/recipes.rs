//! A warm worker keeps a snapshot of each recipe file and indexes its records.
//! Indices stay stable when a running title appends to the live file.
use std::collections::HashSet;
use std::fs;
use std::io;
use std::ops::Range;
use std::path::Path;

pub(super) fn read(dir: &Path) -> io::Result<Vec<u8>> {
    match fs::read(dir.join(super::PIPELINES)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        other => other,
    }
}

/// Returns the end of the last complete record. An interrupted final append
/// is invisible to every reader; an I/O error is handled separately by read.
pub(super) fn walk(data: &[u8], mut visit: impl FnMut(Range<usize>)) -> usize {
    let mut at = 0;
    while let Some(header) = data[at..].first_chunk::<4>() {
        let size = u32::from_le_bytes(*header) as usize;
        let start = at + 4;
        if size > data.len() - start {
            break;
        }
        at = start + size;
        visit(start..at);
    }
    at
}

pub(super) struct Recipes {
    files: Vec<Vec<u8>>,
    entries: Vec<(usize, Range<usize>)>,
}

impl Recipes {
    pub(super) fn open(dir: &Path, seed: Option<&Path>) -> io::Result<Self> {
        let mut files = Vec::new();
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        // The immutable seed has precedence over duplicate live recipes.
        for book in seed.into_iter().chain([dir]) {
            let bytes = read(book)?;
            let file = files.len();
            walk(&bytes, |range| {
                if let Some(key) = bytes[range.clone()].first_chunk::<16>()
                    && seen.insert(*key)
                {
                    entries.push((file, range));
                }
            });
            files.push(bytes);
        }
        Ok(Self { files, entries })
    }

    pub(super) fn get(&self, index: usize) -> Option<&[u8]> {
        let (file, range) = self.entries.get(index)?;
        Some(&self.files[*file][range.clone()])
    }

    pub(super) fn iter(&self) -> impl ExactSizeIterator<Item = &[u8]> {
        self.entries.iter().map(|(file, range)| &self.files[*file][range.clone()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(key: u8, marker: u8) -> Vec<u8> {
        let mut bytes = 17u32.to_le_bytes().to_vec();
        bytes.extend([key; 16]);
        bytes.push(marker);
        bytes
    }

    #[test]
    fn worker_keeps_seed_indices_and_a_snapshot_during_background_warm() {
        let dir = tempfile::tempdir().unwrap();
        let seed = dir.path().join("seed");
        fs::create_dir(&seed).unwrap();
        fs::write(seed.join(super::super::PIPELINES), record(1, 9)).unwrap();
        let path = dir.path().join(super::super::PIPELINES);
        let mut live = [record(1, 2), record(2, 3)].concat();
        live.extend(&record(3, 4)[..7]);
        fs::write(&path, &live).unwrap();
        let before = Recipes::open(dir.path(), Some(&seed)).unwrap();
        assert_eq!(before.iter().map(|r| r[16]).collect::<Vec<_>>(), [9, 3]);
        live.extend(&record(3, 4)[7..]);
        fs::write(path, live).unwrap();
        assert_eq!(before.get(1).unwrap()[16], 3);
        assert!(before.get(2).is_none());
        let after = Recipes::open(dir.path(), Some(&seed)).unwrap();
        assert_eq!(after.iter().map(|r| r[16]).collect::<Vec<_>>(), [9, 3, 4]);
    }
}
