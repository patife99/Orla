//! The first draw/dispatch requests made by the title. The creation journal
//! and the offline compiler cannot identify this order.
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const FILE: &str = "first-use-v1.txt";
const LIMIT: usize = 4096;
const PROFILES: usize = 4;
const MAX_BYTES: usize = PROFILES * (66 + LIMIT * 33);

#[derive(Default)]
struct Order {
    keys: Vec<String>,
    seen: HashSet<String>,
}

impl Order {
    fn note(&mut self, key: &str) {
        if self.keys.len() < LIMIT && super::is_hex(key, 32) && self.seen.insert(key.to_owned()) {
            self.keys.push(key.to_owned());
        }
    }
}

fn scope(title: &blake3::Hash, version: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(title.as_bytes());
    hasher.update(version.as_bytes());
    hasher.finalize().to_hex().to_string()
}

// Most recently touched title/build first. This file has a fixed upper
// bound even when a user shares one cache between installations.
#[derive(Default)]
struct Histories(Vec<(String, Order)>);

impl Histories {
    fn read(dir: &Path) -> io::Result<Self> {
        let file = match File::open(dir.join(FILE)) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let mut text = String::new();
        if let Err(e) = file.take(MAX_BYTES as u64 + 1).read_to_string(&mut text) {
            return if e.kind() == io::ErrorKind::InvalidData {
                Ok(Self::default())
            } else {
                Err(e)
            };
        }
        let mut result = Self::default();
        if text.len() > MAX_BYTES {
            return Ok(result);
        }
        let mut current = None;
        for line in text.lines() {
            if let Some(id) = line.strip_prefix('@') {
                current = None;
                if result.0.len() < PROFILES
                    && super::is_hex(id, 64)
                    && !result.0.iter().any(|(name, _)| name == id)
                {
                    current = Some(result.0.len());
                    result.0.push((id.to_owned(), Order::default()));
                }
            } else if let Some(i) = current {
                result.0[i].1.note(line);
            }
        }
        Ok(result)
    }

    fn merge(&mut self, id: &str, current: &[String]) {
        let mut merged = Order::default();
        for key in current {
            merged.note(key);
        }
        if let Some(i) = self.0.iter().position(|(name, _)| name == id) {
            for key in self.0.remove(i).1.keys {
                merged.note(&key);
            }
        }
        self.0.insert(0, (id.to_owned(), merged));
        self.0.truncate(PROFILES);
    }

    fn encode(&self) -> String {
        let mut out = String::new();
        for (id, order) in &self.0 {
            out.push('@');
            out.push_str(id);
            out.push('\n');
            for key in &order.keys {
                out.push_str(key);
                out.push('\n');
            }
        }
        out
    }
}

/// The configured executable must match the original bytes the runtime saw.
/// On an installation without history we do not open or hash the executable.
pub fn first_use_order(dir: &Path, exe: &Path, version: &str) -> Vec<String> {
    let Ok(histories) = Histories::read(dir) else {
        return Vec::new();
    };
    if histories.0.is_empty() {
        return Vec::new();
    }
    let Ok(file) = File::open(exe) else {
        return Vec::new();
    };
    let mut hash = blake3::Hasher::new();
    if hash.update_reader(file).is_err() {
        return Vec::new();
    }
    let id = scope(&hash.finalize(), version);
    histories
        .0
        .into_iter()
        .find(|(name, _)| *name == id)
        .map_or_else(Vec::new, |(_, order)| order.keys)
}

struct Recorder {
    dir: PathBuf,
    id: String,
    order: Mutex<Order>,
    saved: Mutex<usize>,
}

static RUN: OnceLock<Recorder> = OnceLock::new();

/// Only the command that executes a title registers a recorder.
pub fn begin_first_use(dir: PathBuf, title: &blake3::Hash, version: &str) {
    let _ = RUN.set(Recorder {
        dir,
        id: scope(title, version),
        order: Mutex::default(),
        saved: Mutex::new(0),
    });
}

pub(in crate::pipeline) fn record(key: &str) {
    if let Some(run) = RUN.get() {
        run.order
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .note(key);
    }
}

impl Recorder {
    fn flush(&self) -> io::Result<()> {
        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        let current = {
            let order = self.order.lock().unwrap_or_else(|e| e.into_inner());
            if *saved == order.keys.len() {
                return Ok(());
            }
            order.keys.clone()
        };
        fs::create_dir_all(&self.dir)?;
        // Concurrent game processes can share a cache. Retain other sessions
        // and profiles observed since our preceding flush.
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.dir.join("first-use-v1.lock"))?;
        lock.lock()?;
        let mut histories = Histories::read(&self.dir)?;
        histories.merge(&self.id, &current);
        let temp = self.dir.join("first-use-v1.tmp");
        fs::write(&temp, histories.encode())?;
        fs::rename(temp, self.dir.join(FILE))?;
        *saved = current.len();
        tracing::debug!(requests = *saved, "first-use pipeline order saved");
        Ok(())
    }
}

pub(super) fn flush() {
    if let Some(run) = RUN.get()
        && let Err(error) = run.flush()
    {
        tracing::warn!(%error, "first-use pipeline order pending retry");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorder(dir: &Path, exe: &[u8], version: &str) -> Recorder {
        Recorder {
            dir: dir.into(),
            id: scope(&blake3::hash(exe), version),
            order: Mutex::default(),
            saved: Mutex::new(0),
        }
    }

    #[test]
    fn first_use_persists_requests_and_retains_unvisited_older_entries() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("game.exe");
        let cache = root.path().join("cache");
        fs::write(&exe, b"title A").unwrap();
        let [a, b, c] = [1, 2, 3].map(|n| format!("{n:032x}"));
        let first = recorder(&cache, b"title A", "one");
        for key in [&b, &b, &a] {
            first.order.lock().unwrap().note(key);
        }
        first.flush().unwrap();
        let second = recorder(&cache, b"title A", "one");
        for key in [&c, &b] {
            second.order.lock().unwrap().note(key);
        }
        second.flush().unwrap();
        assert_eq!(
            first_use_order(&cache, &exe, "one"),
            [c.clone(), b.clone(), a.clone()]
        );
        assert!(first_use_order(&cache, &exe, "two").is_empty());
        assert!(first_use_order(root.path(), &exe, "one").is_empty());
        fs::write(&exe, b"title B").unwrap();
        assert!(first_use_order(&cache, &exe, "one").is_empty());
        let other = recorder(&cache, b"title B", "one");
        other.order.lock().unwrap().note(&a);
        other.flush().unwrap();
        assert_eq!(first_use_order(&cache, &exe, "one"), [a.clone()]);
        fs::write(&exe, b"title A").unwrap();
        assert_eq!(first_use_order(&cache, &exe, "one"), [c, b, a]);
    }

    #[test]
    fn first_use_bounds_unique_requests_profiles_and_ignores_invalid_rows() {
        let root = tempfile::tempdir().unwrap();
        let id = scope(&blake3::hash(b"title"), "1");
        fs::write(
            root.path().join(FILE),
            format!("legacy\n@{id}\nbad\n{:032x}\n{:032x}\n", 1, 1),
        )
        .unwrap();
        let mut histories = Histories::read(root.path()).unwrap();
        assert_eq!(histories.0[0].1.keys.len(), 1);
        let many: Vec<_> = (0..LIMIT + 10).map(|n| format!("{n:032x}")).collect();
        for i in 0..PROFILES + 2 {
            histories.merge(&format!("{i:064x}"), &many);
        }
        assert_eq!(histories.0.len(), PROFILES);
        assert_eq!(histories.0[0].1.keys, many[..LIMIT]);
        assert_eq!(histories.encode().len(), MAX_BYTES);
        fs::write(root.path().join(FILE), histories.encode()).unwrap();
        assert_eq!(Histories::read(root.path()).unwrap().0.len(), PROFILES);
    }
}
