//! Where the process spends its time while it is played:
//! `ORLA_HOT=1` samples, window after window, where every busy thread is,
//! and writes `hot-NNN.txt` (a summary: functions of the title by their own
//! samples, by what they are under, what they call, the system calls) and
//! `hot-NNN-stacks.txt` (every counted stack) into the run's `hot` folder.
//! `ORLA_HOT_MS` is the period between rounds, `ORLA_HOT_WINDOW_S` the
//! seconds of a window and `ORLA_HOT_WINDOWS` how many are written before
//! the sampler stops.
//!
//! Each second the busiest threads are chosen as `ORLA_PROFILE` does. A
//! guard thread resumes a thread the sampler has held too long (`watch`).

mod report;
mod resolve;
mod settings;
mod watch;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, GetExitCodeThread, SetThreadPriority,
    THREAD_PRIORITY_HIGHEST, THREAD_PRIORITY_NORMAL,
};

use crate::profile::{CHOOSE, Thread, choose, times};
use crate::stacks::{frames_of, protect, start_of, unprotect};
use report::{Counts, Meta, ThreadMeta};
use settings::Config;

/// Reads `ORLA_HOT` and, if it asks for it, starts the thread that samples.
/// `title` is the title image's base and size; `phase` is asked at each round.
pub fn sample_hot_spots(title: (usize, usize), phase: fn() -> u32) {
    if !settings::enabled(std::env::var("ORLA_HOT").ok().as_deref()) {
        return;
    }
    let (config, unread) = settings::read(|name| std::env::var(name).ok());
    for setting in unread {
        tracing::warn!(
            setting,
            "hot: setting was not understood and its default is used"
        );
    }
    let Some(run) = orla_core::session::directory() else {
        tracing::warn!("hot: there is no run folder to write to; sampling is off");
        return;
    };
    let dir = run.join("hot");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!(folder = %dir.display(), error = %e, "hot: could not create the folder; sampling is off");
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("orla-hot".into())
        .spawn(move || sample(&dir, config, title, phase));
    match spawned {
        Ok(_) => tracing::info!(
            every_ms = config.every.as_millis() as u64,
            window_s = config.window.as_secs(),
            windows = config.windows,
            "hot: sampling begins"
        ),
        Err(e) => tracing::warn!(error = %e, "hot: could not start the sampler"),
    }
}

/// The sampler's own work, for `config.windows` windows or until the guard
/// has had to rescue too many threads. Writes into `dir`.
fn sample(dir: &Path, config: Config, title: (usize, usize), phase: fn() -> u32) {
    // SAFETY: plain query.
    let me = unsafe { GetCurrentThreadId() };
    // The other samplers must not suspend this thread, nor the guard.
    protect(me);
    watch::reset();
    let (ready, tid) = std::sync::mpsc::channel();
    let guard = std::thread::Builder::new()
        .name("orla-hot-watch".into())
        .spawn(move || watch::run(ready));
    let skip: Vec<u32> = match &guard {
        Ok(_) => tid.recv().into_iter().collect(),
        Err(e) => {
            tracing::warn!(error = %e, "hot: the guard thread did not start; sampling is off");
            unprotect(me);
            return;
        }
    };
    let mut threads: HashMap<u32, Thread> = HashMap::new();
    let mut chosen: Vec<u32> = Vec::new();
    let mut choose_at = Instant::now();
    for number in 0..config.windows {
        let end = window(
            dir,
            number as u32,
            &config,
            title,
            phase,
            &skip,
            (&mut threads, &mut chosen, &mut choose_at),
        );
        if end || watch::gave_up() {
            break;
        }
    }
    tracing::info!("hot: sampling ended");
    watch::finish();
    unprotect(me);
    if let Ok(guard) = guard {
        let _ = guard.join();
    }
    for t in threads.values().filter(|t| !t.handle.is_null()) {
        // SAFETY: opened by `choose`, closed here only.
        unsafe { CloseHandle(t.handle) };
    }
}

/// The threads the sampler keeps open, and when it chooses anew.
type Kept<'a> = (
    &'a mut HashMap<u32, Thread>,
    &'a mut Vec<u32>,
    &'a mut Instant,
);

/// Sets the calling thread's priority.
fn set_priority(level: i32) {
    // SAFETY: a priority change of the calling thread.
    unsafe { SetThreadPriority(GetCurrentThread(), level) };
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// One window: samples until it is over (or the guard gives up), writes its
/// two files. True when the sampler is to stop.
fn window(
    dir: &Path,
    number: u32,
    config: &Config,
    title: (usize, usize),
    phase: fn() -> u32,
    skip: &[u32],
    (threads, chosen, choose_at): Kept<'_>,
) -> bool {
    // A thread it holds suspended must not wait on a sampler that was preempted.
    set_priority(THREAD_PRIORITY_HIGHEST);
    let mut counts: Counts = HashMap::new();
    let mut phases: BTreeMap<u32, u64> = BTreeMap::new();
    let mut begin: HashMap<u32, (u64, u64)> = HashMap::new();
    let rescues_before = watch::rescues();
    let from_ms = unix_ms();
    let started = Instant::now();
    let mut rounds = 0u64;
    note_times(threads, &mut begin);
    while started.elapsed() < config.window && !watch::gave_up() {
        let round = Instant::now();
        if round >= *choose_at {
            *choose_at = round + CHOOSE;
            choose(threads, chosen, skip);
            note_times(threads, &mut begin);
        }
        let phase = phase();
        *phases.entry(phase).or_default() += 1;
        for id in chosen.iter() {
            let Some(t) = threads.get(id) else { continue };
            watch::hold(t.handle);
            let (frames, _) = frames_of(t.handle);
            watch::release();
            if !frames.is_empty() {
                *counts.entry((*id, phase, frames)).or_default() += 1;
            }
        }
        rounds += 1;
        std::thread::sleep(config.every.saturating_sub(round.elapsed()));
    }
    let stop = watch::gave_up();
    // Building the report and writing it holds no thread: it must not
    // preempt the game.
    set_priority(THREAD_PRIORITY_NORMAL);
    let meta = Meta {
        number,
        from_ms,
        to_ms: unix_ms(),
        rounds,
        every_ms: config.every.as_millis() as u64,
        rescues: watch::rescues().saturating_sub(rescues_before),
        title: (title.0 as u64, title.1 as u64, resolve::file_name(title.0)),
        phases,
        threads: thread_meta(threads, &begin),
    };
    let mut placer = resolve::Placer::new(title.0);
    let report = report::render(&meta, &counts, &mut placer);
    let name = format!("hot-{number:03}.txt");
    let written = write(dir, &name, &report.summary)
        .and_then(|()| write(dir, &format!("hot-{number:03}-stacks.txt"), &report.stacks));
    match written {
        Ok(()) => {
            let [title, ours, syscall, other] = report.by_where;
            tracing::info!(
                file = name,
                samples = report.samples,
                title,
                ours,
                syscall,
                other,
                "hot: window written"
            );
        }
        Err(e) => tracing::warn!(file = name, error = %e, "hot: failed to write the window"),
    }
    prune_exited(threads);
    if stop {
        tracing::warn!(
            rescues = watch::rescues(),
            "hot: threads were held too long; sampling stops for good"
        );
    }
    stop
}

/// Remembers the processor time of each thread seen for the first time.
fn note_times(threads: &HashMap<u32, Thread>, begin: &mut HashMap<u32, (u64, u64)>) {
    for (&id, t) in threads.iter().filter(|(_, t)| !t.handle.is_null()) {
        begin.entry(id).or_insert_with(|| times(t.handle));
    }
}

/// Each thread's facts for the window: its processor time since the window
/// began (or since it was first seen).
fn thread_meta(
    threads: &HashMap<u32, Thread>,
    begin: &HashMap<u32, (u64, u64)>,
) -> HashMap<u32, ThreadMeta> {
    let mut all = HashMap::new();
    for (&id, t) in threads.iter().filter(|(_, t)| !t.handle.is_null()) {
        let (kernel, user) = times(t.handle);
        let (kernel_0, user_0) = begin.get(&id).copied().unwrap_or((kernel, user));
        all.insert(
            id,
            ThreadMeta {
                user_ms: user.saturating_sub(user_0) / 10_000,
                kernel_ms: kernel.saturating_sub(kernel_0) / 10_000,
                start: start_of(t.handle) as u64,
                name: t.name.clone(),
            },
        );
    }
    all
}

/// The exit code `GetExitCodeThread` gives a thread that still runs.
const STILL_ACTIVE: u32 = 259;

/// Closes and forgets the threads that have ended, so the map and the open
/// handles follow the live threads, and an id the system reuses is opened anew.
fn prune_exited(threads: &mut HashMap<u32, Thread>) {
    threads.retain(|_, t| {
        let mut code = STILL_ACTIVE;
        // SAFETY: an open thread handle; writes one exit code.
        let known = !t.handle.is_null() && unsafe { GetExitCodeThread(t.handle, &mut code) } != 0;
        let ended = known && code != STILL_ACTIVE;
        if ended {
            // SAFETY: opened by `choose`, closed here only, and dropped from the map.
            unsafe { CloseHandle(t.handle) };
        }
        !ended
    });
}

/// Writes `text` to `dir/name` through a `.part` file that is then renamed,
/// so a reader never sees half of it.
fn write(dir: &Path, name: &str, text: &str) -> std::io::Result<()> {
    let target: PathBuf = dir.join(name);
    let part = dir.join(format!("{name}.part"));
    std::fs::write(&part, text)
        .and_then(|()| std::fs::rename(&part, &target))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&part);
        })
}

#[cfg(test)]
mod tests;
