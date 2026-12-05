//! The sampler's guard. `frames_of` looks up unwind data while its target is
//! suspended, and that takes a lock the target may hold: the sampler would
//! wait for the lock and the target for its resume, for good. The sampler
//! says which thread it holds; a second thread resumes one held too long.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, ResumeThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};

/// How often the guard looks.
const POLL: Duration = Duration::from_millis(50);
/// How long one thread may be held before it is let go.
const OVERDUE: Duration = Duration::from_millis(200);
/// After this many rescues the sampler gives up.
pub(super) const MAX_RESCUES: u32 = 3;

/// Bumped each time the sampler takes a thread.
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// The thread the sampler holds now (a handle), 0 for none.
static HELD: AtomicUsize = AtomicUsize::new(0);
/// Threads the guard had to resume.
static RESCUES: AtomicU32 = AtomicU32::new(0);
/// Set when the sampler is to stop for good.
static GIVE_UP: AtomicBool = AtomicBool::new(false);
/// Set when the guard is to end.
static DONE: AtomicBool = AtomicBool::new(false);

/// What the guard saw on its last look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Seen {
    generation: u64,
    handle: usize,
    since: Duration,
    fired: bool,
}

/// What the guard concludes from one look at `(generation, handle)` at time
/// `now`: the thing to remember for the next look, and whether the thread is
/// overdue. A hold is overdue when the same non-zero pair has been seen over
/// a span of at least [`OVERDUE`]; it is said once.
pub(super) fn judge(
    previous: Option<Seen>,
    generation: u64,
    handle: usize,
    now: Duration,
) -> (Option<Seen>, bool) {
    if handle == 0 {
        return (None, false);
    }
    match previous {
        Some(seen) if seen.generation == generation && seen.handle == handle => {
            if !seen.fired && now.saturating_sub(seen.since) >= OVERDUE {
                (
                    Some(Seen {
                        fired: true,
                        ..seen
                    }),
                    true,
                )
            } else {
                (Some(seen), false)
            }
        }
        _ => (
            Some(Seen {
                generation,
                handle,
                since: now,
                fired: false,
            }),
            false,
        ),
    }
}

/// Starts a new run of the guard's state.
pub(super) fn reset() {
    HELD.store(0, Ordering::SeqCst);
    RESCUES.store(0, Ordering::SeqCst);
    GIVE_UP.store(false, Ordering::SeqCst);
    DONE.store(false, Ordering::SeqCst);
}

/// The sampler is about to suspend `thread`.
pub(super) fn hold(thread: HANDLE) {
    HELD.store(thread as usize, Ordering::SeqCst);
    GENERATION.fetch_add(1, Ordering::SeqCst);
}

/// The sampler has resumed what it held.
pub(super) fn release() {
    HELD.store(0, Ordering::SeqCst);
}

/// How many threads the guard has resumed.
pub(super) fn rescues() -> u32 {
    RESCUES.load(Ordering::SeqCst)
}

/// Whether the sampler is to stop for good.
pub(super) fn gave_up() -> bool {
    GIVE_UP.load(Ordering::SeqCst)
}

/// Ends the guard's loop.
pub(super) fn finish() {
    DONE.store(true, Ordering::SeqCst);
}

/// The guard's loop; the thread's own id goes to `ready` first, so the
/// sampler leaves it out.
pub(super) fn run(ready: std::sync::mpsc::Sender<u32>) {
    // SAFETY: plain queries and a priority change of the calling thread; the
    // guard must run even when the cores are busy.
    let me = unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        GetCurrentThreadId()
    };
    crate::stacks::protect(me);
    let _ = ready.send(me);
    drop(ready);
    let start = Instant::now();
    let mut seen = None;
    while !DONE.load(Ordering::SeqCst) {
        std::thread::sleep(POLL);
        let generation = GENERATION.load(Ordering::SeqCst);
        let handle = HELD.load(Ordering::SeqCst);
        let (next, overdue) = judge(seen, generation, handle, start.elapsed());
        seen = next;
        if overdue {
            // The resume comes first: no logging, no formatting, nothing that
            // takes a lock the held thread could hold.
            // SAFETY: the handle is one the sampler holds open for its run.
            unsafe { ResumeThread(handle as HANDLE) };
            let n = RESCUES.fetch_add(1, Ordering::SeqCst) + 1;
            if n >= MAX_RESCUES {
                GIVE_UP.store(true, Ordering::SeqCst);
            }
            tracing::warn!(
                rescues = n,
                "hot: a thread was held too long and has been resumed"
            );
        }
    }
    crate::stacks::unprotect(me);
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn nothing_held_is_never_overdue() {
        assert_eq!(judge(None, 1, 0, MS(0)), (None, false));
        let seen = Seen {
            generation: 1,
            handle: 8,
            since: MS(0),
            fired: false,
        };
        assert_eq!(judge(Some(seen), 1, 0, MS(900)), (None, false));
    }

    #[test]
    fn a_new_hold_starts_the_clock() {
        let (seen, overdue) = judge(None, 4, 8, MS(100));
        assert!(!overdue);
        assert_eq!(
            seen,
            Some(Seen {
                generation: 4,
                handle: 8,
                since: MS(100),
                fired: false
            })
        );
    }

    #[test]
    fn a_hold_is_overdue_only_after_the_whole_span() {
        let mut seen = None;
        for (at, expect) in [
            (0, false),
            (50, false),
            (100, false),
            (150, false),
            (199, false),
            (200, true),
            (250, false),
            (900, false),
        ] {
            let (next, overdue) = judge(seen, 4, 8, MS(at));
            assert_eq!(overdue, expect, "at {at} ms");
            seen = next;
        }
    }

    #[test]
    fn another_hold_does_not_inherit_the_clock() {
        let (seen, _) = judge(None, 4, 8, MS(0));
        // The same thread taken again is another hold.
        let (seen, overdue) = judge(seen, 5, 8, MS(300));
        assert!(!overdue);
        assert_eq!(seen.map(|s| s.since), Some(MS(300)));
        // So is another thread.
        let (seen, overdue) = judge(seen, 5, 9, MS(600));
        assert!(!overdue);
        assert_eq!(seen.map(|s| s.since), Some(MS(600)));
        // And one released and taken again.
        let (seen, _) = judge(seen, 5, 0, MS(700));
        let (seen, overdue) = judge(seen, 5, 9, MS(900));
        assert!(!overdue);
        assert_eq!(seen.map(|s| s.since), Some(MS(900)));
    }

    #[test]
    fn a_rescued_hold_is_not_rescued_twice() {
        let (seen, _) = judge(None, 4, 8, MS(0));
        let (seen, first) = judge(seen, 4, 8, MS(300));
        let (_, second) = judge(seen, 4, 8, MS(600));
        assert!(first && !second);
    }
}
