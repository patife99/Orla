//! Metadata-only discovery journal. Compiled shaders and pipeline recipes keep
//! their existing caches; a texture observation is not a reloadable asset.
//! Each process owns a catalog shard, so concurrent warm workers never append
//! to one file. Reopening the catalog deduplicates identities across shards.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::Serialize;

#[derive(Clone, Debug)]
pub struct Discovery {
    pub kind: &'static str,
    pub id: String,
    pub fingerprint: String,
    pub origin: &'static str,
    /// A recipe/translation state, or "metadata_only"; never implies
    /// a GPU allocation can be restored in another process.
    pub state: &'static str,
    pub details: String,
}

impl Discovery {
    pub(crate) fn key(&self) -> [u8; 32] {
        let mut hash = blake3::Hasher::new();
        for part in [self.kind, &self.id, &self.fingerprint] {
            hash.update(&(part.len() as u64).to_le_bytes());
            hash.update(part.as_bytes());
        }
        *hash.finalize().as_bytes()
    }
}

#[derive(Default, Serialize)]
pub(crate) struct Counts {
    pub observed: BTreeMap<String, u64>,
    pub new_to_catalog: BTreeMap<String, u64>,
}

const HEADER: &str = "catalog_key,sequence,observed_unix_ms,kind,id,cache_fingerprint,executable_blake3,origin,state,new_to_catalog,details,record_blake3\n";

fn catalog_key(line: &str) -> Option<[u8; 32]> {
    let (row, checksum) = line.rsplit_once(',')?;
    if blake3::hash(row.as_bytes()).to_hex().as_str() != checksum { return None }
    let key = row.split_once(',')?.0;
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) { return None }
    let mut bytes = [0; 32];
    for (at, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&key[at * 2..at * 2 + 2], 16).ok()?;
    }
    Some(bytes)
}

fn quoted(value: &str) -> String {
    // Keep one physical line per record, even for a label supplied by a game.
    format!("\"{}\"", value.replace('\\', "\\\\").replace('\r', "\\r").replace('\n', "\\n").replace('"', "\"\""))
}

pub(crate) struct Journal {
    log: BufWriter<File>,
    catalog: BufWriter<File>,
    catalog_dir: PathBuf,
    seen: HashSet<[u8; 32]>,
    history: Option<HashSet<[u8; 32]>>,
    pub counts: Counts,
    sequence: u64,
    executable: String,
    dirty: bool,
    needs_sync: bool,
}

fn read_history(catalog: &Path) -> Result<HashSet<[u8; 32]>> {
    let mut known = HashSet::new();
    for entry in fs::read_dir(catalog)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "csv") {
            let file = File::open(&path).with_context(|| format!("opening discovery shard {}", path.display()))?;
            for line in BufReader::new(file).lines() {
                let line = line.with_context(|| format!("reading discovery shard {}", path.display()))?;
                if let Some(key) = catalog_key(&line) {
                    known.insert(key);
                }
            }
        }
    }
    Ok(known)
}

impl Journal {
    pub(crate) fn open(run: &Path, catalog: &Path, executable: &str) -> Result<Self> {
        crate::ensure_outside_repo(run)?;
        crate::ensure_outside_repo(catalog)?;
        fs::create_dir_all(catalog).context("creating discovery catalog")?;
        let session = run.file_name().context("run has no session identifier")?;
        let mut log = BufWriter::new(File::create(run.join("discoveries.csv"))?);
        let mut shard = BufWriter::new(File::create(catalog.join(session).with_extension("csv"))?);
        log.write_all(HEADER.as_bytes())?;
        shard.write_all(HEADER.as_bytes())?;
        log.flush()?;
        shard.flush()?;
        Ok(Self { log, catalog: shard, catalog_dir: catalog.to_path_buf(), seen: HashSet::new(), history: None, counts: Counts::default(), sequence: 0, executable: executable.into(), dirty: false, needs_sync: true })
    }

    pub(crate) fn record(&mut self, item: Discovery) -> Result<()> {
        // Only the evidence writer calls record. Probes, warm workers and
        // other sessions without discoveries never need the historical keys.
        let history = match &mut self.history {
            Some(keys) => keys,
            None => self.history.insert(read_history(&self.catalog_dir)?),
        };
        let key = item.key();
        if !self.seen.insert(key) { return Ok(()) }
        self.sequence += 1;
        let is_new = !history.contains(&key);
        let key = blake3::Hash::from(key).to_hex();
        let time = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        let row = format!("{key},{},{time},{},{},{},{},{},{},{},{}", self.sequence,
            quoted(item.kind), quoted(&item.id), quoted(&item.fingerprint), quoted(&self.executable), quoted(item.origin),
            quoted(item.state), is_new, quoted(&item.details));
        let row = format!("{row},{}\n", blake3::hash(row.as_bytes()).to_hex());
        self.log.write_all(row.as_bytes())?;
        self.dirty = true;
        self.needs_sync = true;
        *self.counts.observed.entry(item.kind.into()).or_default() += 1;
        if is_new {
            self.catalog.write_all(row.as_bytes())?;
            *self.counts.new_to_catalog.entry(item.kind.into()).or_default() += 1;
        }
        Ok(())
    }

    pub(crate) fn flush(&mut self, durable: bool) -> Result<()> {
        if self.dirty {
            self.log.flush()?;
            self.catalog.flush()?;
            self.dirty = false;
        }
        if durable && self.needs_sync {
            self.log.get_ref().sync_data()?;
            self.catalog.get_ref().sync_data()?;
            self.needs_sync = false;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(fingerprint: &str) -> Discovery {
        Discovery { kind: "texture", id: "content+layout".into(), fingerprint: fingerprint.into(),
            origin: "fully_read_texture", state: "metadata_only", details: "source_asset_id=unknown; label=\"a,b\"\nnext".into() }
    }

    #[test]
    fn discoveries_survive_restart_deduplicate_and_keep_builds_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = dir.path().join("catalog");
        let first = dir.path().join("run-1");
        fs::create_dir(&first).unwrap();
        let mut journal = Journal::open(&first, &catalog, "exe-a").unwrap();
        journal.record(item("build-a")).unwrap();
        journal.record(item("build-a")).unwrap();
        journal.flush(false).unwrap();
        assert!(journal.needs_sync, "flushing userspace buffers is not durable synchronization");
        journal.flush(true).unwrap();
        assert!(!journal.needs_sync);
        assert_eq!(journal.counts.observed["texture"], 1);
        assert_eq!(journal.counts.new_to_catalog["texture"], 1);
        drop(journal);
        let second = dir.path().join("run-2");
        fs::create_dir(&second).unwrap();
        let mut journal = Journal::open(&second, &catalog, "exe-b").unwrap();
        journal.record(item("build-a")).unwrap();
        journal.record(item("build-b")).unwrap();
        journal.flush(true).unwrap();
        assert_eq!(journal.counts.observed["texture"], 2);
        assert_eq!(journal.counts.new_to_catalog["texture"], 1);
        let log = fs::read_to_string(second.join("discoveries.csv")).unwrap();
        assert_eq!(log.lines().count(), 3);
        assert!(log.contains("metadata_only"));
        assert!(log.contains("exe-b"));
        assert!(log.contains("\"\"a,b\"\"\\nnext"));
        assert_eq!(fs::read_to_string(catalog.join("run-2.csv")).unwrap().lines().count(), 2);
    }

    #[test]
    fn only_a_discovery_reads_history_and_a_failed_scan_cannot_classify_a_key() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = dir.path().join("catalog");
        let run = dir.path().join("run-test");
        fs::create_dir(&catalog).unwrap();
        fs::create_dir(&run).unwrap();
        let shard = catalog.join("older.csv");
        fs::write(&shard, [0xff, b'\n']).unwrap();
        let mut journal = Journal::open(&run, &catalog, "exe").unwrap();
        assert_eq!(fs::read_to_string(run.join("discoveries.csv")).unwrap(), HEADER);
        assert_eq!(fs::read_to_string(catalog.join("run-test.csv")).unwrap(), HEADER);
        let error = journal.record(item("known")).unwrap_err();
        assert!(error.to_string().contains("older.csv"));
        assert!(journal.counts.observed.is_empty());
        assert!(journal.history.is_none());

        let key = blake3::Hash::from(item("known").key()).to_hex();
        let row = format!("{key},original");
        fs::write(&shard, format!("{row},{}\n", blake3::hash(row.as_bytes()).to_hex())).unwrap();
        journal.record(item("known")).unwrap();
        assert!(journal.counts.new_to_catalog.is_empty());
        // The first successful scan supplies the entire run. A broken shard
        // introduced later must not turn the next event into another scan.
        fs::write(&shard, [0xff]).unwrap();
        journal.record(item("new")).unwrap();
        assert_eq!(journal.counts.observed["texture"], 2);
        assert_eq!(journal.counts.new_to_catalog["texture"], 1);
    }

    #[test]
    fn concurrent_shards_do_not_overwrite_and_torn_records_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = dir.path().join("catalog");
        let runs: Vec<_> = (0..3).map(|n| dir.path().join(format!("run-{n}"))).collect();
        for run in &runs { fs::create_dir(run).unwrap(); }
        let mut first = Journal::open(&runs[0], &catalog, "exe").unwrap();
        let mut other = Journal::open(&runs[1], &catalog, "exe").unwrap();
        first.record(item("a")).unwrap();
        first.flush(true).unwrap();
        other.record(item("a")).unwrap();
        other.record(item("b")).unwrap();
        other.flush(true).unwrap();
        assert_eq!(other.counts.new_to_catalog["texture"], 1);
        // A process interrupted during a new record must not mark that ID as
        // known on the next launch merely because its first field survived.
        let torn = format!("{},1,123,\"texture\"", blake3::Hash::from(item("c").key()).to_hex());
        fs::write(catalog.join("interrupted.csv"), torn).unwrap();
        let damaged = fs::read_to_string(catalog.join("run-0.csv")).unwrap()
            .replace(&blake3::Hash::from(item("a").key()).to_hex().to_string(),
                     &blake3::Hash::from(item("d").key()).to_hex().to_string());
        fs::write(catalog.join("bad-checksum.csv"), damaged).unwrap();
        let mut next = Journal::open(&runs[2], &catalog, "exe").unwrap();
        for fingerprint in ["a", "b", "c", "d"] { next.record(item(fingerprint)).unwrap(); }
        assert_eq!(next.counts.observed["texture"], 4);
        assert_eq!(next.counts.new_to_catalog["texture"], 2);
    }
}
