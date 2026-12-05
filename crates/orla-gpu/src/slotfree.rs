//! View slots the title gives back to its pool of single views
//! (`orla_loader::view_pool`), watched by frame (`ORLA_VIEW_SLOT_WATCH=1`).
//!
//! The pool is last in, first out, with no frame count and no fence: the
//! slot given back last is the next one handed out, while lists sent before
//! read it by index. Nothing of the game changes here: the hook records the
//! frame of each free, calls the title's function as it was with the same
//! slot and returns its `rax` unchanged.
//!
//! Watched: each gray stand-in or rewrite of a slot that showed a texture
//! is counted as given back within [`RECENT_FRAMES`], still the title's, or
//! of another heap (a slot that is not in this pool). The title's record is
//! never written.
//!
//! Held (`ORLA_VIEW_SLOT_HOLD=frames`, 1 to [`MOST_FRAMES`]): a slot goes back
//! once that many frames have begun since its free and every submission
//! begun by then has finished (`crate::host::retire`'s rule). At most
//! [`HELD_MOST`] wait; past that the oldest goes back early, or the new one
//! at once. The title never waits. Slots go back only inside the title's own
//! calls (a free, a frame begun), never on threads of ours.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// The title's records are 32 bytes.
const RECORD_SHIFT: u32 = 5;
/// The most slots of the pool (a bound only).
const POOL_SLOTS: u64 = 327_680;
/// A slot given back at most this many frames ago counts as recent.
pub const RECENT_FRAMES: u64 = 4;
/// The longest hold, in frames.
pub const MOST_FRAMES: u64 = 8;
/// The most slots held at once (about a tenth of the pool).
const HELD_MOST: usize = 1 << 15;
/// Frame stamps kept (a power of two is not needed).
const STAMPS: usize = 16;
/// The most slots given back in one drain.
const DRAIN_MOST: usize = 4_096;
/// A free drains when its place in the queue is a multiple of this.
const DRAIN_EVERY: usize = 64;

/// What was asked for.
pub struct Asked {
    /// Record the frame of each free and log what it shows.
    pub watch: bool,
    /// Frames a freed slot is held back (0: not held).
    pub hold: u64,
}

/// The hold in frames typed in `ORLA_VIEW_SLOT_HOLD`: none or 0 is off, 1 to
/// [`MOST_FRAMES`] is the hold, anything else is refused.
pub fn parse_hold(value: Option<&str>) -> Result<u64, ()> {
    match value {
        None => Ok(0),
        Some(text) => text.trim().parse::<u64>().ok().filter(|frames| *frames <= MOST_FRAMES).ok_or(()),
    }
}

/// The hold asked for, 0 when none or when the value is refused (a typo
/// never means a long hold).
fn asked_hold() -> u64 {
    let value = std::env::var_os("ORLA_VIEW_SLOT_HOLD").map(|v| v.to_string_lossy().into_owned());
    parse_hold(value.as_deref()).unwrap_or_else(|()| {
        tracing::warn!(value = value.as_deref().unwrap_or(""), "ORLA_VIEW_SLOT_HOLD is not 0 to {MOST_FRAMES} frames: view slots are not held");
        0
    })
}

/// The switches, read once; `None` when nothing is asked. The hold needs
/// the watch, so it turns it on.
pub fn asked() -> Option<&'static Asked> {
    static ASKED: OnceLock<Option<Asked>> = OnceLock::new();
    ASKED
        .get_or_init(|| {
            let hold = asked_hold();
            let watch = crate::switch::on("ORLA_VIEW_SLOT_WATCH") || hold > 0;
            watch.then_some(Asked { watch, hold })
        })
        .as_ref()
}

/// Where the title's free function as it was can be called: set by the
/// loader before the function's entry changes.
pub static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// The address of the global that holds the pool's base (0: not placed).
static BASE_AT: AtomicUsize = AtomicUsize::new(0);
/// Frame + 1 of each record's last free (0: never), made in [`placed`] only.
static FREED_AT: OnceLock<Box<[AtomicU32]>> = OnceLock::new();
/// The hold, made in [`placed`] when one is asked for.
static HOLD: OnceLock<Hold> = OnceLock::new();

/// Frees seen, and those whose slot is not a record of the pool.
static FREES: AtomicU64 = AtomicU64::new(0);
static ODD: AtomicU64 = AtomicU64::new(0);
/// By [`Seen`], then by class (see [`class`]).
static SEEN: [[AtomicU64; 3]; 2] = [const { [const { AtomicU64::new(0) }; 3] }; 2];

/// The loader put the hook in place: `base_at` is where the pool's base is.
pub fn placed(base_at: usize, asked: &Asked) {
    if !asked.watch {
        return;
    }
    BASE_AT.store(base_at, Ordering::Release);
    let table: Box<[AtomicU32]> = (0..POOL_SLOTS).map(|_| AtomicU32::new(0)).collect();
    let _ = FREED_AT.set(table);
    if asked.hold > 0 && HOLD.set(Hold::new(asked.hold, HELD_MOST)).is_ok() {
        tracing::info!("view slots: watched (ORLA_VIEW_SLOT_WATCH); held {} frames, at most {HELD_MOST} at once (ORLA_VIEW_SLOT_HOLD)", asked.hold);
    } else {
        tracing::info!("view slots: watched (ORLA_VIEW_SLOT_WATCH)");
    }
}

/// The pool's base now, 0 when unknown.
fn pool_base() -> u64 {
    let at = BASE_AT.load(Ordering::Acquire);
    if at == 0 {
        return 0;
    }
    // SAFETY: an 8-aligned global inside the title's image, which stays
    // mapped (the loader checked it lies inside the image).
    unsafe { std::ptr::read_volatile(at as *const u64) }
}

/// Which record of the pool `slot` is, given the pool's `base`.
fn index_of(slot: u64, base: u64) -> Option<usize> {
    if base == 0 || slot < base {
        return None;
    }
    let offset = slot - base;
    if offset & ((1 << RECORD_SHIFT) - 1) != 0 || offset >> RECORD_SHIFT >= POOL_SLOTS {
        return None;
    }
    usize::try_from(offset >> RECORD_SHIFT).ok()
}

/// The title's function as it was, called with `slot`: its `rax`.
fn push(slot: u64) -> u64 {
    let original = ORIGINAL.load(Ordering::Acquire);
    if original == 0 {
        return 0;
    }
    // SAFETY: the loader stored the moved function before the entry changed;
    // it takes the slot and returns its `rax`.
    let original: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(original) };
    original(slot)
}

/// Runs in place of the title's free function: notes the frame, then the
/// function as it was with the same slot. No panic, no allocation, no lock.
pub extern "system" fn freed(slot: u64) -> u64 {
    let frame = crate::frame::current();
    FREES.fetch_add(1, Ordering::Relaxed);
    let base = pool_base();
    let index = index_of(slot, base);
    if index.is_none() && base != 0 {
        ODD.fetch_add(1, Ordering::Relaxed);
    }
    if let Some(at) = index.and_then(|i| FREED_AT.get().and_then(|table| table.get(i))) {
        at.store(u32::try_from(frame + 1).unwrap_or(u32::MAX), Ordering::Relaxed);
    }
    // A held slot returns 0: the title's own function is not called for it
    // now (it is, later, from one of the title's calls).
    if let (Some(hold), Some(_)) = (HOLD.get(), index)
        && hold.free(Waiting { slot, frame, base }, &current, &push)
    {
        return 0;
    }
    push(slot)
}

/// Submissions finished and the pool's base, as they are now.
fn current() -> Now {
    Now { finished: crate::host::submissions().1, base: pool_base() }
}

/// A frame of the title has begun (`frame` is its number): stamps the
/// submissions begun so far, and gives back what has waited long enough.
/// One atomic load when nothing is held.
pub(crate) fn frame_begun(frame: u64) {
    let Some(hold) = HOLD.get() else {
        return;
    };
    hold.stamps.begun(frame, crate::host::submissions().0 + crate::queue::queued());
    hold.drain(&current, &push, DRAIN_MOST);
}

/// What kind of event saw a slot that showed a texture.
#[derive(Clone, Copy)]
pub(crate) enum Seen {
    /// Given a gray stand-in.
    Gray,
    /// Rewritten with another view.
    Rewrite,
}

/// Slot `handle` (the address of the title's record) showed a texture and
/// `what` happened to it: counted by when the title gave it back.
pub(crate) fn seen(handle: u64, what: Seen) {
    let Some(table) = FREED_AT.get() else {
        return;
    };
    let freed = index_of(handle, pool_base()).and_then(|i| table.get(i)).map(|at| at.load(Ordering::Relaxed));
    let class = class(freed, crate::frame::current());
    if let Some(count) = SEEN.get(what as usize).and_then(|row| row.get(class)) {
        count.fetch_add(1, Ordering::Relaxed);
    }
}

/// 0: given back within [`RECENT_FRAMES`]; 1: still the title's (or given
/// back longer ago); 2: not a slot of this pool. `freed` is the table's
/// entry (frame + 1 of the last free, 0 never).
fn class(freed: Option<u32>, now: u64) -> usize {
    match freed {
        None => 2,
        Some(0) => 1,
        Some(f) => usize::from(now.saturating_sub(u64::from(f) - 1) > RECENT_FRAMES),
    }
}

/// The line text for the counts: frees and those outside the pool, and by
/// [`Seen`] and class what was seen.
fn render(frees: u64, odd: u64, seen: [[u64; 3]; 2]) -> String {
    let [[g0, g1, g2], [r0, r1, r2]] = seen;
    format!(
        "view slots (ORLA_VIEW_SLOT_WATCH), since the start: {frees} given back by the title ({odd} outside its pool); of slots that showed a texture, gray stand-ins: {g0} given back within {RECENT_FRAMES} frames, {g1} still the title's, {g2} of another heap; rewritten: {r0} given back within {RECENT_FRAMES} frames, {r1} still the title's, {r2} of another heap"
    )
}

/// The log line, once every 5 seconds from the meter; nothing unless the
/// watch is placed.
pub(crate) fn line() {
    if FREED_AT.get().is_none() {
        return;
    }
    let seen = [0, 1].map(|what| [0, 1, 2].map(|class| SEEN[what][class].load(Ordering::Relaxed)));
    let held = HOLD.get().map(Hold::text).unwrap_or_default();
    tracing::info!("{}{held}", render(FREES.load(Ordering::Relaxed), ODD.load(Ordering::Relaxed), seen));
}

/// A slot kept out of the pool: its record, the frame it was freed in, and
/// the pool's base then.
#[derive(Clone, Copy)]
struct Waiting {
    slot: u64,
    frame: u64,
    base: u64,
}

/// One place of a [`Ring`].
struct Cell {
    seq: AtomicUsize,
    slot: AtomicU64,
    frame: AtomicU64,
    base: AtomicU64,
}

/// A bounded queue without locks: any thread puts, one at a time takes
/// (the caller holds the drain flag). A cell's number says whose turn it is.
struct Ring {
    cells: Box<[Cell]>,
    mask: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
}

impl Ring {
    /// A queue of `capacity` places, made a power of two of at least 2.
    fn new(capacity: usize) -> Ring {
        let capacity = capacity.max(2).next_power_of_two();
        let cells = (0..capacity)
            .map(|i| Cell { seq: AtomicUsize::new(i), slot: AtomicU64::new(0), frame: AtomicU64::new(0), base: AtomicU64::new(0) })
            .collect();
        Ring { cells, mask: capacity - 1, head: AtomicUsize::new(0), tail: AtomicUsize::new(0) }
    }

    fn capacity(&self) -> usize {
        self.mask + 1
    }

    /// Puts `w` at the end: its position, or `None` when full. Any thread.
    fn put(&self, w: Waiting) -> Option<usize> {
        let mut pos = self.tail.load(Ordering::Relaxed);
        loop {
            let cell = self.cells.get(pos & self.mask)?;
            let turn = cell.seq.load(Ordering::Acquire) as isize - pos as isize;
            if turn == 0 {
                match self.tail.compare_exchange_weak(pos, pos.wrapping_add(1), Ordering::Relaxed, Ordering::Relaxed) {
                    Ok(_) => {
                        cell.slot.store(w.slot, Ordering::Relaxed);
                        cell.frame.store(w.frame, Ordering::Relaxed);
                        cell.base.store(w.base, Ordering::Relaxed);
                        cell.seq.store(pos.wrapping_add(1), Ordering::Release);
                        return Some(pos);
                    }
                    Err(now) => pos = now,
                }
            } else if turn < 0 {
                return None;
            } else {
                pos = self.tail.load(Ordering::Relaxed);
            }
        }
    }

    /// The first one waiting, left in place. Only under the drain flag.
    fn oldest(&self) -> Option<Waiting> {
        let pos = self.head.load(Ordering::Relaxed);
        let cell = self.cells.get(pos & self.mask)?;
        if cell.seq.load(Ordering::Acquire) != pos.wrapping_add(1) {
            return None;
        }
        Some(Waiting {
            slot: cell.slot.load(Ordering::Relaxed),
            frame: cell.frame.load(Ordering::Relaxed),
            base: cell.base.load(Ordering::Relaxed),
        })
    }

    /// Drops the first one waiting (after [`Ring::oldest`] returned it).
    /// Only under the drain flag.
    fn take(&self) {
        let pos = self.head.load(Ordering::Relaxed);
        if let Some(cell) = self.cells.get(pos & self.mask) {
            self.head.store(pos.wrapping_add(1), Ordering::Relaxed);
            cell.seq.store(pos.wrapping_add(self.capacity()), Ordering::Release);
        }
    }

    /// How many wait (a moment's count while others put).
    fn len(&self) -> usize {
        self.tail.load(Ordering::Relaxed).wrapping_sub(self.head.load(Ordering::Relaxed)).min(self.capacity())
    }
}

/// When each of the last [`STAMPS`] frames began: the submissions begun by
/// then. A later frame in the same place carries a larger number, which only
/// means a longer wait.
struct Stamps {
    frame: [AtomicU64; STAMPS],
    submitted: [AtomicU64; STAMPS],
}

impl Stamps {
    fn new() -> Stamps {
        Stamps { frame: [const { AtomicU64::new(0) }; STAMPS], submitted: [const { AtomicU64::new(0) }; STAMPS] }
    }

    /// Frame `frame` began with `submitted` submissions begun or queued.
    fn begun(&self, frame: u64, submitted: u64) {
        let i = (frame % STAMPS as u64) as usize;
        if let (Some(count), Some(at)) = (self.submitted.get(i), self.frame.get(i)) {
            count.store(submitted, Ordering::Relaxed);
            at.store(frame, Ordering::Release);
        }
    }

    /// The submissions that must have finished once frame `frame` has
    /// begun; `None` while it has not.
    fn due(&self, frame: u64) -> Option<u64> {
        let i = (frame % STAMPS as u64) as usize;
        let at = self.frame.get(i)?.load(Ordering::Acquire);
        if at < frame {
            return None;
        }
        Some(self.submitted.get(i)?.load(Ordering::Relaxed))
    }
}

/// What a release looks at: submissions finished, the pool's base.
struct Now {
    finished: u64,
    base: u64,
}

/// The one who drains: the flag is set while it lives. It never waits.
struct Drainer<'a>(&'a AtomicBool);

impl Drop for Drainer<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Slots kept out of the pool for some frames.
struct Hold {
    frames: u64,
    ring: Ring,
    stamps: Stamps,
    draining: AtomicBool,
    given: AtomicU64,
    early: AtomicU64,
    straight: AtomicU64,
    dropped: AtomicU64,
    top: AtomicU64,
}

impl Hold {
    fn new(frames: u64, capacity: usize) -> Hold {
        Hold {
            frames,
            ring: Ring::new(capacity),
            stamps: Stamps::new(),
            draining: AtomicBool::new(false),
            given: AtomicU64::new(0),
            early: AtomicU64::new(0),
            straight: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            top: AtomicU64::new(0),
        }
    }

    /// Whether `w` has waited its frames and the submissions begun by then
    /// have finished (`finished` submissions are done).
    fn ready(&self, w: &Waiting, finished: u64) -> bool {
        self.stamps.due(w.frame + self.frames).is_some_and(|stamp| finished >= stamp)
    }

    fn try_flag(&self) -> Option<Drainer<'_>> {
        (!self.draining.swap(true, Ordering::Acquire)).then_some(Drainer(&self.draining))
    }

    /// Gives `w` back to the pool, unless the pool moved or is gone (then it
    /// is dropped: never pushed into another pool). Whether it was pushed.
    fn give(&self, w: &Waiting, base_now: u64, push: &impl Fn(u64) -> u64) -> bool {
        if base_now == 0 || base_now != w.base {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        push(w.slot);
        true
    }

    /// The title freed `w`. `true`: held (the caller does not push it).
    /// `false`: it was given back at once because the queue was full and
    /// busy (the caller pushes it).
    fn free(&self, w: Waiting, now: &impl Fn() -> Now, push: &impl Fn(u64) -> u64) -> bool {
        if let Some(pos) = self.ring.put(w) {
            self.held(pos, now, push);
            return true;
        }
        if let Some(flag) = self.try_flag() {
            if let Some(oldest) = self.ring.oldest() {
                self.ring.take();
                if self.give(&oldest, now().base, push) {
                    self.early.fetch_add(1, Ordering::Relaxed);
                }
            }
            drop(flag);
            if let Some(pos) = self.ring.put(w) {
                self.held(pos, now, push);
                return true;
            }
        }
        self.straight.fetch_add(1, Ordering::Relaxed);
        false
    }

    /// Notes a put at `pos` and drains now and then, and when over half full.
    fn held(&self, pos: usize, now: &impl Fn() -> Now, push: &impl Fn(u64) -> u64) {
        let len = self.ring.len();
        self.top.fetch_max(len as u64, Ordering::Relaxed);
        if pos % DRAIN_EVERY == 0 || len > self.ring.capacity() / 2 {
            self.drain(now, push, DRAIN_MOST);
        }
    }

    /// Gives back, oldest first, up to `most` slots that are ready. Nothing
    /// happens when another drain is running.
    fn drain(&self, now: &impl Fn() -> Now, push: &impl Fn(u64) -> u64, most: usize) {
        let Some(_flag) = self.try_flag() else {
            return;
        };
        let at = now();
        for _ in 0..most {
            let Some(oldest) = self.ring.oldest() else {
                break;
            };
            if !self.ready(&oldest, at.finished) {
                break;
            }
            self.ring.take();
            if self.give(&oldest, at.base, push) {
                self.given.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// The end of the log line.
    fn text(&self) -> String {
        format!(
            "; held {} frames (ORLA_VIEW_SLOT_HOLD): {} now, {} at most, {} given back after, {} early (queue full), {} at once (queue busy), {} dropped (pool moved)",
            self.frames,
            self.ring.len(),
            self.top.load(Ordering::Relaxed),
            self.given.load(Ordering::Relaxed),
            self.early.load(Ordering::Relaxed),
            self.straight.load(Ordering::Relaxed),
            self.dropped.load(Ordering::Relaxed),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_of_the_pool_only_have_an_index() {
        let base = 0x1000_0000;
        assert_eq!(index_of(base, base), Some(0));
        assert_eq!(index_of(base + 32 * 5, base), Some(5));
        assert_eq!(index_of(base + 33, base), None);
        assert_eq!(index_of(base - 32, base), None);
        assert_eq!(index_of(base + 32 * POOL_SLOTS, base), None);
        assert_eq!(index_of(base + 32 * (POOL_SLOTS - 1), base), Some(POOL_SLOTS as usize - 1));
        assert_eq!(index_of(base + 32 * 5, 0), None);
        assert_eq!(index_of(0, 0), None);
    }

    #[test]
    fn a_slot_given_back_within_four_frames_is_recent() {
        assert_eq!(class(Some(11), 14), 0);
        assert_eq!(class(Some(11), 15), 1);
        assert_eq!(class(Some(0), 100), 1);
        assert_eq!(class(None, 5), 2);
        assert_eq!(class(Some(11), 3), 0, "a frame counter that looks back stays recent");
        assert_eq!(class(Some(u32::MAX), u64::MAX), 1);
    }

    #[test]
    fn the_line_names_each_count() {
        let text = render(10, 2, [[1, 2, 3], [4, 5, 6]]);
        assert!(text.starts_with("view slots (ORLA_VIEW_SLOT_WATCH), since the start: 10 given back by the title (2 outside its pool);"));
        assert!(text.contains("gray stand-ins: 1 given back within 4 frames, 2 still the title's, 3 of another heap;"));
        assert!(text.ends_with("rewritten: 4 given back within 4 frames, 5 still the title's, 6 of another heap"));
    }

    static LAST: AtomicU64 = AtomicU64::new(0);
    extern "system" fn original(slot: u64) -> u64 {
        LAST.store(slot, Ordering::SeqCst);
        slot ^ 0xff
    }

    /// The only test that sets the module's state: the pool's base is a
    /// global of ours, the original a function of ours.
    #[test]
    fn a_free_is_noted_and_passed_on_unchanged() {
        let global: &'static u64 = Box::leak(Box::new(0x2000_0000u64));
        let function: extern "system" fn(u64) -> u64 = original;
        ORIGINAL.store(function as usize, Ordering::SeqCst);
        placed(std::ptr::from_ref(global) as usize, &Asked { watch: true, hold: 0 });
        let before = |what: usize, class: usize| SEEN[what][class].load(Ordering::SeqCst);
        let (recent, still, other) = (before(0, 0), before(0, 1), before(0, 2));
        let slot = 0x2000_0000 + 32 * 7;
        assert_eq!(freed(slot), slot ^ 0xff, "the original's rax comes back unchanged");
        assert_eq!(LAST.load(Ordering::SeqCst), slot);
        assert_ne!(FREED_AT.get().unwrap()[7].load(Ordering::SeqCst), 0);
        let odd = ODD.load(Ordering::SeqCst);
        assert_eq!(freed(0x2000_0000 + 5), (0x2000_0000 + 5) ^ 0xff);
        assert!(ODD.load(Ordering::SeqCst) > odd);
        seen(slot, Seen::Gray);
        seen(0x2000_0000 + 32 * 9, Seen::Gray);
        seen(0x10, Seen::Gray);
        assert!(before(0, 0) > recent);
        assert!(before(0, 1) > still);
        assert!(before(0, 2) > other);
        line();
    }

    #[test]
    fn parse_hold_takes_zero_to_eight_and_refuses_the_rest() {
        assert_eq!(parse_hold(None), Ok(0));
        assert_eq!(parse_hold(Some("0")), Ok(0));
        assert_eq!(parse_hold(Some("3")), Ok(3));
        assert_eq!(parse_hold(Some(" 8 ")), Ok(8));
        for bad in ["9", "-1", "3.5", "x", ""] {
            assert_eq!(parse_hold(Some(bad)), Err(()), "{bad:?}");
        }
    }

    fn waiting(slot: u64, frame: u64, base: u64) -> Waiting {
        Waiting { slot, frame, base }
    }

    #[test]
    fn the_ring_keeps_order_and_says_when_full() {
        let ring = Ring::new(4);
        assert_eq!(ring.capacity(), 4);
        for i in 0..4 {
            assert_eq!(ring.put(waiting(i, i + 10, 7)), Some(i as usize));
        }
        assert_eq!(ring.len(), 4);
        assert!(ring.put(waiting(9, 0, 0)).is_none());
        for i in 0..2 {
            let w = ring.oldest().expect("one waits");
            assert_eq!((w.slot, w.frame, w.base), (i, i + 10, 7));
            ring.take();
        }
        assert_eq!(ring.len(), 2);
        assert!(ring.put(waiting(4, 0, 0)).is_some(), "a place is free again");
        let mut order = Vec::new();
        while let Some(w) = ring.oldest() {
            order.push(w.slot);
            ring.take();
        }
        assert_eq!(order, [2, 3, 4]);
        assert_eq!(ring.len(), 0);
        assert!(ring.oldest().is_none());
    }

    #[test]
    fn the_ring_loses_and_repeats_nothing_across_threads() {
        const PER: u64 = 10_000;
        const THREADS: u64 = 4;
        let ring = Ring::new(1 << 10);
        let taken = std::thread::scope(|scope| {
            for t in 0..THREADS {
                let ring = &ring;
                scope.spawn(move || {
                    for i in 0..PER {
                        let slot = t * PER + i;
                        while ring.put(waiting(slot, slot * 2, slot * 3)).is_none() {
                            std::thread::yield_now();
                        }
                    }
                });
            }
            let consumer = scope.spawn(|| {
                let mut got = Vec::new();
                while (got.len() as u64) < PER * THREADS {
                    match ring.oldest() {
                        Some(w) => {
                            assert_eq!((w.frame, w.base), (w.slot * 2, w.slot * 3), "a cell is read whole");
                            ring.take();
                            got.push(w.slot);
                        }
                        None => std::thread::yield_now(),
                    }
                }
                got
            });
            consumer.join().expect("the consumer finishes")
        });
        let sum: u64 = taken.iter().sum();
        let mut sorted = taken;
        sorted.sort_unstable();
        sorted.dedup();
        let total = PER * THREADS;
        assert_eq!(sorted.len() as u64, total);
        assert_eq!(sum, total * (total - 1) / 2);
    }

    #[test]
    fn a_stamp_is_due_only_once_its_frame_began() {
        let stamps = Stamps::new();
        assert_eq!(stamps.due(8), None);
        stamps.begun(7, 90);
        assert_eq!(stamps.due(8), None);
        stamps.begun(8, 100);
        assert_eq!(stamps.due(8), Some(100));
        assert_eq!(stamps.due(9), None);
        stamps.begun(24, 300);
        assert_eq!(stamps.due(8), Some(300), "a later frame in the same place only waits longer");
    }

    const BASE: u64 = 0x4000_0000;

    /// A recording push, and the pool's state as the hold sees it.
    struct Pool {
        pushed: std::sync::Mutex<Vec<u64>>,
        finished: AtomicU64,
        base: AtomicU64,
    }

    impl Pool {
        fn new() -> Pool {
            Pool { pushed: Default::default(), finished: AtomicU64::new(0), base: AtomicU64::new(BASE) }
        }
        fn push(&self, slot: u64) -> u64 {
            self.pushed.lock().unwrap().push(slot);
            0
        }
        fn now(&self) -> Now {
            Now { finished: self.finished.load(Ordering::SeqCst), base: self.base.load(Ordering::SeqCst) }
        }
        fn pushed(&self) -> Vec<u64> {
            self.pushed.lock().unwrap().clone()
        }
    }

    fn record(i: u64) -> u64 {
        BASE + 32 * i
    }

    #[test]
    fn a_held_slot_waits_for_its_frames_and_its_submissions() {
        let pool = Pool::new();
        let (push, now) = (|s| pool.push(s), || pool.now());
        let hold = Hold::new(3, 8);
        assert!(hold.free(waiting(record(1), 5, BASE), &now, &push), "held");
        assert!(pool.pushed().is_empty());
        for frame in 6..=7 {
            hold.stamps.begun(frame, 100);
        }
        pool.finished.store(1_000, Ordering::SeqCst);
        hold.drain(&now, &push, 10);
        assert!(pool.pushed().is_empty(), "frame 8 has not begun");
        hold.stamps.begun(8, 100);
        pool.finished.store(99, Ordering::SeqCst);
        hold.drain(&now, &push, 10);
        assert!(pool.pushed().is_empty(), "a submission begun by then has not finished");
        pool.finished.store(100, Ordering::SeqCst);
        hold.drain(&now, &push, 10);
        assert_eq!(pool.pushed(), [record(1)]);
        assert_eq!(hold.given.load(Ordering::SeqCst), 1);
        hold.drain(&now, &push, 10);
        assert_eq!(pool.pushed().len(), 1, "given back once");
    }

    #[test]
    fn a_full_queue_gives_back_the_oldest_first_and_never_waits() {
        let pool = Pool::new();
        let (push, now) = (|s| pool.push(s), || pool.now());
        let hold = Hold::new(3, 2);
        assert!(hold.free(waiting(record(1), 1, BASE), &now, &push));
        assert!(hold.free(waiting(record(2), 1, BASE), &now, &push));
        assert!(hold.free(waiting(record(3), 1, BASE), &now, &push));
        assert_eq!(pool.pushed(), [record(1)]);
        assert_eq!(hold.early.load(Ordering::SeqCst), 1);
        assert_eq!(hold.ring.len(), 2);
        assert_eq!(hold.ring.oldest().map(|w| w.slot), Some(record(2)));
    }

    #[test]
    fn a_busy_drain_lets_the_new_slot_through_at_once() {
        let pool = Pool::new();
        let (push, now) = (|s| pool.push(s), || pool.now());
        let hold = Hold::new(3, 2);
        assert!(hold.free(waiting(record(1), 1, BASE), &now, &push));
        assert!(hold.free(waiting(record(2), 1, BASE), &now, &push));
        hold.draining.store(true, Ordering::SeqCst);
        assert!(!hold.free(waiting(record(4), 1, BASE), &now, &push), "not held: the caller pushes it");
        assert_eq!(hold.straight.load(Ordering::SeqCst), 1);
        assert!(pool.pushed().is_empty());
        assert_eq!(hold.ring.len(), 2);
        assert_eq!(hold.ring.oldest().map(|w| w.slot), Some(record(1)));
    }

    #[test]
    fn a_moved_or_gone_pool_drops_what_was_held() {
        for moved in [BASE + 0x1000, 0] {
            let pool = Pool::new();
            let (push, now) = (|s| pool.push(s), || pool.now());
            let hold = Hold::new(1, 8);
            assert!(hold.free(waiting(record(1), 2, BASE), &now, &push));
            hold.stamps.begun(3, 0);
            pool.base.store(moved, Ordering::SeqCst);
            hold.drain(&now, &push, 10);
            assert!(pool.pushed().is_empty(), "base {moved:#x}");
            assert_eq!(hold.dropped.load(Ordering::SeqCst), 1);
            assert_eq!(hold.given.load(Ordering::SeqCst), 0);
            assert_eq!(hold.ring.len(), 0, "taken, not kept");
        }
    }

    #[test]
    fn each_slot_is_given_back_once() {
        let pool = Pool::new();
        let (push, now) = (|s| pool.push(s), || pool.now());
        let hold = Hold::new(2, 8);
        let mut at_once = 0usize;
        for i in 0..1_000u64 {
            let frame = i / 7;
            if i % 7 == 0 {
                hold.stamps.begun(frame, i / 2);
                // Half the time the card lags, so the queue fills up.
                let lag = if (i / 100) % 2 == 1 { 40 } else { 0 };
                pool.finished.store((i / 2).saturating_sub(lag), Ordering::SeqCst);
            }
            hold.draining.store(i % 50 == 25, Ordering::SeqCst);
            if !hold.free(waiting(record(i), frame, BASE), &now, &push) {
                pool.push(record(i));
                at_once += 1;
            }
            hold.draining.store(false, Ordering::SeqCst);
            if i % 3 == 0 {
                hold.drain(&now, &push, 5);
            }
        }
        let pushed = pool.pushed();
        assert_eq!(pushed.len() + hold.ring.len(), 1_000, "pushed plus still held is every free");
        assert!(at_once > 0, "the busy case happened");
        assert!(hold.early.load(Ordering::SeqCst) > 0, "the full case happened");
        assert!(hold.given.load(Ordering::SeqCst) > 0, "the due case happened");
        let mut sorted = pushed.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), pushed.len(), "no slot repeats");
    }

    #[test]
    fn the_held_part_of_the_line_names_each_count() {
        let hold = Hold::new(3, 8);
        hold.top.store(5, Ordering::SeqCst);
        hold.given.store(4, Ordering::SeqCst);
        hold.early.store(3, Ordering::SeqCst);
        hold.straight.store(2, Ordering::SeqCst);
        hold.dropped.store(1, Ordering::SeqCst);
        assert_eq!(
            hold.text(),
            "; held 3 frames (ORLA_VIEW_SLOT_HOLD): 0 now, 5 at most, 4 given back after, 3 early (queue full), 2 at once (queue busy), 1 dropped (pool moved)"
        );
    }
}
