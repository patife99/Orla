//! Every pipeline the title has ever created, kept on disk
//! (`ORLA_PIPELINE_BOOK=1`), and their host pipelines made ahead of a run
//! (`orla warm`), so that the driver's own cache on disk has them before
//! a draw asks for one.
//!
//! The title creates 84,000 pipelines while it loads and draws with some
//! 2,000 of them; which ones is known from earlier runs (`library`), and
//! those are made during loading. One met for the first time (a place never
//! seen, or everything after a change of the translator or of the driver) is
//! compiled when a draw wants it. Making all of them in the running title
//! (`ORLA_EARLY_ALL=1`) ended it inside the driver's compiler; made here,
//! a compiler that crashes or hangs ends a child process, costs that pipeline
//! alone and is named in `warm-bad.txt`.
//!
//! Two files beside the library, both only ever added to (a torn end is cut
//! off): `known-shaders.bin` (stage, hash, length, container) and
//! `known-pipelines.bin` (length, then the key, the shaders' stages and
//! hashes, and the graphics state). They hold the title's own code: they stay
//! in the cache folder.

use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCSTR;

use super::Shader;
use super::host::{GraphicsState, HostPipeline};

mod writer;
mod seeds;
mod first_use;
mod recipes;
mod journal;
pub mod list;
use journal::walk_shader_file;
pub use first_use::{begin_first_use, first_use_order};
pub(super) use first_use::record as record_first_use;
pub use seeds::{ComputeSeeds, seed_lengths};

const SHADERS: &str = "known-shaders.bin";
const PIPELINES: &str = "known-pipelines.bin";
/// Compiler crashes and hangs recorded by `orla warm` and the runtime guard.
pub const WARM_BAD_FILE: &str = "warm-bad.txt";
/// Stages by their number in the files.
const STAGES: [&str; 8] =
    ["vertex", "pixel", "domain", "hull", "geometry", "compute", "amplification", "mesh"];

/// `ORLA_PIPELINE_BOOK=1`: the pipelines the title creates are kept.
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ORLA_PIPELINE_BOOK").is_some_and(|v| v == "1"))
}

struct Book {
    dir: PathBuf,
    journal: journal::Journal,
    keys: HashSet<[u8; 16]>,
    shaders: HashSet<[u8; 32]>,
    /// Not yet written: shaders, then pipelines.
    new: [Vec<u8>; 2],
    added: usize,
}

struct Recorder {
    book: Mutex<Book>,
    writer: writer::Writer,
}

static BOOK: OnceLock<Option<Recorder>> = OnceLock::new();

fn book() -> Option<&'static Recorder> {
    BOOK.get_or_init(|| {
        let dir = super::library::folder().filter(|_| on())?;
        let mut journal = journal::Journal::default();
        if let Err(error) = journal.append(&dir, &Default::default()) {
            tracing::warn!(%error, "could not index the pipeline catalogue; keeping new records for retry");
        }
        let keys = journal.pipelines.clone();
        let shaders = journal.shaders.clone();
        tracing::info!(pipelines = keys.len(), shaders = shaders.len(), "title pipelines known from earlier runs");
        Some(Recorder {
            writer: writer::Writer::start(flush).ok()?,
            book: Mutex::new(Book { dir, journal, keys, shaders, new: Default::default(), added: 0 }),
        })
    })
    .as_ref()
}

/// The title created a pipeline.
pub(super) fn note(key: &str, shaders: &[Arc<Shader>], graphics: Option<&GraphicsState>) {
    let Some(recorder) = book() else { return };
    let id = key_bytes(key);
    let mut book = recorder.book.lock().unwrap_or_else(|e| e.into_inner());
    if shaders.is_empty() || !book.keys.insert(id) {
        return;
    }
    let mut entry = id.to_vec();
    entry.push(shaders.len() as u8);
    for s in shaders {
        let hash = *blake3::hash(&s.container).as_bytes();
        let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u8;
        entry.push(stage);
        entry.extend(hash);
        if book.shaders.insert(hash) {
            let new = &mut book.new[0];
            new.push(stage);
            new.extend(hash);
            new.extend((s.container.len() as u32).to_le_bytes());
            new.extend(&s.container);
        }
    }
    entry.push(u8::from(graphics.is_some()));
    if let Some(g) = graphics {
        g.put(&mut entry);
    }
    book.new[1].extend((entry.len() as u32).to_le_bytes());
    book.new[1].extend(entry);
    book.added += 1;
    drop(book);
    if orla_core::session::enabled() {
        orla_core::session::discovery(orla_core::discovery::Discovery {
            kind: "pipeline",
            id: key.to_owned(),
            fingerprint: fingerprint(),
            origin: "title_pipeline_creation",
            state: "recipe_queued_for_persistence",
            details: format!("shaders={shaders:?}; graphics={}; recipe=known-pipelines.bin; shader_containers=known-shaders.bin", graphics.is_some()),
        });
    }
}

fn key_bytes(key: &str) -> [u8; 16] {
    std::array::from_fn(|i| u8::from_str_radix(&key[2*i..2*i+2], 16).expect("internal pipeline key"))
}

/// Appends pipelines noted since the last successful write, if the book is active.
pub fn flush() {
    if let Some(Some(recorder)) = BOOK.get() {
        flush_book(&recorder.book);
    }
    first_use::flush();
}

/// Gives the existing writer a short chance to save after the fatal GPU report.
pub fn flush_on_gpu_failure() {
    if let Some(Some(recorder)) = BOOK.get() {
        recorder.writer.request_flush(std::time::Duration::from_millis(250));
    }
}

fn flush_book(book: &Mutex<Book>) {
    // The timer and shutdown may both flush. Keep their writes in order while
    // allowing the title to note more pipelines during disk I/O.
    static WRITER: Mutex<()> = Mutex::new(());
    let _writer = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    let (dir, mut journal, new, added) = {
        let mut book = book.lock().unwrap_or_else(|e| e.into_inner());
        if book.added == 0 { return; }
        (book.dir.clone(), std::mem::take(&mut book.journal),
            std::mem::take(&mut book.new), std::mem::take(&mut book.added))
    };
    let written = journal.append(&dir, &new);
    let mut book = book.lock().unwrap_or_else(|e| e.into_inner());
    book.journal = journal;
    if let Err(error) = written {
        for (mut older, newer) in new.into_iter().zip(&mut book.new) {
            older.append(newer);
            *newer = older;
        }
        book.added += added;
        drop(book);
        tracing::warn!(%error, "keeping complete pipeline records for retry");
        return;
    }
    drop(book);
    tracing::info!(pipelines = added, "title pipelines written down");
}

fn walk_pipelines(dir: &Path, mut f: impl FnMut(usize, &[u8])) -> std::io::Result<u64> {
    let bytes = recipes::read(dir)?;
    let mut n = 0;
    Ok(recipes::walk(&bytes, |range| {
        f(n, &bytes[range]);
        n += 1;
    }) as u64)
}

/// How many pipelines are known in `dir`.
pub fn count(dir: &Path) -> usize {
    let mut n = 0;
    if let Err(error) = walk_pipelines(dir, |_, _| n += 1) {
        tracing::warn!(%error, "could not count known pipelines");
    }
    n
}

/// The key of each pipeline known in `dir`, as the early list has it.
pub fn keys(dir: &Path) -> Vec<String> {
    let mut all = Vec::new();
    if let Err(error) = walk_pipelines(dir, |_, e| {
        all.push(key_hex(e.get(..16).unwrap_or_default()));
    }) { tracing::warn!(%error, "could not list known pipelines"); }
    all
}

fn key_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(2 * bytes.len());
    for &b in bytes {
        text.push(char::from(DIGITS[usize::from(b >> 4)]));
        text.push(char::from(DIGITS[usize::from(b & 15)]));
    }
    text
}

/// Priority order when choosing a pipeline's primary shader for grouping:
/// heavier stages (pixel, compute, mesh) dominate DXIL -> ISA compile time,
/// so grouping state variants by their primary shader lets the first variant
/// warm the driver's per-shader ISA cache for every variant after it.
fn stage_group_rank(stage_idx: u8) -> u8 {
    match stage_idx {
        1 => 6, // pixel
        5 => 5, // compute
        7 => 4, // mesh
        4 => 3, // geometry
        6 => 2, // amplification
        0 => 1, // vertex
        _ => 0,
    }
}

/// Original single-journal query.
pub fn keys_with_groups(dir: &Path) -> Vec<(String, [u8; 32])> {
    warm_keys(dir, None).into_iter().map(|(key, group, _)| (key, group)).collect()
}

/// Key, dominant shader and whether the entry produces a known scene input.
pub fn warm_keys(dir: &Path, seed: Option<&Path>) -> Vec<(String, [u8; 32], bool)> {
    try_warm_keys(dir, seed).unwrap_or_else(|error| {
        tracing::warn!(%error, "unable to read pipeline recipes");
        Vec::new()
    })
}

/// The launcher must distinguish an unreadable cache from an empty one.
pub fn try_warm_keys(dir: &Path, seed: Option<&Path>) -> std::io::Result<Vec<(String, [u8; 32], bool)>> {
    let recipes = recipes::Recipes::open(dir, seed)?;
    Ok(recipes.iter().map(|e| {
        let key = key_hex(&e[..16]);
        let mut best_hash = [0u8; 32];
        let mut best_rank = 0u8;
        if let Some(mut rest) = e.get(16..)
            && let Some((&count, after)) = rest.split_first()
        {
            rest = after;
            for i in 0..count {
                let Some((head, after)) = rest.split_first_chunk::<33>() else { break };
                rest = after;
                let rank = stage_group_rank(head[0]);
                if i == 0 || rank > best_rank {
                    best_rank = rank;
                    best_hash.copy_from_slice(&head[1..]);
                }
            }
        }
        let short = blake3::Hash::from_bytes(best_hash).to_hex();
        let scene_input = (best_rank == stage_group_rank(5) && super::make::scene_compute(&short[..16]))
            || (best_rank == stage_group_rank(1) && crate::draw::BAKE_PIXEL_SHADERS.contains(&&short[..16]));
        (key, best_hash, scene_input)
    }).collect())
}

/// A driver release can serve several GPU models. A warm receipt made on one
/// model cannot certify the other, even if both report identical wave capabilities.
pub fn fingerprint() -> String {
    static ADAPTER: OnceLock<(Option<(u32, u32)>, i64)> = OnceLock::new();
    let adapter = crate::host::host().map(|host| {
        *ADAPTER.get_or_init(|| (super::library::current_adapter_ids(), host.driver()))
    });
    pipeline_fingerprint(&crate::shader_cache::translation(), adapter)
}

fn pipeline_fingerprint(translation: &[u8; 32], adapter: Option<(Option<(u32, u32)>, i64)>) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"Orla host pipeline cache v4: persistent linked mesh outputs");
    h.update(translation);
    if let Some((ids, driver)) = adapter {
        h.update(&driver.to_le_bytes());
        if let Some((vendor, device)) = ids {
            h.update(&vendor.to_le_bytes());
            h.update(&device.to_le_bytes());
        }
    }
    h.finalize().to_hex()[..16].to_owned()
}

/// Whether `warm-bad.txt` is ignored (`ORLA_WARM_BAD=0`).
pub fn bad_list_disabled() -> bool {
    std::env::var_os("ORLA_WARM_BAD").is_some_and(|v| v == "0")
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Formats a `warm-bad.txt` entry with the pipeline key in column one (so
/// older binaries still quarantine the key) and a tagged fingerprint so
/// driver or translator updates retry it automatically.
pub fn format_bad_entry(key: &str, fingerprint: &str, reason: &str) -> String {
    if reason.is_empty() {
        format!("{key} fp={fingerprint}")
    } else {
        format!("{key} fp={fingerprint} {reason}")
    }
}

/// Pipeline keys from `warm-bad.txt` that apply to `fingerprint`.
///
/// Blank lines and `#` comments are ignored. Entries tagged with a
/// fingerprint (`<key> fp=<16-hex-fingerprint> ...`, or
/// `<16-hex-fingerprint> <32-hex-key> ...`) apply only when their
/// fingerprint matches `fingerprint`, so a driver or translator update
/// automatically retries them. Legacy or manually added bare-key lines
/// (`<key> ...`) continue to apply regardless of fingerprint.
pub fn parse_bad_keys(text: &str, fingerprint: &str) -> HashSet<String> {
    let mut keys = HashSet::new();
    for line in text.lines() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        if let Some(second) = parts.next() {
            if let Some(fp) = second.strip_prefix("fp=")
                && is_hex(fp, 16)
            {
                if fp == fingerprint {
                    keys.insert(first.to_owned());
                }
                continue;
            }
            if is_hex(first, 16) && is_hex(second, 32) {
                if first == fingerprint {
                    keys.insert(second.to_owned());
                }
                continue;
            }
        }
        keys.insert(first.to_owned());
    }
    keys
}

/// The translations of earlier runs are in `dir` (the pipeline library is
/// not used unless [`use_library`] is also called).
pub fn use_translations(dir: PathBuf) {
    crate::shader_cache::use_shader_cache(dir);
}

/// Enables `ID3D12PipelineLibrary1` persistence in a warm worker so compiled
/// PSOs are written directly into `host-pipelines*.bin` (used on NVIDIA where
/// the library stores compiled SASS directly).
pub fn use_library(dir: PathBuf) {
    super::library::use_pipeline_cache(dir);
}

/// Whether a live host D3D12 device is available (false if `ORLA_D3D12_ADAPTER`
/// matched no installed GPU or D3D12 initialization failed).
pub fn has_host_device() -> bool {
    crate::host::host().is_some()
}

/// Pre-populates `static-samplers.txt` from all shaders currently in
/// `shaders-pack.bin` (NVIDIA `ORLA_SAMPLER_ORDER` only) before warm
/// workers launch so their very first `samplers::prime()` primes every static
/// sampler in deterministic order and every PSO can be stored in the library.
pub fn seed_static_samplers() {
    if !super::samplers::on() {
        return;
    }
    let list = crate::shader_cache::collect_packed_static_samplers();
    if !list.is_empty() {
        super::samplers::know(&list);
    }
}

/// Flushes the pipeline library if enabled via [`use_library`].
pub fn save_library() {
    super::library::save(true);
}

/// Current process working-set size in bytes (0 if unavailable). Used by
/// persistent warm workers to recycle cleanly before compiler memory grows
/// unbounded across tens of thousands of pipelines.
pub fn process_rss_bytes() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: `PROCESS_MEMORY_COUNTERS` is a plain C struct where all-zero bits are valid.
    let mut pmc: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: valid struct with `cb` initialized, querying current process.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
    if ok != 0 { pmc.WorkingSetSize as u64 } else { 0 }
}

/// The parts AMD's driver (RX 9070 XT, 32.0.32029) keeps its disk cache of
/// compiled pipelines in, for each executable (by its file name, under
/// `%LOCALAPPDATA%\AMD\DxcCache`, `<name hash>.<…>.<n>.parc`, n = 0 to 9).
/// A process takes the first part no other process holds and keeps it while
/// it lives; it reads all ten. The eleventh process of one executable at a
/// time gets a cache of other names (another second word in the file
/// names), which no process that has one of the ten reads, and it does not
/// read the ten: it compiles every pipeline, and what it compiles is compiled
/// again by the runs. Measured (2026-11-27): eleven processes
/// of one executable holding the cache and a twelfth started beside them,
/// each compiling a pipeline of its own (500 to 800 ms); afterwards, alone,
/// the first ten's came from the cache in 0.6 ms, the eleventh's and the
/// twelfth's were compiled again (680 and 780 ms); and an eleventh process
/// beside ten compiled one the ten parts held (560 ms, against 0.6 alone). A warm of 21 processes
/// left 4.5 GB in such a cache beside the 9.6 GB of the ten parts, and 20 of
/// 117 pipelines the runs had found slow (outside the early list) were
/// compiled again in a process of its own (0.2 to 3.9 s each), against 2
/// of 297 at random.
pub const DRIVER_CACHE_PARTS: usize = 10;

/// How many other processes of this executable (by file name) run now:
/// each holds one of the driver's cache parts ([`DRIVER_CACHE_PARTS`]).
pub fn others_of_this_executable() -> usize {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    let Some(name) = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
    else {
        return 0;
    };
    let me = std::process::id();
    let mut count = 0;
    // SAFETY: a snapshot we close; entries of the size the calls ask for.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return 0;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            let exe = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
            if exe == name && entry.th32ProcessID != me {
                count += 1;
            }
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    count
}

/// Long-lived in-process warm session: indexes `known-shaders.bin` and
/// `known-pipelines.bin` ONCE and keeps translated DXIL shaders + root
/// signatures warm in RAM across all batches, eliminating per-batch process
/// respawns, full-file rescans, and 400 ms driver cache open stalls.
pub struct WarmWorker {
    places: HashMap<[u8; 32], (usize, u64, u32)>,
    shader_files: Vec<std::fs::File>,
    pipelines: recipes::Recipes,
    shaders: Mutex<HashMap<[u8; 32], Arc<Shader>>>,
    warmed: std::sync::atomic::AtomicBool,
}

impl WarmWorker {
    pub fn open(dir: &Path) -> Option<Self> { Self::open_catalogues(dir, None) }

    pub fn open_catalogues(dir: &Path, seed: Option<&Path>) -> Option<Self> {
        fault_log::start();
        let mut places = HashMap::new();
        let mut shader_files = Vec::new();
        for book in seed.into_iter().chain([dir]) {
            let file = match std::fs::File::open(book.join(SHADERS)) {
                Ok(file) => file,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    tracing::warn!(%error, path = %book.display(), "unable to open warm worker shaders");
                    return None;
                }
            };
            let index = shader_files.len();
            walk_shader_file(&file, |_, hash, at, len| {
                places.entry(hash).or_insert((index, at, len));
            }).inspect_err(|error| {
                tracing::warn!(%error, path = %book.display(), "unable to index warm worker shaders");
            }).ok()?;
            shader_files.push(file);
        }
        if shader_files.is_empty() { return None; }
        let pipelines = recipes::Recipes::open(dir, seed).inspect_err(|error| {
            tracing::warn!(%error, "unable to open warm worker pipeline catalogue");
        }).ok()?;
        super::mesh_link::use_folder(dir);
        Some(Self {
            places,
            shader_files,
            pipelines,
            shaders: Mutex::new(HashMap::new()),
            warmed: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn load_shader(&self, stage: &'static str, hash: &[u8; 32]) -> Option<Arc<Shader>> {
        use std::os::windows::fs::FileExt;
        if let Some(s) = self.shaders.lock().unwrap_or_else(|e| e.into_inner()).get(hash) {
            return Some(s.clone());
        }
        let &(file, at, len) = self.places.get(hash)?;
        let mut bytes = vec![0; len as usize];
        let mut done = 0;
        while done < bytes.len() {
            match self.shader_files[file].seek_read(&mut bytes[done..], at + done as u64) {
                Ok(0) | Err(_) => return None,
                Ok(n) => done += n,
            }
        }
        if blake3::hash(&bytes).as_bytes() != hash { return None; }
        let s = super::shader(stage, &bytes);
        self.shaders.lock().unwrap_or_else(|e| e.into_inner()).insert(*hash, s.clone());
        Some(s)
    }

    /// A worker whose local files disappeared or changed must not acknowledge
    /// a batch it cannot locate in its pinned recipe snapshot.
    pub fn has_recipes(&self, which: &[usize]) -> bool {
        which.iter().all(|&index| self.pipelines.get(index).is_some())
    }

    /// Compiles `which` on `threads` threads using the shared in-memory shader
    /// and pipeline tables. Returns indices refused by the host driver mid-batch.
    pub fn make_batch(
        &self,
        which: &[usize],
        threads: usize,
        each: impl FnMut(usize, Option<(f64, bool)>) + Send,
    ) -> Vec<usize> {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let each = Mutex::new(each);
        let tell = |n: usize, came: Option<(f64, bool)>| (each.lock().unwrap_or_else(|e| e.into_inner()))(n, came);
        let next = AtomicUsize::new(0);
        let stop = AtomicBool::new(false);
        let refused = Mutex::new(Vec::new());
        let shader_fn = |stage: &'static str, hash: &[u8; 32]| self.load_shader(stage, hash);
        let work = |one: bool| {
            while !stop.load(Ordering::Relaxed) {
                let at = next.fetch_add(1, Ordering::Relaxed);
                let Some(&n) = which.get(at) else { return };
                let Some(entry) = self.pipelines.get(n) else { continue };
                tell(n, None);
                fault_log::making(n);
                let began = std::time::Instant::now();
                let parsed = parse(entry, &shader_fn);
                let made = parsed.as_ref().and_then(|(shaders, g)| HostPipeline::new(shaders, g.as_deref())).is_some();
                if !made {
                    // Only treat failures as a driver refusal (which tears down the
                    // busy worker and isolates the pipeline) when every shader actually
                    // translated — untranslatable shaders should never kill a persistent worker.
                    let all_translated = parsed
                        .as_ref()
                        .is_some_and(|(shaders, _)| shaders.iter().all(|s| s.translated().is_some()));
                    if all_translated {
                        fault_log::refused(n);
                        if at + 1 < which.len() || threads > 1 {
                            stop.store(true, Ordering::Relaxed);
                            refused.lock().unwrap_or_else(|e| e.into_inner()).push(n);
                            return;
                        }
                    }
                }
                tell(n, Some((began.elapsed().as_secs_f64() * 1e3, made)));
                if one {
                    return;
                }
            }
        };
        let threads = threads.clamp(1, which.len().max(1));
        if threads == 1 {
            work(false);
        } else {
            // Only the very first pipeline of this worker process opens the
            // driver cache (~400 ms); subsequent batches go straight to full
            // multithreading with zero startup stall.
            if !self.warmed.swap(true, Ordering::Relaxed) {
                work(true);
            }
            std::thread::scope(|s| {
                for _ in 0..threads {
                    s.spawn(|| work(false));
                }
            });
        }
        refused.into_inner().unwrap_or_else(|e| e.into_inner())
    }
}

/// Makes the host pipelines of those of `which` (numbers in the file) on
/// `threads` threads, and lets each go again: the driver's cache on disk
/// keeps them. `each` is told the number before, and what came of it after:
/// milliseconds and whether there is one (from any of the threads, one at a
/// time).
///
/// Returns the numbers of pipelines the host refused while others were still
/// to come, at which the threads stopped (each finishing the one it was
/// making) without telling `each` how they went: in many processes at once,
/// AMD's driver (RX 9070 XT, 32.0.32029) refuses some pipelines it makes
/// alone, now with "out of memory", now with its device removed, after
/// which it refuses every one (44 of 10,000 in one warm, at 21 processes;
/// all 10 tried alone were made). The caller makes them again alone and the
/// rest in a process of their own.
pub fn make(
    dir: &Path,
    which: &[usize],
    threads: usize,
    each: impl FnMut(usize, Option<(f64, bool)>) + Send,
) -> Vec<usize> {
    make_from_catalogues(dir, None, which, threads, each)
}

pub fn make_from_catalogues(
    dir: &Path,
    seed: Option<&Path>,
    which: &[usize],
    threads: usize,
    each: impl FnMut(usize, Option<(f64, bool)>) + Send,
) -> Vec<usize> {
    let Some(worker) = WarmWorker::open_catalogues(dir, seed) else {
        return Vec::new();
    };
    worker.make_batch(which, threads, each)
}

#[allow(clippy::type_complexity)]
fn parse(
    entry: &[u8],
    shader: &impl Fn(&'static str, &[u8; 32]) -> Option<Arc<Shader>>,
) -> Option<(Vec<Arc<Shader>>, Option<Box<GraphicsState>>)> {
    let mut rest = entry.get(16..)?;
    let (&count, after) = rest.split_first()?;
    rest = after;
    let mut shaders = Vec::new();
    for _ in 0..count {
        let (head, after) = rest.split_first_chunk::<33>()?;
        rest = after;
        let mut hash = [0; 32];
        hash.copy_from_slice(&head[1..]);
        shaders.push(shader(STAGES.get(usize::from(head[0]))?, &hash)?);
    }
    let (&graphics, rest) = rest.split_first()?;
    let g = match graphics {
        0 => None,
        _ => Some(Box::new(GraphicsState::get(rest)?.with_targets(crate::resource::target_format))),
    };
    Some((shaders, g))
}

/// Calls `$f` with each number of a graphics state but its input elements',
/// as a place of 32 bits, in one order.
macro_rules! numbers {
    ($g:expr, $f:ident) => {{
        $f!($g.blend.AlphaToCoverageEnable.0);
        $f!($g.blend.IndependentBlendEnable.0);
        for t in &mut $g.blend.RenderTarget {
            $f!(t.BlendEnable.0);
            $f!(t.LogicOpEnable.0);
            $f!(t.SrcBlend.0);
            $f!(t.DestBlend.0);
            $f!(t.BlendOp.0);
            $f!(t.SrcBlendAlpha.0);
            $f!(t.DestBlendAlpha.0);
            $f!(t.BlendOpAlpha.0);
            $f!(t.LogicOp.0);
            $f!(t.RenderTargetWriteMask);
        }
        $f!($g.sample_mask);
        $f!($g.rasterizer.FillMode.0);
        $f!($g.rasterizer.CullMode.0);
        $f!($g.rasterizer.FrontCounterClockwise.0);
        $f!($g.rasterizer.DepthBias);
        $f!($g.rasterizer.DepthClipEnable.0);
        $f!($g.rasterizer.MultisampleEnable.0);
        $f!($g.rasterizer.AntialiasedLineEnable.0);
        $f!($g.rasterizer.ForcedSampleCount);
        $f!($g.rasterizer.ConservativeRaster.0);
        $f!($g.depth.DepthEnable.0);
        $f!($g.depth.DepthWriteMask.0);
        $f!($g.depth.DepthFunc.0);
        $f!($g.depth.StencilEnable.0);
        $f!($g.depth.StencilReadMask);
        $f!($g.depth.StencilWriteMask);
        for face in [&mut $g.depth.FrontFace, &mut $g.depth.BackFace] {
            $f!(face.StencilFailOp.0);
            $f!(face.StencilDepthFailOp.0);
            $f!(face.StencilPassOp.0);
            $f!(face.StencilFunc.0);
        }
        $f!($g.strip_cut.0);
        $f!($g.topology.0);
        $f!($g.targets.NumRenderTargets);
        for format in &mut $g.targets.RTFormats {
            $f!(format.0);
        }
        $f!($g.depth_format.0);
        $f!($g.samples.Count);
        $f!($g.samples.Quality);
    }};
}

impl GraphicsState {
    /// The state with each render target format passed through `map` (the
    /// stand-ins a host that refuses a format builds with).
    fn with_targets(&self, map: impl Fn(u32) -> u32) -> GraphicsState {
        let mut g = self.clone();
        for f in &mut g.targets.RTFormats {
            f.0 = map(f.0 as u32) as i32;
        }
        g
    }

    /// The state as bytes.
    fn put(&self, out: &mut Vec<u8>) {
        out.push(u8::from(self.depth_bounds));
        for f in [self.rasterizer.DepthBiasClamp, self.rasterizer.SlopeScaledDepthBias] {
            out.extend(f.to_le_bytes());
        }
        let mut plain = GraphicsState {
            blend: self.blend,
            sample_mask: self.sample_mask,
            rasterizer: self.rasterizer,
            depth: self.depth,
            strip_cut: self.strip_cut,
            topology: self.topology,
            targets: self.targets,
            depth_format: self.depth_format,
            samples: self.samples,
            ..Default::default()
        };
        macro_rules! write {
            ($x:expr) => {
                out.extend(($x as u32).to_le_bytes())
            };
        }
        numbers!(plain, write);
        out.push(self.inputs.len() as u8);
        for (e, name) in self.inputs.iter().zip(&self.names) {
            let name = name.as_bytes();
            out.push(name.len() as u8);
            out.extend(name);
            for v in [
                e.SemanticIndex,
                e.Format.0 as u32,
                e.InputSlot,
                e.AlignedByteOffset,
                e.InputSlotClass.0 as u32,
                e.InstanceDataStepRate,
            ] {
                out.extend(v.to_le_bytes());
            }
        }
    }

    fn get(bytes: &[u8]) -> Option<GraphicsState> {
        let mut g = GraphicsState::default();
        let (&bounds, mut rest) = bytes.split_first()?;
        g.depth_bounds = bounds != 0;
        let mut next = || {
            let (head, after) = rest.split_first_chunk::<4>()?;
            rest = after;
            Some(u32::from_le_bytes(*head))
        };
        g.rasterizer.DepthBiasClamp = f32::from_bits(next()?);
        g.rasterizer.SlopeScaledDepthBias = f32::from_bits(next()?);
        macro_rules! read {
            ($x:expr) => {
                $x = next()? as _
            };
        }
        numbers!(g, read);
        let (&count, mut rest) = rest.split_first()?;
        let mut elements = Vec::new();
        for _ in 0..count {
            let (&len, after) = rest.split_first()?;
            let (name, after) = after.split_at_checked(usize::from(len))?;
            let (numbers, after) = after.split_first_chunk::<24>()?;
            rest = after;
            let mut v = [0u32; 6];
            for (v, &b) in v.iter_mut().zip(numbers.as_chunks::<4>().0) {
                *v = u32::from_le_bytes(b);
            }
            elements.push((CString::new(name).ok()?, v));
        }
        g.names = elements.iter().map(|e| e.0.clone()).collect();
        g.inputs = g
            .names
            .iter()
            .zip(&elements)
            .map(|(name, (_, v))| D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(name.as_ptr().cast()),
                SemanticIndex: v[0],
                Format: DXGI_FORMAT(v[1] as i32),
                InputSlot: v[2],
                AlignedByteOffset: v[3],
                InputSlotClass: D3D12_INPUT_CLASSIFICATION(v[4] as i32),
                InstanceDataStepRate: v[5],
            })
            .collect();
        Some(g)
    }
}

/// Diagnostics of `orla warm`'s processes (`ORLA_WARM_FAULTS=<file>`):
/// an access violation in one appends a line to the file before the process
/// ends as it would anyway: the pipeline being made and how many came before
/// it in this process, the time since the process began making them, whether
/// the faulting thread is the one making them, the fault address and the
/// instruction's module and offset.
mod fault_log {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
    use std::time::Instant;

    static FILE: OnceLock<std::path::PathBuf> = OnceLock::new();
    static BEGAN: OnceLock<Instant> = OnceLock::new();
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    /// The threads making pipelines and the pipeline each is making.
    static MAKERS: [(AtomicU32, AtomicUsize); 64] = [const { (AtomicU32::new(0), AtomicUsize::new(usize::MAX)) }; 64];

    pub(super) fn start() {
        use windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler;
        let Some(path) = std::env::var_os("ORLA_WARM_FAULTS") else { return };
        if FILE.set(path.into()).is_err() {
            return;
        }
        let _ = BEGAN.set(Instant::now());
        // SAFETY: a handler that lives as long as the process.
        unsafe { AddVectoredExceptionHandler(1, Some(fault)) };
    }

    /// The pipeline thread `thread` is making, if it makes them.
    fn made_by(thread: u32) -> Option<usize> {
        MAKERS
            .iter()
            .find(|(t, _)| t.load(Ordering::Relaxed) == thread)
            .map(|(_, n)| n.load(Ordering::Relaxed))
    }

    /// Pipeline `n` has no host pipeline (the reason is in the process's log).
    pub(super) fn refused(n: usize) {
        if let Some(path) = FILE.get() {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(f, "pipeline {n}: no host pipeline");
            }
        }
    }

    pub(super) fn making(n: usize) {
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        if FILE.get().is_some() {
            // SAFETY: a plain query.
            let thread = unsafe { GetCurrentThreadId() };
            let slot = MAKERS.iter().find(|(t, _)| t.load(Ordering::Relaxed) == thread).or_else(|| {
                MAKERS
                    .iter()
                    .find(|(t, _)| t.compare_exchange(0, thread, Ordering::Relaxed, Ordering::Relaxed).is_ok())
            });
            if let Some((_, making)) = slot {
                making.store(n, Ordering::Relaxed);
            }
            COUNT.fetch_add(1, Ordering::Relaxed);
        }
    }

    unsafe extern "system" fn fault(info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
        use windows_sys::Win32::System::LibraryLoader::{
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
            GetModuleHandleExW,
        };
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        const ACCESS_VIOLATION: i32 = 0xc000_0005_u32 as i32;
        // SAFETY: the system passes a live record and context.
        let (record, rip) = unsafe { (&*(*info).ExceptionRecord, (*(*info).ContextRecord).Rip) };
        if record.ExceptionCode != ACCESS_VIOLATION {
            return 0;
        }
        let mut module = std::ptr::null_mut();
        let mut name = [0u16; 260];
        // SAFETY: looks up the module holding the address, no reference; room for the name.
        let place = unsafe {
            if GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                rip as *const u16,
                &mut module,
            ) != 0
            {
                let len = GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) as usize;
                let file = String::from_utf16_lossy(&name[..len]);
                let file = file.rsplit('\\').next().unwrap_or_default().to_owned();
                format!("{file}+{:#x}", rip as usize - module as usize)
            } else {
                format!("{rip:#x}")
            }
        };
        // SAFETY: a plain query.
        let thread = unsafe { GetCurrentThreadId() };
        let making = made_by(thread);
        let line = format!(
            "pipeline {} (number {} in this process) at {:.0} ms: thread {} ({}, library call {}), {} address {:#x}, at {place}\n",
            making.map_or_else(|| "unknown".to_owned(), |n| n.to_string()),
            COUNT.load(Ordering::Relaxed),
            BEGAN.get().map_or(0.0, |b| b.elapsed().as_secs_f64() * 1e3),
            thread,
            if making.is_some() { "one making pipelines" } else { "another" },
            super::super::library::call_of(thread).unwrap_or("none"),
            if record.ExceptionInformation[0] == 0 { "reading" } else { "writing" },
            record.ExceptionInformation[1],
        );
        if let Some(path) = FILE.get() {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = f.write_all(line.as_bytes());
            }
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warm_receipts_are_specific_to_adapter_driver_and_translation() {
        let key = |device, driver| pipeline_fingerprint(&[1; 32], Some((Some((0x1002, device)), driver)));
        assert_ne!(key(0x7550, 31), key(0x744c, 31));
        assert_ne!(key(0x7550, 31), key(0x7550, 32));
        let adapter = Some((Some((0x1002, 0x7550)), 31));
        assert_ne!(pipeline_fingerprint(&[1; 32], adapter), pipeline_fingerprint(&[2; 32], adapter));
        assert_ne!(pipeline_fingerprint(&[1; 32], None), pipeline_fingerprint(&[1; 32], Some((None, 0))));
    }

    #[test]
    fn failed_open_retries_before_later_records() {
        for blocked in [SHADERS, PIPELINES] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let first = journal::tests::records(1);
            let second = journal::tests::records(2);
            let book = Mutex::new(Book {
                dir: dir.into(), journal: Default::default(), keys: Default::default(),
                shaders: Default::default(), new: first.clone(), added: 1,
            });
            std::fs::create_dir(dir.join(blocked)).unwrap();
            flush_book(&book);
            std::fs::remove_dir(dir.join(blocked)).unwrap();
            {
                let mut b = book.lock().unwrap();
                assert_eq!(b.added, 1);
                assert_eq!(b.new, first);
                for (queue, bytes) in b.new.iter_mut().zip(&second) { queue.extend(bytes); }
                b.added += 1;
            }
            flush_book(&book);
            flush_book(&book);
            for (i, name) in [SHADERS, PIPELINES].iter().enumerate() {
                assert_eq!(std::fs::read(dir.join(name)).unwrap(), [first[i].as_slice(), &second[i]].concat());
            }
            assert_eq!(book.lock().unwrap().added, 0);
        }
    }

    #[test]
    fn a_state_comes_back_as_it_was() {
        let mut g = GraphicsState { sample_mask: 7, depth_bounds: true, ..Default::default() };
        g.rasterizer.DepthBias = -3;
        g.rasterizer.SlopeScaledDepthBias = 1.25;
        g.blend.RenderTarget[3].RenderTargetWriteMask = 5;
        g.depth.StencilReadMask = 9;
        g.targets.NumRenderTargets = 2;
        g.targets.RTFormats[1] = DXGI_FORMAT_R8_UNORM;
        g.depth_format = DXGI_FORMAT_D32_FLOAT;
        g.names = vec![CString::new("POSITION").unwrap(), CString::new("T").unwrap()];
        g.inputs = g
            .names
            .iter()
            .enumerate()
            .map(|(n, name)| D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(name.as_ptr().cast()),
                SemanticIndex: n as u32,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 2,
                AlignedByteOffset: D3D12_APPEND_ALIGNED_ELEMENT,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA,
                InstanceDataStepRate: 4,
            })
            .collect();
        let mut bytes = Vec::new();
        g.put(&mut bytes);
        let back = GraphicsState::get(&bytes).expect("whole");
        assert_eq!(back.describe(), g.describe());
        assert!(GraphicsState::get(&bytes[..bytes.len() - 1]).is_none());
        assert!(GraphicsState::get(&bytes[..9]).is_none());
    }

    fn input_state() -> GraphicsState {
        let mut g = GraphicsState::default();
        g.names = vec![CString::new("POSITION").unwrap()];
        g.inputs = vec![D3D12_INPUT_ELEMENT_DESC {
            SemanticName: PCSTR(g.names[0].as_ptr().cast()),
            Format: DXGI_FORMAT_R32G32_FLOAT,
            AlignedByteOffset: D3D12_APPEND_ALIGNED_ELEMENT,
            ..Default::default()
        }];
        g
    }

    fn bytes_of(g: &GraphicsState) -> Vec<u8> {
        let mut bytes = Vec::new();
        g.put(&mut bytes);
        bytes
    }

    #[test]
    fn graphics_state_bytes_round_trip() {
        let bytes = bytes_of(&input_state());
        let back = GraphicsState::get(&bytes).expect("whole");
        assert_eq!(bytes_of(&back), bytes);
        // The reader ignores what follows a state: the list checks the round trip itself.
        let mut longer = bytes.clone();
        longer.push(9);
        let back = GraphicsState::get(&longer).expect("trailing bytes are not seen");
        assert_eq!(bytes_of(&back), bytes);
    }

    #[test]
    fn warm_parse_maps_target_formats_to_host_stand_ins() {
        let stand_in = |f: u32| match f {
            86 | 115 => 28,
            67 => 10,
            f => f,
        };
        let mut g = input_state();
        for (slot, format) in g.targets.RTFormats.iter_mut().zip([86, 115, 67, 28]) {
            *slot = DXGI_FORMAT(format);
        }
        let mapped = g.with_targets(stand_in);
        let formats: Vec<i32> = mapped.targets.RTFormats.iter().map(|f| f.0).collect();
        assert_eq!(formats[..4], [28, 28, 10, 28]);
        assert_eq!(bytes_of(&mapped.with_targets(stand_in)), bytes_of(&mapped));
        let (a, b) = (bytes_of(&g), bytes_of(&mapped));
        let differing = a.iter().zip(&b).filter(|(x, y)| x != y).count();
        assert!(differing > 0 && differing <= 3, "only the target format bytes change");
        // parse() applies the host's own mapping to what it reads.
        let mut entry = vec![3u8; 16];
        entry.extend([0, 1]);
        entry.extend(&a);
        let (shaders, parsed) = parse(&entry, &|_, _| None).expect("a state without shaders parses");
        assert!(shaders.is_empty());
        let expected = bytes_of(&g.with_targets(crate::resource::target_format));
        assert_eq!(bytes_of(&parsed.expect("graphics state")), expected);
    }

    #[test]
    fn a_torn_end_is_not_read() {
        let dir = std::env::temp_dir().join(format!("orla-known-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut bytes = Vec::new();
        for n in 0..3u8 {
            bytes.extend(20u32.to_le_bytes());
            bytes.extend([n; 20]);
        }
        std::fs::write(dir.join(PIPELINES), &bytes[..bytes.len() - 5]).unwrap();
        assert_eq!(count(&dir), 2);
        assert_eq!(keys(&dir)[1], "01".repeat(16));
        assert_eq!(walk_pipelines(&dir, |_, _| ()).unwrap(), 48);
        let mut shader = vec![5u8];
        shader.extend([9; 32]);
        shader.extend(4u32.to_le_bytes());
        shader.extend([1, 2, 3, 4]);
        let one = shader.len() as u64;
        shader.extend_from_slice(&shader.clone()[..20]);
        std::fs::write(dir.join(SHADERS), &shader).unwrap();
        let mut seen = Vec::new();
        assert_eq!(walk_shader_file(&std::fs::File::open(dir.join(SHADERS)).unwrap(), |stage, hash, at, len| seen.push((stage, hash[0], at, len))).unwrap(), one);
        assert_eq!(seen, [(5, 9, 37, 4)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_keys_expire_with_fingerprint_and_skip_comments() {
        let k_stale = "a".repeat(32);
        let k_warm = "b".repeat(32);
        let k_no_reason = "c".repeat(32);
        let k_tab = "d".repeat(32);
        let k_fp_first = "e".repeat(32);
        let k_legacy = "f".repeat(32);
        let k_bare = "1".repeat(32);
        let k_bad_tag = "2".repeat(32);

        let warm_line = format_bad_entry(&k_warm, "8899aabbccddeeff", "hung for 180 s");
        assert_eq!(warm_line.split(' ').next(), Some(k_warm.as_str()));
        let stale_line = format_bad_entry(&k_stale, "0011223344556677", "exit code: 0xc0000005");
        let no_reason_line = format_bad_entry(&k_no_reason, "8899aabbccddeeff", "");
        assert_eq!(no_reason_line, format!("{k_no_reason} fp=8899aabbccddeeff"));

        let text = format!(
            "\n   \n# comment\n   # indented comment\n\
             {stale_line}\n\
             {warm_line}\n\
             {no_reason_line}\n\
             \t{k_tab}\tfp=8899aabbccddeeff\tended the compiler\n\
             8899aabbccddeeff {k_fp_first} legacy fp-first\n\
             {k_legacy} legacy crash\n\
             {k_bare}\n\
             manual-skip-key reason\n\
             {k_bad_tag} fp=nothex reason\n"
        );

        assert_eq!(
            parse_bad_keys(&text, "8899aabbccddeeff"),
            HashSet::from([
                k_warm,
                k_no_reason,
                k_tab,
                k_fp_first,
                k_legacy.clone(),
                k_bare.clone(),
                "manual-skip-key".to_owned(),
                k_bad_tag.clone(),
            ])
        );
        assert_eq!(
            parse_bad_keys(&text, "0011223344556677"),
            HashSet::from([
                k_stale,
                k_legacy.clone(),
                k_bare.clone(),
                "manual-skip-key".to_owned(),
                k_bad_tag.clone(),
            ])
        );
        assert_eq!(
            parse_bad_keys(&text, "ffffffffffffffff"),
            HashSet::from([
                k_legacy,
                k_bare,
                "manual-skip-key".to_owned(),
                k_bad_tag,
            ])
        );
    }
}
