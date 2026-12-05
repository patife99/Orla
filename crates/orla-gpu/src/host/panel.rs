//! The presenter's overlay ([`crate::overlay`]): the run's numbers taken a
//! few times a second from the counters of the frame-rate line, memory,
//! textures, translators and pipelines ([`Panel::frame`], after a present),
//! and the HUD and menu built with egui and drawn onto the swap chain's
//! buffer before the next present ([`Panel::draw`]). With neither shown a
//! frame looks at two flags and records nothing. With only the HUD shown,
//! egui runs when the numbers change (four times a second); its meshes are
//! drawn again on the frames between.

use std::collections::VecDeque;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use egui::epaint::ClippedPrimitive;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

mod frametimes;

use super::{Host, HostList, transition};
use frametimes::{FrameTimes, Lows};
use crate::overlay::PanelMode;
use crate::overlay::paint::Painter;
use crate::overlay::ui::{self, Action, MenuState, Startup, Stats, Translators};
use crate::overlay::{self as overlay, input};

/// How often the numbers are taken.
const EVERY: Duration = Duration::from_millis(250);

/// Private committed bytes of the current process.
/// This process's `(working_set_bytes, private_commit_bytes)`.
fn process_memory() -> (u64, u64) {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    (c.WorkingSetSize as u64, c.PagefileUsage as u64)
}

/// CPU brand name from CPUID (`0x80000002..=0x80000004`), trimmed.
fn cpu_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        #[cfg(target_arch = "x86_64")]
        {
            let mut raw = [0u8; 48];
            for (i, leaf) in (0x8000_0002u32..=0x8000_0004).enumerate() {
                let r = std::arch::x86_64::__cpuid(leaf);
                raw[i * 16..i * 16 + 4].copy_from_slice(&r.eax.to_le_bytes());
                raw[i * 16 + 4..i * 16 + 8].copy_from_slice(&r.ebx.to_le_bytes());
                raw[i * 16 + 8..i * 16 + 12].copy_from_slice(&r.ecx.to_le_bytes());
                raw[i * 16 + 12..i * 16 + 16].copy_from_slice(&r.edx.to_le_bytes());
            }
            let s = String::from_utf8_lossy(&raw);
            let clean = s
                .trim_matches(|c: char| c == '\0' || c.is_whitespace())
                .replace("8-Core Processor", "")
                .replace("16-Core Processor", "")
                .replace("12-Core Processor", "")
                .replace("6-Core Processor", "")
                .replace("Processor", "");
            clean.split_whitespace().collect::<Vec<_>>().join(" ")
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            "CPU".to_owned()
        }
    })
}

/// Name and dedicated capacity of the adapter.
fn gpu_info(host: &Host) -> (String, Option<u64>) {
    static INFO: OnceLock<(String, Option<u64>)> = OnceLock::new();
    INFO.get_or_init(|| {
        let Some(adapter) = host.adapter.as_ref() else {
            return ("GPU".to_owned(), None);
        };
        // SAFETY: plain DXGI descriptor query.
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            return ("GPU".to_owned(), None);
        };
        let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end]).trim().to_owned();
        (if name.is_empty() { "GPU".to_owned() } else { name }, Some(desc.DedicatedVideoMemory as u64))
    })
    .clone()
}

/// System RAM: `(used_phys, total_phys, used_commit, total_commit)` in bytes.
fn system_memory() -> (u64, u64, u64) {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain sized query.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: as above.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return (0, 0, 0);
    }
    (
        m.ullTotalPhys,
        m.ullTotalPageFile.saturating_sub(m.ullAvailPageFile),
        m.ullTotalPageFile,
    )
}

/// Per-logical-CPU utilization tracker via `NtQuerySystemInformation(8)`.
#[derive(Default)]
struct CpuMeter {
    prev: Vec<(i64, i64)>,
    total_pct: f32,
    cores_pct: Vec<f32>,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SysProcPerfInfo {
    idle: i64,
    kernel: i64,
    user: i64,
    dpc: i64,
    interrupt: i64,
    interrupt_count: u32,
    _pad: u32,
}

impl CpuMeter {
    fn sample(&mut self) {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        type NtQuery = unsafe extern "system" fn(u32, *mut u8, u32, *mut u32) -> i32;
        static FN: OnceLock<Option<NtQuery>> = OnceLock::new();
        // SAFETY: a function of ntdll by its name, of that signature.
        let query = *FN.get_or_init(|| unsafe {
            let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
            if ntdll.is_null() {
                return None;
            }
            let p = GetProcAddress(ntdll, c"NtQuerySystemInformation".as_ptr().cast())?;
            Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, NtQuery>(p))
        });
        let Some(query) = query else { return };
        let n = std::thread::available_parallelism().map_or(8, |n| n.get()).min(64);
        let mut buf = vec![SysProcPerfInfo::default(); n];
        let mut ret = 0u32;
        // SystemProcessorPerformanceInformation = 8.
        // SAFETY: a buffer of the size given.
        let status =
            unsafe { query(8, buf.as_mut_ptr().cast(), (buf.len() * size_of::<SysProcPerfInfo>()) as u32, &mut ret) };
        if status < 0 {
            return;
        }
        let count = (ret as usize / size_of::<SysProcPerfInfo>()).min(buf.len());
        if count == 0 {
            return;
        }
        let now: Vec<(i64, i64)> = buf[..count].iter().map(|p| (p.idle, p.kernel + p.user)).collect();
        if self.prev.len() == count {
            self.cores_pct.clear();
            let mut sum = 0.0f32;
            for (&before, &after) in self.prev.iter().zip(&now) {
                let busy = busy_pct(before, after);
                self.cores_pct.push(busy);
                sum += busy;
            }
            self.total_pct = sum / count as f32;
        }
        self.prev = now;
    }
}

/// The counters read for it. They grow, bar the preparation times, which
/// dip when a parallel pass takes the threads' summed time back off for its
/// own, and (diagnostics engine) the record time, which the stats line takes
/// back to 0 every 5 s: a dip counts as no growth (see [`Counters::since`]). The frame-rate
/// line keeps its own baseline, so what it reads does not take the panel's
/// away.
#[derive(Clone, Copy, Default)]
struct Counters([u64; COUNTERS]);

const COUNTERS: usize = 10;

/// Indexes of [`Counters`]: the card idle while the submitting thread
/// worked, and that thread standing waiting for the card.
const BEHIND: usize = 7;
const STOOD: usize = 8;
/// The bytes the title's copies moved (the frame-rate line's `copy_mb`).
const COPIES_BYTES: usize = 9;

/// Of a sample, per frame in ms: how long the card stood idle behind the
/// submitting thread's work (at most all its idle time, `idle_ms`), and how
/// long that thread stood waiting for the card (at most the frame,
/// `frame_ms`); `c` from [`Counters::since`], microseconds per frame.
fn card_waits(c: &[f64; COUNTERS], idle_ms: f64, frame_ms: f64) -> (f64, f64) {
    ((c[BEHIND] / 1e3).clamp(0.0, idle_ms.max(0.0)), (c[STOOD] / 1e3).clamp(0.0, frame_ms.max(0.0)))
}

impl Counters {
    fn now() -> Counters {
        use super::{CARD_CLOCK_US, PREPARING};
        let get = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        let record_ns = crate::copystat::peek(crate::copystat::C::RecordNs);
        #[cfg(not(feature = "diagnostics"))]
        let record_ns = 0;
        Counters([
            super::worked(),
            get(&CARD_CLOCK_US[0]),
            get(&PREPARING[0]),
            get(&PREPARING[2]),
            crate::draw::dropped_now(),
            crate::draw::drawn(),
            record_ns,
            get(&CARD_CLOCK_US[1]),
            get(&CARD_CLOCK_US[2]),
            get(&PREPARING[1]),
        ])
    }

    /// What came since `before`, per frame.
    fn since(self, before: Counters, frames: f64) -> [f64; COUNTERS] {
        let mut out = [0.0; COUNTERS];
        for (i, out) in out.iter_mut().enumerate() {
            let (was, is) = (before.0[i], self.0[i]);
            *out = is.saturating_sub(was) as f64 / frames;
        }
        out
    }
}

/// The share of frame times at or under which `q` of them are (0..1).
fn quantile(history: &VecDeque<(f32, f32)>, since: f32, q: f64) -> Option<f64> {
    let mut times: Vec<f32> = history.iter().filter(|(t, _)| *t >= since).map(|h| h.1).collect();
    if times.is_empty() {
        return None;
    }
    times.sort_by(f32::total_cmp);
    let at = ((times.len() as f64 * q) as usize).min(times.len() - 1);
    Some(f64::from(times[at]))
}

/// Seconds since this process began.
fn process_seconds() -> f32 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    let (mut created, mut ended, mut kernel, mut user, mut now) =
        (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: our own process; room for the answers.
    unsafe {
        if GetProcessTimes(GetCurrentProcess(), &mut created, &mut ended, &mut kernel, &mut user) == 0 {
            return 0.0;
        }
        GetSystemTimeAsFileTime(&mut now);
    }
    ticks(now).saturating_sub(ticks(created)) as f32 / 1e7
}

/// How long the startup card takes to go once the title draws its world.
const STARTUP_FADE: Duration = Duration::from_millis(700);
/// Draws a frame from which a frame is the title's world, how long they
/// must last, and how long the card stays at most (longer while pipelines
/// of ours are still being made, up to the last).
const WORLD_DRAWS: u64 = 1000;
/// A frame of at least this many draws is one of the game itself (the
/// run's frame record keeps only those): menus and loading screens draw tens.
const IN_GAME_DRAWS: u64 = 500;
const WORLD_FOR: Duration = Duration::from_secs(2);
const STARTUP_MOST: Duration = Duration::from_secs(90);
/// How long the shaders and pipelines must have stopped being prepared,
/// once they were, before the card goes ([`until_shaders`]).
const PREPARED_FOR: Duration = Duration::from_secs(2);

/// How long the start's curtain stays with nothing being prepared and no
/// draw of the title's, from the first present: a title that showed its
/// picture without a draw would be hidden by it. And its longest stay
/// whatever is being prepared.
const CURTAIN_MOST: Duration = Duration::from_secs(180);
const CURTAIN_LONGEST: Duration = Duration::from_secs(20 * 60);
/// How long the title must have drawn with nothing left to prepare before
/// the curtain goes.
const CURTAIN_READY_FOR: Duration = Duration::from_millis(1500);

/// Whether the picture is covered by Orla's curtain from the first present
/// until the title draws with its shaders and pipelines prepared
/// (`ORLA_START_CURTAIN`, on unless `0`): the title presents plain black
/// while it starts, and its draws are dropped while their pipelines are
/// made, for minutes on a first start.
fn start_curtain() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| overlay::enabled() && std::env::var_os("ORLA_START_CURTAIN").is_none_or(|v| v != "0"))
}

/// Whether the curtain goes: the title has drawn with nothing left to
/// prepare for `ready_for`, or nothing is being prepared and it stayed
/// [`CURTAIN_MOST`], or it stayed its longest.
fn curtain_goes(ready_for: Option<Duration>, preparing: bool, shown_for: Duration) -> bool {
    ready_for.is_some_and(|d| d >= CURTAIN_READY_FOR) || (!preparing && shown_for >= CURTAIN_MOST) || shown_for >= CURTAIN_LONGEST
}

/// Whether the startup card goes once shaders are prepared
/// (`ORLA_STARTUP_CARD_UNTIL_SHADERS`, on unless `0`: else it stays
/// until the title draws its world).
fn until_shaders() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ORLA_STARTUP_CARD_UNTIL_SHADERS").is_none_or(|v| v != "0"))
}

/// Whether the card's step is preparing shaders or compiling pipelines
/// (the first two steps of `overlay::ui::startup_step`).
fn preparing(s: &Startup) -> bool {
    s.making > 0 || s.shaders_per_s > 20.0
}

/// What the startup card follows, from the first present on.
struct StartupState {
    began: Instant,
    world_since: Option<Instant>,
    /// Whether shaders or pipelines were seen being prepared, and since when
    /// they no longer are.
    prepared: bool,
    prepared_since: Option<Instant>,
    ended: Option<Instant>,
    /// The last look: when, shaders ready, bytes read.
    last: Option<(Instant, u64, u64)>,
    /// When egui last ran for it (it animates at 15 a second).
    last_run: Option<Instant>,
    info: Startup,
}

impl StartupState {
    fn new(now: Instant) -> StartupState {
        StartupState {
            began: now,
            world_since: None,
            prepared: false,
            prepared_since: None,
            ended: None,
            last: None,
            last_run: None,
            info: Startup { opacity: 1.0, elapsed: process_seconds(), show_streaming: true, ..Default::default() },
        }
    }

    /// Whether it still shows (fading for a moment once done).
    fn shown(&self) -> bool {
        self.ended.is_none_or(|t| t.elapsed() < STARTUP_FADE)
    }

    /// Takes the numbers it shows; ends once the title has drawn its world
    /// for a while (`draws` a frame lately).
    fn update(&mut self, now: Instant, draws: u64, counts: [u64; 4], paths: [[u64; 3]; 4], making: u64) {
        let (hits, translated) = crate::shader_cache::counts();
        let data = crate::overlay::feed::data_read();
        let ready = hits + translated;
        let info = &mut self.info;
        if let Some((at, shaders_before, data_before)) = self.last {
            let dt = (now - at).as_secs_f64().max(1e-3);
            let smooth = |old: f64, new: f64| old * 0.5 + new * 0.5;
            info.shaders_per_s = smooth(info.shaders_per_s, ready.saturating_sub(shaders_before) as f64 / dt);
            info.data_per_s = smooth(info.data_per_s, data.saturating_sub(data_before) as f64 / dt);
        }
        self.last = Some((now, ready, data));
        info.elapsed = process_seconds();
        info.shaders = (hits, translated);
        info.early = (counts[2], counts[3]);
        info.pipelines_ready = counts[0] + counts[1];
        info.making = making;
        info.compiled = paths[1][0] + paths[3][0];
        info.data = data;
        info.draws = draws;
        // Streaming is continuous during gameplay. This one-way gate only
        // controls I/O notices; pending pipelines stay visible in any scene.
        if draws >= WORLD_DRAWS { info.show_streaming = false; }
        // Pending work remains visible even if HUD draws look like a loaded
        // world. The previous draw-count heuristic hid this on a black frame.
        if preparing(info) {
            self.prepared = true;
            self.prepared_since = None;
            self.world_since = None;
            self.ended = None;
            return;
        }
        if self.ended.is_some() {
            return;
        }
        if draws >= WORLD_DRAWS {
            let since = *self.world_since.get_or_insert(now);
            if now - since >= WORLD_FOR {
                self.ended = Some(now);
            }
        } else {
            self.world_since = None;
        }
        // Once shaders and pipelines were prepared ("Preparing shaders",
        // "Compiling pipelines") and that has stopped for a moment, the card
        // goes: what follows is the title's own loading.
        if until_shaders() {
            if preparing(info) {
                self.prepared = true;
                self.prepared_since = None;
            } else if self.prepared {
                let since = *self.prepared_since.get_or_insert(now);
                if now - since >= PREPARED_FOR {
                    self.ended = Some(now);
                }
            }
        }
        let up = now - self.began;
        if up >= STARTUP_MOST {
            self.ended = Some(now);
        }
        if self.ended.is_some() {
            tracing::info!(
                seconds = format_args!("{:.1}", info.elapsed),
                draws,
                shaders = ready,
                translated,
                pipelines = info.pipelines_ready,
                data_mb = data / 1_000_000,
                prepared = self.prepared,
                "overlay: the startup card goes (shaders prepared, the title draws its world, or it stayed its longest)"
            );
        }
    }

    /// What to show now, faded as it goes.
    fn now(&self) -> Startup {
        let mut info = self.info.clone();
        info.opacity = self.ended.map_or(1.0, |t| 1.0 - t.elapsed().as_secs_f32() / STARTUP_FADE.as_secs_f32());
        info
    }
}

/// Whether the lows are taken now: something shows them (the FPS panel or the
/// menu) and the last were taken a second ago or more.
fn lows_due(shown: bool, now: f32, taken: f32) -> bool {
    shown && now - taken >= 1.0
}

/// Whether a frame starts the numbers over: it follows frames the panel
/// skipped (`idle`) after a long gap. A long frame after a sample is a frame
/// to count.
fn restarts(idle: bool, gap: Duration) -> bool {
    idle && gap > 2 * EVERY
}

/// The panel of a presenter.
pub(super) struct Panel {
    log_hitches: bool,
    previous_present: Option<(Instant, Counters)>,
    began: Instant,
    since: Instant,
    frames: u32,
    /// The last frame returned early with nothing to show: the next one
    /// starts the numbers over if the gap was long.
    idle: bool,
    last: Instant,
    evidence_last: Option<Instant>,
    /// Draws run when the last frame was noted, to tell the game's frames by.
    evidence_drawn: u64,
    worst: f64,
    before: Counters,
    history: VecDeque<(f32, f32)>,
    /// The last minute of frame times, for the rate and the lows.
    times: FrameTimes,
    lows: Lows,
    /// When the lows were taken (seconds on the panel's clock).
    lows_at: f32,
    cpu: CpuMeter,
    last_size: (u32, u32),
    stats: Stats,
    /// The numbers changed since egui last ran.
    fresh: bool,
    /// Frames since the frame-rate line (its counters went back to 0 then).
    line_frames: u32,
    ctx: Option<egui::Context>,
    painter: Option<Painter>,
    failed: bool,
    /// The last frame's meshes, at that scale and for that size.
    primitives: Vec<ClippedPrimitive>,
    drawn_for: (f32, (u32, u32), bool, bool, bool, bool, PanelMode),
    menu: MenuState,
    actions: Vec<Action>,
    /// The startup card's state, while it is shown (`None` once gone).
    startup: Option<StartupState>,
    /// The start's curtain is up ([`start_curtain`]), and since when.
    curtain: bool,
    curtain_since: Option<Instant>,
    /// What the curtain says is being loaded, whether the title has drawn
    /// yet, and since when it has with nothing left to prepare.
    curtain_info: StartupState,
    curtain_drew: bool,
    curtain_ready: Option<Instant>,
    /// Frame generation's rates, from the presenter (`crate::framegen`).
    generation: Option<ui::Generation>,
    /// The frame recording's mark drawn (`crate::flashrec`).
    mark: Option<String>,
}

/// What the frame recording's mark says now (diagnostics builds).
fn rec_mark() -> Option<String> {
    #[cfg(feature = "diagnostics")]
    return crate::flashrec::mark();
    #[cfg(not(feature = "diagnostics"))]
    None
}

impl Panel {
    /// Frame generation's rates now (`None` without its swap chain).
    pub(super) fn set_generation(&mut self, generation: Option<ui::Generation>) {
        if self.generation != generation {
            self.generation = generation;
            self.stats.generation = generation;
            self.fresh = true;
        }
    }

    fn preparation_visible(&self) -> bool {
        overlay::startup_card() && self.startup.as_ref().is_some_and(|s| s.info.activity().is_some())
    }

    /// Whether anything of the overlay is to be drawn this frame (the
    /// startup card that is done goes; nothing shown, the last meshes go).
    pub(super) fn showing(&mut self) -> bool {
        if self.startup.as_ref().is_some_and(|s| !s.shown()) {
            self.startup = None;
        }
        let shown = overlay::menu_open()
            || overlay::picker::is_open()
            || overlay::hud_shown()
            || overlay::help_shown()
            || self.startup.is_some()
            || self.curtain
            || rec_mark().is_some();
        if !shown {
            self.primitives.clear();
        }
        shown
    }

    pub(super) fn new() -> Panel {
        let now = Instant::now();
        Panel {
            began: now,
            since: now,
            frames: 0,
            idle: true,
            last: now,
            evidence_last: None,
            evidence_drawn: 0,
            log_hitches: crate::switch::on("ORLA_PANEL_LOG"),
            previous_present: None,
            worst: 0.0,
            before: Counters::default(),
            history: VecDeque::new(),
            times: FrameTimes::new(),
            lows: Lows::default(),
            lows_at: f32::NEG_INFINITY,
            cpu: CpuMeter::default(),
            last_size: (0, 0),
            stats: Stats::default(),
            fresh: false,
            line_frames: 0,
            ctx: None,
            painter: None,
            failed: false,
            primitives: Vec::new(),
            drawn_for: (0.0, (0, 0), false, false, false, false, PanelMode::Off),
            menu: MenuState::default(),
            actions: Vec::new(),
            startup: overlay::startup_card().then(|| StartupState::new(now)),
            curtain: start_curtain(),
            curtain_since: None,
            curtain_info: StartupState::new(now),
            curtain_drew: false,
            curtain_ready: None,
            generation: None,
            mark: None,
        }
    }

    fn seconds(&self, at: Instant) -> f32 {
        (at - self.began).as_secs_f32()
    }

    /// Seconds since the session began ([`orla_core::session::seconds_at`]),
    /// the clock of `started_unix_ms` and of the session's frame and sample
    /// records; since this panel began without a session.
    fn session_seconds(&self, at: Instant) -> f64 {
        orla_core::session::seconds_at(at).unwrap_or_else(|| (at - self.began).as_secs_f64())
    }

    /// A frame was presented; `line`: the counters go back to 0 right behind
    /// this call.
    pub(super) fn frame(&mut self, line: bool) {
        super::presented_once();
        input::poll();
        // F9: a picture of the next presented frame, at the output's full size.
        if input::picture_key() {
            crate::capture::ask_shot();
        }
        let now = Instant::now();
        if self.curtain {
            // (Before the counters go back to 0, behind this call.)
            self.curtain_since.get_or_insert(now);
            if crate::draw::drawn() > 0 {
                self.curtain_drew = true;
            }
        }
        if orla_core::session::enabled() {
            // Only frames of the game itself are kept: a loading screen or a
            // menu draws a handful of things at hundreds of frames a second,
            // and would make the run's mean say nothing of the play.
            let drawn = crate::draw::drawn();
            let in_frame = drawn.checked_sub(self.evidence_drawn).unwrap_or(drawn);
            self.evidence_drawn = drawn;
            if let Some(last) = self.evidence_last.replace(now)
                && in_frame >= IN_GAME_DRAWS
            {
                orla_core::session::frame(self.session_seconds(now), (now - last).as_secs_f64() * 1000.0);
            }
        }
        if self.log_hitches {
            self.log_present();
        }
        self.line_frames += 1;
        let line_frames = self.line_frames;
        if line {
            self.line_frames = 0;
        }
        if !orla_core::session::enabled() && !overlay::hud_shown() && !overlay::menu_open() && !overlay::startup_card() && self.startup.is_none() && !self.curtain && rec_mark().is_none() {
            (self.frames, self.idle) = (0, true);
            return;
        }
        let t = self.seconds(now);
        if line && let Some((stats, late)) = crate::list::thin::peek() {
            let frames = f64::from(line_frames.max(1));
            let per = |v: u64| v as f64 / frames;
            self.stats.translators = Some(Translators {
                calls: per(stats[0]),
                ms: per(stats[1]) / 1e3,
                lists: per(stats[2]),
                abandoned: per(stats[3]),
                late_lists: per(late[0]),
                late_ms: per(late[1]) / 1e3,
                latest_ms: late[2] as f64 / 1e3,
            });
        }
        let restart = restarts(self.idle, now - self.last);
        self.idle = false;
        if restart {
            (self.since, self.last, self.worst, self.before) = (now, now, 0.0, Counters::now());
            self.cpu.sample();
        } else {
            let ms = (now - self.last).as_secs_f64() * 1e3;
            self.history.push_back((t, ms as f32));
            self.times.push(t, ms as f32);
            while self.history.front().is_some_and(|h| t - h.0 > ui::GRAPH_SECONDS + 1.0) {
                self.history.pop_front();
            }
            self.worst = self.worst.max(ms);
            self.last = now;
        }
        self.frames += 1;
        let elapsed = now - self.since;
        if elapsed < EVERY && !(line && elapsed * 2 >= EVERY) {
            return;
        }
        let Some(host) = super::host() else { return };
        self.sample(host, now, elapsed);
    }

    fn log_present(&mut self) {
        let now = Instant::now();
        let frame = crate::frame::current();
        if input::performance_mark() {
            tracing::info!(target: "orla_gpu::perf", frame, "PLAYER_MARK");
        }
        let counters = Counters::now();
        if let Some((before, previous)) = self.previous_present.replace((now, counters))
            && now.duration_since(before) >= Duration::from_millis(150)
        {
            let delta = counters.since(previous, 1.0);
            tracing::info!(
                target: "orla_gpu::perf",
                frame,
                interval_ms = now.duration_since(before).as_secs_f64() * 1e3,
                submit_work_ms = delta[0] / 1e3,
                gpu_idle_ms = delta[1] / 1e3,
                dropped_draws = delta[4] as u64,
                "SLOW_PRESENT"
            );
        }
    }

    /// Takes the numbers: `elapsed` since the last time, over `self.frames`.
    fn sample(&mut self, host: &Host, now: Instant, elapsed: Duration) {
        self.cpu.sample();
        let frames = f64::from(self.frames.max(1));
        let counters = Counters::now();
        let c = counters.since(self.before, frames);
        self.before = counters;
        let ms = elapsed.as_secs_f64() * 1e3 / frames;
        let idle = (c[1] / 1e3).min(ms);
        let card_ms = (ms - idle).max(0.0);
        let (card_behind_ms, card_stood_ms) = card_waits(&c, idle, ms);
        let t = self.seconds(now);
        let session_s = self.session_seconds(now);
        let p90 = quantile(&self.history, t - ui::GRAPH_SECONDS, 0.9).unwrap_or(ms);
        let window_fps = 1e3 / ms.max(0.001);
        let lows_shown = overlay::hud_shown() || overlay::menu_open();
        if lows_due(lows_shown, t, self.lows_at) {
            self.lows = self.times.lows(t);
            self.lows_at = t;
        } else if !lows_shown {
            // Nothing shows them: none are kept, so what shows next is a
            // dash until they are taken, never an old figure; the first
            // sample after they show takes them at once.
            self.lows = Lows::default();
            self.lows_at = f32::NEG_INFINITY;
        }
        let fps = self.times.rate(t, 1.0).unwrap_or(window_fps);

        let [local, shared] = host.sample_video_memory();
        let all_tex = crate::resource::HOST_TEXTURES[1].load(Ordering::Relaxed);
        let filled_tex = crate::resource::KINDS[1].load(Ordering::Relaxed);
        let rt_bytes = all_tex.saturating_sub(filled_tex);
        let pool_bytes = crate::pool::memory()[0] << 20;
        let tex_bytes = filled_tex.max(pool_bytes) + crate::tiles::given_total();
        let [buf_bytes, bvh_bytes] = crate::shadow::vram_breakdown();
        let known = rt_bytes + tex_bytes + buf_bytes + bvh_bytes;
        let (ram_used, commit) = process_memory();
        let (ram_total, commit_used, commit_total) = system_memory();
        let (gpu_name, dedicated) = gpu_info(host);
        let (counts, paths) = crate::pipeline::library_counts();
        let made = [counts[0], counts[1], counts[2]];
        let (interval, title_interval) = crate::frame::intervals();
        let load = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);

        let s = &mut self.stats;
        s.fps = fps;
        s.frame_ms = 1e3 / fps.max(0.001);
        s.p90_ms = p90;
        s.low1_fps = self.lows.one.unwrap_or(0.0);
        s.low01_fps = self.lows.tenth.unwrap_or(0.0);
        s.copies_mb = c[COPIES_BYTES] / 1e6;
        s.vram_target = local.map(|v| v.Budget / 100 * crate::vram::target_percent());
        s.upscaling = crate::overlay::upscaling::now();
        s.max_ms = self.worst;
        s.card_ms = card_ms;
        s.card_busy = (card_ms / ms.max(0.001) * 100.0).clamp(0.0, 100.0);
        s.submit_ms = c[0] / 1e3;
        s.copies_ms = c[2] / 1e3;
        s.textures_ms = c[3] / 1e3;
        s.dropped = c[4].round() as u64;
        s.draws = c[5].round() as u64;
        s.record_ms = cfg!(feature = "diagnostics").then_some(c[6] / 1e6);
        s.size = self.last_size;
        s.gpu_name = gpu_name;
        s.cpu_name = cpu_name().to_owned();
        s.cpu_pct = self.cpu.total_pct;
        s.cores_pct.clone_from(&self.cpu.cores_pct);
        s.vram_local = local.map(|v| (v.CurrentUsage, v.Budget));
        s.vram_reserved = local.map(|v| v.CurrentReservation);
        s.vram_dedicated = dedicated;
        s.vram_shared = shared.map(|v| v.CurrentUsage);
        s.vram_parts = [rt_bytes, tex_bytes, buf_bytes, bvh_bytes];
        s.vram_other = local.map(|v| v.CurrentUsage.saturating_sub(known));
        s.vram_others = local.and_then(|v| {
            let sample = crate::others::last()?;
            let total = sample.all.saturating_sub(v.CurrentUsage);
            let top: Vec<(String, u64)> = sample.largest.into_iter().filter(|&(_, b)| b >= (16 << 20)).take(3).collect();
            Some((total, top))
        });
        s.commit = commit;
        (s.ram_used, s.ram_total, s.commit_used, s.commit_total) = (ram_used, ram_total, commit_used, commit_total);
        s.texture_queue = crate::draw::HEAP_TEXTURES_QUEUE.each_ref().map(load);
        s.texture_uploads = (load(&crate::draw::HEAP_TEXTURES), load(&crate::draw::HEAP_TEXTURE_BYTES));
        s.pipelines_making = crate::pipeline::making();
        s.pipelines = made;
        s.pipeline_paths = paths;
        s.shader_cache = crate::shader_cache::counts();
        s.interval_ms = interval.map(|d| d.as_secs_f64() * 1e3);
        s.title_interval_ms = title_interval.map(|d| d.as_secs_f64() * 1e3);
        s.history.clone_from(&self.history);
        s.now = t;
        if orla_core::session::enabled() {
            orla_core::session::sample(orla_core::session::Sample {
                elapsed_s: session_s, real_fps: window_fps,
                frame_ms: ms, gpu_busy_pct: s.card_busy,
                vram_bytes: s.vram_local.map(|v| v.0), process_commit_bytes: s.commit,
                system_ram_used_bytes: s.ram_used, pipelines_making: s.pipelines_making as usize,
                shaders_cached: s.shader_cache.0, shaders_translated: s.shader_cache.1,
                draws_per_frame: s.draws, dropped_draws_per_frame: s.dropped,
                generated_presented_fps: self.generation.filter(|g| g.measured).map(|g| g.presented_fps),
                gpu: s.gpu_name.clone(), cpu: s.cpu_name.clone(), driver: host.driver(),
                width: s.size.0, height: s.size.1,
                card_behind_ms, card_stood_ms,
            });
        }
        let (draws, making) = (s.draws, s.pipelines_making);
        // New areas can introduce pipelines after the initial preparation.
        if self.startup.is_none() && overlay::startup_card() && making > 0 {
            let mut next_area = StartupState::new(now);
            next_area.info.show_streaming = false;
            self.startup = Some(next_area);
        }
        if let Some(startup) = self.startup.as_mut() {
            startup.update(now, draws, counts, paths, making);
        }
        if self.curtain {
            self.curtain_info.update(now, draws, counts, paths, making);
            let loading = preparing(&self.curtain_info.info);
            let since = *self.curtain_since.get_or_insert(now);
            if self.curtain_drew && !loading {
                self.curtain_ready.get_or_insert(now);
            } else {
                self.curtain_ready = None;
            }
            if curtain_goes(self.curtain_ready.map(|t| now - t), loading, now - since) {
                self.curtain = false;
                self.primitives.clear();
                let info = &self.curtain_info.info;
                tracing::info!(
                    seconds = (now - since).as_secs_f32(),
                    drew = self.curtain_drew,
                    shaders = info.shaders.0 + info.shaders.1,
                    pipelines = info.pipelines_ready,
                    making = info.making,
                    "overlay: the start's curtain goes (the title draws with nothing left to prepare, or it stayed its longest; ORLA_START_CURTAIN=0: none)"
                );
            }
        }
        self.fresh = true;
        (self.since, self.frames, self.worst) = (now, 0, 0.0);
    }

    /// The window's messages since the last frame as egui's events, for a
    /// screen `points` large.
    fn events(points: egui::Vec2) -> (Vec<egui::Event>, egui::Modifiers) {
        use input::Raw;
        let mut modifiers = egui::Modifiers::default();
        let mut events = Vec::new();
        for (raw, mods) in input::take() {
            modifiers = egui::Modifiers {
                alt: mods.alt,
                ctrl: mods.ctrl,
                shift: mods.shift,
                mac_cmd: false,
                command: mods.ctrl,
            };
            let at = |[x, y]: [f32; 2]| egui::pos2(x * points.x, y * points.y);
            events.push(match raw {
                Raw::Moved(p) => egui::Event::PointerMoved(at(p)),
                Raw::Button { at: p, button, pressed } => egui::Event::PointerButton {
                    pos: at(p),
                    button: match button {
                        0 => egui::PointerButton::Primary,
                        1 => egui::PointerButton::Secondary,
                        _ => egui::PointerButton::Middle,
                    },
                    pressed,
                    modifiers,
                },
                Raw::Wheel([x, y]) => egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(x, y),
                    modifiers,
                },
                Raw::Key { vk, pressed, repeat } => {
                    let Some(key) = input::key(vk) else { continue };
                    egui::Event::Key { key, physical_key: None, pressed, repeat, modifiers }
                }
                Raw::Text(text) => egui::Event::Text(text),
                Raw::Gone => egui::Event::PointerGone,
            });
        }
        (events, modifiers)
    }

    /// Runs egui for this frame (with the menu open, every frame; the HUD
    /// alone, when its numbers changed) and records its texture changes.
    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        host: &Host,
        list: &HostList,
        size: (u32, u32),
        pixels_per_point: f32,
        menu: bool,
        picker: bool,
        panel: PanelMode,
        startup: Option<Startup>,
        curtain: Option<Startup>,
    ) {
        let ctx = self.ctx.get_or_insert_with(|| {
            let ctx = egui::Context::default();
            ui::apply_style(&ctx);
            ctx
        });
        let interactive = menu || picker;
        let points = egui::vec2(size.0 as f32 / pixels_per_point, size.1 as f32 / pixels_per_point);
        let (events, modifiers) =
            if interactive { Self::events(points) } else { (Vec::new(), egui::Modifiers::default()) };
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, points)),
            time: Some(self.began.elapsed().as_secs_f64()),
            modifiers,
            events,
            focused: true,
            max_texture_side: Some(8192),
            ..Default::default()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(pixels_per_point);
        let stats = &self.stats;
        let state = &mut self.menu;
        let actions = &mut self.actions;
        let mark = self.mark.as_deref();
        let ambient_on = crate::ambient::on();
        let mut closed = false;
        let output = ctx.run(raw, |ctx| {
            // The curtain is the whole picture: the card and the HUD wait
            // for it to go.
            if let Some(loading) = &curtain {
                ui::start_curtain(ctx, loading);
            }
            let curtain = curtain.is_some();
            // (Switched off in the menu: gone at once.)
            if !curtain
                && let Some(startup) = &startup
                && crate::live::STARTUP_CARD.get()
            {
                ui::startup_card(ctx, startup);
            }
            if panel != PanelMode::Off && !curtain {
                ui::hud(ctx, stats, panel);
            }
            if let Some(text) = mark {
                ui::rec_mark(ctx, text);
            }
            if menu && !picker && !ui::menu(ctx, stats, state, ambient_on, actions) {
                closed = true;
            }
            if picker {
                overlay::picker::draw(ctx);
            }
            // Orla's shortcut legend, under the game while no menu is open.
            if !menu && !picker && overlay::help_shown() {
                ui::shortcut_help(ctx);
            }
        });
        if closed {
            overlay::set_menu(false);
        }
        ui::set_wants_keyboard(interactive && ctx.wants_keyboard_input());
        input::set_cursor(match output.platform_output.cursor_icon {
            egui::CursorIcon::Text => input::Cursor::Text,
            egui::CursorIcon::PointingHand => input::Cursor::Hand,
            egui::CursorIcon::ResizeHorizontal | egui::CursorIcon::ResizeColumn => input::Cursor::SizeWe,
            egui::CursorIcon::ResizeVertical | egui::CursorIcon::ResizeRow => input::Cursor::SizeNs,
            egui::CursorIcon::Grab | egui::CursorIcon::Grabbing | egui::CursorIcon::Move => input::Cursor::SizeAll,
            _ => input::Cursor::Arrow,
        });
        self.primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
        if let Some(painter) = self.painter.as_mut() {
            painter.set_textures(host, list, &output.textures_delta);
            painter.free_textures(list, &output.textures_delta);
        }
        self.fresh = false;
    }

    /// Records the overlay onto `back`, a buffer of the swap chain of that
    /// size and format in the state to be copied into (and left in it), in
    /// `list`, presenter slot `slot`'s.
    pub(super) fn draw(
        &mut self,
        host: &Host,
        slot: usize,
        list: &HostList,
        back: &ID3D12Resource,
        size: (u32, u32),
        format: DXGI_FORMAT,
    ) {
        self.draw_onto(host, slot, list, back, size, format, D3D12_RESOURCE_STATE_COPY_DEST, false);
    }

    /// Records the overlay onto `target` (of that size and format, in state
    /// `held`, and left in it), cleared to transparent first if `clear` (a
    /// texture of its own: FSR frame generation lays it over each presented
    /// frame). Whether anything was drawn.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_onto(
        &mut self,
        host: &Host,
        slot: usize,
        list: &HostList,
        target: &ID3D12Resource,
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
        held: D3D12_RESOURCE_STATES,
        clear: bool,
    ) -> bool {
        let back = target;
        self.last_size = (width, height);
        let (menu, picker, panel) = (overlay::menu_open(), overlay::picker::is_open(), overlay::panel_mode());
        if !self.showing() {
            return false;
        }
        let startup = self.preparation_visible();
        if self.failed {
            return false;
        }
        // Not the title's: the frame recorder leaves it out.
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();
        if self.painter.is_none() {
            match Painter::new(&host.device) {
                Ok(painter) => self.painter = Some(painter),
                Err(e) => {
                    tracing::warn!(error = %e, "overlay: no painter; the HUD and menu are not shown");
                    self.failed = true;
                    return false;
                }
            }
        }
        let pixels_per_point = overlay::pixels_per_point(height, crate::live::OVERLAY_SCALE.get());
        let help = !menu && !picker && overlay::help_shown();
        let drawn_for = (pixels_per_point, (width, height), menu, picker, startup, help, panel);
        // The startup card's bar moves: egui runs for it 15 times a second.
        let animate = self
            .startup
            .as_ref()
            .is_some_and(|s| startup && s.ended.is_some() && s.last_run.is_none_or(|t| t.elapsed() >= Duration::from_millis(66)));
        let mark = rec_mark();
        let marked = self.mark != mark;
        if menu || picker || animate || self.fresh || self.primitives.is_empty() || self.drawn_for != drawn_for || marked {
            self.mark = mark;
            let card = self.startup.as_mut().map(|s| {
                s.last_run = Some(Instant::now());
                s.now()
            });
            let curtain = self.curtain.then(|| {
                let mut info = self.curtain_info.info.clone();
                info.elapsed = process_seconds();
                info
            });
            self.run(host, list, (width, height), pixels_per_point, menu, picker, panel, card, curtain);
            self.drawn_for = drawn_for;
        }
        for action in std::mem::take(&mut self.actions) {
            self.act(host, action);
        }
        let Some(painter) = self.painter.as_mut() else { return false };
        let l = &list.list;
        // SAFETY: an open list; the target is in `held` and goes back to it.
        unsafe {
            l.ResourceBarrier(&[transition(back, held, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
            if clear {
                l.ClearRenderTargetView(host.rtv(Some(back), None), &[0.0; 4], None);
            }
        }
        if let Err(e) =
            painter.paint(host, slot, list, back, format, (width, height), pixels_per_point, &self.primitives)
        {
            tracing::warn!(error = %e, "overlay: not drawn; the HUD and menu are off for this run");
            self.failed = true;
        }
        // SAFETY: as above.
        unsafe {
            l.ResourceBarrier(&[transition(back, D3D12_RESOURCE_STATE_RENDER_TARGET, held)]);
        }
        !self.failed
    }

    /// Does what the menu asked for.
    fn act(&self, host: &Host, action: Action) {
        match action {
            Action::DumpCounters => {
                let s = &self.stats;
                let t = s.translators.unwrap_or_default();
                tracing::info!(
                    "menu: counters now: {:.1} fps, {:.1} ms a frame (p90 {:.1}, worst {:.0}); card busy {:.0}% ({:.1} ms), submit thread {:.1} ms, \
                     copies {:.1} ms, textures {:.1} ms; translators {:.0} calls in {:.1} ms, {:.1} lists late by {:.1} ms (latest {:.1}); \
                     video memory {:?} (used, budget), our commit {:.1} GiB, game RAM {:.1}/{:.1} GiB; texture queue {:?}; pipelines being made {}, \
                     made/loaded/early {:?}, shader cache hits/misses {:?}",
                    s.fps,
                    s.frame_ms,
                    s.p90_ms,
                    s.max_ms,
                    s.card_busy,
                    s.card_ms,
                    s.submit_ms,
                    s.copies_ms,
                    s.textures_ms,
                    t.calls,
                    t.ms,
                    t.late_lists,
                    t.late_ms,
                    t.latest_ms,
                    s.vram_local,
                    ui::gib(s.commit),
                    ui::gib(s.ram_used),
                    ui::gib(s.ram_total),
                    s.texture_queue,
                    s.pipelines_making,
                    s.pipelines,
                    s.shader_cache,
                );
            }
            Action::LogVideoMemory => host.log_video_memory("asked from the overlay's menu"),
            Action::SavePipelines => {
                tracing::info!("menu: saving the pipeline library");
                crate::pipeline::save_pipeline_cache();
            }
            Action::Record => {
                let Some(folder) = std::env::var_os("ORLA_RECORD").filter(|v| !v.is_empty()) else {
                    return;
                };
                let go = std::path::Path::new(&folder).join("go");
                let written = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&go, b""));
                match written {
                    Ok(()) => tracing::info!(file = %go.display(), "menu: the frame recorder's trigger written"),
                    Err(e) => tracing::warn!(error = %e, file = %go.display(), "menu: the frame recorder's trigger not written"),
                }
            }
        }
    }
}

/// How busy a core was between two reads of its (idle, kernel + user)
/// counters, in percent. A core's counters can step back between two
/// reads (seen on a Ryzen 7 7700): that reads as idle rather than making
/// `clamp(0, negative)` panic on the submitting thread.
fn busy_pct((pi, pt): (i64, i64), (ni, nt): (i64, i64)) -> f32 {
    let span = nt - pt;
    if span <= 0 {
        return 0.0;
    }
    let di = (ni - pi).clamp(0, span) as f32;
    ((1.0 - di / span as f32) * 100.0).clamp(0.0, 100.0)
}

#[cfg(test)]
mod tests {
    /// The curtain goes at the title's first draw, or after its longest stay.
    #[test]
    fn the_curtain_goes_once_the_title_draws_with_nothing_left_to_prepare() {
        // Not drawn yet, or still preparing: it stays.
        assert!(!curtain_goes(None, false, Duration::from_secs(60)));
        assert!(!curtain_goes(None, true, CURTAIN_MOST));
        assert!(!curtain_goes(Some(Duration::from_millis(200)), false, Duration::from_secs(5)));
        // Drawn with nothing left to prepare for a moment: it goes.
        assert!(curtain_goes(Some(CURTAIN_READY_FOR), false, Duration::from_secs(5)));
        // Nothing prepared and nothing drawn for its most, or its longest.
        assert!(curtain_goes(None, false, CURTAIN_MOST));
        assert!(curtain_goes(None, true, CURTAIN_LONGEST));
    }

    use super::*;

    #[test]
    fn pipeline_work_keeps_loading_visible_and_reopens_it() {
        let now = Instant::now();
        let mut card = StartupState::new(now);
        // Many HUD/world draws and even a long wait cannot hide pending work.
        card.update(now + Duration::from_secs(700), WORLD_DRAWS * 2, [10, 0, 0, 0], [[0; 3]; 4], 1);
        assert!(card.ended.is_none());
        assert_eq!(card.info.making, 1);
        // A new batch cancels an old fade instead of leaving the status hidden.
        card.ended = Some(now);
        card.update(now + Duration::from_secs(701), 0, [10, 0, 0, 0], [[0; 3]; 4], 5);
        assert!(card.ended.is_none());
        assert_eq!(card.info.making, 5);
    }

    #[test]
    fn counters_that_went_back_count_no_growth() {
        let (mut a, mut b) = (Counters::default(), Counters::default());
        (a.0[0], b.0[0]) = (10, 30);
        (a.0[1], b.0[1]) = (50, 20);
        let c = b.since(a, 10.0);
        assert_eq!((c[0], c[1]), (2.0, 0.0));
    }

    #[test]
    fn the_lows_are_taken_once_a_second_and_only_when_shown() {
        assert!(!lows_due(false, 100.0, f32::NEG_INFINITY));
        assert!(lows_due(true, 0.0, f32::NEG_INFINITY));
        assert!(!lows_due(true, 10.5, 10.0));
        assert!(lows_due(true, 11.0, 10.0));
    }

    #[test]
    fn a_long_frame_after_a_sample_is_counted_not_a_restart() {
        let long = 3 * EVERY;
        assert!(!restarts(false, long), "frames were shown: the long one counts");
        assert!(restarts(true, long), "the panel was skipped for a long while");
        assert!(!restarts(true, EVERY), "a short gap is a frame");
    }

    #[test]
    fn the_card_waits_come_per_frame_within_the_frame() {
        let mut c = [0.0; COUNTERS];
        (c[BEHIND], c[STOOD]) = (2_500.0, 12_000.0);
        assert_eq!(card_waits(&c, 4.0, 50.0), (2.5, 12.0));
        assert_eq!(card_waits(&c, 1.5, 10.0), (1.5, 10.0));
    }

    #[test]
    fn quantiles_of_the_recent_frames() {
        let history: VecDeque<(f32, f32)> = (0..100).map(|i| (i as f32, i as f32 + 1.0)).collect();
        assert_eq!(quantile(&history, 0.0, 0.9), Some(91.0));
        assert_eq!(quantile(&history, 90.0, 0.0), Some(91.0));
        assert_eq!(quantile(&history, 200.0, 0.5), None);
    }

    #[test]
    fn busy_is_the_share_of_time_not_idle() {
        assert_eq!(busy_pct((0, 0), (25, 100)), 75.0);
        assert_eq!(busy_pct((0, 0), (100, 100)), 0.0);
    }

    #[test]
    fn counters_that_step_back_do_not_panic() {
        assert_eq!(busy_pct((10, 156_250), (10, 0)), 0.0);
        assert_eq!(busy_pct((500, 1_000), (400, 900)), 0.0);
        assert_eq!(busy_pct((500, 1_000), (400, 1_100)), 100.0);
    }
}
