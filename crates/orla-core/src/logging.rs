//! One tracing setup for every binary.
//!
//! Format: `HH:MM:SS.mmm LEVEL [tag] message fields...`
//!
//! Filter with `ORLA_LOG` (falls back to `RUST_LOG`), e.g.
//! `ORLA_LOG=orla_loader=trace,info`. Verbose periodic profiler dumps
//! use target [`STATS_TARGET`] (`orla::stats`) and are suppressed by
//! default; enable them with `ORLA_STATS_LOG=1` or
//! `ORLA_LOG=orla::stats=info,info`. Debug and trace output exist
//! only in builds with the `diagnostics` feature; a plain release build
//! logs info and above whatever the filter asks for.

use std::fmt;
use std::io::IsTerminal;
use std::sync::OnceLock;

use tracing::{Event, Level, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::SubscriberInitExt;

/// Tracing target for verbose periodic profiler/telemetry dumps.
/// Hidden by default; opt in with `ORLA_STATS_LOG=1` or
/// `ORLA_LOG=orla::stats=info`.
pub const STATS_TARGET: &str = "orla::stats";

/// The most verbose level this build can log.
const CAP: LevelFilter = if cfg!(feature = "diagnostics") {
    LevelFilter::TRACE
} else {
    LevelFilter::INFO
};

/// Whether verbose periodic profiler telemetry (`ORLA_STATS_LOG=1` or an
/// explicit `orla::stats` directive in `ORLA_LOG`/`RUST_LOG`) is active.
pub fn stats_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        stats_enabled_from(
            std::env::var("ORLA_STATS_LOG").ok().as_deref(),
            std::env::var("ORLA_LOG")
                .or_else(|_| std::env::var("RUST_LOG"))
                .ok()
                .as_deref(),
        )
    })
}

fn stats_enabled_from(stats_env: Option<&str>, log_env: Option<&str>) -> bool {
    if let Some(v) = stats_env {
        let v = v.trim();
        if v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("on") {
            return true;
        }
        if v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("no") || v.eq_ignore_ascii_case("off") {
            return false;
        }
    }
    if let Some(filter) = log_env {
        return filter_mentions_stats(filter) && !filter.contains("orla::stats=off");
    }
    false
}

fn filter_mentions_stats(filter: &str) -> bool {
    filter.split(',').any(|part| {
        let target = part.trim().split('=').next().unwrap_or("");
        target == STATS_TARGET || target == "orla::stats"
    })
}

fn build_filter(default_level: &str, log_env: Option<&str>, stats: bool) -> EnvFilter {
    let base = log_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_level);
    let spec = if !stats && !filter_mentions_stats(base) {
        format!("{base},{STATS_TARGET}=off")
    } else {
        base.to_owned()
    };
    EnvFilter::try_new(&spec).unwrap_or_else(|_| {
        let fallback = if stats {
            default_level.to_owned()
        } else {
            format!("{default_level},{STATS_TARGET}=off")
        };
        EnvFilter::new(fallback)
    })
}

pub fn init(default_level: &str) {
    let log_env = std::env::var("ORLA_LOG")
        .or_else(|_| std::env::var("RUST_LOG"))
        .ok();
    let stats = stats_enabled();
    let filter = build_filter(default_level, log_env.as_deref(), stats);
    let stderr_ansi = std::io::stderr().is_terminal();

    let _ = tracing_subscriber::registry()
        .with(CAP)
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .event_format(CompactFormat)
                .with_ansi(stderr_ansi)
                .with_writer(std::io::stderr),
        )
        .with(log_file().map(|file| {
            tracing_subscriber::fmt::layer()
                .event_format(CompactFormat)
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(file))
        }))
        .try_init();
}

/// Compact human-readable log formatter:
/// `HH:MM:SS.mmm INFO  [gpu] message key=value`
struct CompactFormat;

impl<S, N> FormatEvent<S, N> for CompactFormat
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let meta = event.metadata();
        let ansi = writer.has_ansi_escapes();
        let (h, m, s, ms) = local_hms_ms();
        let tag = short_target(meta.target());
        let level = *meta.level();

        if ansi {
            let level_color = match level {
                Level::ERROR => "\x1b[1;31m",
                Level::WARN => "\x1b[33m",
                Level::INFO => "\x1b[32m",
                Level::DEBUG => "\x1b[34m",
                Level::TRACE => "\x1b[35m",
            };
            write!(
                writer,
                "\x1b[2m{h:02}:{m:02}:{s:02}.{ms:03}\x1b[0m {level_color}{:<5}\x1b[0m \x1b[36m[{tag}]\x1b[0m ",
                level.as_str()
            )?;
        } else {
            write!(
                writer,
                "{h:02}:{m:02}:{s:02}.{ms:03} {:<5} [{tag}] ",
                level.as_str()
            )?;
        }

        ctx.field_format().format_fields(writer.by_ref(), event)?;
        writeln!(writer)
    }
}

/// Maps verbose Rust module targets to concise subsystem tags.
pub fn short_target(target: &str) -> &str {
    if target == STATS_TARGET {
        return "stats";
    }
    if target == "orla_gpu::vram"
        || target.starts_with("orla_gpu::vram::")
        || target == "orla_gpu::pool"
        || target.starts_with("orla_gpu::pool::")
        || target == "orla_gpu::residency"
    {
        return "vram";
    }
    if target == "orla_gpu::pipeline" || target.starts_with("orla_gpu::pipeline::") {
        return "pipe";
    }
    if target == "orla_gpu::shader_cache" || target == "orla_shader" || target.starts_with("orla_shader::") {
        return "shader";
    }
    if target == "orla_gpu::framegen" || target.starts_with("orla_gpu::framegen::") {
        return "fg";
    }
    if target == "orla_gpu::dlss" || target.starts_with("orla_gpu::dlss::") {
        return "dlss";
    }
    if target == "orla_gpu::overlay" || target.starts_with("orla_gpu::overlay::") {
        return "ui";
    }
    if target == "orla_gpu::replay" || target.starts_with("orla_gpu::replay::") || target == "orla_replay" || target.starts_with("orla_replay::") {
        return "replay";
    }
    if target == "orla_gpu" || target.starts_with("orla_gpu::") {
        return "gpu";
    }
    if target.starts_with("orla_hle::modules::dstorage")
        || target.starts_with("orla_hle::title_stream")
        || target.starts_with("orla_hle::title_pump")
    {
        return "stream";
    }
    if target.starts_with("orla_hle::modules::audio")
        || target.starts_with("orla_hle::bink")
        || target.starts_with("orla_hle::modules::apu")
        || target.starts_with("orla_hle::modules::dsp")
    {
        return "audio";
    }
    if target.starts_with("orla_hle::modules::fidelityfx") {
        return "fsr";
    }
    if target.starts_with("orla_hle::modules::xmem") {
        return "mem";
    }
    if target.starts_with("orla_hle::modules::gameinput") {
        return "input";
    }
    if target.starts_with("orla_hle::modules::lifecycle") {
        return "life";
    }
    if target == "orla_hle" || target.starts_with("orla_hle::") {
        return "hle";
    }
    if target == "orla_loader" || target.starts_with("orla_loader::") {
        return "loader";
    }
    if target == "orla_formats" || target.starts_with("orla_formats::") {
        return "fmt";
    }
    if target == "orla_pipeline" || target.starts_with("orla_pipeline::") {
        return "cache";
    }
    if target == "orla_game" || target.starts_with("orla_game::") {
        return "game";
    }
    if target == "orla_core" || target.starts_with("orla_core::") {
        return "core";
    }
    if target == "orla" || target.starts_with("orla::") {
        return "app";
    }
    target.rsplit("::").next().unwrap_or(target)
}

#[cfg(windows)]
fn local_hms_ms() -> (u16, u16, u16, u16) {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let mut st = SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    // SAFETY: `st` is a valid writable SYSTEMTIME struct.
    unsafe { GetLocalTime(&mut st) };
    (st.wHour, st.wMinute, st.wSecond, st.wMilliseconds)
}

#[cfg(not(windows))]
fn local_hms_ms() -> (u16, u16, u16, u16) {
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = dur.as_secs() % 86_400;
    let h = (secs / 3600) as u16;
    let m = ((secs % 3600) / 60) as u16;
    let s = (secs % 60) as u16;
    let ms = dur.subsec_millis() as u16;
    (h, m, s, ms)
}

/// `ORLA_LOG_FILE=<path>`: the same lines also go to that file (created
/// or truncated), so a run's numbers can be read afterwards. Logs carry game
/// data, so the path must be outside the repository (`policy`); a refused or
/// unopenable path is reported on stderr and the run goes on without it.
fn log_file() -> Option<std::fs::File> {
    let path = crate::session::log_path()
        .or_else(|| std::env::var_os("ORLA_LOG_FILE").map(std::path::PathBuf::from))?;
    if let Err(e) = crate::policy::ensure_outside_repo(&path) {
        eprintln!("Orla: ORLA_LOG_FILE refused: {e}");
        return None;
    }
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        let _ = std::fs::create_dir_all(dir);
    }
    // Emptied, then written at its end: `last_words` appends to it through a
    // handle of its own, and a handle that writes at its own position would
    // write over those lines.
    std::fs::File::create(&path)
        .and_then(|_| std::fs::OpenOptions::new().append(true).open(&path))
        .map_err(|e| eprintln!("Orla: ORLA_LOG_FILE {}: {e}", path.display()))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_verbose_targets_to_short_tags() {
        assert_eq!(short_target("orla::stats"), "stats");
        assert_eq!(short_target("orla_gpu::host"), "gpu");
        assert_eq!(short_target("orla_gpu::vram"), "vram");
        assert_eq!(short_target("orla_gpu::pipeline::make"), "pipe");
        assert_eq!(short_target("orla_shader::emit"), "shader");
        assert_eq!(short_target("orla_hle::modules::dstorage"), "stream");
        assert_eq!(short_target("orla_hle::modules::lifecycle"), "life");
        assert_eq!(short_target("orla_hle::modules::fidelityfx"), "fsr");
        assert_eq!(short_target("orla_loader::windows"), "loader");
        assert_eq!(short_target("orla::run"), "app");
        assert_eq!(short_target("some_other::module"), "module");
    }

    #[test]
    fn stats_disabled_by_default_and_enabled_by_env_or_filter() {
        assert!(!stats_enabled_from(None, None));
        assert!(!stats_enabled_from(Some("0"), None));
        assert!(!stats_enabled_from(Some("off"), Some("orla::stats=info")));
        assert!(stats_enabled_from(Some("1"), None));
        assert!(stats_enabled_from(Some("true"), None));
        assert!(stats_enabled_from(None, Some("info,orla::stats=info")));
        assert!(!stats_enabled_from(None, Some("info,orla::stats=off")));
        assert!(!stats_enabled_from(None, Some("debug")));
    }

    #[test]
    fn filter_suppresses_stats_target_unless_enabled() {
        let f_off = build_filter("info", None, false).to_string();
        assert!(f_off.contains("orla::stats=off"), "{f_off}");
        let f_on = build_filter("info", None, true).to_string();
        assert!(!f_on.contains("orla::stats=off"), "{f_on}");
    }
}
