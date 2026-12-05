//! The reaper (`ORLA_REAPER=1`; off by default): a thread of its own
//! ("orla-reaper") resets the host lists of landed flights and gives
//! them back to the pool of idle lists (`crate::list::recycle`). Without it
//! the thread that prepares submissions does that after each one
//! ([`super::land`]), and that thread is the frame's limit.
//!
//! What it may take, and why nothing changes for what it takes:
//!
//! - Only what [`super::land`] took out of the line's `landed`: lists of
//!   flights the card has run and that were settled or landed, their
//!   descriptor tables released already. A list that has not landed is never
//!   in there, so none is reset before its landing.
//! - The reset already runs on whatever thread calls [`super::land`] (the
//!   preparing thread, the late helper, the send stage), outside the
//!   submission lock, and two of them may be at it at once, each with the
//!   lists it took. One more thread doing the same is nothing new.
//! - What a list held for its commands (uploads, state, kept references)
//!   is not dropped by the reset: it retires ([`super::retire`]) and waits
//!   for the submissions running then, plus [`super::bury_lag`]. Retired
//!   from this thread it gets a number no lower than it would have got on
//!   the thread that landed it (the count of submissions begun only grows),
//!   so it goes no sooner.
//! - Nothing waits for a reset but the pool: a list that is wanted while
//!   its reset still waits here is made new.
//!
//! What waits here keeps its memory (a list its scratch chunks), so the
//! line is bounded (`ORLA_REAPER_LIMIT`, [`LIMIT`]): once it holds that
//! many lists, the thread that landed more resets them itself, as with the
//! switch off. The same if the thread could not be started or has ended.
//!
//! The dropping of retired objects ([`super::bury`]) stays where it was: it
//! is already done away from the landing thread, in order with the other
//! things let go there ([`super::later`]), and that order is not this
//! thread's to change.

use std::ffi::OsStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};

/// The host lists of landed flights as the line keeps them: each flight's
/// lists, and which of them ran.
pub(super) type Landed = Vec<(Vec<crate::list::Detached>, Vec<usize>)>;

/// The most lists that may wait for the thread when `ORLA_REAPER_LIMIT`
/// does not say.
const LIMIT: u64 = 4096;

/// Whether the variable's value turns the reaper on: `1` and nothing else.
fn switched_on(value: Option<&OsStr>) -> bool {
    value.is_some_and(|v| v == "1")
}

/// The bound from the variable's value: a number of lists (`0`: no bound),
/// [`LIMIT`] when it is unset or not a number.
fn limit_from(value: Option<&str>) -> u64 {
    value.and_then(|v| v.trim().parse().ok()).unwrap_or(LIMIT)
}

/// Whether a line that holds `held` things may take more under the bound
/// `limit` (0: always). One batch may carry it past the bound; the next
/// waits until it is below again.
fn has_room(held: u64, limit: u64) -> bool {
    limit == 0 || held < limit
}

/// Whether the reaper is asked for (`ORLA_REAPER=1`), read once.
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| switched_on(std::env::var_os("ORLA_REAPER").as_deref()))
}

/// The bound in force (`ORLA_REAPER_LIMIT`), read once.
fn limit() -> u64 {
    static SET: OnceLock<u64> = OnceLock::new();
    *SET.get_or_init(|| limit_from(std::env::var("ORLA_REAPER_LIMIT").ok().as_deref()))
}

/// What a line's two ends share.
struct Held {
    /// Things handed over and not done with yet.
    count: AtomicU64,
    /// Things refused because the line was full, since the start.
    refused: AtomicU64,
    /// Set when the thread has ended: nothing more comes off the line.
    gone: AtomicBool,
    /// For [`Line::drain`]: told each time a batch is done with.
    lock: Mutex<()>,
    moved: Condvar,
}

/// Why a line gave back what it was handed.
#[derive(Debug, PartialEq, Eq)]
enum Refused {
    /// It held this many things, the bound or more.
    Full(u64),
    /// Its thread has ended.
    Gone,
}

/// The sending end of a thread that is handed batches of things and deals
/// with them in the order they come.
struct Line<T> {
    tx: mpsc::Sender<(u64, T)>,
    held: Arc<Held>,
}

/// Takes a batch's things off the count when the thread is done with it,
/// also if that panicked.
struct Off<'a>(&'a Held, u64);

impl Drop for Off<'_> {
    fn drop(&mut self) {
        self.0.count.fetch_sub(self.1, Ordering::AcqRel);
        let _told = self.0.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.0.moved.notify_all();
    }
}

/// Says that the thread has ended, however it ended.
struct Gone(Arc<Held>);

impl Drop for Gone {
    fn drop(&mut self) {
        self.0.gone.store(true, Ordering::Release);
        let _told = self.0.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.0.moved.notify_all();
    }
}

impl<T: Send + 'static> Line<T> {
    /// Starts the thread `name`, which gives each batch to `work`. The handle
    /// that comes with it is for joining the thread once the line is dropped.
    fn start(name: &str, work: impl Fn(T) + Send + 'static) -> std::io::Result<(Self, std::thread::JoinHandle<()>)> {
        let (tx, rx) = mpsc::channel::<(u64, T)>();
        let held = Arc::new(Held {
            count: AtomicU64::new(0),
            refused: AtomicU64::new(0),
            gone: AtomicBool::new(false),
            lock: Mutex::new(()),
            moved: Condvar::new(),
        });
        let theirs = held.clone();
        let thread = std::thread::Builder::new().name(name.into()).spawn(move || {
            // (Said last, once what still waited has been dropped with `rx`.)
            let gone = Gone(theirs);
            let rx = rx;
            for (count, what) in &rx {
                let _off = Off(&gone.0, count);
                work(what);
            }
        })?;
        Ok((Self { tx, held }, thread))
    }

    /// Hands `what`, `count` things, to the thread, if the line holds fewer
    /// than `limit` ([`has_room`]). Given back otherwise, and if the thread
    /// has ended, for the caller to deal with on its own thread.
    fn hand(&self, limit: u64, count: u64, what: T) -> Result<(), (T, Refused)> {
        // Counted before it is sent: the thread takes off what was put on.
        let more = |held: u64| has_room(held, limit).then(|| held.saturating_add(count));
        if let Err(held) = self.held.count.fetch_update(Ordering::AcqRel, Ordering::Acquire, more) {
            self.held.refused.fetch_add(count, Ordering::Relaxed);
            return Err((what, Refused::Full(held)));
        }
        self.tx.send((count, what)).map_err(|mpsc::SendError((_, what))| {
            self.held.count.fetch_sub(count, Ordering::AcqRel);
            (what, Refused::Gone)
        })
    }

    /// Waits until the thread is done with everything handed so far, or has
    /// ended.
    fn drain(&self) {
        let mut waiting = self.held.lock.lock().unwrap_or_else(|e| e.into_inner());
        while self.held.count.load(Ordering::Acquire) != 0 && !self.held.gone.load(Ordering::Acquire) {
            // (In slices: a hand-over is counted without this lock.)
            let slice = std::time::Duration::from_millis(20);
            waiting = self.held.moved.wait_timeout(waiting, slice).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

/// Landed lists on their way to the thread.
struct Batch(Landed);

// SAFETY: host lists the card has run and nothing records into or names any
// more, with what they held (D3D12 objects, free-threaded, and counted
// references): the line of flights kept them the same way, for whichever
// thread came to reset them.
unsafe impl Send for Batch {}

/// The reaper's line, its thread started at the first use; `None` when the
/// switch is off or there is no thread.
fn line() -> Option<&'static Line<Batch>> {
    if !on() {
        return None;
    }
    static LINE: OnceLock<Option<Line<Batch>>> = OnceLock::new();
    LINE.get_or_init(|| match Line::start("orla-reaper", reset_batch) {
        // (The host is never taken down, so the thread is never joined: it
        // ends with the process, as the others do.)
        Ok((line, _thread)) => {
            tracing::info!(
                limit = limit(),
                "landed lists are reset and given back by a thread of its own (ORLA_REAPER=1, ORLA_REAPER_LIMIT)"
            );
            Some(line)
        }
        Err(e) => {
            tracing::warn!(error = %e, "no thread for the reaper: landed lists are reset by the thread that landed them (ORLA_REAPER=1)");
            None
        }
    })
    .as_ref()
}

/// What the thread does with a batch: [`super::land`]'s reset.
fn reset_batch(Batch(landed): Batch) {
    let _resetting = crate::timeline::span("reaper: landed lists reset and given back");
    for (lists, order) in landed {
        crate::list::recycle(lists, &order);
    }
    // (What the resets retired is not left in this thread's own batch while
    // it sleeps.)
    super::flush_retired_local();
}

/// How many lists `landed` is, as the line counts them.
fn lists_of(landed: &Landed) -> u64 {
    landed.iter().map(|(lists, _)| lists.len() as u64).sum()
}

/// Hands the lists [`super::land`] took to the reaper. `Err` gives them
/// back for the caller to reset as before: the switch is off, there is
/// nothing to reset, the line is full or its thread is not there.
pub(super) fn reset(landed: Landed) -> Result<(), Landed> {
    let Some(line) = line() else {
        return Err(landed);
    };
    let count = lists_of(&landed);
    if count == 0 {
        return Err(landed);
    }
    line.hand(limit(), count, Batch(landed)).map_err(|(Batch(landed), why)| {
        static TOLD: std::sync::Once = std::sync::Once::new();
        TOLD.call_once(|| match why {
            Refused::Full(held) => tracing::info!(
                held,
                limit = limit(),
                "the reaper's line is full: landed lists it cannot take are reset by the thread that landed them (said once)"
            ),
            Refused::Gone => tracing::warn!("the reaper's thread has ended: landed lists are reset by the thread that landed them"),
        });
        landed
    })
}

/// Waits until the reaper has reset everything handed to it so far (nothing
/// to wait for with the switch off). For whoever takes the host down: the
/// lists that wait here hold host objects, which go before the device does.
/// The host lives as long as the process today, so nothing calls it yet.
#[allow(dead_code)]
pub(super) fn drain() {
    if let Some(line) = line() {
        line.drain();
    }
}

#[cfg(test)]
mod tests {
    use super::{LIMIT, Line, Refused, has_room, limit_from, switched_on};
    use std::ffi::OsStr;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, mpsc};

    #[test]
    fn only_one_turns_it_on() {
        assert!(!switched_on(None));
        for off in ["", "0", "2", "true", "on", " 1", "11"] {
            assert!(!switched_on(Some(OsStr::new(off))), "{off:?}");
        }
        assert!(switched_on(Some(OsStr::new("1"))));
    }

    #[test]
    fn the_bound_is_the_number_given_or_the_default() {
        assert_eq!(limit_from(None), LIMIT);
        assert_eq!(LIMIT, 4096);
        assert_eq!(limit_from(Some("")), LIMIT);
        assert_eq!(limit_from(Some("many")), LIMIT);
        assert_eq!(limit_from(Some("-3")), LIMIT);
        assert_eq!(limit_from(Some(" 512 ")), 512);
        assert_eq!(limit_from(Some("0")), 0);
    }

    #[test]
    fn a_line_has_room_below_its_bound() {
        assert!(has_room(0, 1));
        assert!(has_room(4095, 4096));
        assert!(!has_room(4096, 4096));
        assert!(!has_room(9000, 4096));
        // No bound.
        assert!(has_room(0, 0));
        assert!(has_room(u64::MAX, 0));
    }

    /// A line whose thread stands still until `go` is sent to (or dropped),
    /// and then notes what it is given.
    fn held_line() -> (Line<u32>, std::thread::JoinHandle<()>, mpsc::Sender<()>, Arc<Mutex<Vec<u32>>>) {
        let (go, wait) = mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let theirs = seen.clone();
        let (line, thread) = Line::start("orla-reaper-test", move |what: u32| {
            let _ = wait.lock().unwrap().recv();
            theirs.lock().unwrap().push(what);
        })
        .unwrap();
        (line, thread, go, seen)
    }

    /// A full line gives back what it is handed, and takes again once the
    /// thread has caught up; everything it took is dealt with in order, and
    /// nothing is left when the thread is joined.
    #[test]
    fn a_full_line_gives_back_and_an_emptied_one_takes_again() {
        let (line, thread, go, seen) = held_line();
        assert_eq!(line.hand(4, 3, 1), Ok(()));
        // Below the bound still: one batch may pass it.
        assert_eq!(line.hand(4, 3, 2), Ok(()));
        assert_eq!(line.held.count.load(Ordering::Acquire), 6);
        assert_eq!(line.hand(4, 1, 3), Err((3, Refused::Full(6))));
        assert_eq!(line.hand(6, 1, 3), Err((3, Refused::Full(6))));
        assert_eq!(line.held.refused.load(Ordering::Relaxed), 2);
        assert_eq!(line.held.count.load(Ordering::Acquire), 6, "what is given back is not counted");
        // No bound: taken however much waits.
        assert_eq!(line.hand(0, 2, 4), Ok(()));
        drop(go);
        line.drain();
        assert_eq!(line.held.count.load(Ordering::Acquire), 0);
        assert_eq!(*seen.lock().unwrap(), [1, 2, 4]);
        assert_eq!(line.hand(4, 4, 5), Ok(()));
        line.drain();
        drop(line);
        thread.join().unwrap();
        assert_eq!(*seen.lock().unwrap(), [1, 2, 4, 5]);
    }

    /// Dropping the line lets the thread finish what it was handed before it
    /// ends: joined, nothing is left undone.
    #[test]
    fn what_was_handed_is_done_before_the_thread_ends() {
        let done = Arc::new(AtomicU64::new(0));
        let theirs = done.clone();
        let (line, thread) = Line::start("orla-reaper-test", move |n: u64| {
            theirs.fetch_add(n, Ordering::AcqRel);
        })
        .unwrap();
        for n in 1..=100 {
            assert_eq!(line.hand(0, 1, n), Ok(()));
        }
        let held = line.held.clone();
        drop(line);
        thread.join().unwrap();
        assert_eq!(done.load(Ordering::Acquire), 5050);
        assert_eq!(held.count.load(Ordering::Acquire), 0);
        assert!(held.gone.load(Ordering::Acquire));
    }

    /// Says when it is dropped.
    struct Told(Arc<AtomicU64>);
    impl Drop for Told {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::AcqRel);
        }
    }

    /// A thread that ended (its work panicked) takes nothing more: what is
    /// handed comes back, uncounted, a wait for it returns, and what still
    /// waited in the line was dropped, not lost.
    #[test]
    fn a_line_whose_thread_ended_gives_everything_back() {
        let dropped = Arc::new(AtomicU64::new(0));
        let (go, wait) = mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let (line, thread) = Line::start("orla-reaper-test", move |_: Told| {
            let _ = wait.lock().unwrap().recv();
            panic!("the work failed (meant to: a test)");
        })
        .unwrap();
        assert!(line.hand(0, 1, Told(dropped.clone())).is_ok());
        assert!(line.hand(0, 1, Told(dropped.clone())).is_ok());
        drop(go);
        assert!(thread.join().is_err());
        assert_eq!(dropped.load(Ordering::Acquire), 2);
        line.drain();
        let back = line.hand(0, 1, Told(dropped.clone()));
        assert!(matches!(back, Err((_, Refused::Gone))));
        // (The batch that never ran keeps its count; nothing reads it now.)
        assert_eq!(line.held.count.load(Ordering::Acquire), 1);
        assert_eq!(line.held.refused.load(Ordering::Relaxed), 0);
        drop(back);
        assert_eq!(dropped.load(Ordering::Acquire), 3);
    }
}
