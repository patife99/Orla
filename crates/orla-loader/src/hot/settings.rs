//! What `ORLA_HOT` and its companions say: whether the sampler runs, how
//! often it samples, how long a window is and how many windows it writes.

use std::time::Duration;

/// Milliseconds between rounds: default and range.
const DEFAULT_MS: u64 = 10;
const MS_RANGE: (u64, u64) = (2, 1000);
/// Seconds per window: default and range.
const DEFAULT_WINDOW_S: u64 = 30;
const WINDOW_S_RANGE: (u64, u64) = (5, 600);
/// Windows before the sampler stops by itself: default and range.
const DEFAULT_WINDOWS: u64 = 60;
const WINDOWS_RANGE: (u64, u64) = (1, 1000);

/// How one run samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Config {
    /// The period between rounds.
    pub(super) every: Duration,
    /// How long one window lasts.
    pub(super) window: Duration,
    /// How many windows are written before the sampler stops.
    pub(super) windows: u64,
}

/// Whether `ORLA_HOT` asks for the sampler: set to anything but `0` or
/// nothing.
pub(super) fn enabled(value: Option<&str>) -> bool {
    value.is_some_and(|v| !matches!(v.trim(), "" | "0"))
}

/// One setting: its value clamped, or the default when it is absent or
/// unreadable (the unreadable one is returned as `NAME=value`).
fn number(
    get: &impl Fn(&str) -> Option<String>,
    name: &str,
    default: u64,
    (low, high): (u64, u64),
) -> (u64, Option<String>) {
    match get(name) {
        None => (default, None),
        Some(text) => match text.trim().parse::<u64>() {
            Ok(n) => (n.clamp(low, high), None),
            Err(_) => (default, Some(format!("{name}={text}"))),
        },
    }
}

/// The settings `get` gives, and the values that could not be read (each
/// uses its default and is named, so it is not taken for what was asked).
pub(super) fn read(get: impl Fn(&str) -> Option<String>) -> (Config, Vec<String>) {
    let (ms, a) = number(&get, "ORLA_HOT_MS", DEFAULT_MS, MS_RANGE);
    let (seconds, b) = number(&get, "ORLA_HOT_WINDOW_S", DEFAULT_WINDOW_S, WINDOW_S_RANGE);
    let (windows, c) = number(&get, "ORLA_HOT_WINDOWS", DEFAULT_WINDOWS, WINDOWS_RANGE);
    let config = Config {
        every: Duration::from_millis(ms),
        window: Duration::from_secs(seconds),
        windows,
    };
    (config, [a, b, c].into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_string())
        }
    }

    #[test]
    fn the_sampler_is_off_unless_asked_for() {
        assert!(!enabled(None));
        assert!(!enabled(Some("")));
        assert!(!enabled(Some("  ")));
        assert!(!enabled(Some("0")));
        assert!(enabled(Some("1")));
        assert!(enabled(Some("yes")));
    }

    #[test]
    fn nothing_set_gives_the_defaults() {
        let (config, unread) = read(with(&[]));
        assert_eq!(config.every, Duration::from_millis(10));
        assert_eq!(config.window, Duration::from_secs(30));
        assert_eq!(config.windows, 60);
        assert!(unread.is_empty());
    }

    #[test]
    fn values_are_clamped_to_their_range() {
        let (low, unread) = read(with(&[
            ("ORLA_HOT_MS", "0"),
            ("ORLA_HOT_WINDOW_S", "1"),
            ("ORLA_HOT_WINDOWS", "0"),
        ]));
        assert_eq!(
            (low.every, low.window, low.windows),
            (Duration::from_millis(2), Duration::from_secs(5), 1)
        );
        assert!(unread.is_empty());
        let (high, _) = read(with(&[
            ("ORLA_HOT_MS", "99999"),
            ("ORLA_HOT_WINDOW_S", " 9999 "),
            ("ORLA_HOT_WINDOWS", "5000"),
        ]));
        assert_eq!(
            (high.every, high.window, high.windows),
            (Duration::from_millis(1000), Duration::from_secs(600), 1000)
        );
        let (inside, _) = read(with(&[
            ("ORLA_HOT_MS", "25"),
            ("ORLA_HOT_WINDOW_S", "45"),
            ("ORLA_HOT_WINDOWS", "7"),
        ]));
        assert_eq!(
            (inside.every, inside.window, inside.windows),
            (Duration::from_millis(25), Duration::from_secs(45), 7)
        );
    }

    #[test]
    fn a_value_that_does_not_parse_uses_the_default_and_is_named() {
        let (config, unread) = read(with(&[
            ("ORLA_HOT_MS", "fast"),
            ("ORLA_HOT_WINDOW_S", "-3"),
            ("ORLA_HOT_WINDOWS", "12"),
        ]));
        assert_eq!(config.every, Duration::from_millis(10));
        assert_eq!(config.window, Duration::from_secs(30));
        assert_eq!(config.windows, 12);
        assert_eq!(unread, ["ORLA_HOT_MS=fast", "ORLA_HOT_WINDOW_S=-3"]);
    }
}
