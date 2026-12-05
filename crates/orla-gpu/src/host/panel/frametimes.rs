//! The last minute of frame times, for the FPS panel: the rate over the
//! last second and the 1% and 0.1% lows over the last minute. One fixed ring
//! holds them, so a frame only stores two numbers and nothing is allocated
//! after the ring is made.

/// The window of the lows, in seconds.
pub(super) const MINUTE: f32 = 60.0;

/// Frames kept: a minute up to about 546 frames a second; above that the
/// window is the last `CAPACITY` frames.
const CAPACITY: usize = 1 << 15;

/// The frames' `(seconds since the process began, milliseconds)`, newest
/// overwriting the oldest.
pub(super) struct FrameTimes {
    ring: Box<[(f32, f32)]>,
    next: usize,
    len: usize,
    scratch: Vec<f32>,
}

/// The two lows as rates (frames per second); `None` until enough frames.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(super) struct Lows {
    pub(super) one: Option<f64>,
    pub(super) tenth: Option<f64>,
}

impl FrameTimes {
    pub(super) fn new() -> FrameTimes {
        FrameTimes {
            ring: vec![(0.0, 0.0); CAPACITY].into_boxed_slice(),
            next: 0,
            len: 0,
            scratch: Vec::with_capacity(CAPACITY),
        }
    }

    /// Notes a frame of `ms` presented at `at` seconds. A value that is not
    /// finite or not above 0 is left out.
    pub(super) fn push(&mut self, at: f32, ms: f32) {
        if !at.is_finite() || !ms.is_finite() || ms <= 0.0 {
            return;
        }
        self.ring[self.next] = (at, ms);
        self.next = (self.next + 1) % CAPACITY;
        self.len = (self.len + 1).min(CAPACITY);
    }

    /// The frame times (ms) at or after `since`, newest first.
    fn recent(&self, since: f32) -> impl Iterator<Item = f32> + '_ {
        (1..=self.len)
            .map(move |back| self.ring[(self.next + CAPACITY - back) % CAPACITY])
            .take_while(move |&(at, _)| at >= since)
            .map(|(_, ms)| ms)
    }

    /// Frames per second over the last `seconds` before `now`: the frames in
    /// the window over the time they took. `None` with no frame in it.
    pub(super) fn rate(&self, now: f32, seconds: f32) -> Option<f64> {
        let (n, sum) = self.recent(now - seconds).fold((0usize, 0.0f64), |(n, sum), ms| (n + 1, sum + f64::from(ms)));
        (n > 0 && sum > 0.0).then(|| n as f64 * 1000.0 / sum)
    }

    /// The 1% and 0.1% lows of the last minute before `now`.
    pub(super) fn lows(&mut self, now: f32) -> Lows {
        let since = now - MINUTE;
        let mut scratch = std::mem::take(&mut self.scratch);
        scratch.clear();
        scratch.extend(self.recent(since));
        let lows = Lows { one: low_rate(&mut scratch, 100), tenth: low_rate(&mut scratch, 1000) };
        self.scratch = scratch;
        lows
    }
}

/// The rate of the slowest 1/`per` of `times` (ms): 1000 over the mean of the
/// `ceil(n / per)` longest. `None` under `per` frames. Reorders `times`.
pub(super) fn low_rate(times: &mut [f32], per: usize) -> Option<f64> {
    let n = times.len();
    if per == 0 || n < per {
        return None;
    }
    let k = n.div_ceil(per);
    times.select_nth_unstable_by(n - k, f32::total_cmp);
    let mean = times[n - k..].iter().map(|&t| f64::from(t)).sum::<f64>() / k as f64;
    (mean > 0.0).then(|| 1000.0 / mean)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Option<f64>, b: f64) {
        let a = a.expect("a value");
        assert!((a - b).abs() < 1e-9, "{a} vs {b}");
    }

    #[test]
    fn worst_mean_is_the_mean_of_the_slowest_hundredth() {
        let mut t: Vec<f32> = [vec![10.0; 198], vec![40.0; 2]].concat();
        close(low_rate(&mut t, 100), 25.0);
        let mut t: Vec<f32> = [vec![10.0; 199], vec![40.0; 2]].concat();
        close(low_rate(&mut t, 100), 1000.0 / 30.0);
    }

    #[test]
    fn lows_need_a_hundred_frames() {
        assert_eq!(low_rate(&mut vec![10.0; 99], 100), None);
        close(low_rate(&mut vec![10.0; 100], 100), 100.0);
        assert_eq!(low_rate(&mut vec![10.0; 999], 1000), None);
        close(low_rate(&mut vec![10.0; 1000], 1000), 100.0);
        assert_eq!(low_rate(&mut [], 100), None);
        assert_eq!(low_rate(&mut vec![10.0; 5], 0), None);
    }

    #[test]
    fn the_ring_keeps_one_minute() {
        let mut ring = FrameTimes::new();
        let mut at = 0.0f32;
        for _ in 0..200 {
            at += 0.05;
            ring.push(at, 50.0);
        }
        for _ in 0..6100 {
            at += 0.01;
            ring.push(at, 10.0);
        }
        let lows = ring.lows(at);
        close(lows.one, 100.0);
        close(lows.tenth, 100.0);
    }

    #[test]
    fn a_full_ring_wraps_without_trouble() {
        let mut ring = FrameTimes::new();
        for i in 0..CAPACITY + 10 {
            ring.push(i as f32 * 0.001, 1.0);
        }
        assert_eq!(ring.len, CAPACITY);
        assert!(ring.rate(CAPACITY as f32 * 0.001, 1.0).is_some());
        assert!(ring.lows(CAPACITY as f32 * 0.001).one.is_some());
    }

    #[test]
    fn the_rate_is_over_the_last_second() {
        let mut ring = FrameTimes::new();
        assert_eq!(ring.rate(0.0, 1.0), None);
        let mut at = 0.0f32;
        for _ in 0..100 {
            at += 0.02;
            ring.push(at, 20.0);
        }
        for _ in 0..100 {
            at += 0.01;
            ring.push(at, 10.0);
        }
        let rate = ring.rate(at, 1.0).unwrap();
        assert!((99.0..=101.0).contains(&rate), "{rate}");
    }

    #[test]
    fn values_that_mean_nothing_are_left_out() {
        let mut ring = FrameTimes::new();
        for ms in [f32::NAN, f32::INFINITY, 0.0, -3.0] {
            ring.push(1.0, ms);
        }
        ring.push(f32::NAN, 5.0);
        assert_eq!(ring.len, 0);
        assert_eq!(ring.rate(1.0, 1.0), None);
    }
}
