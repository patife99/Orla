//! The PC's commit headroom, and what the layer's caches do about it
//! (`ORLA_COMMIT_VALVE`, on; `0`: caches go by free memory and the card's
//! budget alone, as before).
//!
//! Everything the layer holds counts against the PC's commit limit (its
//! memory plus the page file), the card's own memory too: on the RX 9070
//! XT's driver 1 GiB of buffers in the card's own memory raised the
//! process's private bytes by 1,026 MB and the PC's commit charge by 1,033
//! MB (`tests/allocator_memory.rs`, `commit_by_heap_kind`). When nothing is
//! left to commit every allocation fails, the title's too:
//! play-20261128-120507 had 216 MB left (ours 29,147 MB private, the rest
//! taken by other programs), and the title's file reads then failed with
//! ERROR_NO_SYSTEM_RESOURCES 995 times. Free physical memory says nothing of
//! it: that run had 43 GB free afterwards.
//!
//! The sweep samples the headroom once a second ([`sample`]):
//! - under [`LOW`] (8 GiB; `ORLA_COMMIT_LOW_MB`) the host textures keep
//!   what is idle for 30 s at most instead of ten minutes; two empty blocks
//!   of textures stay instead of up to 64 (2 GB of blocks of 32 MiB), one of
//!   staging buffers instead of 8 (512 MB); spare scratch chunks up to 64 MB
//!   instead of 256 MB; no spare window, list-upload or card buffers; the
//!   texture store keeps nothing new in memory;
//! - under the floor (4 GiB; `ORLA_COMMIT_FLOOR_MB`; left again 2 GiB
//!   above it) all of that, and 16 spare batch buffers instead of 64, idle
//!   windows of title memory and staging buffers after 2 s, idle host
//!   textures after 3 s and no empty block; and the valve ([`pressed`],
//!   [`valve`]) lets go. When it engages it lets go of every cache that can
//!   be made again: idle host lists, spare scratch chunks, batch and
//!   snapshot buffers, finished preludes, the card's spares, the texture
//!   store's memory and the heap's free pages. After that it lets go at a
//!   pace ([`release_due`]) of what no frame makes again (the card's
//!   spares, the texture store's memory, the heap's free pages): every 10 s,
//!   the wait doubling up to 60 s while a release gives back less than 256
//!   MB, at once when the commit left falls by 512 MB, and of everything
//!   again under half the floor. `ORLA_COMMIT_BACKOFF=0` lets go of
//!   everything at every sweep, as before, and leaves the texture store's
//!   memory alone (the old valve never touched it).
//!
//! Letting go of everything at every sweep cost more than it saved: in
//! session 1796486098337 the valve engaged at 13:10:06 with 4,063 MB left,
//! gave back 0 MB at once and never let go; the sweep's stage took 43.6 to
//! 322.5 ms (median 185) in 42 of the 45 slow submissions written after it,
//! against 0.8 to 53 ms before.
//!
//! Over the low line nothing changes: kept caches save making and filling
//! things again (a texture remade is an upload; a window, a copy of up to 4
//! MiB), and the valve only acts when the alternative is a failed
//! allocation. The normal engine writes a line every five seconds with the
//! commit left, the bands, the valve and what the caches made again
//! ([`log_line`]).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

const MIB: u64 = 1 << 20;

/// Whether the headroom is looked at (`ORLA_COMMIT_VALVE`; `0`: not).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ORLA_COMMIT_VALVE").is_none_or(|v| v != "0"))
}

/// A size in MiB from `name`, or `default` bytes.
fn mib_setting(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(default, |mb| mb * MIB)
}

/// Under this much commit left the caches of the card's memory keep less
/// (`ORLA_COMMIT_LOW_MB`, 8192).
pub(crate) const LOW: u64 = 8 << 30;

fn low_line() -> u64 {
    static BYTES: OnceLock<u64> = OnceLock::new();
    *BYTES.get_or_init(|| mib_setting("ORLA_COMMIT_LOW_MB", LOW))
}

/// Under this much commit left the valve lets go of everything that can be
/// made again (`ORLA_COMMIT_FLOOR_MB`, 4096).
pub(crate) const FLOOR: u64 = 4 << 30;

fn floor() -> u64 {
    static BYTES: OnceLock<u64> = OnceLock::new();
    *BYTES.get_or_init(|| mib_setting("ORLA_COMMIT_FLOOR_MB", FLOOR))
}

/// The valve lets go again only this far above the floor: a value near the
/// floor does not engage it every second.
const AGAIN: u64 = 2 << 30;

/// The last sample: commit left in bytes (`u64::MAX`: none yet).
static HEADROOM: AtomicU64 = AtomicU64::new(u64::MAX);
/// The last sample: the commit limit in bytes (`u64::MAX`: none yet).
static LIMIT: AtomicU64 = AtomicU64::new(u64::MAX);
static PRESSED: AtomicBool = AtomicBool::new(false);
static LOW_NOW: AtomicBool = AtomicBool::new(false);
/// Times the commit left went under the low line; the milliseconds spent
/// under it in stays that ended; when the stay now begun began (0: none).
static LOW_STAYS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Lines about changes are written at most this often ([`take_line`]).
const LINE_EVERY_MS: u64 = 10_000;
/// When a line about the low line was last written.
static LOW_LINE_AT: AtomicU64 = AtomicU64::new(0);
/// Changes of the low line since the last line written.
static LOW_UNWRITTEN: AtomicU64 = AtomicU64::new(0);

/// The commit left and the commit limit, in bytes, from Windows.
fn commit_status() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data the call fills in.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a sized structure.
    (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then_some((m.ullAvailPageFile, m.ullTotalPageFile))
}

/// Whether the valve is engaged after a sample of `left` bytes, it having
/// been `was`: under `floor`, and until `floor` + [`AGAIN`].
fn next_pressed(was: bool, left: u64, floor: u64) -> bool {
    if was {
        left < floor + AGAIN
    } else {
        left < floor
    }
}

/// Whether a line last written at `last_ms` (0: never) is due at `now_ms`.
fn line_due(last_ms: u64, now_ms: u64, every_ms: u64) -> bool {
    last_ms == 0 || now_ms >= last_ms.saturating_add(every_ms)
}

/// Claims the right to write a line now, if one is due since `at`.
fn take_line(at: &AtomicU64, now_ms: u64, every_ms: u64) -> bool {
    let last = at.load(Relaxed);
    line_due(last, now_ms, every_ms) && at.compare_exchange(last, now_ms.max(1), Relaxed, Relaxed).is_ok()
}

/// Samples the commit left (the sweep, once a second, at `now_ms`). A failed
/// query keeps the last state. The commit left and the limit are noted even
/// with the valve off, for [`line`].
pub(crate) fn sample(now_ms: u64) {
    let Some((left, limit)) = commit_status() else {
        return;
    };
    HEADROOM.store(left, Relaxed);
    LIMIT.store(limit, Relaxed);
    if !on() {
        return;
    }
    let low = left < low_line();
    if LOW_NOW.swap(low, Relaxed) != low {
        low_changed(low, left, now_ms);
    }
    let was = PRESSED.load(Relaxed);
    let pressed_now = next_pressed(was, left, floor());
    if pressed_now != was {
        PRESSED.store(pressed_now, Relaxed);
        if !pressed_now {
            say_released(left, now_ms);
        }
    }
}

/// How long a stay under the low line that began at `began_ms` (0: none) has
/// lasted at `now_ms`.
fn stay_ms(began_ms: u64, now_ms: u64) -> u64 {
    if began_ms == 0 { 0 } else { now_ms.saturating_sub(began_ms) }
}

/// The low line was crossed: counts it and says so, at most every
/// [`LINE_EVERY_MS`].
fn low_changed(low: bool, left: u64, now_ms: u64) {
    let stay = if low {
        LOW_STAYS[0].fetch_add(1, Relaxed);
        LOW_STAYS[2].store(now_ms.max(1), Relaxed);
        0
    } else {
        let ms = stay_ms(LOW_STAYS[2].swap(0, Relaxed), now_ms);
        LOW_STAYS[1].fetch_add(ms, Relaxed);
        ms
    };
    if !take_line(&LOW_LINE_AT, now_ms, LINE_EVERY_MS) {
        LOW_UNWRITTEN.fetch_add(1, Relaxed);
        return;
    }
    let unwritten = match LOW_UNWRITTEN.swap(0, Relaxed) {
        0 => String::new(),
        n => format!(" ({n} changes of the low line not written)"),
    };
    let (limit, line, private) = (limit_mb(), low_line() / MIB, private_bytes() / MIB);
    if low {
        tracing::info!(
            "commit: {} MB left to commit of {limit} MB, under the low line of {line} MB (ORLA_COMMIT_LOW_MB): \
             the caches of the card's memory keep less (idle host textures 30 s, two empty blocks of textures, \
             spare scratch up to 64 MB, no spare window, upload or card buffers, nothing new in the texture \
             store's memory); {private} MB private{unwritten}",
            left / MIB
        );
    } else {
        tracing::info!(
            "commit: {} MB left to commit of {limit} MB, over the low line of {line} MB again after {} s under \
             it; {private} MB private{unwritten}",
            left / MIB,
            stay / 1000
        );
    }
}

/// The commit limit at the last sample, in MB (or "unknown").
fn limit_mb() -> String {
    limit().map_or_else(|| "unknown".into(), |b| (b / MIB).to_string())
}

/// The commit limit at the last sample, in bytes.
pub(crate) fn limit() -> Option<u64> {
    let limit = LIMIT.load(Relaxed);
    (limit != u64::MAX).then_some(limit)
}

/// The commit left at the last sample, in bytes.
pub(crate) fn headroom() -> Option<u64> {
    let left = HEADROOM.load(Relaxed);
    (left != u64::MAX).then_some(left)
}

/// Under [`LOW`]: the caches of the card's memory keep less.
pub(crate) fn low() -> bool {
    on() && LOW_NOW.load(Relaxed)
}

/// Under the floor: everything that can be made again goes ([`valve`]).
pub(crate) fn pressed() -> bool {
    on() && PRESSED.load(Relaxed)
}

/// The longest a cache of the card's memory keeps something idle, in
/// milliseconds, given what it would keep it for (`kept`): 30 s under
/// [`LOW`], 3 s under the floor.
pub(crate) fn card_idle_ms(kept: u64) -> u64 {
    if pressed() {
        kept.min(3_000)
    } else if low() {
        kept.min(30_000)
    } else {
        kept
    }
}

/// What a release of the valve lets go of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Due {
    /// Nothing at this sweep.
    No,
    /// What no frame makes again: the card spares, the texture store's memory, the heap's free pages.
    Spares,
    /// That and what the next frame makes again (idle host lists, spare scratch, batch and snapshot buffers, finished preludes).
    All,
}

/// A release of the valve: when, the commit left then, and how long until the next unless the commit falls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Last {
    pub(crate) at_ms: u64,
    pub(crate) left: u64,
    pub(crate) wait_ms: u64,
}

const FIRST_WAIT_MS: u64 = 10_000;
const MOST_WAIT_MS: u64 = 60_000;
/// What one release lets go reaches Windows once the flights in the air at it have landed: none sooner than this after another.
const LEAST_GAP_MS: u64 = 2_000;
/// What a release gave back is counted this long after it.
const SETTLE_MS: u64 = 1_000;
/// A release that gave back less than this did not pay for itself: the next waits twice as long.
const PAID: u64 = 256 << 20;
/// A fall of the commit left by more than this since the last release brings the next one at once.
const FELL: u64 = 512 << 20;

/// Whether the valve lets go at a sweep, and of what: everything when it
/// engages (`rising`) or when the commit left (`left`) crosses under half
/// the `floor` or is under it when the next is due; the spares when the
/// wait after the last release is over or the commit left fell by [`FELL`]
/// since; nothing within [`LEAST_GAP_MS`] of the last.
pub(crate) fn release_due(rising: bool, now_ms: u64, left: u64, floor: u64, last: Option<Last>) -> Due {
    let Some(last) = last.filter(|_| !rising) else {
        return Due::All;
    };
    if now_ms < last.at_ms.saturating_add(LEAST_GAP_MS) {
        return Due::No;
    }
    let deep = left < floor / 2;
    let crossed = deep && last.left >= floor / 2;
    let fell = left.saturating_add(FELL) < last.left;
    let timed = now_ms >= last.at_ms.saturating_add(last.wait_ms);
    match (crossed || fell || timed, deep) {
        (false, _) => Due::No,
        (true, true) => Due::All,
        (true, false) => Due::Spares,
    }
}

/// The wait after a release that gave back `gave` bytes, the wait before it having been `wait_ms` (0: the first since the valve engaged).
pub(crate) fn wait_after(wait_ms: u64, gave: u64) -> u64 {
    if wait_ms == 0 || gave >= PAID {
        FIRST_WAIT_MS
    } else {
        wait_ms.saturating_mul(2).min(MOST_WAIT_MS)
    }
}

/// When the next release is due by time alone (0: at once).
fn next_due(last: Option<Last>) -> u64 {
    last.map_or(0, |l| l.at_ms.saturating_add(l.wait_ms.max(LEAST_GAP_MS)))
}

/// A release while what it gave back is not all counted yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pending {
    before: u64,
    at_once: u64,
    wait_before: u64,
    due: Due,
}

/// What a release gave back, once counted ([`Pace::settled`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Settled {
    gave: u64,
    at_once: u64,
    due: Due,
    last: Last,
}

/// The valve's pace while engaged: its last release, and that release while what it gave back is not all counted yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Pace {
    last: Option<Last>,
    pending: Option<Pending>,
}

impl Pace {
    /// After a release of `due` at `now_ms` with `left` commit left and `before`/`after` private bytes around it.
    fn released(self, due: Due, now_ms: u64, left: u64, before: u64, after: u64) -> Pace {
        let at_once = before.saturating_sub(after);
        let wait_before = self.last.map_or(0, |l| l.wait_ms);
        Pace {
            last: Some(Last { at_ms: now_ms, left, wait_ms: wait_after(wait_before, at_once) }),
            pending: Some(Pending { before, at_once, wait_before, due }),
        }
    }

    /// [`SETTLE_MS`] after the last release, with `private` bytes now: what it gave back (the more of what went at once and what went since, as the flights in the air at it landed) and the wait that follows.
    fn settled(self, now_ms: u64, private: u64) -> (Pace, Option<Settled>) {
        match (self.last, self.pending) {
            (Some(last), Some(p)) if now_ms >= last.at_ms.saturating_add(SETTLE_MS) => {
                let gave = p.at_once.max(p.before.saturating_sub(private));
                let last = Last { wait_ms: wait_after(p.wait_before, gave), ..last };
                (Pace { last: Some(last), pending: None }, Some(Settled { gave, at_once: p.at_once, due: p.due, last }))
            }
            _ => (self, None),
        }
    }
}

static PACE: std::sync::Mutex<Pace> = std::sync::Mutex::new(Pace { last: None, pending: None });
/// [`next_due`] of the last release, for [`release_wanted`].
static NEXT_DUE: AtomicU64 = AtomicU64::new(0);

/// Whether the valve keeps a pace (`ORLA_COMMIT_BACKOFF`, on; `0`: everything at every sweep while engaged but the texture store's memory, as before). With either setting 16 spare batch buffers are kept while the valve is engaged (the 0.3.3i valve kept 64 above the low line).
fn backoff() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ORLA_COMMIT_BACKOFF").is_none_or(|v| v != "0"))
}

/// Whether the valve keeps a pace: only then does a release also empty the texture store's memory.
pub(crate) fn paced() -> bool {
    backoff()
}

/// Whether a sweep now would let go (engaged and due by time): the sweep behind flights comes sooner for it (`crate::host`). Atomics only.
pub(crate) fn release_wanted() -> bool {
    pressed() && (!backoff() || crate::host::coarse_ms() >= NEXT_DUE.load(Relaxed))
}

/// Engagements of the valve since the start; releases; and the private
/// bytes the process had less a second after them (counted by [`settle`]).
static ENGAGED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// The heap was last compacted then ([`crate::host::now_ms`]).
static COMPACTED_AT: AtomicU64 = AtomicU64::new(0);
/// The valve was engaged at the last sweep.
static WAS_ENGAGED: AtomicBool = AtomicBool::new(false);
/// When a line about an engagement, a release or the end of the valve was last written.
static VALVE_LINE_AT: AtomicU64 = AtomicU64::new(0);
static RELEASE_LINE_AT: AtomicU64 = AtomicU64::new(0);
/// Releases not written since the last release line.
static RELEASES_UNWRITTEN: AtomicU64 = AtomicU64::new(0);

/// The process's private bytes.
fn private_bytes() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    c.PagefileUsage as u64
}

/// Gives the Windows process heap's free pages back (`HeapCompact`), at
/// most every ten seconds. Our own small blocks are mimalloc's and the big
/// ones are the system's directly (`crate::bigalloc`, unless
/// `ORLA_MIMALLOC=0`); what lives in this heap is the system's and the
/// driver's.
fn compact_heap() {
    let now = crate::host::now_ms();
    let last = COMPACTED_AT.load(Relaxed);
    if last != 0 && now < last + 10_000 {
        return;
    }
    COMPACTED_AT.store(now.max(1), Relaxed);
    use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapCompact};
    // SAFETY: the process heap, which lives as long as the process; the
    // call only walks it under its own lock.
    unsafe { HeapCompact(GetProcessHeap(), 0) };
}

fn store_pace(pace: Pace) {
    *PACE.lock().unwrap_or_else(|e| e.into_inner()) = pace;
    NEXT_DUE.store(next_due(pace.last), Relaxed);
}

/// Counts and says what the last release gave back, once a second has passed since it. The pace now.
fn settle(now_ms: u64) -> Pace {
    let pace = *PACE.lock().unwrap_or_else(|e| e.into_inner());
    if pace.pending.is_none() {
        return pace;
    }
    let (pace, settled) = pace.settled(now_ms, private_bytes());
    store_pace(pace);
    if let Some(s) = settled {
        ENGAGED[2].fetch_add(s.gave, Relaxed);
        say_release(now_ms, s);
    }
    pace
}

/// Each sweep while the valve is engaged ([`pressed`]), at `now_ms`:
/// `release` lets go of the caches the caller owns, what [`Due`] says (the
/// pace is [`release_due`]'s); then the heap's free pages. Says so when the
/// valve first engages, and after each release what it gave back.
pub(crate) fn valve(now_ms: u64, release: impl FnOnce(Due)) {
    if !pressed() && !WAS_ENGAGED.load(Relaxed) {
        return;
    }
    let pace = settle(now_ms);
    if !pressed() {
        WAS_ENGAGED.store(false, Relaxed);
        store_pace(Pace::default());
        return;
    }
    let Some(left) = headroom() else {
        return;
    };
    let rising = !WAS_ENGAGED.swap(true, Relaxed);
    let pace = if rising { Pace::default() } else { pace };
    let due = if backoff() { release_due(rising, now_ms, left, floor(), pace.last) } else { Due::All };
    if due == Due::No {
        return;
    }
    let before = private_bytes();
    release(due);
    compact_heap();
    let after = private_bytes();
    store_pace(pace.released(due, now_ms, left, before, after));
    ENGAGED[1].fetch_add(1, Relaxed);
    if rising {
        say_engaged(now_ms, left, before, after);
    }
}

/// The valve engaged: a warning the first time, a line at most every ten seconds after.
fn say_engaged(now_ms: u64, left: u64, before: u64, after: u64) {
    let n = ENGAGED[0].fetch_add(1, Relaxed) + 1;
    let (left, limit, floor, private) = (left / MIB, limit_mb(), floor(), after / MIB);
    if n == 1 {
        tracing::warn!(
            "commit valve (ORLA_COMMIT_VALVE=0: off): {left} MB left to commit of {limit} MB, under the floor of {} MB \
             (ORLA_COMMIT_FLOOR_MB); {private} MB private. Letting go now of every cache that can be made again \
             (idle host lists, spare scratch, batch and snapshot buffers, finished preludes, card spares, the \
             texture store's memory, the heap's free pages; not the texture store's memory with ORLA_COMMIT_BACKOFF=0), and of idle windows and staging after 2 s and idle \
             host textures after 3 s while under {} MB; of the spares again every 10 to 60 s, at once if the \
             commit left falls by 512 MB, everything again under {} MB (ORLA_COMMIT_BACKOFF=0: everything but the texture \
             store's memory at every sweep, as before); this sweep gave back {} MB private at once (more goes as the flights in the air land)",
            floor / MIB,
            (floor + AGAIN) / MIB,
            floor / 2 / MIB,
            before.saturating_sub(after) / MIB,
        );
    } else if take_line(&VALVE_LINE_AT, now_ms, LINE_EVERY_MS) {
        tracing::info!(
            "commit valve engaged again ({n} times): {left} MB left to commit of {limit} MB, {private} MB private"
        );
    }
}

/// Seconds since the release `last` at `now_ms`, and seconds until the next one is due by time (0: it is due).
fn release_timing(now_ms: u64, last: Last) -> (u64, u64) {
    let since = now_ms.saturating_sub(last.at_ms) / 1000;
    (since, seconds_until(next_due(Some(last)), now_ms))
}

/// What a release gave back, counted at the first sweep a second or more after it: a line at most every ten seconds.
fn say_release(now_ms: u64, s: Settled) {
    if !take_line(&RELEASE_LINE_AT, now_ms, LINE_EVERY_MS) {
        RELEASES_UNWRITTEN.fetch_add(1, Relaxed);
        return;
    }
    let what = match s.due {
        Due::Spares => "the spares",
        _ => "everything that can be made again",
    };
    let unwritten = match RELEASES_UNWRITTEN.swap(0, Relaxed) {
        0 => String::new(),
        n => format!(" ({n} releases not written)"),
    };
    let (since, next) = release_timing(now_ms, s.last);
    tracing::info!(
        "commit valve let go of {what}, {since} s ago: {} MB private given back since ({} MB at once); {} MB left to \
         commit of {} MB, {} MB private; the next in {next} s unless the commit left falls by 512 MB or under {} MB{unwritten}",
        s.gave / MIB,
        s.at_once / MIB,
        headroom().map_or(0, |b| b / MIB),
        limit_mb(),
        private_bytes() / MIB,
        floor() / 2 / MIB,
    );
}

/// The valve is let go of (the commit left is back above the floor and its room).
fn say_released(left: u64, now_ms: u64) {
    if !take_line(&VALVE_LINE_AT, now_ms, LINE_EVERY_MS) {
        return;
    }
    tracing::info!(
        "commit valve released: {} MB left to commit of {} MB, {} MB private; since the start it engaged {} times, \
         let go {} times and gave back {} MB",
        left / MIB,
        limit_mb(),
        private_bytes() / MIB,
        ENGAGED[0].load(Relaxed),
        ENGAGED[1].load(Relaxed),
        ENGAGED[2].load(Relaxed) / MIB,
    );
}

/// "N MB" for a size in bytes, or "unknown".
fn mb_or_unknown(bytes: Option<u64>) -> String {
    bytes.map_or_else(|| "unknown".into(), |b| format!("{} MB", b / MIB))
}

/// The seconds, rounded up, until `next_ms` from `now_ms` (0: it is due).
fn seconds_until(next_ms: u64, now_ms: u64) -> u64 {
    next_ms.saturating_sub(now_ms).div_ceil(1000)
}

/// For the memory lines: the commit left and the limit, the bands, and what the valve did.
pub(crate) fn line() -> String {
    let (left, limit, private) = (mb_or_unknown(headroom()), mb_or_unknown(limit()), private_bytes() / MIB);
    if !on() {
        return format!(
            "commit: {left} left to commit of a limit of {limit}, {private} MB private; the low line and the valve \
             are off (ORLA_COMMIT_VALVE=0)"
        );
    }
    let now = crate::host::now_ms();
    let yes = |b: bool| if b { "yes" } else { "no" };
    let secs = (LOW_STAYS[1].load(Relaxed) + stay_ms(LOW_STAYS[2].load(Relaxed), now)) / 1000;
    let next = if pressed() && backoff() {
        format!(", the next release in {} s", seconds_until(NEXT_DUE.load(Relaxed), now))
    } else {
        String::new()
    };
    let store = crate::texstore::held_mb().map_or_else(String::new, |mb| format!("; texture store {mb} MB in memory"));
    format!(
        "commit: {left} left to commit of a limit of {limit}, {private} MB private; under the low line of {} MB \
         (ORLA_COMMIT_LOW_MB): {} ({} times, {secs} s in all); under the floor of {} MB (ORLA_COMMIT_FLOOR_MB): {} \
         (engaged {} times, let go {} times, {} MB given back{next}){store}",
        low_line() / MIB,
        yes(low()),
        LOW_STAYS[0].load(Relaxed),
        floor() / MIB,
        yes(pressed()),
        ENGAGED[0].load(Relaxed),
        ENGAGED[1].load(Relaxed),
        ENGAGED[2].load(Relaxed) / MIB,
    )
}

/// Things the caches made new, and things they let go that over the low line they keep ([`note`]): since the start.
#[derive(Clone, Copy)]
pub(crate) enum Churn {
    BatchMade,
    BatchDropped,
    ChunkMade,
    ChunkPastLow,
    SharedMade,
    SharedRefusedLow,
    UploadMade,
    UploadRefusedLow,
    CardRefusedLow,
}

const CHURN_KINDS: usize = 9;
/// What [`churn_since`] also reads: host lists made, host copies of textures let go and their bytes, made again and their bytes.
const CHURN_READ: usize = CHURN_KINDS + 5;
static CHURN: [AtomicU64; CHURN_KINDS] = [const { AtomicU64::new(0) }; CHURN_KINDS];
static CHURN_BEFORE: [AtomicU64; CHURN_READ] = [const { AtomicU64::new(0) }; CHURN_READ];

/// Counts `n` of `what`: an atomic add, on paths that make or drop a D3D12 resource anyway.
#[inline]
pub(crate) fn note(what: Churn, n: u64) {
    if n > 0 {
        CHURN[what as usize].fetch_add(n, Relaxed);
    }
}

/// What changed from `before` to `now`, each saturating.
fn deltas(now: [u64; CHURN_READ], before: [u64; CHURN_READ]) -> [u64; CHURN_READ] {
    std::array::from_fn(|i| now[i].saturating_sub(before[i]))
}

/// What the caches did since the line before.
fn churn_since() -> String {
    let kinds = &crate::resource::KINDS;
    let now: [u64; CHURN_READ] = std::array::from_fn(|i| match i {
        0..CHURN_KINDS => CHURN[i].load(Relaxed),
        CHURN_KINDS => crate::host::LISTS[0].load(Relaxed),
        _ => kinds[i - CHURN_KINDS + 1].load(Relaxed),
    });
    let before: [u64; CHURN_READ] = std::array::from_fn(|i| CHURN_BEFORE[i].swap(now[i], Relaxed));
    let d = deltas(now, before);
    let [bm, bd, cm, cl, sm, sr, um, ur, cr, lists, tl, tlb, ta, tab] = d;
    format!(
        "host lists made {lists}; batch buffers made {bm}, {bd} let go with the spares full; scratch chunks made \
         {cm}, {cl} let go past the low line's 64 MB; shared window buffers made {sm}, {sr} not kept under the low \
         line; list uploads made {um}, {ur} not kept under the low line; card buffers not kept under the low line \
         {cr}; host copies of textures let go {tl} ({} MB), made again {ta} ({} MB)",
        tlb / MIB,
        tab / MIB,
    )
}

/// Every five seconds (the sweep, at `now_ms`): [`line`] and what the caches did since the line before.
pub(crate) fn log_line(now_ms: u64) {
    static AT: AtomicU64 = AtomicU64::new(0);
    if !take_line(&AT, now_ms, 5_000) {
        return;
    }
    tracing::info!("{}; since the line before: {}", line(), churn_since());
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    #[test]
    fn the_valve_engages_under_the_floor_and_lets_go_above_it_with_room() {
        let floor = 4 * GIB;
        assert!(!next_pressed(false, 5 * GIB, floor));
        assert!(!next_pressed(false, floor, floor));
        assert!(next_pressed(false, floor - 1, floor));
        // Engaged: stays so until 2 GiB above the floor.
        assert!(next_pressed(true, 5 * GIB, floor));
        assert!(next_pressed(true, 6 * GIB - 1, floor));
        assert!(!next_pressed(true, 6 * GIB, floor));
    }

    fn last(at_ms: u64, left: u64, wait_ms: u64) -> Option<Last> {
        Some(Last { at_ms, left, wait_ms })
    }

    #[test]
    fn the_valve_lets_go_of_everything_when_it_engages() {
        let (left, floor) = (4063 * MIB, 4 * GIB);
        assert_eq!(release_due(true, 5_000, left, floor, None), Due::All);
        // A stale last is ignored on the rising edge.
        assert_eq!(release_due(true, 1_000, left, floor, last(500, left, 10_000)), Due::All);
        // Engaged with no release yet.
        assert_eq!(release_due(false, 5_000, left, floor, None), Due::All);
    }

    #[test]
    fn between_releases_the_valve_waits() {
        let floor = 4 * GIB;
        let at = last(10_000, 3900 * MIB, 10_000);
        assert_eq!(release_due(false, 19_999, 3900 * MIB, floor, at), Due::No);
        assert_eq!(release_due(false, 20_000, 3900 * MIB, floor, at), Due::Spares);
        // Never sooner than the least gap, however far it fell.
        assert_eq!(release_due(false, 11_999, 3900 * MIB - GIB, floor, at), Due::No);
        // A fall of more than 512 MB brings it at once.
        assert_eq!(release_due(false, 12_000, 3900 * MIB - 513 * MIB, floor, at), Due::Spares);
        assert_eq!(release_due(false, 12_000, 3900 * MIB - 511 * MIB, floor, at), Due::No);
    }

    #[test]
    fn under_half_the_floor_everything_goes_again() {
        let floor = 4 * GIB;
        // Crossing under half the floor.
        let at = last(10_000, 2560 * MIB, 10_000);
        assert_eq!(release_due(false, 12_000, 2048 * MIB - 1, floor, at), Due::All);
        // Already under it: nothing until due.
        let at = last(10_000, 1900 * MIB, 10_000);
        assert_eq!(release_due(false, 12_000, 1900 * MIB, floor, at), Due::No);
        assert_eq!(release_due(false, 20_000, 1900 * MIB, floor, at), Due::All);
        // Falling while under it.
        assert_eq!(release_due(false, 12_000, 1300 * MIB, floor, at), Due::All);
    }

    #[test]
    fn a_release_that_gave_little_doubles_the_wait_up_to_a_minute() {
        assert_eq!(wait_after(0, 0), 10_000);
        assert_eq!(wait_after(10_000, 0), 20_000);
        assert_eq!(wait_after(20_000, 255 * MIB), 40_000);
        assert_eq!(wait_after(40_000, 0), 60_000);
        assert_eq!(wait_after(60_000, 0), 60_000);
        assert_eq!(wait_after(60_000, 256 * MIB), 10_000);
    }

    /// The seconds of a five minute run, a sweep each second, at which the valve lets go when each release gives back `gave`.
    fn releases_in_five_minutes(gave: u64) -> Vec<(u64, Due)> {
        let (left, floor) = (4063 * MIB, 4 * GIB);
        let mut at: Option<Last> = None;
        let mut out = Vec::new();
        for sec in 0..300 {
            let now = sec * 1000;
            let due = release_due(sec == 0, now, left, floor, at);
            if due != Due::No {
                let before = at.map_or(0, |l| l.wait_ms);
                at = last(now, left, wait_after(before, gave));
                out.push((sec, due));
            }
        }
        out
    }

    #[test]
    fn a_valve_that_gives_nothing_back_lets_go_seven_times_in_five_minutes() {
        let releases = releases_in_five_minutes(0);
        let seconds: Vec<u64> = releases.iter().map(|r| r.0).collect();
        assert_eq!(seconds, [0, 10, 30, 70, 130, 190, 250]);
        assert_eq!(releases[0].1, Due::All);
        assert!(releases[1..].iter().all(|r| r.1 == Due::Spares));
    }

    #[test]
    fn a_valve_that_gives_back_lets_go_every_ten_seconds() {
        let seconds: Vec<u64> = releases_in_five_minutes(256 * MIB).iter().map(|r| r.0).collect();
        assert_eq!(seconds, (0..30).map(|i| i * 10).collect::<Vec<u64>>());
    }

    #[test]
    fn what_a_release_gave_is_counted_a_second_later() {
        let p = Pace::default().released(Due::All, 0, 4000 * MIB, 33 << 30, 33 << 30);
        assert_eq!(p.last.map(|l| l.wait_ms), Some(10_000));
        let (same, none) = p.settled(999, 32 << 30);
        assert_eq!((same, none), (p, None));
        let (p2, settled) = p.settled(1_000, (33 << 30) - 512 * MIB);
        let s = settled.expect("counted");
        assert_eq!((s.gave, s.at_once), (512 * MIB, 0));
        assert_eq!(p2.last.map(|l| l.wait_ms), Some(10_000));
        assert_eq!(p2.pending, None);
        let p3 = p2.released(Due::Spares, 10_000, 4000 * MIB, 1 << 30, 1 << 30);
        let (p4, settled) = p3.settled(11_000, 1 << 30);
        assert_eq!(settled.map(|s| s.gave), Some(0));
        assert_eq!(p4.last.map(|l| l.wait_ms), Some(20_000));
    }

    #[test]
    fn the_release_line_counts_from_the_release_not_from_the_sweep() {
        let l = Last { at_ms: 10_000, left: 0, wait_ms: 20_000 };
        assert_eq!(release_timing(15_000, l), (5, 15));
        assert_eq!(release_timing(11_000, l), (1, 19));
        assert_eq!(release_timing(40_000, l), (30, 0));
    }

    #[test]
    fn the_next_release_is_never_sooner_than_the_least_gap() {
        assert_eq!(next_due(None), 0);
        assert_eq!(next_due(last(1_000, 0, 500)), 3_000);
        assert_eq!(next_due(last(1_000, 0, 10_000)), 11_000);
    }

    #[test]
    fn lines_are_written_at_most_every_ten_seconds() {
        assert!(line_due(0, 0, 10_000));
        assert!(!line_due(5_000, 14_999, 10_000));
        assert!(line_due(5_000, 15_000, 10_000));
        let at = AtomicU64::new(0);
        assert!(take_line(&at, 100, 10_000));
        assert!(!take_line(&at, 10_099, 10_000));
        assert!(take_line(&at, 10_100, 10_000));
    }

    #[test]
    fn a_stay_under_the_low_line_is_timed_from_when_it_began() {
        assert_eq!(stay_ms(0, 5_000), 0);
        assert_eq!(stay_ms(1_000, 5_000), 4_000);
        assert_eq!(stay_ms(6_000, 5_000), 0);
        assert_eq!(seconds_until(10_001, 9_000), 2);
        assert_eq!(seconds_until(9_000, 10_000), 0);
    }

    #[test]
    fn what_the_caches_did_is_counted_since_the_line_before() {
        let mut now = [0; CHURN_READ];
        let mut before = [0; CHURN_READ];
        now[0] = 10;
        before[0] = 4;
        now[3] = 2;
        before[3] = 5;
        let d = deltas(now, before);
        assert_eq!((d[0], d[3]), (6, 0));
    }
}
