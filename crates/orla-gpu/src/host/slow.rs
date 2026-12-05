//! Where the time of a slow submission went: its stages, timed always (a
//! clock read each), and written to the log when the whole of it took long.
//! The timeline records the same stages, but only when asked for ahead of
//! the run; a slow stretch met while playing is named by this alone.
//! The sweep's parts, and the waits made for it, are also summed for every
//! submission and written every 10 s with how many submissions were slow,
//! the unwritten ones too ([`period_line`]).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// A submission that took this long is written down.
const SLOW: Duration = Duration::from_millis(60);

/// At most one line in this many microseconds.
const APART_US: u64 = 2_000_000;

/// The stages one submission goes through, at most.
const MOST: usize = 40;

/// The parts are written this often, in microseconds.
const PERIOD_US: u64 = 10_000_000;

/// When the last line was written ([`super::now_us`]), and how many slow
/// submissions went unwritten since.
static LAST_US: AtomicU64 = AtomicU64::new(0);
static UNWRITTEN: AtomicU64 = AtomicU64::new(0);

/// When the current period of the parts began ([`super::now_us`]; 0: none yet).
static PERIOD_FROM_US: AtomicU64 = AtomicU64::new(0);

/// The parts of the sweep, and the waits made for it, in the order they run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Part {
    SendStage,
    Settle,
    Sweep,
    Residency,
    CommitValve,
    VideoMemory,
    PoolRoom,
    CardUavPool,
    VramTick,
    LibraryTrim,
    HandOff,
}

const PARTS: usize = 11;

impl Part {
    const ALL: [Part; PARTS] = [
        Part::SendStage,
        Part::Settle,
        Part::Sweep,
        Part::Residency,
        Part::CommitValve,
        Part::VideoMemory,
        Part::PoolRoom,
        Part::CardUavPool,
        Part::VramTick,
        Part::LibraryTrim,
        Part::HandOff,
    ];

    fn stage(self) -> &'static str {
        match self {
            Part::SendStage => "submit: waiting for the send stage",
            Part::Settle => "submit: settling for the sweep",
            Part::Sweep => "submit: the sweep",
            Part::Residency => "submit: the sweep: residency",
            Part::CommitValve => "submit: the sweep: commit valve",
            Part::VideoMemory => "submit: the sweep: video memory",
            Part::PoolRoom => "submit: the sweep: pool room",
            Part::CardUavPool => "submit: the sweep: card UAV pool",
            Part::VramTick => "submit: the sweep: vram tick",
            Part::LibraryTrim => "submit: the sweep: pipeline library trim",
            Part::HandOff => "submit: the sweep: handed to orla-later",
        }
    }

    /// Whether it runs only when the sweep is due.
    fn is_sweep(self) -> bool {
        self as usize >= Part::Residency as usize
    }
}

/// Since the last line: per part, its runs, nanoseconds summed and the
/// longest; of the slow submissions, how many, how many with a sweep, how
/// many written, the longest (ns).
struct Tallies {
    parts: [[AtomicU64; 3]; PARTS],
    slow: [AtomicU64; 4],
}

/// What [`Tallies::take`] read: per part (runs, ns in all, the longest ns).
#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Taken {
    parts: [(u64, u64, u64); PARTS],
    slow: u64,
    swept: u64,
    written: u64,
    longest_ns: u64,
}

impl Taken {
    fn is_empty(&self) -> bool {
        self.slow == 0 && self.parts.iter().all(|p| p.0 == 0)
    }
}

static TALLIES: Tallies = Tallies::new();

impl Tallies {
    const fn new() -> Tallies {
        Tallies { parts: [const { [const { AtomicU64::new(0) }; 3] }; PARTS], slow: [const { AtomicU64::new(0) }; 4] }
    }

    fn part(&self, part: Part, ns: u64) {
        let p = &self.parts[part as usize];
        p[0].fetch_add(1, Ordering::Relaxed);
        p[1].fetch_add(ns, Ordering::Relaxed);
        p[2].fetch_max(ns, Ordering::Relaxed);
    }

    fn slow(&self, ns: u64, swept: bool, written: bool) {
        self.slow[0].fetch_add(1, Ordering::Relaxed);
        self.slow[1].fetch_add(u64::from(swept), Ordering::Relaxed);
        self.slow[2].fetch_add(u64::from(written), Ordering::Relaxed);
        self.slow[3].fetch_max(ns, Ordering::Relaxed);
    }

    fn take(&self) -> Taken {
        let mut taken = Taken::default();
        for (out, p) in taken.parts.iter_mut().zip(&self.parts) {
            *out = (p[0].swap(0, Ordering::Relaxed), p[1].swap(0, Ordering::Relaxed), p[2].swap(0, Ordering::Relaxed));
        }
        taken.slow = self.slow[0].swap(0, Ordering::Relaxed);
        taken.swept = self.slow[1].swap(0, Ordering::Relaxed);
        taken.written = self.slow[2].swap(0, Ordering::Relaxed);
        taken.longest_ns = self.slow[3].swap(0, Ordering::Relaxed);
        taken
    }
}

/// Whether a period that began at `from` is over at `at`.
fn period_due(from: u64, at: u64) -> bool {
    from != 0 && at.saturating_sub(from) >= PERIOD_US
}

/// The line of a period: each part's runs, time in all and longest run,
/// then the slow submissions.
fn period_text(seconds: f64, taken: &Taken) -> String {
    use std::fmt::Write;
    let mut parts = String::new();
    for (part, (runs, ns, most)) in Part::ALL.iter().zip(taken.parts) {
        if !parts.is_empty() {
            parts.push_str("; ");
        }
        let _ = write!(parts, "{} {runs}, {:.1} ms, {:.1} ms", part.stage().trim_start_matches("submit: "), ns as f64 / 1e6, most as f64 / 1e6);
    }
    format!(
        "the sweep and the stages around it over the last {seconds:.0} s (runs, ms in all, the longest): {parts}; slow submissions of {} ms or more: {}, {} of them with a sweep, {} written as a warning, the longest {:.1} ms",
        SLOW.as_millis(),
        taken.slow,
        taken.swept,
        taken.written,
        taken.longest_ns as f64 / 1e6
    )
}

/// Writes the line of the parts when its period is over, and begins the next.
fn period_line(at: u64) {
    let from = PERIOD_FROM_US.load(Ordering::Relaxed);
    if from == 0 {
        let _ = PERIOD_FROM_US.compare_exchange(0, at.max(1), Ordering::Relaxed, Ordering::Relaxed);
        return;
    }
    if !period_due(from, at) || PERIOD_FROM_US.compare_exchange(from, at, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    let taken = TALLIES.take();
    if taken.is_empty() {
        return;
    }
    tracing::info!("{}", period_text(at.saturating_sub(from) as f64 / 1e6, &taken));
}

/// The stages of one submission; the timeline's span goes along.
pub(super) struct Stages {
    span: crate::timeline::Span,
    lists: usize,
    began: Instant,
    at: Instant,
    name: &'static str,
    took: [(&'static str, Duration); MOST],
    n: usize,
    /// The part the running stage is, if any.
    current: Option<Part>,
    /// Whether a part of the sweep ran.
    swept: bool,
}

impl Stages {
    pub(super) fn new(name: &'static str, lists: usize) -> Self {
        let now = Instant::now();
        Self { span: crate::timeline::span(name), lists, began: now, at: now, name, took: [("", Duration::ZERO); MOST], n: 0, current: None, swept: false }
    }

    /// The stage ends here and another begins.
    pub(super) fn next(&mut self, name: &'static str) {
        self.go(name, None);
    }

    /// A part of the sweep begins ([`Part`]).
    pub(super) fn part(&mut self, part: Part) {
        self.go(part.stage(), Some(part));
    }

    fn go(&mut self, name: &'static str, part: Option<Part>) {
        self.span.next(name);
        let now = Instant::now();
        self.close(now);
        (self.name, self.at, self.current) = (name, now, part);
        self.swept |= part.is_some_and(Part::is_sweep);
    }

    fn close(&mut self, now: Instant) {
        let took = now - self.at;
        if let Some(part) = self.current {
            TALLIES.part(part, took.as_nanos() as u64);
        }
        if let Some(same) = self.took[..self.n].iter_mut().find(|(n, _)| *n == self.name) {
            same.1 += took;
        } else if self.n < MOST {
            self.took[self.n] = (self.name, took);
            self.n += 1;
        }
    }
}

/// The line of a slow submission: its longest stages first.
fn line(took: &[(&'static str, Duration)]) -> String {
    use std::fmt::Write;
    let mut sorted = took.to_vec();
    sorted.sort_by(|a, b| b.1.cmp(&a.1));
    let mut text = String::new();
    for (name, d) in sorted.iter().take(6).filter(|(_, d)| d.as_micros() >= 500) {
        if !text.is_empty() {
            text.push_str("; ");
        }
        let _ = write!(text, "{} {:.1} ms", name.trim_start_matches("submit: "), d.as_secs_f64() * 1e3);
    }
    text
}

impl Stages {
    /// Writes the warning of a slow submission, within the limiter; whether
    /// it was written.
    fn warn(&self, at: u64, whole: Duration) -> bool {
        let last = LAST_US.load(Ordering::Relaxed);
        if at.saturating_sub(last) < APART_US || LAST_US.compare_exchange(last, at, Ordering::Relaxed, Ordering::Relaxed).is_err() {
            UNWRITTEN.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        tracing::warn!(
            ms = whole.as_millis() as u64,
            lists = self.lists,
            others_unwritten = UNWRITTEN.swap(0, Ordering::Relaxed),
            "a slow submission, its longest stages: {}",
            line(&self.took[..self.n])
        );
        true
    }
}

impl Drop for Stages {
    fn drop(&mut self) {
        let now = Instant::now();
        self.close(now);
        let whole = now - self.began;
        let at = super::now_us();
        if whole >= SLOW {
            let written = self.warn(at, whole);
            TALLIES.slow(whole.as_nanos() as u64, self.swept, written);
        }
        period_line(at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_longest_stages_come_first_and_short_ones_are_left_out() {
        let ms = Duration::from_millis;
        let text = line(&[("submit: the sweep", ms(3)), ("submit: the lists' steps", ms(380)), ("submit: sending", Duration::from_micros(100))]);
        assert_eq!(text, "the lists' steps 380.0 ms; the sweep 3.0 ms");
    }

    #[test]
    fn a_stage_met_twice_is_one_entry() {
        let mut s = Stages::new("a", 1);
        s.next("b");
        s.next("a");
        s.next("b");
        assert_eq!(s.n, 2);
    }

    #[test]
    fn every_part_has_its_own_stage_name() {
        assert_eq!(Part::ALL.len(), PARTS);
        for (i, part) in Part::ALL.iter().enumerate() {
            assert_eq!(*part as usize, i);
            assert!(part.stage().starts_with("submit: "));
        }
        let mut names: Vec<_> = Part::ALL.iter().map(|p| p.stage()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), PARTS);
    }

    #[test]
    fn a_part_is_a_stage_of_its_own_and_marks_the_sweep() {
        let mut s = Stages::new("submit: a", 1);
        s.part(Part::SendStage);
        assert!(!s.swept);
        s.part(Part::CommitValve);
        assert!(s.swept);
        s.next("submit: b");
        assert_eq!(s.n, 3);
        assert_eq!(s.took[2].0, "submit: the sweep: commit valve");
        assert_eq!(s.current, None);
    }

    #[test]
    fn tallies_keep_runs_sums_and_the_longest_and_start_again_when_taken() {
        let t = Tallies::new();
        t.part(Part::CommitValve, 300_000_000);
        t.part(Part::CommitValve, 20_500_000);
        t.part(Part::SendStage, 400_000);
        t.slow(331_000_000, true, true);
        t.slow(90_000_000, false, false);
        let taken = t.take();
        assert_eq!(taken.parts[Part::CommitValve as usize], (2, 320_500_000, 300_000_000));
        assert_eq!(taken.parts[Part::SendStage as usize], (1, 400_000, 400_000));
        assert_eq!(taken.parts[Part::Settle as usize], (0, 0, 0));
        assert_eq!((taken.slow, taken.swept, taken.written, taken.longest_ns), (2, 1, 1, 331_000_000));
        assert_eq!(t.take(), Taken::default());
    }

    #[test]
    fn the_line_of_parts_names_every_part_and_the_slow_submissions() {
        let mut taken = Taken::default();
        taken.parts[Part::SendStage as usize] = (1, 400_000, 400_000);
        taken.parts[Part::CommitValve as usize] = (2, 320_500_000, 300_000_000);
        (taken.slow, taken.swept, taken.written, taken.longest_ns) = (3, 2, 1, 331_000_000);
        let text = period_text(10.0, &taken);
        assert!(text.starts_with("the sweep and the stages around it over the last 10 s (runs, ms in all, the longest): waiting for the send stage 1, 0.4 ms, 0.4 ms; settling for the sweep 0, 0.0 ms, 0.0 ms; the sweep 0, 0.0 ms, 0.0 ms; the sweep: residency 0, 0.0 ms, 0.0 ms; the sweep: commit valve 2, 320.5 ms, 300.0 ms; "), "{text}");
        assert!(text.ends_with("; slow submissions of 60 ms or more: 3, 2 of them with a sweep, 1 written as a warning, the longest 331.0 ms"), "{text}");
        assert_eq!(text.matches(" ms, ").count(), PARTS);
    }

    #[test]
    fn the_line_of_parts_is_due_every_ten_seconds() {
        assert!(!period_due(0, 50_000_000));
        assert!(!period_due(1, 9_999_999));
        assert!(period_due(1, 10_000_001));
        assert!(!period_due(20_000_000, 19_000_000));
    }
}
