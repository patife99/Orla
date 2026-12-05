//! Local, automatic evidence for every Orla process. No network/upload path.
//! Raw frame intervals are recorded off the render thread. An unfinished
//! session stays explicitly unconfirmed; it is never reported as a clean run.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::Serialize;

static ACTIVE: OnceLock<Recorder> = OnceLock::new();
struct Recorder {
    dir: PathBuf,
    tx: mpsc::SyncSender<Event>,
    lost: Arc<AtomicU64>,
    worker: Mutex<Option<std::thread::JoinHandle<Result<()>>>>,
    discoveries: Mutex<std::collections::HashSet<[u8; 32]>>,
    /// The moment `started_unix_ms` was read: what `elapsed_s` counts from.
    origin: Instant,
}

/// What `elapsed_s` of frames.csv and samples.csv counts from (session.toml).
const ELAPSED_FROM: &str = "started_unix_ms";

enum Event {
    Frame { elapsed: f64, ms: f64 },
    Sample(Sample),
    Discovery(crate::discovery::Discovery),
    Finish { status: String, detail: String },
}

/// Quarter-second snapshot. GPU memory and process private commit are different
/// measurements; neither is mislabeled as total system RAM or working set.
#[derive(Clone, Default, Serialize)]
pub struct Sample {
    pub elapsed_s: f64,
    pub real_fps: f64,
    pub frame_ms: f64,
    pub gpu_busy_pct: f64,
    pub vram_bytes: Option<u64>,
    pub process_commit_bytes: u64,
    pub system_ram_used_bytes: u64,
    pub pipelines_making: usize,
    pub shaders_cached: u64,
    pub shaders_translated: u64,
    pub draws_per_frame: u64,
    pub dropped_draws_per_frame: u64,
    pub generated_presented_fps: Option<f64>,
    pub gpu: String,
    pub cpu: String,
    pub driver: i64,
    pub width: u32,
    pub height: u32,
    /// Per frame, averaged over the sample (as `frame_ms`): how long the card had nothing of ours queued while the submitting thread was working (the card idle behind our own preparing). All of the card's idle time per frame is `frame_ms * (100 - gpu_busy_pct) / 100`.
    pub card_behind_ms: f64,
    /// Per frame, averaged over the sample: how long the submitting thread stood waiting for the card.
    pub card_stood_ms: f64,
}

#[derive(Serialize)]
struct Manifest {
    schema: u32,
    product: &'static str,
    version: String,
    executable_blake3: String,
    started_unix_ms: u64,
    elapsed_s_counts_from: &'static str,
    pid: u32,
    command: Vec<String>,
    settings: BTreeMap<String, String>,
    status: &'static str,
}

fn write_toml(path: &Path, value: &impl Serialize) -> Result<()> {
    fs::write(path, toml::to_string_pretty(value)?)?;
    Ok(())
}

/// Call before logging or any runtime worker is started. Failing to create
/// evidence is an error, rather than silently starting an unrecorded run.
pub fn begin(version: &str) -> Result<PathBuf> {
    anyhow::ensure!(ACTIVE.get().is_none(), "session already started");
    let root = crate::config::user_root()?.join("runs");
    crate::ensure_outside_repo(&root)?;
    fs::create_dir_all(&root)?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
    let origin = Instant::now();
    let dir = root.join(format!("{stamp}-{}", std::process::id()));
    fs::create_dir(&dir).context("creating the Orla run evidence directory")?;
    let mut exe = File::open(std::env::current_exe()?)?;
    let mut hasher = blake3::Hasher::new();
    let mut block = [0u8; 64 * 1024];
    loop {
        let n = exe.read(&mut block)?;
        if n == 0 { break; }
        hasher.update(&block[..n]);
    }
    let manifest = Manifest {
        schema: 1, product: "Orla", version: version.into(),
        executable_blake3: hasher.finalize().to_hex().to_string(),
        started_unix_ms: stamp, elapsed_s_counts_from: ELAPSED_FROM, pid: std::process::id(),
        command: std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect(),
        // `vars()` panics on a value that is not Unicode; the title's own settings may hold one.
        settings: std::env::vars_os()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))
            .filter(|(k, _)| k.starts_with("ORLA_") || k.starts_with("ORLA_"))
            .collect(),
        status: "started; no confirmed exit yet",
    };
    write_toml(&dir.join("session.toml"), &manifest)?;
    let frames = File::create(dir.join("frames.csv"))?;
    let samples = File::create(dir.join("samples.csv"))?;
    let discoveries = crate::discovery::Journal::open(&dir, &crate::Config::load()?.cache_subdir("catalog")?, &manifest.executable_blake3)?;
    let (tx, rx) = mpsc::sync_channel(8192);
    let lost = Arc::new(AtomicU64::new(0));
    let worker_dir = dir.clone();
    let worker_lost = lost.clone();
    let worker = std::thread::Builder::new().name("orla-evidence".into())
        .spawn(move || record(&worker_dir, frames, samples, discoveries, rx, &worker_lost))?;
    ACTIVE.set(Recorder { dir: dir.clone(), tx, lost, worker: Mutex::new(Some(worker)), discoveries: Mutex::new(Default::default()), origin })
        .map_err(|_| anyhow::anyhow!("session initialized concurrently"))?;
    Ok(dir)
}

/// Seconds from `origin` to `at`; 0 for a moment before it.
fn seconds_between(origin: Instant, at: Instant) -> f64 { at.saturating_duration_since(origin).as_secs_f64() }

/// Seconds from the session's start (`started_unix_ms`) to `at`: the clock of `elapsed_s` in frames.csv and samples.csv. `None` without a session.
pub fn seconds_at(at: Instant) -> Option<f64> { ACTIVE.get().map(|r| seconds_between(r.origin, at)) }

pub fn directory() -> Option<&'static Path> { ACTIVE.get().map(|r| r.dir.as_path()) }
pub fn log_path() -> Option<PathBuf> { directory().map(|d| d.join("runtime.log")) }
pub fn enabled() -> bool { ACTIVE.get().is_some() }

/// The supervising launcher observes the OS exit code even when the child is
/// aborted and cannot run a destructor. This never turns a crash into success.
pub fn child_exit(pid: u32, code: u32) -> Result<()> {
    let Some(dir) = directory() else { return Ok(()) };
    let mut file = fs::OpenOptions::new().create(true).append(true).open(dir.join("children.csv"))?;
    if file.metadata()?.len() == 0 { writeln!(file, "observed_unix_ms,pid,exit_code")?; }
    writeln!(file, "{},{pid},{code}", SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())?;
    file.flush()?;
    Ok(())
}

fn send(event: Event) {
    if let Some(r) = ACTIVE.get() {
        if r.tx.try_send(event).is_err() { r.lost.fetch_add(1, Relaxed); }
    }
}

/// Intervals between real presentation callbacks, including loading/pauses.
/// The first callback is the time origin and does not produce an interval.
pub fn frame(elapsed: f64, ms: f64) {
    if elapsed.is_finite() && ms.is_finite() && elapsed >= 0.0 && ms > 0.0 {
        send(Event::Frame { elapsed, ms });
    }
}
pub fn sample(value: Sample) { send(Event::Sample(value)); }

/// First discoveries are never discarded when the frame-sampling queue fills.
/// Called at creation/translation, not for every draw. Disk work stays on the
/// evidence thread; overload applies backpressure instead of silently losing IDs.
pub fn discovery(value: crate::discovery::Discovery) {
    if let Some(r) = ACTIVE.get() {
        let key = value.key();
        {
            let mut seen = r.discoveries.lock().unwrap_or_else(|e| e.into_inner());
            if seen.contains(&key) { return }
            // This is only a fast producer filter. The writer owns exact
            // per-session/catalog deduplication, so resetting it cannot lose
            // an event or duplicate a persisted row.
            if seen.len() >= 65_536 { seen.clear(); }
            seen.insert(key);
        }
        if r.tx.send(Event::Discovery(value)).is_err() {
            r.discoveries.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
            tracing::error!("Orla discovery journal disconnected; discovery was not saved");
        }
    }
}

/// Only for confirmed returns from our command handler. OS termination may
/// bypass this: checkpoints/raw files remain, without a success marker.
pub fn finish(status: &str, detail: &str) -> Result<()> {
    let Some(r) = ACTIVE.get() else { return Ok(()) };
    let mut worker = r.worker.lock().map_err(|_| anyhow::anyhow!("evidence lock poisoned"))?;
    let Some(handle) = worker.take() else { return Ok(()) };
    let _ = r.tx.send(Event::Finish { status: status.into(), detail: detail.into() });
    handle.join().map_err(|_| anyhow::anyhow!("evidence writer panicked"))??;
    Ok(())
}

#[derive(Default, Serialize)]
struct Summary {
    schema: u32,
    scope: &'static str,
    status: String,
    detail: String,
    frame_intervals: u64,
    measured_seconds: f64,
    average_real_fps: Option<f64>,
    max_frame_ms: f64,
    frames_over_50_ms: u64,
    frames_over_100_ms: u64,
    peak_vram_bytes: Option<u64>,
    peak_process_commit_bytes: u64,
    lost_events: u64,
}

impl Summary {
    fn frame(&mut self, ms: f64) {
        self.frame_intervals += 1;
        self.measured_seconds += ms / 1000.0;
        self.max_frame_ms = self.max_frame_ms.max(ms);
        self.frames_over_50_ms += u64::from(ms > 50.0);
        self.frames_over_100_ms += u64::from(ms > 100.0);
        self.average_real_fps = Some(self.frame_intervals as f64 / self.measured_seconds);
    }
}

fn record(dir: &Path, frames: File, samples: File, mut discoveries: crate::discovery::Journal, rx: mpsc::Receiver<Event>, lost: &AtomicU64) -> Result<()> {
    let mut frames = BufWriter::new(frames);
    let mut samples = BufWriter::new(samples);
    writeln!(frames, "elapsed_s,real_frame_ms")?;
    writeln!(samples, "elapsed_s,real_fps,frame_ms,gpu_busy_pct,vram_bytes,process_commit_bytes,system_ram_used_bytes,pipelines_making,shaders_cached,shaders_translated,draws_per_frame,dropped_draws_per_frame,generated_presented_fps,width,height,card_behind_ms,card_stood_ms")?;
    let mut summary = Summary { schema: 1, scope: "all real frames, including loading and pauses; no gameplay classification", status: "unconfirmed".into(), ..Default::default() };
    let mut hardware_written = false;
    let mut flushed = Instant::now();
    let mut checkpoint_slot = 0;
    loop {
        let mut end = false;
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Event::Frame { elapsed, ms }) => {
                writeln!(frames, "{elapsed:.6},{ms:.6}")?;
                summary.frame(ms);
            }
            Ok(Event::Sample(s)) => {
                writeln!(samples, "{:.6},{:.4},{:.4},{:.2},{},{},{},{},{},{},{},{},{},{},{},{:.3},{:.3}",
                    s.elapsed_s,s.real_fps,s.frame_ms,s.gpu_busy_pct,
                    s.vram_bytes.map(|v| v.to_string()).unwrap_or_default(),s.process_commit_bytes,s.system_ram_used_bytes,
                    s.pipelines_making,s.shaders_cached,s.shaders_translated,s.draws_per_frame,s.dropped_draws_per_frame,
                    s.generated_presented_fps.map(|v| format!("{v:.4}")).unwrap_or_default(),s.width,s.height,s.card_behind_ms,s.card_stood_ms)?;
                if let Some(v) = s.vram_bytes { summary.peak_vram_bytes = Some(summary.peak_vram_bytes.unwrap_or(0).max(v)); }
                summary.peak_process_commit_bytes = summary.peak_process_commit_bytes.max(s.process_commit_bytes);
                if !hardware_written { write_toml(&dir.join("first-sample.toml"), &s)?; hardware_written = true; }
            }
            Ok(Event::Discovery(item)) => discoveries.record(item)?,
            Ok(Event::Finish { status, detail }) => { summary.status = status; summary.detail = detail; end = true; }
            Err(mpsc::RecvTimeoutError::Disconnected) => { end = true; }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if end || flushed.elapsed() >= Duration::from_secs(1) {
            frames.flush()?;
            samples.flush()?;
            discoveries.flush(true)?;
            write_toml(&dir.join("discovery-counts.toml"), &discoveries.counts)?;
            summary.lost_events = lost.load(Relaxed);
            // Keep a prior checkpoint if a process dies mid-write. Final exit
            // is a separate file and cannot accidentally bless a checkpoint.
            let name = if end { "exit.toml".into() } else { format!("checkpoint-{checkpoint_slot}.toml") };
            write_toml(&dir.join(name), &summary)?;
            checkpoint_slot ^= 1;
            flushed = Instant::now();
        }
        if end { return Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_without_discoveries_writes_empty_receipts_without_reading_history() {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("empty-run");
        let catalog = dir.path().join("catalog");
        fs::create_dir(&run).unwrap();
        fs::create_dir(&catalog).unwrap();
        fs::write(catalog.join("unreadable.csv"), [0xff]).unwrap();
        let journal = crate::discovery::Journal::open(&run, &catalog, "exe").unwrap();
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(Event::Finish { status: "returned_ok".into(), detail: String::new() }).unwrap();
        record(&run, File::create(run.join("frames.csv")).unwrap(), File::create(run.join("samples.csv")).unwrap(),
            journal, rx, &AtomicU64::new(0)).unwrap();
        let log = fs::read_to_string(run.join("discoveries.csv")).unwrap();
        assert_eq!(log.lines().count(), 1);
        assert_eq!(fs::read_to_string(catalog.join("empty-run.csv")).unwrap(), log);
        let counts: toml::Value = toml::from_str(&fs::read_to_string(run.join("discovery-counts.toml")).unwrap()).unwrap();
        for field in ["new_to_catalog", "observed"] { assert!(counts[field].as_table().unwrap().is_empty()); }
        let exit: toml::Value = toml::from_str(&fs::read_to_string(run.join("exit.toml")).unwrap()).unwrap();
        assert_eq!(exit["status"].as_str(), Some("returned_ok"));
    }

    #[test]
    fn writer_preserves_stalls_gaps_and_unknown_memory() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::sync_channel(8);
        tx.send(Event::Frame { elapsed: 0.01, ms: 10.0 }).unwrap();
        tx.send(Event::Frame { elapsed: 0.21, ms: 200.0 }).unwrap();
        tx.send(Event::Sample(Sample { process_commit_bytes: 123, ..Default::default() })).unwrap();
        let item = crate::discovery::Discovery { kind: "pipeline", id: "pipeline-id".into(),
            fingerprint: "driver+translator".into(), origin: "test", state: "recipe_queued_for_persistence", details: "no raw game data".into() };
        tx.send(Event::Discovery(item.clone())).unwrap();
        tx.send(Event::Discovery(item)).unwrap();
        tx.send(Event::Finish { status: "returned_error".into(), detail: "device removed".into() }).unwrap();
        let discoveries = crate::discovery::Journal::open(dir.path(), &dir.path().join("catalog"), "test-executable").unwrap();
        record(dir.path(), File::create(dir.path().join("frames.csv")).unwrap(), File::create(dir.path().join("samples.csv")).unwrap(), discoveries, rx, &AtomicU64::new(3)).unwrap();
        let v: toml::Value = toml::from_str(&fs::read_to_string(dir.path().join("exit.toml")).unwrap()).unwrap();
        assert_eq!(v["frame_intervals"].as_integer(), Some(2));
        assert_eq!(v["lost_events"].as_integer(), Some(3));
        assert_eq!(v["frames_over_100_ms"].as_integer(), Some(1));
        assert!(v.get("peak_vram_bytes").is_none());
        assert!((v["average_real_fps"].as_float().unwrap() - 2.0/0.21).abs() < 1e-9);
        assert_eq!(fs::read_to_string(dir.path().join("frames.csv")).unwrap().lines().count(), 3);
        assert_eq!(fs::read_to_string(dir.path().join("discoveries.csv")).unwrap().lines().count(), 2);
        let counts: toml::Value = toml::from_str(&fs::read_to_string(dir.path().join("discovery-counts.toml")).unwrap()).unwrap();
        assert_eq!(counts["observed"]["pipeline"].as_integer(), Some(1));
    }

    #[test]
    fn elapsed_counts_from_the_session_start() {
        let origin = Instant::now();
        assert!((seconds_between(origin, origin + Duration::from_millis(2400)) - 2.4).abs() < 1e-9);
        assert_eq!(seconds_between(origin + Duration::from_secs(1), origin), 0.0);
    }

    #[test]
    fn the_manifest_says_where_elapsed_counts_from() {
        let m = Manifest { schema: 1, product: "Orla", version: "0".into(), executable_blake3: String::new(), started_unix_ms: 1,
            elapsed_s_counts_from: ELAPSED_FROM, pid: 1, command: Vec::new(), settings: BTreeMap::new(), status: "started" };
        assert!(toml::to_string_pretty(&m).unwrap().contains("elapsed_s_counts_from = \"started_unix_ms\""));
    }

    #[test]
    fn samples_end_with_the_two_card_columns() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::sync_channel(8);
        tx.send(Event::Sample(Sample { elapsed_s: 2.5, card_behind_ms: 1.25, card_stood_ms: 7.5, ..Default::default() })).unwrap();
        tx.send(Event::Finish { status: "returned_ok".into(), detail: String::new() }).unwrap();
        let discoveries = crate::discovery::Journal::open(dir.path(), &dir.path().join("catalog"), "test-executable").unwrap();
        record(dir.path(), File::create(dir.path().join("frames.csv")).unwrap(), File::create(dir.path().join("samples.csv")).unwrap(), discoveries, rx, &AtomicU64::new(0)).unwrap();
        let text = fs::read_to_string(dir.path().join("samples.csv")).unwrap();
        let mut lines = text.lines();
        let header = lines.next().unwrap();
        assert!(header.starts_with("elapsed_s,real_fps,frame_ms,gpu_busy_pct,vram_bytes,process_commit_bytes,system_ram_used_bytes,pipelines_making,shaders_cached,shaders_translated,draws_per_frame,dropped_draws_per_frame,generated_presented_fps,width,height,"));
        assert!(header.ends_with(",card_behind_ms,card_stood_ms"));
        let row: Vec<&str> = lines.next().unwrap().split(',').collect();
        assert_eq!(row.len(), header.split(',').count());
        assert_eq!(row[row.len() - 2..], ["1.250", "7.500"]);
        assert_eq!(row[0], "2.500000");
    }
}
