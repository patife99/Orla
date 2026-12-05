//! Aurora's local web UI submits typed requests here. The same Choices and
//! job_env code as the native launcher owns the actual renderer configuration.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::{io::AsRawHandle, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use super::{Choices, Job, JobGuard, pagefile, presence};

mod lists;
mod tweaks;

/// The FPS panel at the start (`ORLA_PANEL`): true/false from older requests, or simple, complete, off.
#[derive(Deserialize)]
#[serde(untagged)]
enum Hud {
    Shown(bool),
    Named(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    stage: String,
    game: String,
    upscaler: String,
    quality: String,
    #[serde(default)]
    output: String,
    #[serde(default)]
    allow_early_start: bool,
    cap: u32,
    framegen: bool,
    raytracing: bool,
    #[serde(default)]
    motion_blur: bool,
    #[serde(default)]
    reuse_texture_mips: bool,
    #[serde(default)]
    memory_max: bool,
    /// Presents held to an even rhythm (`ORLA_PRESENT_SMOOTH`).
    #[serde(default)]
    smooth: bool,
    /// What is under test (`ORLA_THIN_SPLIT`, with the detailed measurements).
    #[serde(default)]
    experimental: bool,
    /// Where the time goes, sampled while playing (`ORLA_HOT`, with the detailed measurements).
    #[serde(default)]
    hot: bool,
    hud: Hud,
    loading: bool,
    presence: bool,
    prepare: bool,
    borderless: bool,
    skip_intro: bool,
    details: String,
    presence_state: String,
    #[serde(default)]
    language: String,
    #[serde(default)]
    warmup: String,
    #[serde(default)]
    warm_workers: u32,
    /// How far the title draws detail (`ORLA_LOD_SCALE`, `ORLA_SMALL_CULL`, `ORLA_VEHICLE_LOD_BIAS`).
    #[serde(default)]
    draw_distance: String,
    /// The player's own switches, `NAME=value` with `;` between them, over Aurora's choices.
    #[serde(default)]
    extra: String,
    #[serde(default)]
    key_menu: String,
    #[serde(default)]
    key_mouse: String,
    #[serde(default)]
    key_hud: String,
    #[serde(default)]
    key_help: String,
    /// The `.orlalist` file an `export` or `import` stage works on.
    #[serde(default)]
    list: String,
    /// The list included with the package, added before a run, prepare or warm.
    #[serde(default)]
    shipped_list: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Warmup { Full, Half, Startup, Background }

impl Warmup {
    fn name(self) -> &'static str {
        match self { Self::Full => "full", Self::Half => "half", Self::Startup => "startup", Self::Background => "background" }
    }

    fn job(self) -> Option<Job> {
        match self { Self::Full | Self::Half => Some(Job::WarmAll), Self::Startup => Some(Job::Warm), Self::Background => None }
    }
}

fn validate_warm_workers(workers: u32, available: usize) -> Result<()> {
    let maximum=available.clamp(1,32);
    ensure!(workers as usize<=maximum, "warm-up workers must be automatic (0) or between 1 and {maximum}");
    Ok(())
}

fn available_workers() -> usize {
    std::thread::available_parallelism().map_or(1,usize::from)
}

// CS_MotionBlurDownSample variants from GPL-3.0 scripts. See THIRD-PARTY-NOTICES.md.
// Skip the first producer only: skipping a later blur composite reuses stale
// tiles. The first hash was active in the 2026-12-03 Orla gameplay logs.
const MOTION_BLUR_DOWNSAMPLE: [&str;4] = [
    "51e19585b4753814", "aaabcd7a8ec90db8", "9f3ecb8d133084bf", "2a00e6082220d9a5",
];

fn image_stability(env: &mut BTreeMap<String,(String,String)>, motion_blur: bool) {
    // The no-wait path may leave streamed texture content for a later refresh.
    // Prefer complete refreshes in Aurora; keep the live native option usable
    // for explicit performance comparisons.
    env.insert("ORLA_TEXTURE_NO_WAIT".into(),("ORLA_TEXTURE_NO_WAIT".into(),"0".into()));
    env.insert("ORLA_MOTION_BLUR".into(),("ORLA_MOTION_BLUR".into(),if motion_blur {"1"} else {"0"}.into()));
    let mut skipped: Vec<String> = env.get("ORLA_LEAVE_OUT")
        .map(|(_,value)|value.split(',').map(str::trim).filter(|v|!v.is_empty()).map(str::to_owned).collect())
        .unwrap_or_default();
    skipped.retain(|hash|!MOTION_BLUR_DOWNSAMPLE.contains(&hash.as_str()));
    if !motion_blur { skipped.extend(MOTION_BLUR_DOWNSAMPLE.map(str::to_owned)); }
    if skipped.is_empty() { env.remove("ORLA_LEAVE_OUT"); }
    else { env.insert("ORLA_LEAVE_OUT".into(),("ORLA_LEAVE_OUT".into(),skipped.join(","))); }
}

impl Request {
    fn texture_store(&self, env: &mut BTreeMap<String, (String, String)>, home: &Path) -> Result<()> {
        const KEY: &str = "ORLA_TEXTURE_STORE";
        if self.reuse_texture_mips && matches!(self.stage.as_str(), "run" | "resolve") {
            let dir = home.join("cache").join("texture-mips");
            orla_core::ensure_outside_repo(&dir)?;
            env.insert(KEY.to_owned(), (KEY.to_owned(), dir.to_string_lossy().into_owned()));
        } else {
            env.remove(KEY);
        }
        Ok(())
    }

    fn warmup(&self) -> Result<Warmup> {
        let configured = match self.warmup.as_str() {
            "full" => Warmup::Full,
            "half" => Warmup::Half,
            "startup" => Warmup::Startup,
            "background" => Warmup::Background,
            "" => if self.prepare { Warmup::Startup } else { Warmup::Background },
            _ => anyhow::bail!("unsupported warm-up mode"),
        };
        // Every Aurora play action checks the complete shader inventory and
        // warms all recorded pipeline states. Manual maintenance actions may
        // still select a smaller batch. Old saved preferences cannot silently
        // bypass preparation; the explicit continue action remains available.
        Ok(if self.stage == "run" { Warmup::Full } else { configured })
    }

    fn hotkeys(&self) -> Result<[(&'static str, &str); 4]> {
        let keys = [
            ("ORLA_KEY_MENU", if self.key_menu.is_empty() { "F1" } else { &self.key_menu }),
            ("ORLA_KEY_MOUSE", if self.key_mouse.is_empty() { "F2" } else { &self.key_mouse }),
            ("ORLA_KEY_HUD", if self.key_hud.is_empty() { "F3" } else { &self.key_hud }),
            ("ORLA_KEY_HELP", if self.key_help.is_empty() { "F4" } else { &self.key_help }),
        ];
        for (_, key) in &keys {
            ensure!(["F1", "F2", "F3", "F4", "F5", "F10", "Insert", "Home", "End"].contains(key), "unsupported overlay shortcut");
        }
        for i in 0..keys.len() {
            ensure!(!keys[..i].iter().any(|(_, key)| *key == keys[i].1), "overlay shortcuts must be distinct");
        }
        Ok(keys)
    }

    fn panel(&self) -> Result<&'static str> {
        match &self.hud {
            Hud::Shown(true) => Ok("simple"),
            Hud::Shown(false) => Ok("off"),
            Hud::Named(name) => ["simple", "complete", "off"]
                .into_iter()
                .find(|known| known == name)
                .context("unsupported FPS panel choice"),
        }
    }

    fn choices(&self) -> Result<Choices> {
        let warmup = self.warmup()?;
        validate_warm_workers(self.warm_workers,available_workers())?;
        self.hotkeys()?;
        let draw = tweaks::draw_pairs(&self.draw_distance)?;
        let extra = tweaks::checked_extra(&self.extra)?;
        ensure!(["run", "prepare", "warm", "resolve", "export", "import"].contains(&self.stage.as_str()), "unknown Aurora action");
        ensure!(["FSR 4", "FSR 3.1", "Jogo"].contains(&self.upscaler.as_str()), "unsupported upscaler");
        ensure!([0, 30, 60].contains(&self.cap), "unsupported frame cap");
        ensure!(self.output.is_empty() || self.output == "auto" || orla_loader::resolution::parse_output(&self.output).is_some(), "unsupported output resolution");
        let fsr = match self.quality.as_str() {
            "Quality" => 1, "Balanced" => 2, "Performance" => 3,
            _ => anyhow::bail!("unsupported FSR profile"),
        };
        ensure!(!self.framegen || self.upscaler != "Jogo", "frame generation requires FSR");
        let gpu = super::detected_gpu();
        let mut c = Choices::default_for(gpu.map(|g| g.vendor));
        c.exe = self.game.clone();
        c.fsr = if self.upscaler == "Jogo" { 0 } else { fsr };
        c.fsr4 = self.upscaler == "FSR 4";
        c.dlss = false;
        c.dlss_fg = 0;
        c.framegen = self.framegen;
        c.framegen_3 = !c.fsr4;
        c.cap = match self.cap { 30 => "33.333", 60 => "16.667", _ => "0" }.into();
        c.ray_tracing = self.raytracing;
        c.pc_quality = false;
        c.borderless = self.borderless;
        c.skip_intro = self.skip_intro;
        c.rich_presence = self.presence;
        c.prepare = warmup != Warmup::Background;
        c.extra = tweaks::extra_text(draw, &extra);
        Ok(c)
    }

    /// The list file of an `export` or `import` stage; any other stage has none.
    fn list_path(&self) -> Result<Option<PathBuf>> {
        let listing = matches!(self.stage.as_str(), "export" | "import");
        ensure!(listing == !self.list.is_empty(), "a pipeline list file goes with export and import only");
        (!self.list.is_empty()).then(|| lists::checked_list(&self.list)).transpose()
    }

    /// The list included with the package; only run, prepare and warm take it.
    fn shipped_path(&self) -> Result<Option<PathBuf>> {
        if self.shipped_list.is_empty() {
            return Ok(None);
        }
        ensure!(["run", "prepare", "warm"].contains(&self.stage.as_str()), "the included pipeline list goes with run, prepare and warm only");
        lists::checked_list(&self.shipped_list).map(Some)
    }
}

/// The engine process of a job, with the environment Aurora chose and no window.
pub(super) fn base_command(env: &BTreeMap<String, (String, String)>, home: &Path) -> Result<Command> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.current_dir(home).env_clear().creation_flags(super::CREATE_NO_WINDOW).stdin(Stdio::null());
    for (k,v) in env.values() { cmd.env(k,v); }
    Ok(cmd)
}

fn command(job: Job, c: &Choices, env: &BTreeMap<String, (String, String)>, home: &Path) -> Result<Command> {
    let mut cmd = base_command(env, home)?;
    cmd.args(job.arguments());
    if job == Job::Play { cmd.arg(&c.exe).arg("--execute"); }
    else { cmd.arg("--progress"); }
    if matches!(job,Job::Shaders|Job::Warm|Job::WarmAll)
        && let Some((_,value))=env.get("ORLA_WARM_WORKERS")
    {
        let workers=value.parse::<u32>().context("invalid warm-up worker count")?;
        let available = available_workers();
        validate_warm_workers(workers, available)?;
        if workers > 0 {
            cmd.arg("--jobs").arg(workers.to_string());
        } else if job == Job::Shaders {
            // Like the PSO warmer, leave a logical CPU free on larger hosts.
            let automatic = if available > 4 { available - 1 } else { available };
            cmd.arg("--jobs").arg(automatic.to_string());
        }
    }
    if job != Job::Play {
        cmd.env_remove("ORLA_MEMORY_MAX");
        cmd.env_remove("ORLA_TEXTURE_STORE").env("ORLA_DLSS", "0").env("ORLA_DLSS_FRAMEGEN", "0");
    }
    Ok(cmd)
}

fn stage(job: Job, c: &Choices, env: &BTreeMap<String, (String,String)>, home: &Path) -> Result<Option<WarmProgress>> {
    stage_limited(job,c,env,home,None)
}

fn record_child_exit(pid: u32, code: u32) -> Result<()> {
    // Gameplay and the background monitor may finish together. Keep their
    // append records intact even when the shared CSV is created on first use.
    static EXITS: Mutex<()> = Mutex::new(());
    let _lock=EXITS.lock().unwrap_or_else(|error|error.into_inner());
    orla_core::session::child_exit(pid,code)
}

fn stage_limited(job: Job, c: &Choices, env: &BTreeMap<String, (String,String)>, home: &Path, limit: Option<usize>) -> Result<Option<WarmProgress>> {
    let (name, phase) = match job {
        Job::Play => ("run",presence::Phase::Game),
        Job::Shaders => ("shaders",presence::Phase::Shaders),
        _ => ("warm",presence::Phase::Pipelines),
    };
    println!("ORLA_STAGE {name}");
    std::io::stdout().flush()?;
    presence::update(c,phase);
    let mut cmd=command(job,c,env,home)?;
    if let Some(limit)=limit { cmd.arg("--limit").arg(limit.to_string()); }
    let mut shaders = None;
    supervised(name, cmd, |line| {
        if job == Job::Shaders && let Some(counts) = WarmProgress::shaders(line) {
            shaders = Some(counts);
        }
    })?;
    Ok(shaders)
}

/// Runs an engine process under the job guard: its output lines are shown
/// (and given to `each`), its exit is recorded, and a failure is an error.
pub(super) fn supervised(name: &str, mut cmd: Command, mut each: impl FnMut(&str)) -> Result<()> {
    let mut child=cmd.stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn()?;
    let guard=JobGuard::attach(child.as_raw_handle() as _);
    if guard.is_none() { let _=child.kill(); let _=child.wait(); anyhow::bail!("cannot supervise the engine process"); }
    println!("ORLA_CHILD {name} {}",child.id());
    if let Some(out)=child.stdout.take() {
        for line in BufReader::new(out).lines() {
            let line = line?;
            each(&line);
            println!("{line}");
        }
    }
    let exit=child.wait()?;
    let code=exit.code().unwrap_or(-1) as u32;
    record_child_exit(child.id(),code)?;
    println!("ORLA_EXIT {name} {code}");
    ensure!(exit.success(), "{name} engine process exited with 0x{code:08X}");
    Ok(())
}

fn cache_probe(c: &Choices, env: &BTreeMap<String, (String,String)>, home: &Path) -> Result<(Option<WarmProgress>, Option<usize>)> {
    println!("ORLA_STAGE checking");
    let mut probe=command(Job::Warm,c,env,home)?;
    let mut child=probe.env("ORLA_WARM_DISCOVER","1").arg("--check").stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let guard=JobGuard::attach(child.as_raw_handle() as _);
    if guard.is_none() { let _=child.kill(); let _=child.wait(); anyhow::bail!("cannot supervise the cache check"); }
    let pid=child.id();
    println!("ORLA_CHILD checking {pid}");
    let output=child.wait_with_output()?;
    let code=output.status.code().unwrap_or(-1) as u32;
    record_child_exit(pid,code)?;
    // Keep probe diagnostics, its process session, and exact counts in run logs.
    std::io::stdout().write_all(&output.stdout)?;
    std::io::stderr().write_all(&output.stderr)?;
    println!("ORLA_EXIT checking {code}");
    if !output.status.success() { return Ok((None,None)); }
    let text=String::from_utf8_lossy(&output.stdout);
    let shaders=text.lines().find_map(WarmProgress::shaders);
    let missing=text.lines().find_map(|line| line.strip_prefix("CACHE_STATUS "))
        .and_then(|counts|counts.split_whitespace().find_map(|pair|pair.strip_prefix("known_missing=")))
        .and_then(|count|count.parse().ok());
    Ok((shaders,missing))
}

fn half_limit(missing: usize) -> usize { missing.div_ceil(2) }

fn verify_preload(shaders: Option<WarmProgress>, pending: Option<usize>) -> Result<usize> {
    let shaders = shaders.context("could not verify the shader cache after warm-up")?;
    ensure!(shaders.done == shaders.total, "shader cache changed during warm-up");
    let pending = pending.context("could not verify the pipeline cache after warm-up")?;
    ensure!(pending == 0, "{pending} eligible pipelines still need preparation");
    Ok(shaders.done)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct WarmProgress { done: usize, total: usize }

impl WarmProgress {
    fn parse(line: &str) -> Option<Self> {
        let rest=line.strip_prefix("PROGRESS warm ")?;
        let numbers=rest.split_whitespace().map(str::parse::<usize>).collect::<std::result::Result<Vec<_>,_>>().ok()?;
        let [done,total,cached,compiled,_]=numbers.as_slice() else { return None };
        (*done<=*total && cached.checked_add(*compiled)==Some(*done)).then_some(Self {done:*done,total:*total})
    }

    fn shaders(line: &str) -> Option<Self> {
        let mut counts = line.strip_prefix("ORLA_SHADER_COUNTS ")?.split_whitespace();
        let done = counts.next()?.parse().ok()?;
        let total = counts.next()?.parse().ok()?;
        (done <= total && counts.next().is_none()).then_some(Self { done, total })
    }

    fn has_half(self) -> bool { self.done >= self.total.div_ceil(2) }

    fn can_continue(self, shaders: Self) -> bool {
        shaders.has_half() && self.has_half() && self.done < self.total
    }

    fn remaining(self) -> usize { self.total.saturating_sub(self.done) }
}

fn background_command(job: Job, c: &Choices, env: &BTreeMap<String, (String,String)>, home: &Path, limit: Option<usize>) -> Result<Command> {
    let mut background=env.clone();
    for (key,value) in [
        ("ORLA_WARM_WORKERS",available_workers().min(2).to_string()),
        ("ORLA_WARM_PROCESSES","1".into()),
        // The game and a background worker must not overwrite the same host
        // pipeline library. The driver cache still receives compiled PSOs.
        ("ORLA_WARM_LIBRARY","0".into()),
    ] { background.insert(key.into(),(key.into(),value)); }
    background.remove("ORLA_WARM_STOP_FILE");
    let mut cmd=command(job,c,&background,home)?;
    if let Some(limit)=limit { cmd.arg("--limit").arg(limit.to_string()); }
    Ok(cmd)
}

/// Owns the background process tree until gameplay returns, including on any
/// error path. The guard stays on this thread; only the child/output reader
/// moves to the monitoring thread. Background completion never changes the
/// foreground stage or game PID in the launcher's state.
struct BackgroundWarm {
    guard: Option<JobGuard>,
    stopped: Arc<AtomicBool>,
    monitor: Option<JoinHandle<()>>,
}

impl BackgroundWarm {
    fn spawn(mut cmd: Command) -> Result<Self> {
        let mut child=cmd.stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn()?;
        let guard=JobGuard::attach(child.as_raw_handle() as _);
        if guard.is_none() { let _=child.kill();let _=child.wait();anyhow::bail!("cannot supervise background warm-up"); }
        let pid=child.id();
        let stopped=Arc::new(AtomicBool::new(false));
        let signal=stopped.clone();
        println!("ORLA_BACKGROUND_CHILD {pid}");
        println!("ORLA_BACKGROUND_STATUS running");
        let _=std::io::stdout().flush();
        let monitor=std::thread::Builder::new().name("orla-background-warm".into()).spawn(move || {
            if let Some(out)=child.stdout.take() {
                for line in BufReader::new(out).lines() {
                    match line {
                        Ok(line)=>println!("{}",background_line(&line)),
                        Err(error)=>eprintln!("background warm output: {error}"),
                    }
                }
            }
            match child.wait() {
                Ok(exit)=>{
                    let code=exit.code().unwrap_or(-1) as u32;
                    if let Err(error)=record_child_exit(pid,code) { eprintln!("background exit evidence: {error}"); }
                    println!("ORLA_BACKGROUND_EXIT {pid} {code}");
                    let status=if signal.load(Ordering::Acquire) { "stopped" } else if exit.success() { "completed" } else { "failed" };
                    println!("ORLA_BACKGROUND_STATUS {status}");
                    let _=std::io::stdout().flush();
                }
                Err(error)=>{eprintln!("background warm wait: {error}");println!("ORLA_BACKGROUND_STATUS failed");}
            }
        })?;
        Ok(Self {guard,stopped,monitor:Some(monitor)})
    }
}

impl Drop for BackgroundWarm {
    fn drop(&mut self) {
        self.stopped.store(true,Ordering::Release);
        // Closing the Job Object terminates its parent and all compiler
        // workers. The monitor then observes and records their parent exit.
        drop(self.guard.take());
        if let Some(monitor)=self.monitor.take() { let _=monitor.join(); }
    }
}

fn background_line(line: &str) -> String {
    if let Some(progress)=line.strip_prefix("PROGRESS warm ") {
        format!("ORLA_BACKGROUND_PROGRESS {progress}")
    } else if line.starts_with("ORLA_STAGE ") || line.starts_with("ORLA_CHILD ") {
        format!("ORLA_BACKGROUND_LOG {line}")
    } else { line.into() }
}

fn warm_stage(job: Job, c: &Choices, env: &BTreeMap<String, (String,String)>, home: &Path, limit: Option<usize>, control: Option<(&Path, WarmProgress)>) -> Result<Option<BackgroundWarm>> {
    let Some((control,shaders))=control else {stage_limited(job,c,env,home,limit)?;return Ok(None)};
    let stop=control.with_file_name("stop-warmup");
    ensure!(!stop.exists(),"warm-up stop request already exists; start a new session");
    let mut foreground=env.clone();
    foreground.insert("ORLA_WARM_STOP_FILE".into(),("ORLA_WARM_STOP_FILE".into(),stop.to_string_lossy().into_owned()));
    let mut cmd=command(job,c,&foreground,home)?;
    if let Some(limit)=limit { cmd.arg("--limit").arg(limit.to_string()); }
    println!("ORLA_STAGE warm");
    presence::update(c,presence::Phase::Pipelines);
    let mut child=cmd.stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn()?;
    let guard=JobGuard::attach(child.as_raw_handle() as _);
    if guard.is_none() {let _=child.kill();let _=child.wait();anyhow::bail!("cannot supervise warm-up");}
    println!("ORLA_CHILD warm {}",child.id());
    let out=child.stdout.take().context("warm-up output unavailable")?;
    let (tx,rx)=mpsc::sync_channel(128);
    let reader=std::thread::Builder::new().name("orla-warm-progress".into()).spawn(move || {
        for line in BufReader::new(out).lines() {if tx.send(line).is_err(){break;}}
    })?;
    let mut progress=WarmProgress::default();
    let mut reported_total=None;
    let mut accepted=false;
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line)=>{
                let line=line?;
                if let Some(next)=WarmProgress::parse(&line) {
                    if reported_total != Some(next.total) {
                        println!("ORLA_CONTINUE_TARGET shaders {} {} {} pipelines {} {} {}", shaders.done, shaders.total, shaders.total.div_ceil(2), next.done, next.total, next.total.div_ceil(2));
                        reported_total=Some(next.total);
                    }
                    progress=next;
                }
                println!("{line}");
            }
            Err(mpsc::RecvTimeoutError::Timeout)=>{},
            Err(mpsc::RecvTimeoutError::Disconnected)=>break,
        }
        // A file alone never starts the game: the native process independently
        // checks its own current progress and only permits a gameplay request.
        if !accepted && progress.can_continue(shaders) && control.is_file() && child.try_wait()?.is_none() {
            let mut file=fs::OpenOptions::new().write(true).create_new(true).open(&stop)?;
            file.write_all(b"continue after current compilation batch\n")?;
            file.sync_all()?;
            accepted=true;
            println!("ORLA_CONTINUE accepted shaders {} {} {} pipelines {} {} {}",shaders.done,shaders.total,shaders.total.div_ceil(2),progress.done,progress.total,progress.total.div_ceil(2));
            std::io::stdout().flush()?;
        }
    }
    let _=reader.join();
    let exit=child.wait()?;
    let code=exit.code().unwrap_or(-1) as u32;
    record_child_exit(child.id(),code)?;
    println!("ORLA_EXIT warm {code}");
    ensure!(exit.success(),"warm engine process exited with 0x{code:08X}");
    // Worker shutdown saved driver/library data before this guard is closed.
    drop(guard);
    if !accepted {return Ok(None)};
    if progress.remaining()==0 {println!("ORLA_BACKGROUND_STATUS completed");return Ok(None)};
    // Half mode only continues the unprocessed part of its original target;
    // full/startup re-read their remaining cache work without clearing it.
    let remaining_limit=limit.map(|_|progress.remaining());
    println!("ORLA_BACKGROUND_BASE {} {}",progress.done,progress.total);
    match BackgroundWarm::spawn(background_command(job,c,env,home,remaining_limit)?) {
        Ok(background)=>Ok(Some(background)),
        Err(error)=>{eprintln!("cannot start background warm-up: {error:#}");println!("ORLA_BACKGROUND_STATUS failed");Ok(None)}
    }
}

fn prepare_pipelines(mode: Warmup, force: bool, c: &Choices, env: &BTreeMap<String, (String,String)>, home: &Path, control: Option<(&Path, WarmProgress)>) -> Result<Option<BackgroundWarm>> {
    if mode==Warmup::Half {
        // Probe after shader preparation: cache invalidation must be reflected
        // in the count. Half refers to outstanding known pipelines, not to the
        // whole game's undiscovered work or to half of elapsed time.
        let (_,missing)=cache_probe(c,env,home)?;
        let missing=missing.context("cannot count pending pipelines for half warm-up")?;
        let limit=half_limit(missing);
        println!("ORLA_WARMUP_TARGET half {limit} {missing}");
        if limit==0 {
            println!("ORLA_STAGE warm");
            println!("PROGRESS warm 0 0 0 0 0");
        } else {
            return warm_stage(Job::WarmAll,c,env,home,Some(limit),control);
        }
    } else if let Some(job)=mode.job().or(force.then_some(Job::Warm)) {
        return warm_stage(job,c,env,home,None,control);
    }
    Ok(None)
}

pub(crate) fn run(path: &Path) -> Result<()> {
    let request: Request=toml::from_str(&fs::read_to_string(path).context("reading Aurora request")?)?;
    let c=request.choices()?;
    let panel=request.panel()?;
    let warmup=request.warmup()?;
    let list=request.list_path()?;
    let shipped=request.shipped_path()?;
    let game=Path::new(&c.exe);
    ensure!(game.file_name().is_some_and(|n|n.eq_ignore_ascii_case("game_scarlett_master.exe")),"select game_scarlett_master.exe");
    ensure!(game.is_file(),"selected game executable does not exist");
    let home=super::home()?;
    orla_core::ensure_outside_repo(&home)?;
    fs::create_dir_all(&home)?;
    let here=std::env::current_dir()?;
    let mut env=super::job_env(Job::Play,&c,game.parent().context("game directory missing")?,&home,&here,0)?;
    image_stability(&mut env,request.motion_blur);
    if !request.output.is_empty() && request.output != "auto" {
        env.insert("ORLA_OUTPUT".into(), ("ORLA_OUTPUT".into(), request.output.clone()));
    }
    request.texture_store(&mut env, &home)?;
    env.insert("ORLA_MEMORY_MAX".into(), ("ORLA_MEMORY_MAX".into(), if request.memory_max { "1" } else { "0" }.into()));
    if request.smooth {
        env.insert("ORLA_PRESENT_SMOOTH".into(), ("ORLA_PRESENT_SMOOTH".into(), "0.9".into()));
    }
    if request.experimental {
        // Under test: a long list translated by several threads, and the
        // detailed measurements in the log.
        for name in ["ORLA_THIN_SPLIT", "ORLA_STATS_LOG"] {
            env.insert(name.into(), (name.into(), "1".into()));
        }
    }
    if request.hot {
        // Sampled while playing, with the detailed measurements in the log.
        for name in ["ORLA_HOT", "ORLA_STATS_LOG"] {
            env.insert(name.into(), (name.into(), "1".into()));
        }
    }
    let language=if request.language=="en" { "en" } else { "pt-BR" };
    env.insert("ORLA_LANGUAGE".into(),("ORLA_LANGUAGE".into(),language.into()));
    env.insert("ORLA_WARMUP".into(),("ORLA_WARMUP".into(),warmup.name().into()));
    env.insert("ORLA_WARM_WORKERS".into(),("ORLA_WARM_WORKERS".into(),request.warm_workers.to_string()));
    for (key, value) in request.hotkeys()? {
        env.insert(key.into(), (key.into(), value.into()));
    }
    // The companion is spawned by this supervisor, rather than by the game.
    presence::set_language(language);
    env.insert("ORLA_PANEL".into(),("ORLA_PANEL".into(),panel.into()));
    env.insert("ORLA_STARTUP_CARD".into(),("ORLA_STARTUP_CARD".into(),if request.loading {"1"} else {"0"}.into()));
    let evidence=orla_core::session::directory().context("run evidence unavailable")?;
    let settings: BTreeMap<_,_>=env.values().filter(|(k,_)|k.starts_with("ORLA_")||k.starts_with("ORLA_")).cloned().collect();
    fs::write(evidence.join("effective-settings.toml"),toml::to_string_pretty(&settings)?)?;
    println!("ORLA_EVIDENCE {}",evidence.display());
    println!("ORLA_WARMUP {}",warmup.name());
    println!("ORLA_WARM_WORKERS {}",request.warm_workers);
    if request.stage=="resolve" { return Ok(()); }
    if request.stage=="run" {
        // What Windows can still commit, before the game takes any: Aurora shows a notice when a long session would run short.
        println!("{}",pagefile::commit_line(&pagefile::commit_room()));
    }
    if let Some(list)=&list { return lists::stage(&request.stage,list,false,&env,&home); }
    presence::custom_activity(&request.details,&request.presence_state);
    let result=(|| -> Result<()> {
        if let Some(shipped)=&shipped { lists::import_shipped(shipped,&env,&home); }
        let request_path=fs::canonicalize(path)?;
        let control=(request.stage=="run" && request.allow_early_start).then(||request_path.with_file_name("continue-warmup"));
        let mut background=None;
        if request.stage=="prepare" || request.stage=="run" {
            let strict_preload = warmup == Warmup::Full && control.is_none();
            let (mut shaders,_)=cache_probe(&c,&env,&home)?;
            // A partial or failed previous translation can be retried using
            // its successful cache entries; a verified empty scan is ready.
            if shaders.is_none_or(|counts| counts.done != counts.total) {
                shaders=stage(Job::Shaders,&c,&env,&home)?;
            }
            if strict_preload {
                ensure!(shaders.is_some_and(|s| s.done == s.total), "shader preparation incomplete; see the session log");
            }
            if let Some(s)=shaders {
                println!("ORLA_SHADERS_READY {} {}",s.done,s.total);
            }
            // Prepare local compute recipes and graphics states observed in runs.
            // Explicit preparation always does work, even in background mode.
            background=prepare_pipelines(warmup,request.stage=="prepare",&c,&env,&home,control.as_deref().zip(shaders))?;
            if strict_preload {
                let (verified, missing) = cache_probe(&c, &env, &home)?;
                let ready = verify_preload(verified, missing)?;
                println!("ORLA_PRELOAD_VERIFIED shaders={ready} pending_pipelines=0");
            }
        } else if request.stage=="warm" { prepare_pipelines(warmup,true,&c,&env,&home,None)?; }
        if request.stage=="run" {
            let game=stage(Job::Play,&c,&env,&home);
            drop(background);
            game?;
        }
        Ok(())
    })();
    presence::stop();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_launch_requires_verified_shader_and_pipeline_caches_after_warming() {
        let full = Some(WarmProgress { done: 3, total: 3 });
        assert_eq!(verify_preload(full, Some(0)).unwrap(), 3);
        assert_eq!(verify_preload(Some(WarmProgress::default()), Some(0)).unwrap(), 0);
        assert!(verify_preload(None, Some(0)).is_err());
        assert!(verify_preload(Some(WarmProgress { done: 2, total: 3 }), Some(0)).is_err());
        assert!(verify_preload(full, None).is_err());
        assert!(verify_preload(full, Some(1)).is_err());
    }
    fn request()->Request {
        Request { stage:"resolve".into(), game:"game_scarlett_master.exe".into(),upscaler:"FSR 4".into(),quality:"Quality".into(),output:"auto".into(),allow_early_start:false,cap:60,framegen:false,raytracing:true,motion_blur:false,reuse_texture_mips:false,memory_max:false,smooth:false,experimental:false,hot:false,hud:Hud::Shown(false),loading:true,presence:false,prepare:true,borderless:true,skip_intro:false,details:"Em Leonida".into(),presence_state:"Modo história".into(),language:"pt-BR".into(),warmup:String::new(),warm_workers:0,draw_distance:String::new(),extra:String::new(),key_menu:String::new(),key_mouse:String::new(),key_hud:String::new(),key_help:String::new(),list:String::new(),shipped_list:String::new() }
    }
    #[test]
    fn hud_choice_reads_old_booleans_and_names() {
        const BASE: &str = r#"
stage = "resolve"
game = "game_scarlett_master.exe"
upscaler = "FSR 4"
quality = "Quality"
cap = 60
framegen = false
raytracing = true
loading = true
presence = false
prepare = true
borderless = true
skip_intro = false
details = "Em Leonida"
presence_state = "Modo história"
"#;
        let panel = |line: &str| toml::from_str::<Request>(&format!("{BASE}{line}
")).unwrap().panel();
        assert_eq!(panel("hud = false").unwrap(), "off");
        assert_eq!(panel("hud = true").unwrap(), "simple");
        assert_eq!(panel("hud = \"complete\"").unwrap(), "complete");
        assert_eq!(panel("hud = \"simple\"").unwrap(), "simple");
        assert_eq!(panel("hud = \"off\"").unwrap(), "off");
        assert!(panel("hud = \"big\"").is_err());
        assert!(toml::from_str::<Request>(&format!("{BASE}hud = 3
")).is_err());
    }

    #[test]
    fn performance_sampling_is_optional_in_the_request_file() {
        const BASE: &str = r#"
stage = "resolve"
game = "game_scarlett_master.exe"
upscaler = "FSR 4"
quality = "Quality"
cap = 60
framegen = false
raytracing = true
hud = false
loading = true
presence = false
prepare = true
borderless = true
skip_intro = false
details = "Em Leonida"
presence_state = "Modo história"
"#;
        let old: Request = toml::from_str(BASE).unwrap();
        assert!(!old.hot);
        let on: Request = toml::from_str(&format!("{BASE}hot = true\n")).unwrap();
        assert!(on.hot);
        let off: Request = toml::from_str(&format!("{BASE}hot = false\n")).unwrap();
        assert!(!off.hot);
    }

    #[test]
    fn draw_distance_and_extra_are_optional_in_the_request_file() {
        const BASE: &str = r#"
stage = "resolve"
game = "game_scarlett_master.exe"
upscaler = "FSR 4"
quality = "Quality"
cap = 60
framegen = false
raytracing = true
hud = false
loading = true
presence = false
prepare = true
borderless = true
skip_intro = false
details = "Em Leonida"
presence_state = "Modo história"
"#;
        let old: Request = toml::from_str(BASE).unwrap();
        assert!(old.draw_distance.is_empty() && old.extra.is_empty());
        let set: Request = toml::from_str(&format!("{BASE}draw_distance = \"minimal\"\nextra = \"ORLA_A=1\"\n")).unwrap();
        assert_eq!(set.draw_distance, "minimal");
        assert_eq!(set.extra, "ORLA_A=1");
        assert_eq!(set.choices().unwrap().extra, "ORLA_LOD_SCALE=0.35;ORLA_SMALL_CULL=2.5;ORLA_VEHICLE_LOD_BIAS=0.5;ORLA_A=1");
    }

    #[test]
    fn a_bad_extra_switch_stops_the_request() {
        assert!(request().choices().is_ok());
        assert!(Request { extra: "ORLA_LOG_FILE=x".into(), ..request() }.choices().is_err());
        assert!(Request { draw_distance: "far".into(), ..request() }.choices().is_err());
        assert_eq!(Request { draw_distance: "reduced".into(), ..request() }.choices().unwrap().extra, "ORLA_LOD_SCALE=0.70;ORLA_SMALL_CULL=2.0");
    }

    #[test]
    fn a_typed_device_removal_switch_reaches_the_release_settings() {
        let typed = Request { extra: "ORLA_D3D12_DRED=faults".into(), ..request() };
        let settings = typed.choices().unwrap().settings(false);
        assert_eq!(settings.get("ORLA_D3D12_DRED").map(String::as_str), Some("faults"));
        assert!(!request().choices().unwrap().settings(false).contains_key("ORLA_D3D12_DRED"));
    }

    #[test]
    fn list_actions_need_an_absolute_orlalist_path() {
        let with = |stage: &str, list: &str| Request { stage: stage.into(), list: list.into(), ..request() };
        assert!(with("import", "C:/lists/a.orlalist").list_path().is_ok());
        assert!(with("export", "C:\\lists\\A.ORLALIST").list_path().is_ok());
        assert!(with("import", "").list_path().is_err());
        assert!(with("export", "").list_path().is_err());
        assert!(with("run", "C:/lists/a.orlalist").list_path().is_err());
        assert!(with("import", "lists/a.orlalist").list_path().is_err());
        assert!(with("import", "C:/lists/a.txt").list_path().is_err());
        assert!(with("import", "C:/lists/a\n.orlalist").list_path().is_err());
        assert!(with("import", &format!("C:/{}.orlalist", "a".repeat(1020))).list_path().is_err());
        assert_eq!(with("resolve", "").list_path().unwrap(), None);
    }

    #[test]
    fn included_list_is_only_used_when_preparing() {
        let with = |stage: &str| Request { stage: stage.into(), shipped_list: "C:/pkg/orla-pipelines.orlalist".into(), ..request() };
        for stage in ["run", "prepare", "warm"] {
            assert!(with(stage).shipped_path().unwrap().is_some(), "{stage}");
        }
        for stage in ["resolve", "import", "export"] {
            assert!(with(stage).shipped_path().is_err(), "{stage}");
        }
        assert_eq!(Request { stage: "run".into(), ..request() }.shipped_path().unwrap(), None);
        assert!(Request { shipped_list: "pkg/a.txt".into(), stage: "run".into(), ..request() }.shipped_path().is_err());
    }

    #[test]
    fn list_fields_are_optional_in_the_request_file() {
        const BASE: &str = r#"
stage = "import"
game = "game_scarlett_master.exe"
upscaler = "FSR 4"
quality = "Quality"
cap = 60
framegen = false
raytracing = true
hud = false
loading = true
presence = false
prepare = true
borderless = true
skip_intro = false
details = "Em Leonida"
presence_state = "Modo história"
"#;
        let old: Request = toml::from_str(BASE).unwrap();
        assert!(old.list.is_empty() && old.shipped_list.is_empty());
        let set: Request = toml::from_str(&format!("{BASE}list = 'C:\\lists\\a.orlalist'\n")).unwrap();
        assert!(set.choices().is_ok() && set.list_path().unwrap().is_some());
    }

    /// The list lines exactly as Aurora writes them (a JSON string is a TOML
    /// basic string); bridge.test.js in design/launcher-concepts pins the
    /// same two lines.
    #[test]
    fn list_lines_as_aurora_writes_them() {
        const BASE: &str = r#"
game = "game_scarlett_master.exe"
upscaler = "FSR 4"
quality = "Quality"
cap = 60
framegen = false
raytracing = true
hud = "simple"
loading = true
presence = false
prepare = true
borderless = true
skip_intro = false
details = "Em Leonida"
presence_state = "Modo história"
"#;
        const LIST: &str = r#"list = "C:\\lists\\a.orlalist""#;
        const SHIPPED: &str = r#"shipped_list = "C:\\pkg\\orla-pipelines.orlalist""#;
        let import: Request = toml::from_str(&format!("stage = \"import\"{BASE}{LIST}\n")).unwrap();
        assert_eq!(import.list_path().unwrap(), Some(PathBuf::from(r"C:\lists\a.orlalist")));
        let prepare: Request = toml::from_str(&format!("stage = \"prepare\"{BASE}{SHIPPED}\n")).unwrap();
        assert_eq!(prepare.shipped_path().unwrap(), Some(PathBuf::from(r"C:\pkg\orla-pipelines.orlalist")));
        assert!(prepare.choices().is_ok() && prepare.list_path().unwrap().is_none());
    }

    #[test]
    fn optional_texture_mips_are_scoped_to_the_profile_and_game_child() {
        const KEY: &str = "ORLA_TEXTURE_STORE";
        let profile = tempfile::tempdir().unwrap();
        let home = profile.path();
        let mut r = request();
        let mut env = BTreeMap::new();
        let choices = Choices::default_for(None);
        r.texture_store(&mut env, home).unwrap();
        assert!(!env.contains_key(KEY));
        r.reuse_texture_mips = true;
        r.stage = "run".into();
        r.texture_store(&mut env, home).unwrap();
        let value = |job| command(job, &choices, &env, home).unwrap().get_envs()
            .find(|(k, _)| *k == std::ffi::OsStr::new(KEY))
            .and_then(|(_, v)| v.map(std::ffi::OsStr::to_owned));
        assert_eq!(value(Job::Play), Some(home.join("cache").join("texture-mips").into_os_string()));
        for job in [Job::Warm, Job::WarmAll, Job::Shaders] { assert_eq!(value(job), None); }
        for stage in ["prepare", "warm"] {
            r.stage = stage.into();
            r.texture_store(&mut env, home).unwrap();
            assert!(!env.contains_key(KEY));
        }
        assert!(!home.join("cache/texture-mips").exists());
    }

    #[test]
    fn aurora_settings_reach_the_native_engine_map() {
        let c=request().choices().unwrap();let env=c.settings(true);
        assert_eq!(env["ORLA_FSR_4K"],"quality");
        assert_eq!(env["ORLA_FSR_VERSION"],"4");
        assert_eq!(env["ORLA_FRAME_INTERVAL_MS"],"16.667");
        assert_eq!(env["ORLA_FSR_FRAMEGEN"],"0");
        assert_eq!(env["ORLA_BVH_BUILDER"],"1");
        assert!(!env.contains_key("ORLA_TITLE_QUALITY"));
    }
    #[test]
    fn invalid_or_incompatible_settings_are_rejected() {
        let mut r=request();r.cap=200;assert!(r.choices().is_err());
        r.cap=0;r.upscaler="Jogo".into();r.framegen=true;assert!(r.choices().is_err());
    }

    #[test]
    fn warmup_modes_select_actual_native_work_and_preserve_legacy_requests() {
        let mut r=request();
        assert_eq!(r.warmup().unwrap().job().unwrap().arguments(), &["warm", "--used"]);
        r.prepare=false;
        assert_eq!(r.warmup().unwrap().job(), None);
        r.warmup="full".into();
        assert_eq!(r.warmup().unwrap().job().unwrap().arguments(), &["warm"]);
        r.warmup="half".into();
        assert_eq!(r.warmup().unwrap().job().unwrap().arguments(), &["warm"]);
        r.warmup="startup".into();
        assert_eq!(r.warmup().unwrap().job().unwrap().arguments(), &["warm", "--used"]);
        r.prepare=true;r.warmup="background".into();
        assert_eq!(r.warmup().unwrap().job(), None);
        r.warmup="unknown".into();assert!(r.warmup().is_err());
    }

    #[test]
    fn half_warmup_counts_only_remaining_work_and_rounds_up() {
        assert_eq!(half_limit(0),0);
        assert_eq!(half_limit(1),1);
        assert_eq!(half_limit(1217),609);
        assert_eq!(half_limit(1216),608);
        assert_eq!(half_limit(usize::MAX),usize::MAX/2+1);
    }

    #[test]
    fn stable_image_options_preserve_adapter_exclusions_and_can_restore_blur() {
        let mut env=BTreeMap::from([("ORLA_LEAVE_OUT".into(),("ORLA_LEAVE_OUT".into(),"02384a60fda6f2d0,731a39171b568298".into()))]);
        image_stability(&mut env,false);image_stability(&mut env,false);
        let hashes:Vec<_>=env["ORLA_LEAVE_OUT"].1.split(',').collect();
        assert_eq!(hashes.len(),6);
        assert!(MOTION_BLUR_DOWNSAMPLE.iter().all(|h|hashes.contains(h)));
        assert_eq!(env["ORLA_TEXTURE_NO_WAIT"].1,"0");
        image_stability(&mut env,true);
        assert_eq!(env["ORLA_LEAVE_OUT"].1,"02384a60fda6f2d0,731a39171b568298");
        let mut amd=BTreeMap::new();image_stability(&mut amd,false);image_stability(&mut amd,true);
        assert!(!amd.contains_key("ORLA_LEAVE_OUT"));
    }

    #[test]
    fn every_play_request_prepares_the_full_catalog_even_with_legacy_preferences() {
        let mut r=request();r.stage="run".into();r.prepare=false;
        for mode in ["", "background", "startup", "half", "full"] {
            r.warmup=mode.into();
            assert_eq!(r.warmup().unwrap(),Warmup::Full);
            assert!(r.choices().unwrap().prepare);
        }
        r.warmup="unknown".into();assert!(r.warmup().is_err());
    }

    #[test]
    fn overlay_keys_are_validated_and_forwarded_without_collisions() {
        let mut r=request();
        assert_eq!(r.hotkeys().unwrap().map(|(_, key)|key), ["F1", "F2", "F3", "F4"]);
        r.key_menu="Insert".into();r.key_help="Home".into();
        assert_eq!(r.hotkeys().unwrap()[0], ("ORLA_KEY_MENU", "Insert"));
        assert_eq!(r.hotkeys().unwrap()[3], ("ORLA_KEY_HELP", "Home"));
        r.key_hud="Insert".into();assert!(r.hotkeys().is_err());
        r.key_hud="F11".into();assert!(r.hotkeys().is_err());
    }

    #[test]
    fn warm_worker_count_stays_within_cpu_and_safety_limits() {
        assert!(validate_warm_workers(0,1).is_ok());
        assert!(validate_warm_workers(1,1).is_ok());
        assert!(validate_warm_workers(2,1).is_err());
        assert!(validate_warm_workers(16,16).is_ok());
        assert!(validate_warm_workers(17,16).is_err());
        assert!(validate_warm_workers(32,64).is_ok());
        assert!(validate_warm_workers(33,64).is_err());
    }

    #[test]
    fn worker_limit_applies_to_shader_translation_and_pipeline_preparation() {
        let c=request().choices().unwrap();
        let mut env=BTreeMap::new();
        env.insert("ORLA_WARM_WORKERS".into(),("ORLA_WARM_WORKERS".into(),"1".into()));
        for job in [Job::Warm,Job::WarmAll,Job::Shaders,Job::Play] {
            let cmd=command(job,&c,&env,Path::new(".")).unwrap();
            let args:Vec<_>=cmd.get_args().map(|arg|arg.to_string_lossy().into_owned()).collect();
            let jobs=args.windows(2).find(|pair|pair[0]=="--jobs");
            if matches!(job,Job::Shaders|Job::Warm|Job::WarmAll) { assert_eq!(jobs.unwrap()[1],"1"); }
            else { assert!(jobs.is_none()); }
        }
        env.insert("ORLA_WARM_WORKERS".into(),("ORLA_WARM_WORKERS".into(),"0".into()));
        assert!(!command(Job::WarmAll,&c,&env,Path::new(".")).unwrap().get_args().any(|a|a=="--jobs"));
    }

    #[test]
    fn continuation_requires_valid_native_progress_with_remaining_work() {
        for line in ["PROGRESS shaders 12000 20000 0 0 1","PROGRESS warm 10000 9999 0 0 1","PROGRESS warm 10000 20000","PROGRESS warm nope 20000 0 0 1"] {
            assert!(WarmProgress::parse(line).is_none(),"{line}");
        }
        let shaders=WarmProgress::shaders("ORLA_SHADER_COUNTS 5 9").unwrap();
        assert!(WarmProgress::shaders("ORLA_SHADER_COUNTS 3 2").is_none());
        assert!(WarmProgress::shaders("ORLA_SHADER_COUNTS 1").is_none());
        assert!(WarmProgress::parse("PROGRESS warm 3097 4688 100 35 0").is_none());
        assert!(!WarmProgress::parse("PROGRESS warm 9999 20000 9000 999 10").unwrap().can_continue(shaders));
        let eligible=WarmProgress::parse("PROGRESS warm 10000 20000 9000 1000 10").unwrap();
        assert!(eligible.can_continue(shaders));assert_eq!(eligible.remaining(),10000);
        assert!(!WarmProgress::parse("PROGRESS warm 20000 20000 18000 2000 30").unwrap().can_continue(shaders));
        for (done,total,allowed) in [(0,0,false),(0,1,false),(1,1,false),(2339,4688,false),(2344,4688,true),(3097,4688,true),(10000,30001,false),(15000,30001,false),(15001,30001,true)] {
            assert_eq!(WarmProgress{done,total}.can_continue(shaders),allowed);
        }
        assert!(!eligible.can_continue(WarmProgress{done:4,total:9}));
        assert!(eligible.can_continue(WarmProgress{done:0,total:0}));
        // After a cooperative batch completes, half mode resumes only the
        // remainder of its original target, not another half of all work.
        assert_eq!(WarmProgress::parse("PROGRESS warm 10256 12000 9000 1256 20").unwrap().remaining(),1744);
    }

    #[test]
    fn background_warm_keeps_profile_limits_and_cannot_overwrite_game_stage() {
        let c=request().choices().unwrap();
        let mut env=BTreeMap::new();
        for (key,value) in [("ORLA_WARM_WORKERS","16"),("ORLA_FSR_VERSION","4"),("ORLA_CACHE_DIR","P:\\example-cache"),("ORLA_WARM_STOP_FILE","old-stop"),("ORLA_WARM_LIBRARY","1")] {
            env.insert(key.into(),(key.into(),value.into()));
        }
        let cmd=background_command(Job::WarmAll,&c,&env,Path::new("."),Some(1744)).unwrap();
        let actual:BTreeMap<_,_>=cmd.get_envs().filter_map(|(k,v)|v.map(|v|(k.to_string_lossy().into_owned(),v.to_string_lossy().into_owned()))).collect();
        assert_eq!(actual["ORLA_FSR_VERSION"],"4");
        assert_eq!(actual["ORLA_CACHE_DIR"],"P:\\example-cache");
        assert_eq!(actual["ORLA_WARM_PROCESSES"],"1");
        assert_eq!(actual["ORLA_WARM_LIBRARY"],"0");
        assert!(!actual.contains_key("ORLA_WARM_STOP_FILE"));
        let args:Vec<_>=cmd.get_args().map(|arg|arg.to_string_lossy().into_owned()).collect();
        assert!(args.windows(2).any(|p|p[0]=="--jobs" && p[1]==available_workers().min(2).to_string()));
        assert!(args.windows(2).any(|p|p[0]=="--limit" && p[1]=="1744"));
        assert_eq!(background_line("PROGRESS warm 4 12 3 1 2"),"ORLA_BACKGROUND_PROGRESS 4 12 3 1 2");
        assert_eq!(background_line("ORLA_STAGE warm"),"ORLA_BACKGROUND_LOG ORLA_STAGE warm");
        assert_eq!(background_line("ORLA_CHILD warm 123"),"ORLA_BACKGROUND_LOG ORLA_CHILD warm 123");
    }

    #[test]
    fn background_child_fixture() {
        let Ok(file)=std::env::var("ORLA_TEST_BACKGROUND_READY") else {return};
        fs::write(file,"ready").unwrap();
        println!("PROGRESS warm 1 100 1 0 0");
        std::io::stdout().flush().unwrap();
        // The owning test must terminate this process through its Job Object.
        // A bounded fallback avoids an indefinitely stuck test if that fails.
        std::thread::sleep(Duration::from_secs(15));
    }

    #[test]
    fn dropping_background_owner_reaps_the_running_child() {
        let dir=tempfile::tempdir().unwrap();
        let ready=dir.path().join("ready");
        let mut cmd=Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact","launcher::aurora::tests::background_child_fixture","--nocapture"])
            .env("ORLA_TEST_BACKGROUND_READY",&ready).creation_flags(super::super::CREATE_NO_WINDOW);
        let background=BackgroundWarm::spawn(cmd).unwrap();
        let deadline=std::time::Instant::now()+Duration::from_secs(5);
        while !ready.exists() && std::time::Instant::now()<deadline {std::thread::sleep(Duration::from_millis(10));}
        assert!(ready.exists(),"background fixture never became ready");
        let began=std::time::Instant::now();
        drop(background);
        assert!(began.elapsed()<Duration::from_secs(3),"background process outlived its owner");
    }
}
