//! The counting behind a first use's wait for its host pipeline: how much of
//! a frame's budget the recording threads have used between them, and how
//! long one pipeline has been waited for over the run. No clock is read
//! here: every time is handed in, so the counts can be tested as they are.

use std::time::{Duration, Instant};

/// How the threads recording a frame share its wait budget.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Sharing {
    /// The frame's waits are counted once: what passed while at least one
    /// thread waited (`ORLA_PIPELINE_WAIT_DEADLINE=1`).
    Deadline,
    /// A thread takes all that is left and gives back what it did not use.
    Reserved,
    /// A budget per thread, counted as each wait ends
    /// (`ORLA_PIPELINE_WAIT_SHARED=0`).
    PerThread,
}

/// The sharing the switches give. The deadline is a way of sharing one
/// budget, so it does nothing without the shared budget.
pub(super) fn sharing_from(shared: bool, deadline: bool) -> Sharing {
    match (shared, deadline) {
        (false, _) => Sharing::PerThread,
        (true, true) => Sharing::Deadline,
        (true, false) => Sharing::Reserved,
    }
}

/// Time waited by threads that may wait together, counted once: the time
/// during which at least one of them was waiting. Begins and ends must be
/// told in the order of their times, so the caller reads the clock under the
/// lock that guards this count. A time earlier than the latest one seen is
/// taken as that latest one, so no stretch is counted twice or given back.
pub(super) struct Waited {
    /// Over the stretches that have ended.
    spent: Duration,
    /// Waits under way, and when the stretch they are in began.
    waiting: u32,
    since: Option<Instant>,
    /// The latest time told.
    last: Option<Instant>,
}

impl Waited {
    pub(super) const fn new() -> Self {
        Self {
            spent: Duration::ZERO,
            waiting: 0,
            since: None,
            last: None,
        }
    }

    /// What has been waited by `now`.
    pub(super) fn at(&self, now: Instant) -> Duration {
        let running = self.since.map_or(Duration::ZERO, |since| now.saturating_duration_since(since));
        self.spent + running
    }

    /// What has been waited over the stretches that have ended.
    pub(super) fn ended(&self) -> Duration {
        self.spent
    }

    fn not_before_last(&mut self, now: Instant) -> Instant {
        let now = self.last.map_or(now, |last| last.max(now));
        self.last = Some(now);
        now
    }

    /// A wait begins at `now`.
    pub(super) fn begin(&mut self, now: Instant) {
        let now = self.not_before_last(now);
        if self.waiting == 0 {
            self.since = Some(now);
        }
        self.waiting += 1;
    }

    /// A wait ends at `now`. (One that never began is ignored.)
    pub(super) fn end(&mut self, now: Instant) {
        let now = self.not_before_last(now);
        self.waiting = self.waiting.saturating_sub(1);
        if self.waiting == 0
            && let Some(since) = self.since.take()
        {
            self.spent += now.saturating_duration_since(since);
        }
    }
}

/// Whether the wait that just ended is the one that used up a pipeline's own
/// `budget`: said once, by the wait that crosses it.
pub(super) fn ran_out(before: Duration, after: Duration, budget: Duration) -> bool {
    before < budget && after >= budget
}

/// Claims what remains of `frame`'s wait `budget` from `spent`.
/// A stale frame number (`frame < spent.0`) gets nothing instead of resetting
/// the newer frame's budget to be spent again.
pub(super) fn take_frame_budget(spent: &mut (u64, Duration), frame: u64, budget: Duration, shared: bool) -> Duration {
    if spent.0 != u64::MAX && frame < spent.0 {
        return Duration::ZERO;
    }
    if spent.0 == u64::MAX || frame > spent.0 {
        *spent = (frame, Duration::ZERO);
    }
    let left = budget.saturating_sub(spent.1);
    if shared {
        spent.1 += left;
    }
    left
}

/// What one frame has waited for pipelines, of one kind (the world's, or the
/// passes over the screen).
pub(super) struct FrameWait {
    /// The frame, and what threads took or were charged of its budget
    /// ([`Sharing::Reserved`], [`Sharing::PerThread`]).
    spent: (u64, Duration),
    /// The frame's waits counted once ([`Sharing::Deadline`]).
    waited: Waited,
}

impl FrameWait {
    pub(super) const fn new() -> Self {
        Self {
            spent: (u64::MAX, Duration::ZERO),
            waited: Waited::new(),
        }
    }

    /// How long a thread recording `frame` may wait from `now`: within the
    /// frame's `budget` as `sharing` counts it, and never more than `own`
    /// (what is left of the pipeline's own budget; `Duration::MAX` for no
    /// limit). Also the frame whose count the wait went into, for
    /// [`FrameWait::give_back`].
    pub(super) fn take(&mut self, frame: u64, now: Instant, budget: Duration, own: Duration, sharing: Sharing) -> (Duration, u64) {
        if sharing != Sharing::Deadline {
            let shared = sharing == Sharing::Reserved;
            let granted = take_frame_budget(&mut self.spent, frame, budget, shared);
            let left = granted.min(own);
            if shared {
                // Only what this wait can use stays reserved.
                self.spent.1 = self.spent.1.saturating_sub(granted - left);
            }
            return (left, frame);
        }
        if self.spent.0 == u64::MAX || frame > self.spent.0 {
            *self = Self { spent: (frame, Duration::ZERO), waited: Waited::new() };
        }
        // A thread still recording an older frame waits in the newer frame's
        // time: it joins that frame's count and gets what is left of it,
        // not nothing and not a budget of its own.
        let left = budget.saturating_sub(self.waited.at(now)).min(own);
        if !left.is_zero() {
            self.waited.begin(now);
        }
        (left, self.spent.0)
    }

    /// A wait [`FrameWait::take`] gave `left` to, in the count of frame
    /// `joined`, ended at `now` after `waited`.
    pub(super) fn give_back(&mut self, joined: u64, now: Instant, left: Duration, waited: Duration, sharing: Sharing) {
        // A frame that began meanwhile has its own budget.
        if self.spent.0 != joined {
            return;
        }
        match sharing {
            Sharing::Deadline => self.waited.end(now),
            Sharing::Reserved => self.spent.1 = self.spent.1.saturating_sub(left.saturating_sub(waited)),
            Sharing::PerThread => self.spent.1 += waited,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn the_deadline_needs_the_shared_budget() {
        assert_eq!(sharing_from(true, false), Sharing::Reserved);
        assert_eq!(sharing_from(true, true), Sharing::Deadline);
        assert_eq!(sharing_from(false, false), Sharing::PerThread);
        assert_eq!(sharing_from(false, true), Sharing::PerThread);
    }

    /// Two waits over 0-30 and 10-50, then one over 70-80: 50 and 10, not
    /// the 70 their lengths add up to.
    #[test]
    fn waits_that_overlap_are_counted_once() {
        let t0 = Instant::now();
        let mut w = Waited::new();
        w.begin(t0);
        w.begin(t0 + ms(10));
        assert_eq!(w.at(t0 + ms(20)), ms(20));
        w.end(t0 + ms(30));
        assert_eq!(w.ended(), Duration::ZERO);
        assert_eq!(w.at(t0 + ms(40)), ms(40));
        w.end(t0 + ms(50));
        assert_eq!(w.ended(), ms(50));
        // Nobody waits from 50 to 70.
        assert_eq!(w.at(t0 + ms(70)), ms(50));
        w.begin(t0 + ms(70));
        w.end(t0 + ms(80));
        assert_eq!(w.ended(), ms(60));
    }

    /// A time told late (read before a later one was told) neither gives
    /// back what was counted nor counts it again.
    #[test]
    fn a_time_told_late_is_taken_as_the_latest() {
        let t0 = Instant::now();
        let mut w = Waited::new();
        w.begin(t0 + ms(20));
        w.end(t0 + ms(10));
        assert_eq!(w.ended(), Duration::ZERO);
        w.begin(t0);
        w.end(t0 + ms(50));
        assert_eq!(w.ended(), ms(30));
        // An end without a begin changes nothing.
        w.end(t0 + ms(90));
        assert_eq!(w.ended(), ms(30));
        w.begin(t0 + ms(100));
        w.end(t0 + ms(110));
        assert_eq!(w.ended(), ms(40));
    }

    #[test]
    fn a_pipeline_runs_out_of_its_own_budget_once() {
        let budget = ms(500);
        assert!(!ran_out(ms(0), ms(499), budget));
        assert!(ran_out(ms(499), ms(500), budget));
        assert!(ran_out(ms(0), ms(900), budget));
        assert!(!ran_out(ms(500), ms(900), budget));
    }

    /// With the deadline a second thread gets what is left of the frame's
    /// budget at the time it begins, so both waits end together; a thread
    /// still on the frame before joins the same count.
    #[test]
    fn a_deadline_leaves_later_threads_the_rest() {
        let (t0, budget) = (Instant::now(), ms(100));
        let mut w = FrameWait::new();
        let take = |w: &mut FrameWait, frame, at| w.take(frame, t0 + ms(at), budget, Duration::MAX, Sharing::Deadline);
        assert_eq!(take(&mut w, 7, 0), (budget, 7));
        assert_eq!(take(&mut w, 7, 30), (ms(70), 7));
        assert_eq!(take(&mut w, 6, 60), (ms(40), 7));
        for _ in 0..3 {
            w.give_back(7, t0 + ms(100), budget, budget, Sharing::Deadline);
        }
        // Used up: nothing more in this frame, however late it is asked.
        assert_eq!(take(&mut w, 7, 400), (Duration::ZERO, 7));
        // The next frame starts over.
        assert_eq!(take(&mut w, 8, 500), (budget, 8));
    }

    /// The time a thread records between two waits is not waited: it stays
    /// in the budget.
    #[test]
    fn a_deadline_counts_only_time_waited() {
        let (t0, budget) = (Instant::now(), ms(100));
        let mut w = FrameWait::new();
        let (left, joined) = w.take(3, t0, budget, Duration::MAX, Sharing::Deadline);
        w.give_back(joined, t0 + ms(20), left, ms(20), Sharing::Deadline);
        assert_eq!(w.take(3, t0 + ms(300), budget, Duration::MAX, Sharing::Deadline), (ms(80), 3));
    }

    /// A wait that ends after a newer frame began does not touch that
    /// frame's count.
    #[test]
    fn an_end_from_an_older_frame_is_left_out() {
        let (t0, budget) = (Instant::now(), ms(100));
        let mut w = FrameWait::new();
        let (left, joined) = w.take(1, t0, budget, Duration::MAX, Sharing::Deadline);
        assert_eq!(w.take(2, t0 + ms(10), budget, Duration::MAX, Sharing::Deadline), (budget, 2));
        w.give_back(joined, t0 + ms(40), left, ms(40), Sharing::Deadline);
        // Frame 2's one wait is still under way: 30 ms of it by now.
        assert_eq!(w.take(2, t0 + ms(40), budget, Duration::MAX, Sharing::Deadline), (ms(70), 2));
    }

    /// Without the deadline the count is the one there was: the first thread
    /// reserves all of a shared budget and gives back the rest, an older
    /// frame gets nothing, and a budget per thread is charged at the end.
    #[test]
    fn without_the_deadline_the_budget_is_counted_as_before() {
        let (t0, budget) = (Instant::now(), ms(500));
        let mut w = FrameWait::new();
        assert_eq!(w.take(10, t0, budget, Duration::MAX, Sharing::Reserved), (budget, 10));
        assert_eq!(w.take(10, t0, budget, Duration::MAX, Sharing::Reserved), (Duration::ZERO, 10));
        assert_eq!(w.take(9, t0, budget, Duration::MAX, Sharing::Reserved), (Duration::ZERO, 9));
        w.give_back(10, t0, budget, ms(200), Sharing::Reserved);
        assert_eq!(w.take(10, t0, budget, Duration::MAX, Sharing::Reserved), (ms(300), 10));
        assert_eq!(w.take(11, t0, budget, Duration::MAX, Sharing::Reserved), (budget, 11));

        let mut w = FrameWait::new();
        assert_eq!(w.take(10, t0, budget, Duration::MAX, Sharing::PerThread), (budget, 10));
        assert_eq!(w.take(10, t0, budget, Duration::MAX, Sharing::PerThread), (budget, 10));
        w.give_back(10, t0, budget, ms(200), Sharing::PerThread);
        assert_eq!(w.take(10, t0, budget, Duration::MAX, Sharing::PerThread), (ms(300), 10));
        // Ended after frame 11 began: not charged to it.
        assert_eq!(w.take(11, t0, budget, Duration::MAX, Sharing::PerThread), (budget, 11));
        w.give_back(10, t0, budget, ms(200), Sharing::PerThread);
        assert_eq!(w.take(11, t0, budget, Duration::MAX, Sharing::PerThread), (budget, 11));
    }

    /// A pipeline with little of its own budget left takes only that much
    /// of the frame's, in each way of sharing.
    #[test]
    fn a_pipelines_own_budget_bounds_what_it_takes() {
        let (t0, budget, own) = (Instant::now(), ms(500), ms(50));
        let mut w = FrameWait::new();
        assert_eq!(w.take(1, t0, budget, own, Sharing::Reserved), (own, 1));
        assert_eq!(w.take(1, t0, budget, Duration::MAX, Sharing::Reserved), (ms(450), 1));

        let mut w = FrameWait::new();
        assert_eq!(w.take(1, t0, budget, own, Sharing::Deadline), (own, 1));
        assert_eq!(w.take(1, t0 + ms(10), budget, Duration::ZERO, Sharing::Deadline), (Duration::ZERO, 1));
        w.give_back(1, t0 + ms(50), own, own, Sharing::Deadline);
        assert_eq!(w.take(1, t0 + ms(60), budget, Duration::MAX, Sharing::Deadline), (ms(450), 1));
    }

    #[test]
    fn stale_frame_does_not_reset_wait_budget() {
        let budget = Duration::from_millis(500);
        let mut spent = (u64::MAX, Duration::ZERO);
        assert_eq!(take_frame_budget(&mut spent, 10, budget, true), budget);
        assert_eq!(spent, (10, budget));
        // An older frame arriving late gets nothing and leaves frame 10 intact.
        assert_eq!(take_frame_budget(&mut spent, 9, budget, true), Duration::ZERO);
        assert_eq!(spent, (10, budget));
        assert_eq!(take_frame_budget(&mut spent, 10, budget, true), Duration::ZERO);
        // Advancing to frame 11 grants a fresh budget.
        assert_eq!(take_frame_budget(&mut spent, 11, budget, true), budget);
        assert_eq!(spent, (11, budget));
    }
}
