//! Diagnostics: where the time of an indirect execution goes
//! (`State::execute_indirect`), summed on each translating thread and written
//! once a second with the frame line ([`line`]).

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

/// The steps, in the order they run; `Whole` is the list's call around them.
#[derive(Clone, Copy)]
pub(crate) enum Step {
    Whole,
    Pipeline,
    Find,
    Refresh,
    Clamp,
    Bind,
    Prepare,
    Notes,
    Driver,
    After,
}

const STEPS: usize = 10;
/// The slot after the steps counts the calls.
const CALLS: usize = STEPS;
/// A thread adds its sums to the shared ones this often, in calls.
const FLUSH_EVERY: u64 = 64;

/// Nanoseconds per step and calls, of all threads, since the last line.
static SUMS: [AtomicU64; STEPS + 1] = [const { AtomicU64::new(0) }; STEPS + 1];

thread_local! {
    /// This thread's sums, not yet added to [`SUMS`].
    static LOCAL: [Cell<u64>; STEPS + 1] = const { [const { Cell::new(0) }; STEPS + 1] };
    /// Nanoseconds inside `State::bind` so far, and how deep it is nested.
    static BIND: [Cell<u64>; 2] = const { [const { Cell::new(0) }; 2] };
}

fn nanos(since: Instant) -> u64 {
    since.elapsed().as_nanos() as u64
}

fn add(step: Step, ns: u64) {
    let _ = LOCAL.try_with(|l| l[step as usize].set(l[step as usize].get() + ns));
}

/// Times the steps of one call, one after the other.
pub(crate) struct Lap(Instant);

impl Lap {
    pub(crate) fn start() -> Lap {
        Lap(Instant::now())
    }

    /// The time since the last step ended is `step`'s.
    pub(crate) fn to(&mut self, step: Step) {
        let now = Instant::now();
        add(step, now.duration_since(self.0).as_nanos() as u64);
        self.0 = now;
    }

    /// The time since the last step ended was spent preparing: what part of
    /// it was in `State::bind` is told by [`bind_ns`] having grown past
    /// `bound`, its value at the start.
    pub(crate) fn to_prepared(&mut self, bound: u64) {
        let now = Instant::now();
        let all = now.duration_since(self.0).as_nanos() as u64;
        let bind = bind_ns().saturating_sub(bound).min(all);
        add(Step::Bind, bind);
        add(Step::Prepare, all - bind);
        self.0 = now;
    }
}

/// The whole call: counts it, and adds this thread's sums to the shared ones
/// every [`FLUSH_EVERY`] calls.
pub(crate) struct Whole(Instant);

impl Whole {
    pub(crate) fn start() -> Whole {
        Whole(Instant::now())
    }
}

impl Drop for Whole {
    fn drop(&mut self) {
        let ns = nanos(self.0);
        let _ = LOCAL.try_with(|l| {
            l[Step::Whole as usize].set(l[Step::Whole as usize].get() + ns);
            l[CALLS].set(l[CALLS].get() + 1);
            if l[CALLS].get() >= FLUSH_EVERY {
                for (sum, local) in SUMS.iter().zip(l.iter()) {
                    sum.fetch_add(local.take(), Relaxed);
                }
            }
        });
    }
}

/// Times `State::bind`, the outermost call only: it calls itself.
pub(crate) struct BindTimer(Option<Instant>);

impl BindTimer {
    pub(crate) fn start() -> BindTimer {
        let outer = BIND
            .try_with(|b| {
                let depth = b[1].get();
                b[1].set(depth + 1);
                depth == 0
            })
            .unwrap_or(false);
        BindTimer(outer.then(Instant::now))
    }
}

impl Drop for BindTimer {
    fn drop(&mut self) {
        let _ = BIND.try_with(|b| {
            b[1].set(b[1].get().saturating_sub(1));
            if let Some(at) = self.0 {
                b[0].set(b[0].get() + nanos(at));
            }
        });
    }
}

/// The nanoseconds this thread has spent in `State::bind`.
pub(crate) fn bind_ns() -> u64 {
    BIND.try_with(|b| b[0].get()).unwrap_or(0)
}

/// The line of a second, per frame; none without calls.
fn text(frames: f64, sums: &[u64; STEPS + 1]) -> Option<String> {
    if sums[CALLS] == 0 || frames <= 0.0 {
        return None;
    }
    let calls = sums[CALLS] as f64;
    let ms = |step: Step| sums[step as usize] as f64 / 1e6 / frames;
    let inside: u64 = sums[1..STEPS].iter().sum();
    let outside = sums[Step::Whole as usize].saturating_sub(inside) as f64 / 1e6 / frames;
    Some(format!(
        "ExecuteIndirect per frame, all threads: {:.0} calls, {:.2} ms ({:.1} us each); looking up the pipeline {:.2} ms, \
         finding the title's buffers and the signature {:.2}, bringing the arguments up to date {:.2}, \
         clamping (batches, windows, passes of ours) {:.2}, binding (pipeline, roots, tables) {:.2}, \
         the rest of preparing (vertex and index buffers, targets, mesh scissors) {:.2}, the driver's ExecuteIndirect {:.2}, \
         after it {:.2}, notes of the measuring engine {:.2}, around the state (the signature, the buffers, the list's state) {:.2}",
        calls / frames,
        ms(Step::Whole),
        sums[Step::Whole as usize] as f64 / calls / 1e3,
        ms(Step::Pipeline),
        ms(Step::Find),
        ms(Step::Refresh),
        ms(Step::Clamp),
        ms(Step::Bind),
        ms(Step::Prepare),
        ms(Step::Driver),
        ms(Step::After),
        ms(Step::Notes),
        outside,
    ))
}

/// Once a second with the frame line's detailed lines.
pub(crate) fn line(frames: f64) {
    let sums: [u64; STEPS + 1] = std::array::from_fn(|i| SUMS[i].swap(0, Relaxed));
    if let Some(text) = text(frames, &sums) {
        tracing::info!("{text}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_splits_a_call_into_its_steps() {
        let sums = [40_000_000, 2_000_000, 4_000_000, 6_000_000, 8_000_000, 10_000_000, 2_000_000, 0, 4_000_000, 2_000_000, 1000];
        assert_eq!(
            text(2.0, &sums),
            Some("ExecuteIndirect per frame, all threads: 500 calls, 20.00 ms (40.0 us each); looking up the pipeline 1.00 ms, finding the title's buffers and the signature 2.00, bringing the arguments up to date 3.00, clamping (batches, windows, passes of ours) 4.00, binding (pipeline, roots, tables) 5.00, the rest of preparing (vertex and index buffers, targets, mesh scissors) 1.00, the driver's ExecuteIndirect 2.00, after it 1.00, notes of the measuring engine 0.00, around the state (the signature, the buffers, the list's state) 1.00".into())
        );
    }

    #[test]
    fn no_line_without_calls() {
        assert_eq!(text(1.0, &[0; STEPS + 1]), None);
    }

    #[test]
    fn a_thread_adds_its_sums_every_so_many_calls() {
        for sum in &SUMS {
            sum.swap(0, Relaxed);
        }
        for _ in 0..FLUSH_EVERY {
            add(Step::Driver, 10);
            drop(Whole::start());
        }
        assert!(SUMS[Step::Driver as usize].load(Relaxed) >= 10 * FLUSH_EVERY);
        assert!(SUMS[CALLS].load(Relaxed) >= FLUSH_EVERY);
    }

    #[test]
    fn only_the_outermost_bind_is_timed() {
        let before = bind_ns();
        {
            let outer = BindTimer::start();
            assert!(outer.0.is_some());
            let inner = BindTimer::start();
            assert!(inner.0.is_none());
        }
        assert!(bind_ns() >= before);
        assert!(BindTimer::start().0.is_some());
    }
}
