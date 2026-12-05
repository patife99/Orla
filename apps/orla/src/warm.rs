//! `orla warm`: host pipelines made ahead of a run (`known_pipelines`), in
//! processes of their own: a compiler that crashes or hangs costs the
//! pipelines its process was making.
//!
//! AMD's driver keeps what a process compiles where the runs read it only for
//! the first 10 processes of one executable at a time
//! (`known::DRIVER_CACHE_PARTS`): the warm used to start two thirds of the
//! logical cores' worth of processes (21), and what the eleventh and later
//! ones made went into a cache of their own that no run reads (4.5 GB of it
//! on the PC this was found on). Now at most 8 processes (fewer when other
//! processes of this executable run, the warm's own counted) make
//! pipelines on several threads each.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use orla_hle::known_pipelines as known;
mod seed;
pub(crate) mod list;

// The supervisor pins the same immutable generation for all of its workers,
// including crash retries, even if another installation starts a warm.
static SOURCE_CATALOGUE: OnceLock<PathBuf> = OnceLock::new();
const SOURCE_ENV: &str = "ORLA_WARM_SOURCE_CATALOGUE";
fn configure_worker(cmd: &mut Command) {
    cmd.env_remove(SOURCE_ENV);
    if let Some(dir) = SOURCE_CATALOGUE.get() { cmd.env(SOURCE_ENV, dir); }
}

fn worker_sources() -> Option<PathBuf> { std::env::var_os(SOURCE_ENV).map(PathBuf::from) }

/// Pipelines a legacy one-shot worker process makes on each of its threads.
#[cfg(test)]
const AT_ONCE: usize = 100;
/// Pipelines per batch sent over stdin/stdout to a persistent warm worker.
const PERSISTENT_BATCH_PER_THREAD: usize = 64;
/// Working-set soft ceiling (bytes) before a persistent worker recycles cleanly
/// between batches so compiler memory never balloons across 94k+ pipelines.
const WORKER_RSS_LIMIT: u64 = 3_500 * 1024 * 1024;
/// A pipeline that takes longer is taken for one the compiler hangs on.
const LONGEST: Duration = Duration::from_secs(180);
/// Opening the device and indexing a catalogue can take longer than one driver compile.
const WORKER_STARTUP: Duration = Duration::from_secs(300);
// A normal driver-library save may take several seconds on a busy drive.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(120);

/// As the runs count one that takes long.
const SLOW_MS: f64 = 1000.0;
/// A pipeline made quicker came from the driver's cache (as
/// `ORLA_PIPELINE_CACHED_MS` in the runs).
const CACHED_MS: f64 = 100.0;

/// Processes at most by default: one part of the driver's cache is left for
/// a run (or another tool) started meanwhile, one is the warm's own.
const PROCESSES: usize = 8;

/// After the fingerprint in `warm-done.txt`: made by a warm that kept to the
/// driver's cache parts. Lines of earlier warms (the fingerprint alone) may
/// have been made where no run reads them: they are made again (most come
/// from the driver's cache in a few milliseconds); `ORLA_WARM_TRUST_OLD=1`
/// counts them as made.
const KEPT: &str = "/kept";
const VERIFIED: &str = "/host-ok";

fn made_keys<'a>(journal: &'a str, fingerprint: &str, sources: &HashSet<String>, trust_old: bool) -> HashSet<&'a str> {
    let verified = format!("{fingerprint}{VERIFIED}");
    let kept = format!("{fingerprint}{KEPT}");
    journal.lines().filter_map(|line| {
        let (tag, key) = line.split_once(' ')?;
        // Older Orla also wrote /kept for failed translations. Recheck local
        // compute, used and critical scene recipes once before trusting them.
        (tag == verified || (!sources.contains(key) && (tag == kept || (trust_old && tag == fingerprint)))).then_some(key)
    }).collect()
}

fn legacy_recheck(seed: Option<&Path>, keyed: &[(String, [u8; 32], bool)], early: &HashSet<&str>) -> HashSet<String> {
    let mut keys: HashSet<_> = seed.map(known::keys).unwrap_or_default().into_iter().collect();
    keys.extend(early.iter().map(|&key| key.to_owned()));
    keys.extend(keyed.iter().filter(|(_, _, scene)| *scene).map(|(key, _, _)| key.clone()));
    keys
}

// A valid shader container may still be unsupported by this translator or
// adapter. Keep this separate from successful PSOs and from the runtime
// driver-crash quarantine. Rebuilding translations, changing the host
// fingerprint or upgrading Orla allows another attempt; --again also retries.
fn unavailable_scope(dir: &Path, fingerprint: &str) -> String {
    let stamp = dir.with_file_name("shaders").join("last-build.txt").metadata()
        .and_then(|meta| meta.modified()).ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!("{fingerprint}/{}/{stamp}", env!("CARGO_PKG_VERSION"))
}

fn read_unavailable(text: &str, scope: &str) -> HashSet<String> {
    let mut missing = HashSet::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        if fields.next() != Some(scope) { continue; }
        let (Some(state), Some(key)) = (fields.next(), fields.next()) else { continue };
        match state {
            "-" => { missing.insert(key.to_owned()); }
            "+" => { missing.remove(key); }
            _ => (),
        }
    }
    missing
}

/// A request from Aurora to finish the current compiles, save, then yield to
/// the game. The request belongs to this run; background warming uses a new
/// path so it cannot inherit the foreground request accidentally.
fn stop_file() -> Option<PathBuf> {
    std::env::var_os("ORLA_WARM_STOP_FILE").filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn stop_requested(path: Option<&Path>) -> bool { path.is_some_and(Path::is_file) }

/// Stoppable workers check between small waves, never interrupting a driver
/// call or treating work that has not started as a refused pipeline.
fn compile_waves(
    these: &[usize],
    wave_size: usize,
    stop: impl Fn() -> bool,
    mut make: impl FnMut(&[usize]) -> Vec<usize>,
) -> (Vec<usize>, bool) {
    for wave in these.chunks(wave_size.max(1)) {
        if stop() { return (Vec::new(), true); }
        let refused = make(wave);
        if !refused.is_empty() { return (refused, false); }
    }
    (Vec::new(), false)
}

/// The processes and the threads in each for `jobs` pipelines at once, with
/// `others` processes of this executable running besides this one:
/// `asked` (`ORLA_WARM_PROCESSES`), else at most [`PROCESSES`] and (on AMD,
/// where `DxcCache` has 10 parts) no more than the driver's cache parts left.
/// `None` when none is left on AMD.
fn processes_and_threads_for(
    jobs: usize,
    others: usize,
    asked: Option<usize>,
    amd_cache_limit: bool,
) -> Option<(usize, usize)> {
    let processes = if amd_cache_limit {
        let left = known::DRIVER_CACHE_PARTS.saturating_sub(1 + others);
        match asked {
            Some(n) => n.max(1),
            None if left == 0 => return None,
            None => left.min(PROCESSES),
        }
    } else {
        asked.unwrap_or(PROCESSES).max(1)
    }
    .min(jobs.max(1));
    Some((processes, jobs.max(1).div_ceil(processes)))
}

#[cfg(test)]
fn processes_and_threads(jobs: usize, others: usize, asked: Option<usize>) -> Option<(usize, usize)> {
    processes_and_threads_for(jobs, others, asked, true)
}

/// Share the requested jobs among the processes that will actually receive
/// work. Keep a full queue grouped by shader while a short tail reuses fewer
/// D3D12 devices. Each persistent worker keeps its own thread count on retry.
struct WarmPool {
    threads: Vec<usize>,
    batch_size: usize,
}

impl WarmPool {
    fn new(pending: usize, jobs: usize, process_cap: usize) -> Self {
        if pending == 0 {
            return Self { threads: Vec::new(), batch_size: 1 };
        }
        let jobs = jobs.max(1).min(pending);
        let cap = process_cap.max(1).min(jobs);
        let full_batch = jobs.div_ceil(cap).saturating_mul(PERSISTENT_BATCH_PER_THREAD).max(16);
        let processes = cap.min(pending.div_ceil(full_batch));
        let threads = (0..processes)
            .map(|index| jobs / processes + usize::from(index < jobs % processes))
            .collect();
        Self { threads, batch_size: full_batch.min(pending.div_ceil(processes)) }
    }
}

/// How a process ends that stopped at a pipeline the host refused (see
/// `known::make`).
const REFUSED_EXIT: i32 = 3;
const CATALOGUE_EXIT: i32 = 4;
const DEVICE_EXIT: i32 = 5;
const DEVICE_ERROR: &str = "warm worker could not initialize the D3D12 device";

fn folder() -> Result<PathBuf> {
    let cfg = orla_core::Config::load()?;
    cfg.cache_subdir("pipelines")
}

fn first_use_order(dir: &Path, game: Option<&Path>) -> Vec<String> {
    game.map_or_else(Vec::new, |folder| {
        known::first_use_order(dir, &folder.join("game_scarlett_master.exe"), env!("CARGO_PKG_VERSION"))
    })
}

/// The keys of pipelines used in sessions of this machine, then those the
/// imported lists say were used on theirs. The runtime's own file is only read.
fn used_text(dir: &Path) -> String {
    let own = std::fs::read_to_string(dir.join("early-pipelines.txt")).unwrap_or_default();
    let imported = std::fs::read_to_string(dir.join(known::list::IMPORTED_USED_FILE)).unwrap_or_default();
    format!("{own}\n{imported}")
}

fn early_keys<'a>(legacy: &'a str, ordered: &'a [String]) -> HashSet<&'a str> {
    legacy.lines().chain(ordered.iter().map(String::as_str)).collect()
}

#[derive(Default, Debug, PartialEq, Eq)]
struct PipelineCounts {
    used_total: usize,
    used_missing: usize,
    known_total: usize,
    known_missing: usize,
    unsupported: usize,
    quarantined: usize,
}

/// Status probes need counts only, even when the entire catalog is pending.
fn pipeline_counts<'a>(
    keys: impl Iterator<Item = &'a str>,
    done: &HashSet<&str>,
    bad: &HashSet<String>,
    unavailable: &HashSet<String>,
    early: &HashSet<&str>,
) -> PipelineCounts {
    let mut counts = PipelineCounts::default();
    for key in keys {
        if unavailable.contains(key) {
            counts.unsupported += 1;
            continue;
        }
        if bad.contains(key) {
            counts.quarantined += 1;
            continue;
        }
        let missing = usize::from(!done.contains(key));
        counts.known_total += 1;
        counts.known_missing += missing;
        if early.contains(key) {
            counts.used_total += 1;
            counts.used_missing += missing;
        }
    }
    counts
}

/// Groups pipelines by their primary shader hash
/// (`PS` > `CS` > `MS` > `GS` > `VS`) so state variants sharing the same heavy
/// shader compile back-to-back in the same worker (1st warms the driver's ISA
/// cache, the remaining variants hit in ~1 ms instead of compiling in parallel).
#[allow(clippy::too_many_arguments)]
fn select_pipelines_grouped(
    keys: &[String],
    groups: &[[u8; 32]],
    done: &HashSet<&str>,
    bad: &HashSet<String>,
    early: &HashSet<&str>,
    scene_inputs: &HashSet<&str>,
    first_use: &[String],
    again: bool,
    used: bool,
    limit: Option<usize>,
) -> Vec<usize> {
    let mut all: Vec<usize> = (0..keys.len())
        .filter(|&n| {
            let key = keys[n].as_str();
            (again || !done.contains(key))
                && (again || !bad.contains(key))
                && (!used || early.contains(key))
        })
        .collect();
    let ranks: HashMap<_, _> = first_use.iter().enumerate().map(|(rank, key)| (key.as_str(), rank)).collect();
    all.sort_by_cached_key(|&n| {
        let key = keys[n].as_str();
        (ranks.get(key).copied().unwrap_or(usize::MAX), !scene_inputs.contains(key), !early.contains(key), groups[n], key)
    });
    all.truncate(limit.unwrap_or(usize::MAX));
    all
}

/// Reports shader translation & pipeline warm freshness for the current build
/// and environment settings on one machine-readable stdout line (`orla warm --check`).
pub fn check_status() -> Result<()> {
    let dir = folder()?;
    // A fresh install has translated shaders, but no pipeline journal yet.
    std::fs::create_dir_all(&dir).context("creating the pipeline cache directory")?;
    let shaders_dir = dir.with_file_name("shaders");
    orla_hle::known_pipelines::use_translations(shaders_dir.clone());
    let translation = orla_hle::modules::d3d12x::translation_key();
    let shader_key = crate::default_paths(Vec::new()).ok().and_then(|roots| {
        crate::shader::scan_key(&translation, &roots).map_err(|error| {
            tracing::warn!(%error, "could not verify installed shader inputs");
            error
        }).ok()
    }).unwrap_or_default();
    let fingerprint = known::fingerprint();
    let trust_old = std::env::var_os("ORLA_WARM_TRUST_OLD").is_some_and(|v| v == "1");

    let stamp = std::fs::read_to_string(shaders_dir.join("last-build.txt")).unwrap_or_default();
    let storage = orla_hle::modules::d3d12x::shader_storage();
    let population = crate::shader::scan_population(&stamp, &shader_key, &shaders_dir, storage);
    let shaders_count = population.map_or(0, |(ready, _)| ready);
    let shaders_fresh = population.is_some() && shaders_count > 0;
    if let Some((ready, total)) = population {
        println!("ORLA_SHADER_COUNTS {ready} {total}");
    } else if !stamp.is_empty() {
        eprintln!("ORLA_SHADER_RECEIPT_UNVERIFIED rescan_required");
    }
    let shaders_any = shaders_count > 0 || storage.flatten().is_some_and(|size| size > 36);

    let cfg = orla_core::Config::load()?;
    let seed = seed::catalogue(&dir, cfg.game_dir.as_deref(), std::env::var_os("ORLA_WARM_DISCOVER").is_some_and(|v| v == "1"))?;
    let keyed = known::try_warm_keys(&dir, seed.as_deref()).context("reading known pipeline recipes")?;
    let early = used_text(&dir);
    let ordered = first_use_order(&dir, cfg.game_dir.as_deref());
    let early = early_keys(&early, &ordered);
    let from_sources = legacy_recheck(seed.as_deref(), &keyed, &early);
    let listed = std::fs::read_to_string(dir.join("warm-done.txt")).unwrap_or_default();
    let done = made_keys(&listed, &fingerprint, &from_sources, trust_old);
    let bad: HashSet<String> = if known::bad_list_disabled() {
        HashSet::new()
    } else {
        let text = std::fs::read_to_string(dir.join(known::WARM_BAD_FILE)).unwrap_or_default();
        known::parse_bad_keys(&text, &fingerprint)
    };
    let unavailable = read_unavailable(&std::fs::read_to_string(dir.join("warm-unavailable.txt")).unwrap_or_default(), &unavailable_scope(&dir, &fingerprint));
    let PipelineCounts { used_total, used_missing, known_total, known_missing, unsupported, quarantined } =
        pipeline_counts(keyed.iter().map(|(key, _, _)| key.as_str()), &done, &bad, &unavailable, &early);

    println!(
        "CACHE_STATUS shaders_fresh={} shaders_any={} shaders_count={} used_total={} used_missing={} known_total={} known_missing={} known_unavailable={unsupported} known_quarantined={quarantined} fp={}",
        u8::from(shaders_fresh),
        u8::from(shaders_any),
        shaders_count,
        used_total,
        used_missing,
        known_total,
        known_missing,
        fingerprint
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    jobs: Option<usize>,
    limit: Option<usize>,
    again: bool,
    used: bool,
    these: Option<String>,
    worker: bool,
    save_library: bool,
    threads: usize,
    progress: bool,
) -> Result<()> {
    let dir = folder()?;
    if worker {
        return worker_loop(&dir, threads, save_library);
    }
    if let Some(these) = these {
        return make(&dir, &these, threads);
    }
    let began = Instant::now();
    orla_hle::known_pipelines::use_translations(dir.with_file_name("shaders"));
    if !known::has_host_device() {
        let asked_adapter = std::env::var("ORLA_D3D12_ADAPTER").unwrap_or_default();
        anyhow::bail!(
            "No D3D12 GPU device available for pipeline warming{}. Check your GPU selection in the launcher.",
            if asked_adapter.is_empty() {
                String::new()
            } else {
                format!(" (ORLA_D3D12_ADAPTER={asked_adapter:?} matched no installed GPU)")
            }
        );
    }
    let fingerprint = known::fingerprint();
    known::seed_static_samplers();
    let kept = format!("{fingerprint}{VERIFIED}");
    let trust_old = std::env::var_os("ORLA_WARM_TRUST_OLD").is_some_and(|v| v == "1");
    let done_file = dir.join("warm-done.txt");
    let bad_file = dir.join(known::WARM_BAD_FILE);
    let cfg = orla_core::Config::load()?;
    let sources = seed::catalogue(&dir, cfg.game_dir.as_deref(), true)?;
    if let Some(sources) = sources { let _ = SOURCE_CATALOGUE.set(sources); }
    let keyed = known::try_warm_keys(&dir, SOURCE_CATALOGUE.get().map(PathBuf::as_path)).context("reading known pipeline recipes")?;
    let keys: Vec<String> = keyed.iter().map(|(k, _, _)| k.clone()).collect();
    let groups: Vec<[u8; 32]> = keyed.iter().map(|(_, g, _)| *g).collect();
    let scene_inputs: HashSet<_> = keyed.iter().filter(|(_, _, scene)| *scene).map(|(k, _, _)| k.as_str()).collect();
    let listed = std::fs::read_to_string(&done_file).unwrap_or_default();
    let early = used_text(&dir);
    let ordered = first_use_order(&dir, cfg.game_dir.as_deref());
    let early = early_keys(&early, &ordered);
    let from_sources = legacy_recheck(SOURCE_CATALOGUE.get().map(PathBuf::as_path), &keyed, &early);
    let done = made_keys(&listed, &fingerprint, &from_sources, trust_old);
    let mut old: HashSet<&str> = HashSet::new();
    for line in listed.lines() {
        if let Some((of, key)) = line.split_once(' ') {
            if of == fingerprint {
                old.insert(key);
            }
        }
    }
    let old = old.difference(&done).count();
    let mut bad: HashSet<String> = if known::bad_list_disabled() {
        HashSet::new()
    } else {
        let text = std::fs::read_to_string(&bad_file).unwrap_or_default();
        known::parse_bad_keys(&text, &fingerprint)
    };
    let unavailable_path = dir.join("warm-unavailable.txt");
    let scope = unavailable_scope(&dir, &fingerprint);
    let unavailable = read_unavailable(&std::fs::read_to_string(&unavailable_path).unwrap_or_default(), &scope);
    bad.extend(unavailable.iter().cloned());
    let all = select_pipelines_grouped(&keys, &groups, &done, &bad, &early, &scene_inputs, &ordered, again, used, limit);
    let recorded: HashSet<_> = ordered.iter().map(String::as_str).collect();
    let prioritized = all.iter().take_while(|&&i| recorded.contains(keys[i].as_str())).count();
    println!("ORLA_PSO_FIRST_USE recorded={} queued_first={prioritized}", ordered.len());
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let default_jobs = if cores > 4 { cores - 1 } else { cores };
    let jobs = jobs.unwrap_or(default_jobs).max(1);
    let adapter = orla_shader::emit::host::probe_preferred_adapter();
    let is_nvidia = adapter.as_ref().is_some_and(|a| a.vendor.is_nvidia());
    let amd_cache_limit = !is_nvidia;
    let others = known::others_of_this_executable();
    let asked = std::env::var("ORLA_WARM_PROCESSES").ok().and_then(|v| v.trim().parse().ok());
    // On NVIDIA, warming `--used` (or when `ORLA_WARM_LIBRARY=1`) runs in a
    // single persistent multithreaded worker that saves directly into
    // `host-pipelines-<vendor>-<device>.bin`, avoiding DXCache eviction and
    // giving ~1 ms PSO loads on the very first game launch.
    let want_library = std::env::var_os("ORLA_WARM_LIBRARY")
        .map_or(is_nvidia && used && asked.is_none(), |v| v == "1");
    let process_cap = if all.is_empty() || want_library {
        1
    } else {
        let Some(pt) = processes_and_threads_for(jobs, others, asked, amd_cache_limit) else {
            anyhow::bail!(
                "{others} other processes of this executable run: they hold all {} parts of the driver's cache, and what this \
                 warm made would not be kept where the runs read it. Close them, or set ORLA_WARM_PROCESSES to warm anyway.",
                known::DRIVER_CACHE_PARTS
            );
        };
        pt.0
    };
    let pool = WarmPool::new(all.len(), jobs, process_cap);
    let processes = pool.threads.len();
    if amd_cache_limit && processes + 1 + others > known::DRIVER_CACHE_PARTS {
        println!(
            "warning: {processes} processes with this one and {others} others of this executable: past {} at once, AMD's \
             driver keeps what a process compiles where no run reads it",
            known::DRIVER_CACHE_PARTS
        );
    }
    if is_nvidia && all.len() > 2_000 && !want_library {
        println!(
            "note: NVIDIA GPU detected — set NVIDIA Control Panel -> Shader Cache Size to Unlimited (or >= 10 GB) \
             so warmed pipelines are not evicted from DXCache"
        );
    }
    println!(
        "{} pipelines known, {} made before ({kept}), {} bad; {} to make, {processes} persistent worker(s), {} compile threads{}{}",
        keys.len(),
        done.len(),
        bad.len(),
        all.len(),
        pool.threads.iter().sum::<usize>(),
        if want_library { " [saving pipeline library]" } else { "" },
        if old > 0 && !again {
            format!(
                "; {old} made by earlier warms, which could start more processes than the driver keeps the work of, are \
                 made again (most come from the driver's cache in a few ms; ORLA_WARM_TRUST_OLD=1: not)"
            )
        } else {
            String::new()
        }
    );
    println!("ORLA_WARM_POOL requested_jobs={jobs} threads_per_process={:?} batch_size={}", pool.threads, pool.batch_size);
    if progress {
        println!("PROGRESS warm 0 {} 0 0 0", all.len());
        let _ = std::io::stdout().flush();
    }
    let state = Mutex::new((Vec::<f64>::new(), 0usize, 0usize, 0usize));
    let durable_count = AtomicUsize::new(0);
    let last_emit_ms = AtomicUsize::new(0);
    let stop = stop_file();
    let checkpoint_error = OnceLock::new();
    // A fresh install has no pipelines folder yet: without it the three files
    // below cannot be made ("The system cannot find the path specified", os error 3).
    std::fs::create_dir_all(&dir)?;
    let done_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&done_file)?);
    // (Read back by the runs: these are made beside the others, not before.)
    let slow_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(dir.join("slow-pipelines.txt"))?);
    let bad_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&bad_file)?);
    let unavailable_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(unavailable_path)?);
    let sync_ready = || lock(&done_out).sync_data().and_then(|_| lock(&unavailable_out).sync_data());
    let warm = run_persistent_batches(
        &all,
        &pool,
        want_library,
        stop.as_deref(),
        || checkpoint_error.get().is_some(),
        |n, ms, there| {
            if checkpoint_error.get().is_some() { return; }
            // Commit the journal row before telling the launcher this item is
            // done. All rows are synced before a cooperative pause completes.
            let row = if there {
                writeln!(lock(&done_out), "{kept} {}", keys[n]).and_then(|_| {
                    if unavailable.contains(&keys[n]) { writeln!(lock(&unavailable_out), "{scope} + {}", keys[n]) } else { Ok(()) }
                })
            } else { writeln!(lock(&unavailable_out), "{scope} - {}", keys[n]) };
            if !checkpoint_ok(&checkpoint_error, row, "writing a pipeline checkpoint") { return; }
            if there && ms >= SLOW_MS {
                let _ = writeln!(lock(&slow_out), "\n{} {ms:.0}", keys[n]);
            }
            let mut state = lock(&state);
            if there { state.0.push(ms); } else { state.1 += 1; }
            if there && ms < CACHED_MS {
                state.3 += 1;
            }
            let count = state.0.len();
            let cached_so_far = state.3;
            if there && count.is_multiple_of(1000) {
                println!("{count} of {}, {:.0} s", all.len(), began.elapsed().as_secs_f64());
            }
            if progress {
                let elapsed_ms = began.elapsed().as_millis() as usize;
                let prev = last_emit_ms.load(Ordering::Relaxed);
                // Publish a durable prefix. The state lock orders competing
                // emitters and holds later completions out of this snapshot.
                if elapsed_ms.saturating_sub(prev) >= 1000 || count == all.len() {
                    last_emit_ms.store(elapsed_ms, Ordering::Relaxed);
                    if synced_ready(&durable_count, count, &checkpoint_error, sync_ready()) < count { return; }
                    let compiled_so_far = count.saturating_sub(cached_so_far);
                    println!(
                        "PROGRESS warm {count} {} {cached_so_far} {compiled_so_far} {}",
                        all.len(),
                        elapsed_ms / 1000
                    );
                    let _ = std::io::stdout().flush();
                }
            }
        },
        |n, why| {
            println!("pipeline {n} {}: {why}", keys[n]);
            let row = writeln!(lock(&bad_out), "{}", known::format_bad_entry(&keys[n], &fingerprint, &why));
            if checkpoint_ok(&checkpoint_error, row, "writing a refused pipeline record") { lock(&state).2 += 1; }
        },
    );
    checkpoint_ok(&checkpoint_error, lock(&bad_out).sync_data(), "saving refused pipeline records");
    if let Err(error) = lock(&slow_out).sync_data() { eprintln!("saving slow pipeline diagnostics: {error}"); }
    let (mut times, refused, crashed, _) = state.into_inner().unwrap_or_else(|e| e.into_inner());
    let confirmed = synced_ready(&durable_count, times.len(), &checkpoint_error, sync_ready());
    times.truncate(confirmed);
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times.get((times.len() as f64 * q) as usize).copied().unwrap_or(0.0);
    let cached = times.iter().filter(|&&ms| ms < CACHED_MS).count();
    if progress {
        let compiled = times.len().saturating_sub(cached);
        println!(
            "PROGRESS warm {} {} {cached} {compiled} {}",
            times.len(),
            all.len(),
            began.elapsed().as_secs()
        );
        let _ = std::io::stdout().flush();
    }
    let paused = stop_requested(stop.as_deref());
    if let Err(error) = warm {
        if !paused { return Err(error); }
        eprintln!("ORLA_WARM_PARTIAL {error:#}");
    }
    if let Some(error) = checkpoint_error.into_inner() {
        if !paused { return Err(error); }
        eprintln!("ORLA_WARM_PARTIAL {error:#}");
    }
    if paused {
        println!("ORLA_WARM_PAUSED {} {}", times.len(), all.len());
        let _ = std::io::stdout().flush();
    }
    println!(
        "{} made in {:.0} s ({refused} have no host pipeline, {crashed} ended their process); {cached} came from the driver's \
         cache (under {CACHED_MS} ms), {} were compiled; ms each: median {:.1}, p90 {:.1}, p99 {:.1}, most {:.0}, sum {:.0} s",
        times.len(),
        began.elapsed().as_secs_f64(),
        times.len() - cached,
        at(0.5),
        at(0.9),
        at(0.99),
        times.last().copied().unwrap_or(0.0),
        times.iter().sum::<f64>() / 1e3
    );
    Ok(())
}

/// How a worker process ended that did not end well.
#[derive(Debug, PartialEq)]
struct Ended {
    /// The pipelines it made.
    made: HashSet<usize>,
    /// Those it was making when it ended (begun and not made), or that the
    /// host refused while others were to come.
    suspects: Vec<usize>,
    why: String,
}

impl Ended {
    fn from_reports(
        made: HashSet<usize>, mut refused: Vec<usize>, making: Vec<usize>, why: String,
    ) -> Result<Self> {
        refused.extend(making);
        anyhow::ensure!(
            !refused.is_empty(),
            "warm worker exited without an identifiable failed pipeline ({why}); remaining pipelines are pending"
        );
        Ok(Self { made, suspects: refused, why })
    }
}

/// Makes `all` in `processes` processes at a time, each on `threads` threads
/// (`AT_ONCE` pipelines a thread, then a new process). A process that ends
/// badly has the pipelines it was making made again alone, each in a
/// process of its own, and the rest in a new one.
#[cfg(test)]
fn run_batches(
    all: &[usize],
    processes: usize,
    threads: usize,
    start: impl Fn(&[usize], usize) -> Result<Child> + Sync,
    each: impl Fn(usize, f64, bool) + Sync,
    bad: impl Fn(usize, String) + Sync,
) -> Result<()> {
    let threads = threads.max(1);
    let chunks: Vec<&[usize]> = all.chunks(AT_ONCE * threads).collect();
    let next = AtomicUsize::new(0);
    // Stop launching workers after a setup failure. In-flight workers can still report.
    let failure = OnceLock::new();
    std::thread::scope(|s| {
        for _ in 0..processes.max(1).min(chunks.len()) {
            s.spawn(|| {
                while let Some(&chunk) = chunks.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let mut rest = chunk.to_vec();
                    while !rest.is_empty() {
                        if failure.get().is_some() {
                            return;
                        }
                        let outcome = start(&rest, threads)
                            .context("could not start warm worker")
                            .and_then(|process| child(process, &rest, &each));
                        match outcome {
                            Ok(Some(Ended { made, suspects, why })) => {
                                // The driver's compiler (RX 9070 XT, 32.0.32029) also crashes now
                                // and then on pipelines it makes alone every time: of 58 listed, 55
                                // made fine alone, and the next full warm listed others. One that
                                // crashed is made again alone, in a process of its own, before it
                                // is listed (`ORLA_WARM_RETRIES`, 2; 0: listed at once).
                                for &n in &suspects {
                                    let mut why = why.clone();
                                    let mut made_alone = false;
                                    for _ in 0..retries() {
                                        match start(&[n], 1).and_then(|process| child(process, &[n], &each)) {
                                            Ok(None) => {
                                                made_alone = true;
                                                break;
                                            }
                                            Ok(Some(ended)) => why = ended.why,
                                            Err(error) => { let _ = failure.set(error); return; }
                                        }
                                    }
                                    if !made_alone {
                                        bad(n, why);
                                    }
                                }
                                rest.retain(|n| !made.contains(n) && !suspects.contains(n));
                            }
                            Ok(None) => break,
                            Err(error) => {
                                let _ = failure.set(error);
                                return;
                            }
                        }
                    }
                }
            });
        }
    });
    failure.into_inner().map_or(Ok(()), Err)
}

/// Times a pipeline that ended its worker is made again alone before it is
/// listed as bad (`ORLA_WARM_RETRIES`).
fn retries() -> usize {
    std::env::var("ORLA_WARM_RETRIES").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(2)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn checkpoint_ok(first: &OnceLock<anyhow::Error>, result: std::io::Result<()>, operation: &'static str) -> bool {
    if let Err(error) = result {
        first.get_or_init(|| {
            eprintln!("ORLA_WARM_CHECKPOINT_ERROR {operation}: {error}");
            anyhow::Error::new(error).context(operation)
        });
        return false;
    }
    true
}

fn synced_ready(durable: &AtomicUsize, count: usize, first: &OnceLock<anyhow::Error>, sync: std::io::Result<()>) -> usize {
    if checkpoint_ok(first, sync, "syncing pipeline checkpoints") {
        durable.store(count, Ordering::Relaxed);
        count
    } else {
        durable.load(Ordering::Relaxed)
    }
}

fn wait_for_worker(child: &mut Child, grace: Duration) -> std::io::Result<ExitStatus> {
    let deadline = Instant::now() + grace;
    loop {
        if let Some(status) = child.try_wait()? { return Ok(status); }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() { break; }
        std::thread::sleep(remaining.min(Duration::from_millis(50)));
    }
    // The Child owns a handle to this exact process, independent of PID reuse.
    if let Err(error) = child.kill() {
        if let Some(status) = child.try_wait()? { return Ok(status); }
        return Err(error);
    }
    let status = child.wait()?;
    eprintln!("ORLA_WARM_WORKER_SHUTDOWN_TIMEOUT pid={} grace_ms={} status={status}", child.id(), grace.as_millis());
    Ok(status)
}

fn read_worker_item(
    line: &str, expected: &HashSet<usize>, made: &mut HashSet<usize>,
    making: &mut Vec<usize>, refused: &mut Vec<usize>, mut each: impl FnMut(usize, f64, bool),
) -> bool {
    let mut words = line.split_ascii_whitespace();
    let event = words.next();
    let Some(n) = words.next().and_then(|n| n.parse::<usize>().ok()) else { return false; };
    if !expected.contains(&n) || made.contains(&n) { return false; }
    match event {
        Some("at") if !making.contains(&n) && !refused.contains(&n) => making.push(n),
        Some("refused") if !refused.contains(&n) => {
            making.retain(|&m| m != n);
            refused.push(n);
        }
        Some("made") => {
            let Some(ms) = words.next().and_then(|ms| ms.parse::<f64>().ok()) else { return false; };
            if !ms.is_finite() || ms < 0.0 { return false; }
            let there = match words.next() { Some("0") => false, Some("1") => true, _ => return false };
            making.retain(|&m| m != n);
            refused.retain(|&m| m != n);
            made.insert(n);
            each(n, ms, there);
        }
        _ => return false,
    }
    true
}

fn start_worker(these: &[usize], threads: usize) -> Result<Child> {
    use std::os::windows::process::CommandExt;
    // BELOW_NORMAL keeps the desktop responsive without starving warming behind
    // every minor background task (IDLE_PRIORITY_CLASS made warming crawl).
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
    let exe = std::env::current_exe().context("could not locate the warm worker executable")?;
    let list: Vec<String> = these.iter().map(usize::to_string).collect();
    let mut cmd = Command::new(&exe);
    configure_worker(&mut cmd);
    cmd
        .args(["warm", "--these", &list.join(","), "--threads", &threads.to_string()])
        // (Each worker would make the file anew: the log is the warm's own.
        // Warming never presents frames, so skip Streamline/DLSS init.)
        .env_remove("ORLA_LOG_FILE")
        .env_remove("ORLA_DSTORAGE_LOG")
        .env_remove("ORLA_DLSS")
        .env_remove("ORLA_DLSS_FRAMEGEN")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        // (`ORLA_WARM_STDERR=1`: the processes' logs on this one's stderr.)
        .stderr(if std::env::var_os("ORLA_WARM_STDERR").is_some_and(|v| v == "1") { Stdio::inherit() } else { Stdio::null() })
        .creation_flags(BELOW_NORMAL_PRIORITY_CLASS)
        .spawn()
        .with_context(|| format!("could not spawn {}", exe.display()))
}

fn start_persistent_worker(threads: usize, save_library: bool) -> Result<Child> {
    use std::os::windows::process::CommandExt;
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
    let exe = std::env::current_exe().context("could not locate the warm worker executable")?;
    let mut cmd = Command::new(&exe);
    configure_worker(&mut cmd);
    cmd.args(["warm", "--worker", "--threads", &threads.to_string()]);
    if save_library {
        cmd.arg("--save-library");
    }
    cmd.env_remove("ORLA_LOG_FILE")
        .env_remove("ORLA_DSTORAGE_LOG")
        .env_remove("ORLA_DLSS")
        .env_remove("ORLA_DLSS_FRAMEGEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(if std::env::var_os("ORLA_WARM_STDERR").is_some_and(|v| v == "1") {
            Stdio::inherit()
        } else {
            Stdio::null()
        })
        .creation_flags(BELOW_NORMAL_PRIORITY_CLASS)
        .spawn()
        .with_context(|| format!("could not spawn persistent worker {}", exe.display()))
}

/// Runs shader-grouped batches across a pool of `processes` long-lived worker
/// processes, keeping each worker's D3D12 device, translated DXIL map, root
/// signatures, and `known-pipelines.bin` index hot across batches.
fn run_persistent_batches(
    all: &[usize],
    pool: &WarmPool,
    save_library: bool,
    stop: Option<&Path>,
    checkpoint_failed: impl Fn() -> bool + Sync,
    each: impl Fn(usize, f64, bool) + Sync,
    bad: impl Fn(usize, String) + Sync,
) -> Result<()> {
    if all.is_empty() {
        return Ok(());
    }
    let chunks: Vec<&[usize]> = all.chunks(pool.batch_size).collect();
    let next = AtomicUsize::new(0);
    let failure = OnceLock::new();

    struct LiveWorker {
        child: Child,
        stdin: std::process::ChildStdin,
        stdout: BufReader<std::process::ChildStdout>,
    }

    impl LiveWorker {
        fn spawn(threads: usize, save_library: bool) -> Result<Self> {
            let mut child = start_persistent_worker(threads, save_library)?;
            let stdin = child.stdin.take().context("persistent worker stdin unavailable")?;
            let stdout = child.stdout.take().context("persistent worker stdout unavailable")?;
            Ok(Self {
                child,
                stdin,
                stdout: BufReader::new(stdout),
            })
        }

        fn shutdown(mut self, failure: &OnceLock<anyhow::Error>) {
            // EOF is the graceful quit command, including for older workers.
            drop(self.stdin);
            let error = match wait_for_worker(&mut self.child, SHUTDOWN_GRACE) {
                Ok(status) if status.success() => return,
                Ok(status) => anyhow::anyhow!("warm worker {} exited with {status}", self.child.id()),
                Err(error) => anyhow::Error::new(error).context(format!("waiting for warm worker {}", self.child.id())),
            };
            eprintln!("ORLA_WARM_WORKER_EXIT {error:#}");
            let _ = failure.set(error);
        }
    }

    std::thread::scope(|s| {
        let (chunks, next, failure, each, bad, checkpoint_failed) = (&chunks, &next, &failure, &each, &bad, &checkpoint_failed);
        for &threads in &pool.threads {
            s.spawn(move || {
                let mut live: Option<LiveWorker> = None;
                while let Some(&chunk) = chunks.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let mut rest = chunk.to_vec();
                    let mut write_retried = false;
                    while !rest.is_empty() {
                        if failure.get().is_some() || checkpoint_failed() || stop_requested(stop) {
                            if let Some(w) = live.take() {
                                w.shutdown(failure);
                            }
                            return;
                        }
                        let w = match live.as_mut() {
                            Some(w) => w,
                            None => match LiveWorker::spawn(threads, save_library) {
                                Ok(w) => live.insert(w),
                                Err(e) => {
                                    let _ = failure.set(e);
                                    return;
                                }
                            },
                        };
                        let list: Vec<String> = rest.iter().map(usize::to_string).collect();
                        if writeln!(w.stdin, "batch {}", list.join(",")).and_then(|()| w.stdin.flush()).is_err() {
                            // Worker died before accepting batch; respawn and retry.
                            if let Some(mut dead) = live.take() {
                                let _ = dead.child.kill();
                                let _ = dead.child.wait();
                            }
                            if write_retried {
                                let _ = failure.set(anyhow::anyhow!("warm worker repeatedly exited before accepting its batch"));
                                return;
                            }
                            write_retried = true;
                            continue;
                        }
                        write_retried = false;

                        let expected: HashSet<_> = rest.iter().copied().collect();
                        let mut made = HashSet::new();
                        let mut making = Vec::new();
                        let mut refused = Vec::new();
                        let mut batch_ok = false;
                        let mut paused = false;
                        let mut recycle = false;
                        let mut hung = false;
                        let pid = w.child.id();
                        let deadline = std::sync::Arc::new(Mutex::new(Instant::now() + WORKER_STARTUP));
                        let over = std::sync::Arc::new(AtomicBool::new(false));
                        let killed = std::sync::Arc::new(AtomicBool::new(false));
                        {
                            let deadline = deadline.clone();
                            let over = over.clone();
                            let killed = killed.clone();
                            std::thread::spawn(move || {
                                while !over.load(Ordering::Relaxed) {
                                    std::thread::sleep(Duration::from_millis(500));
                                    if !over.load(Ordering::Relaxed) && Instant::now() >= *lock(&deadline) {
                                        killed.store(true, Ordering::Relaxed);
                                        terminate_pid(pid);
                                        return;
                                    }
                                }
                            });
                        }
                        let mut line = String::new();
                        loop {
                            line.clear();
                            match w.stdout.read_line(&mut line) {
                                Ok(0) => break,
                                Err(error) => {
                                    let _ = failure.set(anyhow::Error::new(error).context("reading warm worker reports"));
                                    break;
                                }
                                Ok(_) => {
                                    let trimmed = line.trim_end_matches(['\r', '\n']);
                                    if trimmed == "catalogue_error" {
                                        over.store(true, Ordering::Relaxed);
                                        let _ = failure.set(anyhow::anyhow!("warm worker could not read the requested pipeline catalogue"));
                                        if let Some(dead) = live.take() { dead.shutdown(failure); }
                                        return;
                                    }
                                    if trimmed == "paused" {
                                        paused = true;
                                        break;
                                    }
                                    if trimmed == "batch_done" {
                                        batch_ok = true;
                                        break;
                                    }
                                    if trimmed == "recycle" {
                                        batch_ok = true;
                                        recycle = true;
                                        break;
                                    }
                                    if read_worker_item(trimmed, &expected, &mut made, &mut making, &mut refused, each) {
                                        *lock(&deadline) = Instant::now() + LONGEST;
                                    }
                                }
                            }
                        }
                        over.store(true, Ordering::Relaxed);
                        if paused || failure.get().is_some() || checkpoint_failed() || stop_requested(stop) {
                            // The child has completed every in-flight driver
                            // call. A graceful quit saves its library; skipped
                            // indices stay absent from done/bad journals.
                            if let Some(w) = live.take() { w.shutdown(failure); }
                            return;
                        }
                        if killed.load(Ordering::Relaxed) {
                            hung = true;
                        }

                        if batch_ok && refused.is_empty() && !hung {
                            if !rest.iter().all(|index| made.contains(index)) {
                                let _ = failure.set(anyhow::anyhow!("warm worker ended its batch without confirming every pipeline"));
                                if let Some(dead) = live.take() { dead.shutdown(failure); }
                                return;
                            }
                            if recycle && let Some(old) = live.take() {
                                old.shutdown(failure);
                            }
                            break;
                        }

                        // Batch ended prematurely (crash, hang, or host refusal): tear down
                        // this worker and isolate any suspect pipelines individually.
                        let why = if hung {
                            if let Some(mut dead) = live.take() {
                                drop(dead.stdin);
                                let _ = wait_for_worker(&mut dead.child, SHUTDOWN_GRACE);
                            }
                            "worker progress timed out".to_owned()
                        } else if let Some(mut dead) = live.take() {
                            drop(dead.stdin);
                            match wait_for_worker(&mut dead.child, SHUTDOWN_GRACE) {
                                Ok(status) => match status.code() {
                                    Some(DEVICE_EXIT) => {
                                        let _ = failure.set(anyhow::anyhow!(DEVICE_ERROR));
                                        return;
                                    }
                                    Some(REFUSED_EXIT) => "refused by the host in a busy process".to_owned(),
                                    _ => format!("{status}"),
                                },
                                Err(e) => e.to_string(),
                            }
                        } else {
                            "worker ended unexpectedly".to_owned()
                        };
                        let Ended { made, suspects, why } = match Ended::from_reports(made, refused, making, why) {
                            Ok(ended) => ended,
                            Err(error) => { let _ = failure.set(error); return; }
                        };
                        for &n in &suspects {
                            if failure.get().is_some() || checkpoint_failed() || stop_requested(stop) { return; }
                            let mut why = why.clone();
                            let mut made_alone = false;
                            for _ in 0..retries() {
                                if failure.get().is_some() || checkpoint_failed() || stop_requested(stop) { return; }
                                match start_worker(&[n], 1).and_then(|process| child(process, &[n], each)) {
                                    Ok(None) => {
                                        made_alone = true;
                                        break;
                                    }
                                    Ok(Some(ended)) => why = ended.why,
                                    Err(error) => {
                                        let _ = failure.set(error);
                                        return;
                                    }
                                }
                            }
                            if !made_alone {
                                bad(n, why);
                            }
                        }
                        rest.retain(|n| !made.contains(n) && !suspects.contains(n));
                    }
                }
                if let Some(w) = live.take() {
                    w.shutdown(failure);
                }
            });
        }
    });
    failure.into_inner().map_or(Ok(()), Err)
}

fn terminate_pid(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    // SAFETY: best-effort kill of a child worker process we spawned.
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !h.is_null() {
            let _ = TerminateProcess(h, 1);
            let _ = CloseHandle(h);
        }
    }
}

/// Reads a worker's reports ("at n" when it begins one, "made n ms there"
/// when it has made one, "refused n" for one the host refused with others to
/// come) until it ends; how it ended if it did not end well.
fn child(mut process: Child, requested: &[usize], mut each: impl FnMut(usize, f64, bool)) -> Result<Option<Ended>> {
    let Some(out) = process.stdout.take() else {
        let _ = process.kill();
        process.wait().context("warm worker stdout unavailable, failed to reap worker")?;
        anyhow::bail!("warm worker stdout unavailable");
    };
    let process = Mutex::new(process);
    let (deadline, over) = (Mutex::new(Instant::now() + WORKER_STARTUP), AtomicBool::new(false));
    let hung = AtomicBool::new(false);
    let expected: HashSet<_> = requested.iter().copied().collect();
    let mut made = HashSet::new();
    // Begun and not made yet, in the order begun; refused.
    let mut making = Vec::new();
    let mut refused = Vec::new();
    let reports = std::thread::scope(|s| {
        s.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(500));
                if Instant::now() >= *lock(&deadline) {
                    hung.store(true, Ordering::Relaxed);
                    let _ = lock(&process).kill();
                    return;
                }
            }
        });
        let mut reports = Ok(());
        for line in BufReader::new(out).lines() {
            let line = match line { Ok(line) => line, Err(error) => { reports = Err(error); break; } };
            if read_worker_item(&line, &expected, &mut made, &mut making, &mut refused, &mut each) {
                *lock(&deadline) = Instant::now() + LONGEST;
            }
        }
        over.store(true, Ordering::Relaxed);
        reports
    });
    let status = wait_for_worker(&mut lock(&process), SHUTDOWN_GRACE);
    reports.context("reading warm worker reports")?;
    if status.as_ref().is_ok_and(|status| status.code() == Some(CATALOGUE_EXIT)) {
        anyhow::bail!("warm worker could not read the requested pipeline catalogue");
    }
    if status.as_ref().is_ok_and(|status| status.code() == Some(DEVICE_EXIT)) {
        anyhow::bail!(DEVICE_ERROR);
    }
    let well = status.as_ref().is_ok_and(|s| s.success());
    if well {
        anyhow::ensure!(made == expected, "warm worker exited without confirming every requested pipeline ({} of {})", made.len(), expected.len());
        return Ok(None);
    }
    let why = if hung.load(Ordering::Relaxed) {
        "worker progress timed out".to_owned()
    } else {
        status.map_or_else(|e| e.to_string(), |s| match s.code() {
            Some(REFUSED_EXIT) => "refused by the host in a busy process".to_owned(),
            _ => format!("{s}"),
        })
    };
    Ended::from_reports(made, refused, making, why).map(Some)
}

/// Persistent worker loop: opens `known-shaders.bin`, `known-pipelines.bin`,
/// the packed shader cache, and optionally `ID3D12PipelineLibrary1` ONCE, then
/// services `batch <idx1,idx2,...>` commands from stdin until `quit` or EOF.
fn worker_loop(dir: &Path, threads: usize, save_library: bool) -> Result<()> {
    let cfg = orla_core::Config::load()?;
    orla_hle::known_pipelines::use_translations(cfg.cache_subdir("shaders")?);
    if save_library {
        known::use_library(dir.to_path_buf());
    }
    let Some(worker) = known::WarmWorker::open_catalogues(dir, worker_sources().as_deref()) else {
        return catalogue_error();
    };
    require_worker_device();
    let stdin = std::io::stdin();
    let stop = stop_file();
    let mut out = std::io::stdout();
    for line in BufReader::new(stdin.lock()).lines() {
        let Ok(line) = line else { break };
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == "quit" {
            break;
        }
        let Some(rest) = trimmed.strip_prefix("batch ") else {
            continue;
        };
        let these: Vec<usize> = rest
            .split(',')
            .filter_map(|s| s.trim().parse::<usize>().ok())
            .collect();
        if these.is_empty() {
            let _ = writeln!(out, "batch_done");
            let _ = out.flush();
            continue;
        }
        if !worker.has_recipes(&these) { return catalogue_error(); }
        let wave_size = if stop.is_some() { threads.max(1) } else { these.len() };
        let (refused, paused) = compile_waves(&these, wave_size, || stop_requested(stop.as_deref()), |wave| {
            worker.make_batch(wave, threads, |n, came| {
                let told = match came {
                    None => writeln!(out, "at {n}"),
                    Some((ms, there)) => writeln!(out, "made {n} {ms:.2} {}", u8::from(there)),
                };
                if told.and_then(|()| out.flush()).is_err() {
                    std::process::exit(1);
                }
            })
        });
        if paused {
            if save_library { known::save_library(); }
            orla_core::session::finish("warm_worker_paused", "cooperative handoff; completed work preserved")?;
            let _ = writeln!(out, "paused");
            let _ = out.flush();
            std::process::exit(0);
        }
        if !refused.is_empty() {
            for n in &refused {
                let _ = writeln!(out, "refused {n}");
            }
            let _ = out.flush();
            if save_library {
                known::save_library();
            }
            orla_core::session::finish("warm_worker_refused", "driver refused a pipeline; remaining work will be retried")?;
            std::process::exit(REFUSED_EXIT);
        }
        let rss = known::process_rss_bytes();
        if rss >= WORKER_RSS_LIMIT && !save_library {
            orla_core::session::finish("warm_worker_recycled", "memory limit; completed work preserved")?;
            let _ = writeln!(out, "recycle");
            let _ = out.flush();
            std::process::exit(0);
        }
        if writeln!(out, "batch_done").and_then(|()| out.flush()).is_err() {
            std::process::exit(1);
        }
    }
    if save_library {
        known::save_library();
    }
    orla_core::session::finish("warm_worker_completed", "graceful shutdown; discovery journal drained")?;
    let _ = out.flush();
    std::process::exit(0)
}

fn catalogue_error() -> Result<()> {
    println!("catalogue_error");
    std::io::stdout().flush()?;
    orla_core::session::finish("warm_catalogue_error", "requested pipeline recipe unavailable")?;
    std::process::exit(CATALOGUE_EXIT)
}

/// What a one-shot (`--these`) worker process does.
fn make(dir: &Path, these: &str, threads: usize) -> Result<()> {
    let these: Vec<usize> = these.split(',').map(|n| n.parse().context("--these")).collect::<Result<_>>()?;
    let cfg = orla_core::Config::load()?;
    orla_hle::known_pipelines::use_translations(cfg.cache_subdir("shaders")?);
    let mut out = std::io::stdout();
    let Some(worker) = known::WarmWorker::open_catalogues(dir, worker_sources().as_deref()) else {
        return catalogue_error();
    };
    if !worker.has_recipes(&these) { return catalogue_error(); }
    require_worker_device();
    let refused = worker.make_batch(&these, threads, |n, came| {
        let told = match came {
            None => writeln!(out, "at {n}"),
            Some((ms, there)) => writeln!(out, "made {n} {ms:.2} {}", u8::from(there)),
        };
        if told.and_then(|()| out.flush()).is_err() {
            // Whoever asked is gone.
            std::process::exit(1);
        }
    });
    for n in &refused {
        let _ = writeln!(out, "refused {n}");
    }
    // Without what a run's end does (nothing to save, the host's threads).
    let _ = out.flush();
    // Pipelines the host refused with others still to come: made again alone by
    // the caller, the rest in a process of their own.
    std::process::exit(if refused.is_empty() { 0 } else { REFUSED_EXIT })
}

fn require_worker_device() {
    if !known::has_host_device() {
        std::process::exit(DEVICE_EXIT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;

    #[test]
    fn used_text_joins_runtime_and_imported_keys() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(early_keys(&used_text(dir.path()), &[]), HashSet::from([""]));
        std::fs::write(dir.path().join("early-pipelines.txt"), "own1\nown2").unwrap();
        let own = used_text(dir.path());
        assert_eq!(early_keys(&own, &[]), HashSet::from(["own1", "own2"]));
        std::fs::write(dir.path().join(known::list::IMPORTED_USED_FILE), "imp1\nimp2").unwrap();
        let both = used_text(dir.path());
        assert_eq!(early_keys(&both, &[]), HashSet::from(["own1", "own2", "imp1", "imp2"]));
        assert_eq!(std::fs::read_to_string(dir.path().join("early-pipelines.txt")).unwrap(), "own1\nown2");
    }

    #[test]
    fn cooperative_stop_keeps_unstarted_pipelines_pending() {
        let dir = tempfile::tempdir().unwrap();
        let signal = dir.path().join("stop-warmup");
        let made = std::cell::RefCell::new(Vec::new());
        let (refused, paused) = compile_waves(&[0, 1, 2, 3, 4, 5], 2,
            || stop_requested(Some(&signal)),
            |wave| {
                made.borrow_mut().extend_from_slice(wave);
                std::fs::write(&signal, b"continue").unwrap();
                Vec::new()
            });
        assert!(paused);
        assert!(refused.is_empty(), "unstarted keys must not become bad pipelines");
        assert_eq!(*made.borrow(), [0, 1], "only the in-flight wave finishes");
        let (refused, paused) = compile_waves(&[2, 3], 2,
            || stop_requested(Some(&signal)),
            |_| panic!("a stopped worker must not begin more work"));
        assert!(paused && refused.is_empty());
    }

    #[test]
    fn cooperative_waves_keep_driver_refusals_distinct_from_pause() {
        let calls = std::cell::Cell::new(0);
        let (refused, paused) = compile_waves(&[0, 1, 2, 3], 2, || false, |wave| {
            calls.set(calls.get() + 1);
            vec![wave[0]]
        });
        assert_eq!(refused, [0]);
        assert!(!paused);
        assert_eq!(calls.get(), 1);
        let made = std::cell::RefCell::new(Vec::new());
        let (refused, paused) = compile_waves(&[0, 1, 2], 2, || false, |wave| {
            made.borrow_mut().extend_from_slice(wave);
            Vec::new()
        });
        assert!(!paused && refused.is_empty());
        assert_eq!(*made.borrow(), [0, 1, 2]);
    }

    fn fake_child(script: &str, stdout: Stdio) -> Result<Child> {
        let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
        Ok(Command::new(cmd)
            .args(["/d", "/c"])
            .raw_arg(script)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(Stdio::null())
            .spawn()?)
    }

    #[test]
    fn successful_isolated_exit_without_requested_ack_stays_pending() {
        let done = Mutex::new(Vec::new());
        let error = run_batches(&[7, 8], 1, 1, |batch, _| match batch {
            [7, 8] => fake_child("echo made 7 2 1&echo at 8&exit /b 7", Stdio::piped()),
            [8] => fake_child("echo made 999 1 1&exit /b 0", Stdio::piped()),
            _ => panic!("unexpected batch {batch:?}"),
        }, |n, _, _| lock(&done).push(n), |_, _| panic!("missing acknowledgement is not a driver refusal")).unwrap_err();
        assert!(error.to_string().contains("without confirming"));
        assert_eq!(*lock(&done), [7]);
    }

    #[test]
    fn legacy_worker_reports_ignore_duplicates_foreign_keys_and_invalid_times() {
        let expected = HashSet::from([8, 9]);
        let (mut made, mut making, mut refused) = (HashSet::new(), Vec::new(), Vec::new());
        let mut seen = Vec::new();
        let mut progress = Vec::new();
        for line in ["at 98", "refused 98", "made 98 1 1", "at 8", "at 8", "made 8 NaN 1",
            "made 8 -1 1", "made 8 3 x", "made 8 3.25 1", "made 8 2 1", "refused 8",
            "refused 9", "refused 9", "at 9", "made 9 1 0"] {
            if read_worker_item(line, &expected, &mut made, &mut making, &mut refused, |n, ms, there| seen.push((n, ms, there))) {
                progress.push(line);
            }
        }
        assert_eq!(progress, ["at 8", "made 8 3.25 1", "refused 9", "made 9 1 0"]);
        assert!(making.is_empty() && refused.is_empty());
        assert_eq!(seen, [(8, 3.25, true), (9, 1.0, false)]);
        assert_eq!(made, expected);
    }

    #[test]
    fn a_failed_checkpoint_write_or_flush_never_advances_confirmed_progress() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("warm-done.txt");
        std::fs::write(&path, b"first\n").unwrap();
        let mut read_only = std::fs::File::open(path).unwrap();
        let first = OnceLock::new();
        let durable = AtomicUsize::new(0);
        assert_eq!(synced_ready(&durable, 1, &first, Ok(())), 1);
        assert!(!checkpoint_ok(&first, writeln!(read_only, "second"), "writing a pipeline checkpoint"));
        assert_eq!(synced_ready(&durable, 2, &first, Err(std::io::Error::other("flush failed"))), 1);
        assert!(first.get().unwrap().to_string().contains("writing a pipeline checkpoint"));
        assert_eq!(std::fs::read(dir.path().join("warm-done.txt")).unwrap(), b"first\n");
    }

    #[test]
    fn shutdown_timeout_reaps_only_the_blocked_worker() {
        let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe");
        let spawn = || Command::new(&cmd).args(["/d", "/q", "/c", "set /p reply="])
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let mut blocked = spawn();
        let mut other = spawn();
        let status = wait_for_worker(&mut blocked, Duration::from_millis(80)).unwrap();
        assert!(!status.success());
        assert_eq!(blocked.try_wait().unwrap(), Some(status));
        assert!(other.try_wait().unwrap().is_none());
        writeln!(other.stdin.take().unwrap(), "ok").unwrap();
        assert!(wait_for_worker(&mut other, Duration::from_secs(10)).unwrap().success());
    }

    #[test]
    fn missing_executable_leaves_the_batch_pending() {
        let missing = std::env::temp_dir().join(format!("orla-missing-worker-{}.exe", std::process::id()));
        assert!(!missing.try_exists().unwrap());
        let starts = AtomicUsize::new(0);
        let done = Mutex::new(Vec::new());
        let bad = Mutex::new(Vec::new());
        let result = run_batches(
            &[7, 8, 9],
            1,
            1,
            |_, _| {
                starts.fetch_add(1, Ordering::Relaxed);
                Ok(Command::new(&missing).spawn()?)
            },
            |n, _, _| lock(&done).push(n),
            |n, _| lock(&bad).push(n),
        );
        assert_eq!(starts.load(Ordering::Relaxed), 1);
        assert!(lock(&done).is_empty());
        assert!(lock(&bad).is_empty());
        let error = result.unwrap_err();
        assert!(error.to_string().contains("start warm worker"));
        assert_eq!(error.downcast_ref::<std::io::Error>().unwrap().kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn missing_stdout_is_a_startup_failure() {
        let error = run_batches(
            &[1, 2],
            1,
            1,
            |_, _| fake_child("exit /b 0", Stdio::null()),
            |_, _, _| panic!("unexpected completion"),
            |_, _| panic!("unexpected bad pipeline"),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("stdout"));
    }

    #[test]
    fn an_unidentified_worker_exit_never_marks_the_next_pipeline_bad() {
        for report in ["", "echo ready&", "echo made 7 1.0 1&"] {
            let done = Mutex::new(Vec::new());
            let error = run_batches(&[7, 8], 1, 1, |rest, _| {
                assert_eq!(rest, &[7, 8], "no individual retry without a reported suspect");
                fake_child(&format!("{report}exit /b 7"), Stdio::piped())
            }, |n, _, _| lock(&done).push(n), |n, _| panic!("incorrect bad pipeline {n}")).unwrap_err();
            assert!(error.to_string().contains("without an identifiable failed pipeline"));
            assert_eq!(lock(&done).as_slice(), if report.contains("made") { &[7][..] } else { &[][..] });
        }
    }

    #[test]
    fn isolated_setup_failure_preserves_even_a_previously_suspected_pipeline() {
        let error = run_batches(&[7, 8], 1, 1, |rest, _| match rest {
            [7, 8] => fake_child("echo at 7&exit /b 7", Stdio::piped()),
            [7] => fake_child("exit /b 7", Stdio::piped()),
            _ => panic!("unexpected batch {rest:?}"),
        }, |_, _, _| panic!("unexpected completion"), |n, _| panic!("incorrect bad pipeline {n}")).unwrap_err();
        assert!(error.to_string().contains("without an identifiable failed pipeline"));
    }

    #[test]
    fn isolated_device_failure_reports_the_cause_and_keeps_the_pipeline_pending() {
        let error = run_batches(&[7, 8], 1, 1, |rest, _| match rest {
            [7, 8] => fake_child("echo at 7&exit /b 7", Stdio::piped()),
            [7] => fake_child(&format!("exit /b {DEVICE_EXIT}"), Stdio::piped()),
            _ => panic!("unexpected batch {rest:?}"),
        }, |_, _, _| panic!("unexpected completion"), |n, _| panic!("incorrect bad pipeline {n}")).unwrap_err();
        assert_eq!(error.to_string(), DEVICE_ERROR);
    }

    #[test]
    fn worker_exit_records_the_failed_pipeline_and_resumes() {
        let done = Mutex::new(Vec::new());
        let bad = Mutex::new(Vec::new());
        run_batches(
            &[7, 8, 9],
            1,
            1,
            |rest, _| match rest {
                [7, 8, 9] => fake_child("echo made 7 3.5 1&echo at 8&exit /b 7", Stdio::piped()),
                // Made again alone (twice), and it crashes each time.
                [8] => fake_child("echo at 8&exit /b 7", Stdio::piped()),
                [9] => fake_child("echo made 9 2.0 0", Stdio::piped()),
                _ => panic!("unexpected batch {rest:?}"),
            },
            |n, ms, there| lock(&done).push((n, ms, there)),
            |n, why| lock(&bad).push((n, why)),
        )
        .unwrap();
        assert_eq!(*lock(&done), [(7, 3.5, true), (9, 2.0, false)]);
        let bad = lock(&bad);
        assert_eq!(bad.len(), 1);
        assert_eq!(bad[0].0, 8);
        assert!(!bad[0].1.is_empty());
    }

    #[test]
    fn a_pipeline_that_crashed_once_and_makes_alone_is_not_listed() {
        let done = Mutex::new(Vec::new());
        run_batches(
            &[7, 8, 9],
            1,
            1,
            |rest, _| match rest {
                [7, 8, 9] => fake_child("echo made 7 3.5 1&echo at 8&exit /b 7", Stdio::piped()),
                [8] => fake_child("echo made 8 4.0 0", Stdio::piped()),
                [9] => fake_child("echo made 9 2.0 0", Stdio::piped()),
                _ => panic!("unexpected batch {rest:?}"),
            },
            |n, ms, there| lock(&done).push((n, ms, there)),
            |n, why| panic!("listed {n}: {why}"),
        )
        .unwrap();
        assert_eq!(*lock(&done), [(7, 3.5, true), (8, 4.0, false), (9, 2.0, false)]);
    }

    /// A process that stopped at a pipeline the host refused: that one is
    /// made again alone, the rest in a new process; named as refused if it
    /// never is.
    #[test]
    fn a_refused_pipeline_is_made_again_alone_and_the_rest_go_on() {
        let done = Mutex::new(Vec::new());
        let bad = Mutex::new(Vec::new());
        run_batches(
            &[7, 8, 9, 10],
            1,
            1,
            |rest, _| match rest {
                [7, 8, 9, 10] => fake_child(&format!("echo made 7 3.5 1&echo refused 8&exit /b {REFUSED_EXIT}"), Stdio::piped()),
                [8] => fake_child("echo made 8 4.0 1", Stdio::piped()),
                [9, 10] => fake_child(&format!("echo refused 9&exit /b {REFUSED_EXIT}"), Stdio::piped()),
                [9] => fake_child(&format!("echo refused 9&exit /b {REFUSED_EXIT}"), Stdio::piped()),
                [10] => fake_child("echo made 10 2.0 1", Stdio::piped()),
                _ => panic!("unexpected batch {rest:?}"),
            },
            |n, ms, there| lock(&done).push((n, ms, there)),
            |n, why| lock(&bad).push((n, why)),
        )
        .unwrap();
        assert_eq!(*lock(&done), [(7, 3.5, true), (8, 4.0, true), (10, 2.0, true)]);
        assert_eq!(*lock(&bad), [(9, "refused by the host in a busy process".to_owned())]);
    }

    /// A process of several threads that ends badly: the pipelines it had
    /// begun and not made are each made again alone, the rest in a new
    /// process, and those it made are not made again.
    #[test]
    fn the_pipelines_a_threaded_process_was_making_are_made_again_alone() {
        let done = Mutex::new(Vec::new());
        let bad = Mutex::new(Vec::new());
        let starts = Mutex::new(Vec::new());
        run_batches(
            &[7, 8, 9, 10, 11],
            1,
            3,
            |rest, threads| {
                lock(&starts).push((rest.to_vec(), threads));
                match rest {
                    [7, 8, 9, 10, 11] => {
                        fake_child("echo at 7&echo at 8&echo at 9&echo made 8 1.0 1&echo at 10&exit /b 7", Stdio::piped())
                    }
                    [7] => fake_child("echo at 7&echo made 7 2.0 1", Stdio::piped()),
                    // Crashes alone too, every time.
                    [9] => fake_child("echo at 9&exit /b 7", Stdio::piped()),
                    [10] => fake_child("echo at 10&echo made 10 3.0 1", Stdio::piped()),
                    [11] => fake_child("echo at 11&echo made 11 4.0 1", Stdio::piped()),
                    _ => panic!("unexpected batch {rest:?}"),
                }
            },
            |n, ms, there| lock(&done).push((n, ms, there)),
            |n, why| lock(&bad).push((n, why)),
        )
        .unwrap();
        assert_eq!(*lock(&done), [(8, 1.0, true), (7, 2.0, true), (10, 3.0, true), (11, 4.0, true)]);
        assert_eq!(lock(&bad).iter().map(|b| b.0).collect::<Vec<_>>(), [9]);
        let starts = lock(&starts);
        assert_eq!(starts[0], (vec![7, 8, 9, 10, 11], 3));
        assert!(starts[1..starts.len() - 1].iter().all(|(rest, threads)| rest.len() == 1 && *threads == 1));
        assert_eq!(starts.last().unwrap(), &(vec![11], 3), "the rest in a new process of threads");
    }

    #[test]
    fn processes_keep_to_the_drivers_cache_parts() {
        // Alone: 8 processes, the jobs spread over their threads.
        assert_eq!(processes_and_threads(21, 0, None), Some((8, 3)));
        assert_eq!(processes_and_threads(4, 0, None), Some((4, 1)));
        // Others of this executable hold parts: fewer.
        assert_eq!(processes_and_threads(21, 3, None), Some((6, 4)));
        assert_eq!(processes_and_threads(21, 8, None), Some((1, 21)));
        assert_eq!(processes_and_threads(21, 9, None), None);
        // Asked for: as asked (no more than the jobs).
        assert_eq!(processes_and_threads(21, 9, Some(21)), Some((21, 1)));
        assert_eq!(processes_and_threads(2, 0, Some(5)), Some((2, 1)));
        // NVIDIA does not hit AMD's 10-part DxcCache limit.
        assert_eq!(processes_and_threads_for(21, 9, None, false), Some((8, 3)));
    }

    #[test]
    fn warm_pool_uses_requested_jobs_on_small_tails_and_respects_odd_limits() {
        assert_eq!(WarmPool::new(19, 16, 8).threads, [16]);
        assert_eq!(WarmPool::new(1, 16, 8).threads, [1]);
        assert!(WarmPool::new(0, 16, 8).threads.is_empty());
        let medium = WarmPool::new(300, 16, 8);
        assert_eq!(medium.threads, [6, 5, 5]);
        assert_eq!(medium.batch_size, 100);
        for total in [1, 7, 19, 127, 128, 129, 300, 4_688, 88_568] {
            for requested in 1..=21 {
                for cap in [1, 3, 8] {
                    let pool = WarmPool::new(total, requested, cap);
                    assert_eq!(pool.threads.iter().sum::<usize>(), requested.min(total));
                    assert!(pool.threads.iter().all(|&n| n > 0));
                    assert!(pool.threads.len() <= cap);
                    assert!(total.div_ceil(pool.batch_size) >= pool.threads.len());
                }
            }
        }
    }

    #[test]
    fn startup_failure_preserves_another_workers_completion() {
        // Hold the failed start until its peer has reported the only key in its chunk.
        let keys: Vec<_> = (0..=AT_ONCE).collect();
        let (confirmed, received) = std::sync::mpsc::channel();
        let received = Mutex::new(received);
        let error = run_batches(
            &keys,
            2,
            1,
            |chunk, _| {
                if chunk[0] == 0 {
                    assert_eq!(lock(&received).recv_timeout(Duration::from_secs(5)).unwrap(), AT_ONCE);
                    anyhow::bail!("worker unavailable")
                }
                fake_child(&format!("echo made {AT_ONCE} 1 1"), Stdio::piped())
            },
            |n, _, _| confirmed.send(n).unwrap(),
            |_, _| panic!("unexpected bad pipeline"),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("worker unavailable"));
    }

    #[test]
    fn select_pipelines_skips_current_bad_and_retries_on_again_or_new_fingerprint() {
        let hex_key = |c: char| c.to_string().repeat(32);
        let (k_done, k_bad_current, k_bad_old, k_legacy_bad, k_fresh) = (
            hex_key('0'),
            hex_key('1'),
            hex_key('2'),
            hex_key('3'),
            hex_key('4'),
        );
        let keys = vec![
            k_done.clone(),
            k_bad_current.clone(),
            k_bad_old.clone(),
            k_legacy_bad.clone(),
            k_fresh.clone(),
        ];
        let done = HashSet::from([k_done.as_str()]);
        let early = HashSet::from([k_bad_current.as_str(), k_fresh.as_str()]);
        let current_entry = known::format_bad_entry(&k_bad_current, "1111111111111111", "exit code: 0xc0000005");
        assert_eq!(current_entry.split(' ').next(), Some(k_bad_current.as_str()));
        let old_entry = known::format_bad_entry(&k_bad_old, "0000000000000000", "hung for 180 s");
        let bad_text = format!(
            "# comment\n\
             {current_entry}\n\
             {old_entry}\n\
             {k_legacy_bad} legacy crash\n"
        );
        let bad = known::parse_bad_keys(&bad_text, "1111111111111111");
        assert_eq!(bad, HashSet::from([k_bad_current.clone(), k_legacy_bad]));

        let groups = [[0; 32]; 5];
        let scene = HashSet::new();
        let select = |bad: &HashSet<String>, again, used| {
            select_pipelines_grouped(&keys, &groups, &done, bad, &early, &scene, &[], again, used, None)
        };
        // Early non-done/non-bad first (k_fresh = 4), then stale-fingerprint k_bad_old (2).
        assert_eq!(select(&bad, false, false), vec![4, 2]);
        // --again retries done and bad pipelines (early indices 1, 4 first, then 0, 2, 3).
        assert_eq!(select(&bad, true, false), vec![1, 4, 0, 2, 3]);
        assert_eq!(select(&bad, true, true), vec![1, 4]);
        // Simulating ORLA_WARM_BAD=0 clears bad while still honoring done.
        assert_eq!(
            select(&HashSet::new(), false, false),
            vec![1, 4, 2, 3]
        );
    }

    #[test]
    fn status_counts_match_schedulable_keys_with_overlapping_quarantines() {
        let keys = ["done", "pending", "both", "refused", "skipped", "late", "late-done"];
        let early = HashSet::from(["done", "pending", "both", "refused"]);
        let done = HashSet::from(["done", "late-done", "refused"]);
        let bad = ["both", "skipped", "obsolete"].map(String::from).into_iter().collect();
        let unavailable = ["refused", "both", "obsolete"].map(String::from).into_iter().collect();
        assert_eq!(pipeline_counts(keys.into_iter(), &done, &bad, &unavailable, &early),
            PipelineCounts { used_total: 2, used_missing: 1, known_total: 4, known_missing: 2, unsupported: 2, quarantined: 1 });
    }

    #[test]
    fn select_pipelines_grouped_clusters_shared_shaders_together() {
        let keys = vec![
            "00000000000000000000000000000001".to_owned(),
            "00000000000000000000000000000002".to_owned(),
            "00000000000000000000000000000003".to_owned(),
            "00000000000000000000000000000004".to_owned(),
        ];
        // Pipelines 0 and 3 share shader B; pipelines 1 and 2 share shader A.
        let groups = [[0xbb; 32], [0xaa; 32], [0xaa; 32], [0xbb; 32]];
        let done = HashSet::new();
        let bad = HashSet::new();
        let early = HashSet::new();
        assert_eq!(
            select_pipelines_grouped(&keys, &groups, &done, &bad, &early, &HashSet::new(), &[], false, false, None),
            vec![1, 2, 0, 3]
        );
        let critical = HashSet::from([keys[3].as_str()]);
        assert_eq!(select_pipelines_grouped(&keys, &groups, &done, &bad, &early, &critical, &[], false, false, Some(1)), vec![3]);
    }

    #[test]
    fn first_use_orders_requested_compute_and_graphics_before_grouping_and_limit() {
        let keys = ["legacy", "compute", "graphics", "unseen", "already"].map(String::from);
        let order = ["already", "graphics", "compute"].map(String::from);
        let groups = [[0; 32], [1; 32], [2; 32], [1; 32], [3; 32]];
        let early = early_keys("legacy\n", &order);
        let critical = HashSet::from(["unseen"]);
        let done = HashSet::from(["already"]);
        let bad = HashSet::new();
        let pick = |used, limit| select_pipelines_grouped(&keys, &groups, &done, &bad, &early, &critical, &order, false, used, limit);
        assert_eq!(pick(false, Some(2)), [2, 1]);
        assert_eq!(pick(true, None), [2, 1, 0]);
        assert_eq!(pick(false, None), [2, 1, 3, 0]);
        let legacy = early_keys("legacy\n", &[]);
        assert_eq!(select_pipelines_grouped(&keys, &groups, &done, &bad, &legacy, &critical, &[], false, true, None), [0]);
    }

    #[test]
    fn refused_receipts_are_scoped_and_a_successful_retry_clears_them() {
        let receipts = "old - a\ncurrent - b\ncurrent - c\ncurrent + b\n";
        assert_eq!(read_unavailable(receipts, "current"), HashSet::from(["c".into()]));
        assert!(read_unavailable(receipts, "different").is_empty());
    }

    #[test]
    fn older_mixed_outcome_receipts_revalidate_guessed_success_only_for_source_psos() {
        let log = "fp/kept observed\nfp/kept compute\nfp/host-ok verified\nfp/host-ok compute2\n";
        let sources = HashSet::from(["compute".into(), "compute2".into()]);
        assert_eq!(made_keys(log, "fp", &sources, false), HashSet::from(["observed", "verified", "compute2"]));
    }
}
