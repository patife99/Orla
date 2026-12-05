//! The overlay on the picture: a compact stats HUD and a menu for looking
//! into the run and changing settings while playing, drawn with egui by a
//! painter of ours ([`paint`]) on the swap chain's buffer right before it is
//! presented (`crate::host` presenter, `host/panel.rs`).
//!
//! `ORLA_OVERLAY` (on unless `0`): with it off neither shows, and F1/F3
//! do nothing.
//! - F3 cycles the FPS panel (simple, complete, off), and remembers the mode
//!   across restarts as `hud_mode` in `overlay.txt` (`ORLA_PANEL=simple`,
//!   `complete` or `off`, or `1` or `0`, overrides it).
//! - F1 opens and closes the menu (Esc closes it too). While it is open it
//!   has the keyboard and the mouse: the title gets neither (the window's
//!   input messages stop at our window procedure, [`input::message`], and
//!   the emulated GameInput reads every key, button and stick as released,
//!   `orla_hle::modules::gameinput`), and the cursor shows.
//!
//! `ORLA_OVERLAY_SCALE=<factor>` scales both (default 1; the size also
//! follows the picture's height: 1 at 1080 lines).
//!
//! Hidden, a frame costs a look at two flags.

pub mod feed;
pub mod input;
pub(crate) mod paint;
pub mod picker;
#[cfg(all(test, feature = "diagnostics"))]
mod shots;
pub(crate) mod ui;
mod fps_panel;
mod orla;
pub mod upscaling;

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};

/// Whether the overlay is there at all (`ORLA_OVERLAY`, on unless `0`).
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ORLA_OVERLAY").is_none_or(|v| v != "0"))
}

/// Public check for whether the overlay is enabled (used by `XUser` to decide
/// whether the in-game Account Picker modal can be shown).
pub fn is_enabled() -> bool {
    enabled()
}

/// Whether a card says what the start is doing, from the first present
/// until the title draws its world (`ORLA_STARTUP_CARD`, `0` or `1`; else
/// what the menu's "Startup card" saved last ([`saved`]); off by default).
pub(crate) fn startup_card() -> bool {
    enabled() && crate::live::STARTUP_CARD.get()
}

/// The overlay's settings kept from run to run: `key=value` lines in
/// `overlay.txt` in the Orla user directory.
fn settings_file() -> Option<std::path::PathBuf> {
    Some(orla_core::config::user_root().ok()?.join("overlay.txt"))
}

/// The value saved for `key`, if any.
pub(crate) fn saved(key: &str) -> Option<String> {
    let text = std::fs::read_to_string(settings_file()?).ok()?;
    text.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        (k.trim() == key).then(|| v.trim().to_owned())
    })
}

/// [`saved`], for the start of a run (the FSR profile and version the
/// menu chose for the next start, read by the launcher).
pub fn saved_setting(key: &str) -> Option<String> {
    saved(key)
}

/// Saves `key=value`, keeping the other keys.
pub(crate) fn save(key: &str, value: &str) {
    let Some(path) = settings_file() else { return };
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> =
        old.lines().filter(|l| l.split_once('=').is_none_or(|(k, _)| k.trim() != key)).map(str::to_owned).collect();
    lines.push(format!("{key}={value}"));
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, lines.join("\n") + "\n") {
        tracing::warn!(error = %e, path = %path.display(), "overlay: the settings could not be saved");
    }
}

/// The FPS panel's mode ([`PanelMode`] as a number).
static PANEL: AtomicU8 = AtomicU8::new(0);
/// The menu is open (and has the input).
static MENU: AtomicBool = AtomicBool::new(false);
/// A small, persistent legend. Hidden only when its own shortcut is pressed.
static HELP: AtomicBool = AtomicBool::new(true);

pub(crate) fn help_shown() -> bool { enabled() && HELP.load(Relaxed) }

pub(crate) fn toggle_help() {
    let shown = !HELP.fetch_xor(true, Relaxed);
    tracing::info!(shown, key = orla_core::hotkeys::binding(orla_core::hotkeys::Action::Help).label, "overlay: shortcut legend");
}

/// What the FPS panel (F3) shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum PanelMode {
    Off = 0,
    /// The rate, the frame time, the sizes, the upscaler and frame generation.
    Simple = 1,
    /// Simple, and the lows, the card's load, the copies and the video memory.
    Complete = 2,
}

impl PanelMode {
    /// The word it is saved and asked for by.
    pub(crate) fn name(self) -> &'static str {
        match self {
            PanelMode::Off => "off",
            PanelMode::Simple => "simple",
            PanelMode::Complete => "complete",
        }
    }

    /// The mode a name stands for (case and surrounding space do not count).
    pub(crate) fn parse(name: &str) -> Option<PanelMode> {
        match name.trim().to_ascii_lowercase().as_str() {
            "off" => Some(PanelMode::Off),
            "simple" => Some(PanelMode::Simple),
            "complete" => Some(PanelMode::Complete),
            _ => None,
        }
    }

    /// What F3 goes to: simple, complete, off, simple again.
    pub(crate) fn next(self) -> PanelMode {
        match self {
            PanelMode::Off => PanelMode::Simple,
            PanelMode::Simple => PanelMode::Complete,
            PanelMode::Complete => PanelMode::Off,
        }
    }

    fn from_u8(v: u8) -> PanelMode {
        match v {
            1 => PanelMode::Simple,
            2 => PanelMode::Complete,
            _ => PanelMode::Off,
        }
    }
}

/// How the FPS panel starts: an explicit `ORLA_PANEL` wins (`""`, `0`, `off`
/// or `false` are off, `complete` is complete, anything else is simple);
/// otherwise the saved `hud_mode`; otherwise the older saved `hud_shown`
/// (`1`, `on` or `true` are simple); otherwise off.
fn panel_initial_mode(
    env_panel: Option<&std::ffi::OsStr>,
    saved_mode: Option<&str>,
    saved_shown: Option<&str>,
) -> PanelMode {
    if let Some(v) = env_panel {
        let v = v.to_string_lossy().trim().to_ascii_lowercase();
        return match v.as_str() {
            "" | "0" | "off" | "false" => PanelMode::Off,
            "complete" => PanelMode::Complete,
            _ => PanelMode::Simple,
        };
    }
    if let Some(mode) = saved_mode.and_then(PanelMode::parse) {
        return mode;
    }
    if saved_shown.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true")) {
        return PanelMode::Simple;
    }
    PanelMode::Off
}

fn panel_at_start() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let env = std::env::var_os("ORLA_PANEL");
        let mode = panel_initial_mode(env.as_deref(), saved("hud_mode").as_deref(), saved("hud_shown").as_deref());
        PANEL.store(mode as u8, Relaxed);
    });
}

/// The FPS panel's mode (off while the overlay is off).
pub(crate) fn panel_mode() -> PanelMode {
    panel_at_start();
    if enabled() { PanelMode::from_u8(PANEL.load(Relaxed)) } else { PanelMode::Off }
}

/// Whether the FPS panel is shown.
pub(crate) fn hud_shown() -> bool {
    panel_mode() != PanelMode::Off
}

/// Keeps `mode` for the next start: `hud_mode`, and `hud_shown` for older
/// builds.
fn save_panel_mode(mode: PanelMode) {
    save("hud_mode", mode.name());
    save("hud_shown", if mode == PanelMode::Off { "0" } else { "1" });
    tracing::info!(mode = mode.name(), "overlay: the FPS panel (F3)");
}

/// Whether the menu is open.
pub(crate) fn menu_open() -> bool {
    enabled() && MENU.load(Relaxed)
}

/// Whether the menu or in-game Account Picker has the keyboard and the mouse:
/// the title must not get them (its window's input messages and the emulated
/// GameInput's readings).
pub fn captured() -> bool {
    MENU.load(Relaxed) || picker::is_open()
}

/// Sets the FPS panel's mode and keeps it for the next start.
pub(crate) fn set_panel_mode(mode: PanelMode) {
    panel_at_start();
    if PANEL.swap(mode as u8, Relaxed) != mode as u8 {
        save_panel_mode(mode);
    }
}

/// F3: the next mode (simple, complete, off). One atomic step: the window
/// thread and the present thread's poll may both press it.
pub(crate) fn cycle_panel() {
    panel_at_start();
    let step = |v: u8| Some(PanelMode::from_u8(v).next() as u8);
    if let Ok(was) = PANEL.fetch_update(Relaxed, Relaxed, step) {
        save_panel_mode(PanelMode::from_u8(was).next());
    }
}

pub(crate) fn set_menu(open: bool) {
    if !enabled() || MENU.swap(open, Relaxed) == open {
        return;
    }
    tracing::info!(open, key = orla_core::hotkeys::binding(orla_core::hotkeys::Action::Menu).label, "overlay: menu; while open the title gets no keyboard or mouse");
    input::menu_changed(open);
}

/// The upscaler serving the title's FidelityFX, as the Stats tab names it
/// (`orla_hle::modules::fidelityfx`); `None`: the title's own.
static UPSCALER: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Names the upscaler for the Stats tab (read-only there).
pub fn set_upscaler(line: String) {
    *UPSCALER.lock().unwrap_or_else(|e| e.into_inner()) = Some(line);
}

/// The FSR version the menu chose while playing (3 or 4; 0: none chosen).
static FSR_VERSION: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub(crate) fn choose_fsr_version(version: &str) {
    let version = if version == "4" { 4 } else { 3 };
    FSR_VERSION.store(version, std::sync::atomic::Ordering::Relaxed);
}

/// The FSR version the menu chose while playing: 3 or 4.
pub fn fsr_version_chosen() -> Option<u8> {
    match FSR_VERSION.load(std::sync::atomic::Ordering::Relaxed) {
        0 => None,
        version => Some(version),
    }
}

/// Told the frame interval in milliseconds whenever the menu changes it
/// (0: no wait), so the title's own limiter and step follow.
static ON_INTERVAL: std::sync::OnceLock<Box<dyn Fn(f64) + Send + Sync>> = std::sync::OnceLock::new();

pub fn on_frame_interval(f: impl Fn(f64) + Send + Sync + 'static) {
    let _ = ON_INTERVAL.set(Box::new(f));
}

pub(crate) fn frame_interval(ms: f64) {
    if let Some(f) = ON_INTERVAL.get() {
        f(ms);
    }
}

/// What [`set_upscaler`] named last.
pub(crate) fn upscaler() -> Option<String> {
    UPSCALER.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Pixels per egui point for a picture `height` lines high, at the scale
/// asked for (`crate::live::OVERLAY_SCALE`, from `ORLA_OVERLAY_SCALE`).
pub(crate) fn pixels_per_point(height: u32, user: f32) -> f32 {
    ((height as f32 / 1080.0).clamp(0.75, 3.0) * user).clamp(0.5, 6.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_follows_the_picture() {
        assert_eq!(pixels_per_point(1080, 1.0), 1.0);
        assert_eq!(pixels_per_point(2160, 1.0), 2.0);
        assert_eq!(pixels_per_point(720, 1.0), 0.75);
        assert_eq!(pixels_per_point(1440, 1.5), 2.0);
    }

    #[test]
    fn panel_mode_parses_and_cycles() {
        assert_eq!(PanelMode::parse("simple"), Some(PanelMode::Simple));
        assert_eq!(PanelMode::parse(" Complete "), Some(PanelMode::Complete));
        assert_eq!(PanelMode::parse("off"), Some(PanelMode::Off));
        assert_eq!(PanelMode::parse("big"), None);
        assert_eq!(PanelMode::Off.next(), PanelMode::Simple);
        assert_eq!(PanelMode::Simple.next(), PanelMode::Complete);
        assert_eq!(PanelMode::Complete.next(), PanelMode::Off);
        for m in [PanelMode::Off, PanelMode::Simple, PanelMode::Complete] {
            assert_eq!(PanelMode::parse(m.name()), Some(m));
            assert_eq!(PanelMode::from_u8(m as u8), m);
        }
        assert_eq!(PanelMode::from_u8(200), PanelMode::Off);
    }

    #[test]
    fn panel_starts_from_env_then_saved_mode_then_legacy_shown() {
        use std::ffi::OsStr;
        let o = |s| Some(OsStr::new(s));
        assert_eq!(panel_initial_mode(None, None, None), PanelMode::Off);
        assert_eq!(panel_initial_mode(None, None, Some("1")), PanelMode::Simple);
        assert_eq!(panel_initial_mode(None, Some("complete"), Some("0")), PanelMode::Complete);
        assert_eq!(panel_initial_mode(None, Some("big"), Some("on")), PanelMode::Simple);
        assert_eq!(panel_initial_mode(None, None, Some("0")), PanelMode::Off);
        assert_eq!(panel_initial_mode(o("0"), Some("complete"), None), PanelMode::Off);
        assert_eq!(panel_initial_mode(o(""), Some("complete"), None), PanelMode::Off);
        assert_eq!(panel_initial_mode(o("1"), Some("off"), None), PanelMode::Simple);
        assert_eq!(panel_initial_mode(o("complete"), None, None), PanelMode::Complete);
        assert_eq!(panel_initial_mode(o("simple"), Some("off"), None), PanelMode::Simple);
        assert_eq!(panel_initial_mode(o("false"), Some("complete"), None), PanelMode::Off);
        assert_eq!(panel_initial_mode(o("off"), None, None), PanelMode::Off);
        assert_eq!(panel_initial_mode(o("whatever"), None, None), PanelMode::Simple);
    }
}
