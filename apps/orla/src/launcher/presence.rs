//! Bridge to the owner's existing GTA6-RichPresence companion. Its executable
//! and INI remain outside the source tree. Never modify the game's original INI.

use std::fs;
use std::os::windows::{io::AsRawHandle, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject};
use super::choices::Choices;

const HELPER: &str = "GTA6-RichPresence.exe";
const CONFIG: &str = "GTA6-RichPresence.ini";
// The owner's existing `gta6_capa_1024` Discord asset. Use its public URL:
// the activity keeps the official game's application identity, which has no
// named image assets of its own. At size=1024 this is byte-identical to the
// owner's gta6_capa_1024.png, without uploading or redistributing it here.
const GAME_COVER: &str = "https://cdn.discordapp.com/app-assets/1577721482954674256/1577725337280970752.png?size=1024";
static CURRENT: Mutex<Option<Companion>> = Mutex::new(None);
static CLOSED: AtomicBool = AtomicBool::new(false);
static ENGLISH: AtomicBool = AtomicBool::new(false);
pub(super) fn set_language(language: &str) { ENGLISH.store(language=="en", Ordering::Relaxed); }
static ACTIVITY: Mutex<Option<(String,String)>> = Mutex::new(None);

pub(super) fn custom_activity(details: &str, state: &str) {
    let clean=|s:&str| s.replace(['\r','\n']," ").chars().take(100).collect::<String>();
    if let Ok(mut slot)=ACTIVITY.lock() { *slot=Some((clean(details),clean(state))); }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase { Launcher, Shaders, Pipelines, Game }
impl Phase {
    fn text(self) -> (&'static str, &'static str) {
        if ENGLISH.load(Ordering::Relaxed) {
            return match self {
                Self::Launcher => ("In the Orla launcher", "Choosing the next chapter"),
                Self::Shaders => ("Preparing shaders", "Orla · translation in progress"),
                Self::Pipelines => ("Warming pipelines", "Orla · preparing the game"),
                Self::Game => ("In Leonida", "Playing via Orla"),
            };
        }
        match self {
            Self::Launcher => ("No launcher Orla", "Escolhendo o próximo capítulo"),
            Self::Shaders => ("Preparando shaders", "Orla · tradução em andamento"),
            Self::Pipelines => ("Aquecendo pipelines", "Orla · preparando o jogo"),
            Self::Game => ("Em Leonida", "Jogando via Orla"),
        }
    }
}

struct Companion { child: Child, job: usize, game: PathBuf, phase: Phase }
impl Drop for Companion {
    fn drop(&mut self) {
        // SAFETY: exclusively owned kill-on-close job. Only this companion
        // was assigned to it; never end any existing Discord/helper process.
        unsafe { CloseHandle(self.job as HANDLE); }
        let _ = self.child.wait();
    }
}

fn configured(original: &str, process_name: &str, phase: Phase) -> String {
    let (details, state) = phase.text();
    let mut text = super::choices::with_line(original, "processo", process_name);
    text = super::choices::with_line(&text, "detalhes", details);
    text=super::choices::with_line(&text, "estado", state);
    if phase==Phase::Game {
        if let Ok(activity)=ACTIVITY.lock() {
            if let Some((details,state))=activity.as_ref() {
                text=super::choices::with_line(&text,"detalhes",details);
                text=super::choices::with_line(&text,"estado",state);
            }
        }
    }
    text=super::choices::with_line(&text,"imagem",GAME_COVER);
    super::choices::with_line(&text,"texto_imagem","Grand Theft Auto VI")
}

fn spawn(game: &Path, phase: Phase) -> Result<Companion> {
    let source = game.parent().context("game path has no parent")?;
    let original = fs::read_to_string(source.join(CONFIG)).context("reading existing Rich Presence settings")?;
    anyhow::ensure!(super::choices::lines(&original).get("client_id").is_some_and(|id| id.parse::<u64>().is_ok()), "Rich Presence configuration has no valid client_id");
    let home = super::home()?.join("rich-presence");
    orla_core::ensure_outside_repo(&home)?;
    fs::create_dir_all(&home)?;
    fs::copy(source.join(HELPER), home.join(HELPER)).context("copying the existing companion")?;
    let exe = std::env::current_exe()?;
    let process = exe.file_stem().context("launcher has no process name")?.to_string_lossy();
    fs::write(home.join(CONFIG), configured(&original, &process, phase))?;
    let output = fs::OpenOptions::new().create(true).append(true).open(home.join("companion-output.log"))?;
    let mut child = Command::new(home.join(HELPER)).current_dir(&home)
        .creation_flags(super::CREATE_NO_WINDOW).stdin(Stdio::null())
        .stdout(output.try_clone()?).stderr(output).spawn()?;
    // A separate job from shader/game cancellation, automatically closed by
    // Windows if the launcher crashes. No orphan helper that keeps publishing.
    // SAFETY: default unnamed job, initialized structure and live child handle.
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let assigned = !job.is_null() && unsafe {
        SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), std::mem::size_of_val(&limits) as u32) != 0
            && AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) != 0
    };
    if !assigned {
        let error = std::io::Error::last_os_error();
        let _ = child.kill(); let _ = child.wait();
        if !job.is_null() { unsafe { CloseHandle(job); } }
        return Err(error).context("containing the Rich Presence companion");
    }
    let (details, _) = phase.text();
    tracing::info!(pid = child.id(), phase = details, path = %home.display(), "Orla Rich Presence companion started; Discord connection is handled by the companion");
    if std::env::var_os("ORLA_LAUNCH_ID").is_some() { println!("ORLA_PRESENCE companion_started {}",child.id()); }
    Ok(Companion { child, job: job as usize, game: game.into(), phase })
}

pub(super) fn update(c: &Choices, phase: Phase) {
    if CLOSED.load(Ordering::Acquire) { return; }
    let Ok(mut current) = CURRENT.lock() else { return; };
    if CLOSED.load(Ordering::Acquire) { return; }
    if !c.rich_presence { current.take(); return; }
    let game = Path::new(&c.exe);
    if let Some(running) = current.as_mut() {
        if running.game == game && running.phase == phase && matches!(running.child.try_wait(), Ok(None)) { return; }
    }
    current.take();
    if !game.is_file() { return; }
    if !game.parent().is_some_and(|p| p.join(HELPER).is_file() && p.join(CONFIG).is_file()) {
        if std::env::var_os("ORLA_LAUNCH_ID").is_some() { println!("ORLA_PRESENCE unavailable"); }
        tracing::info!("Orla Rich Presence: companion not found next to the selected game");
        return;
    }
    match spawn(game, phase) {
        Ok(child) => *current = Some(child),
        Err(error) => {
            if std::env::var_os("ORLA_LAUNCH_ID").is_some() { println!("ORLA_PRESENCE unavailable"); }
            tracing::warn!(%error, "Orla Rich Presence unavailable; launcher continues");
        }
    }
}

pub(super) fn stop() {
    CLOSED.store(true, Ordering::Release);
    if let Ok(mut current) = CURRENT.lock() { current.take(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retains_discord_identity_and_changes_only_process_and_activity() {
        let source = "# owner settings\nclient_id=123456\nprocesso=orla\ndetalhes=Old\nestado=Story\nimagem=cover\nbotao_url=https://discord.com/games/123456\n";
        let output = configured(source, "Orla", Phase::Shaders);
        let values = super::super::choices::lines(&output);
        assert_eq!(values["processo"], "Orla");
        assert_eq!(values["client_id"], "123456");
        assert_eq!(values["imagem"], GAME_COVER);
        assert_eq!(values["botao_url"], "https://discord.com/games/123456");
        assert_eq!(values["detalhes"], "Preparando shaders");
        assert_eq!(output.lines().filter(|l| l.starts_with("processo=")).count(), 1);
        assert!(source.contains("processo=orla"));
    }
}
