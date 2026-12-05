//! `orla pipelines export|import`: a list of the pipelines this computer
//! knows, for another computer. The list holds keys, shader container hashes
//! and fixed-function state, never shaders. An import finds each shader in
//! the player's own game files by its hash.
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow};
use orla_hle::known_pipelines::list::{self as format, EXTENSION, Importer, List, MAX_FILE, Merged};
use walkdir::WalkDir;

use super::seed::INPUTS;

/// One line per list added: body hash, executable length and time, counts.
const RECEIPT_FILE: &str = "imported-lists.txt";
const RECEIPT_KEEP: usize = 64;
const GAME_EXE: &str = "game_scarlett_master.exe";
const PROGRESS_EVERY: Duration = Duration::from_millis(150);

/// The launcher's text for a refusal: `ORLA_PIPELINES_ERROR <code>`.
fn error_line(code: &str) -> String {
    format!("ORLA_PIPELINES_ERROR {code}")
}

/// Prints the refusal for the launcher, then returns it as an error.
fn fail(code: &str, error: impl Into<anyhow::Error>) -> anyhow::Error {
    println!("{}", error_line(code));
    error.into()
}

fn fail_list(error: format::ListError) -> anyhow::Error {
    fail(error.code(), error)
}

fn fail_io(error: impl Into<anyhow::Error>) -> anyhow::Error {
    fail("list_io", error)
}

/// The refusal code of a path that cannot be used, if there is one.
fn checked_target(file: &Path, import: bool) -> Result<(), &'static str> {
    let named = file.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION));
    if !file.is_absolute() || !named {
        return Err("list_path");
    }
    if import { checked_source(file) } else { checked_destination(file) }
}

fn checked_source(file: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(file) {
        Ok(meta) if meta.is_file() && meta.len() > MAX_FILE => Err("list_too_large"),
        Ok(meta) if meta.is_file() => Ok(()),
        _ => Err("list_missing"),
    }
}

fn checked_destination(file: &Path) -> Result<(), &'static str> {
    let parent_is_dir = file.parent().is_some_and(|p| fs::metadata(p).is_ok_and(|m| m.is_dir()));
    if !parent_is_dir {
        return Err("list_path");
    }
    match fs::symlink_metadata(file) {
        Ok(meta) if !meta.is_file() => Err("list_path"),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err("list_path"),
        _ => Ok(()),
    }
}

fn check(file: &Path, import: bool) -> Result<()> {
    checked_target(file, import).map_err(|code| fail(code, anyhow!("{code}: {}", file.display())))
}

/// Blake3 of the game executable, zeros when it cannot be read.
fn game_identity(game: Option<&Path>) -> [u8; 32] {
    let Some(file) = game.and_then(|g| fs::File::open(g.join(GAME_EXE)).ok()) else {
        return [0; 32];
    };
    let mut hasher = blake3::Hasher::new();
    match hasher.update_reader(file) {
        Ok(_) => *hasher.finalize().as_bytes(),
        Err(_) => [0; 32],
    }
}

/// Length and modification time (ns) of the game executable.
fn exe_meta(game: &Path) -> Option<(u64, u128)> {
    let meta = fs::metadata(game.join(GAME_EXE)).ok()?;
    let nanos = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    Some((meta.len(), nanos))
}

/// Writes `bytes` beside `file`, then renames it over `file`.
fn write_file(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut name: OsString = file.as_os_str().to_owned();
    name.push(".tmp");
    let tmp = PathBuf::from(name);
    let result = (|| {
        let mut out = fs::File::create(&tmp)?;
        out.write_all(bytes)?;
        out.sync_all()?;
        drop(out);
        fs::rename(&tmp, file)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

pub(crate) fn export(file: &Path, used_only: bool) -> Result<()> {
    check(file, false)?;
    let dir = super::folder()?;
    let cfg = orla_core::Config::load()?;
    let game = game_identity(cfg.game_dir.as_deref());
    let exported = format::export_list(&dir, game, used_only).map_err(fail_list)?;
    write_file(file, &exported.bytes).map_err(fail_io)?;
    let counts = [exported.entries, exported.used, exported.skipped_bad, exported.skipped_invalid, exported.bytes.len()];
    println!("{}", exported_line(counts));
    Ok(())
}

/// The launcher's text for a list written: entries, used, skipped_bad,
/// skipped_invalid and bytes, in that order.
fn exported_line([entries, used, skipped_bad, skipped_invalid, bytes]: [usize; 5]) -> String {
    format!("ORLA_PIPELINES_EXPORTED entries={entries} used={used} skipped_bad={skipped_bad} skipped_invalid={skipped_invalid} bytes={bytes}")
}

/// What the receipt of an earlier import of the same list holds.
#[derive(Debug, PartialEq, Eq)]
struct Counts {
    added: usize,
    known: usize,
    missing: usize,
    used: usize,
}

/// The counts of an import of the list `hash` made with an executable of
/// this length and time; lines that do not parse are ignored.
fn receipt_find(text: &str, hash: &str, exe: (u64, u128)) -> Option<Counts> {
    text.lines().find_map(|line| {
        let f: Vec<&str> = line.split_whitespace().collect();
        let [h, len, time, added, known, missing, used] = f[..] else { return None };
        if h != hash || len.parse::<u64>().ok()? != exe.0 || time.parse::<u128>().ok()? != exe.1 {
            return None;
        }
        Some(Counts {
            added: added.parse().ok()?,
            known: known.parse().ok()?,
            missing: missing.parse().ok()?,
            used: used.parse().ok()?,
        })
    })
}

/// `text` with the line of an earlier import of `hash` replaced by `line`.
fn receipt_with(text: &str, hash: &str, line: &str) -> String {
    let mut lines: Vec<&str> = text.lines().filter(|l| l.split_whitespace().next() != Some(hash)).collect();
    lines.push(line);
    let start = lines.len().saturating_sub(RECEIPT_KEEP);
    let mut out = lines[start..].join("\n");
    out.push('\n');
    out
}

fn write_receipt(dir: &Path, hash: &str, exe: (u64, u128), m: &Merged) -> std::io::Result<()> {
    let path = dir.join(RECEIPT_FILE);
    let before = fs::read_to_string(&path).unwrap_or_default();
    let line = format!("{hash} {} {} {} {} {} {}", exe.0, exe.1, m.added, m.known, m.missing, m.used);
    write_file(&path, receipt_with(&before, hash, &line).as_bytes())
}

fn hex(bytes: &[u8; 32]) -> String {
    blake3::Hash::from_bytes(*bytes).to_hex().to_string()
}

fn build_of(list_game: &[u8; 32], exe: &[u8; 32]) -> &'static str {
    if *list_game == [0; 32] || *exe == [0; 32] {
        "unknown"
    } else if list_game == exe {
        "same"
    } else {
        "other"
    }
}

fn print_imported(m: &Counts, build: &str, already: bool) {
    println!("{}", imported_line(m, build, already));
}

/// The launcher's text for a list added; total is always added + known + missing.
fn imported_line(m: &Counts, build: &str, already: bool) -> String {
    format!(
        "ORLA_PIPELINES_IMPORTED total={} added={} known={} missing={} used={} build={build} already={}",
        m.added + m.known + m.missing,
        m.added,
        m.known,
        m.missing,
        m.used,
        u8::from(already),
    )
}

pub(crate) fn import(file: &Path, once: bool, progress: bool) -> Result<()> {
    check(file, true)?;
    let bytes = fs::read(file).map_err(fail_io)?;
    let header = format::read_header(&bytes).map_err(fail_list)?;
    let cfg = orla_core::Config::load()?;
    let game = cfg.game_dir.as_deref().filter(|g| g.is_dir()).ok_or_else(|| fail("game_missing", anyhow!("no game folder is set")))?;
    let dir = super::folder()?;
    let body_hash = hex(&header.body_hash);
    let exe = exe_meta(game);
    if let (true, Some(exe)) = (once, exe) {
        let receipts = fs::read_to_string(dir.join(RECEIPT_FILE)).unwrap_or_default();
        if let Some(done) = receipt_find(&receipts, &body_hash, exe) {
            print_imported(&done, "unknown", true);
            return Ok(());
        }
    }
    let list = format::read_list(&bytes).map_err(fail_list)?;
    let merged = merge(&dir, game, &list, progress, &mut |_| {}).map_err(fail_io)?;
    let build = build_of(&list.header.game, &game_identity(Some(game)));
    if let Some(exe) = exe {
        write_receipt(&dir, &body_hash, exe, &merged).map_err(fail_io)?;
    }
    let counts = Counts { added: merged.added, known: merged.known, missing: merged.missing, used: merged.used };
    print_imported(&counts, build, false);
    Ok(())
}

/// Adds `list` to the catalogue in `dir`, finding its shaders in `game`.
fn merge(dir: &Path, game: &Path, list: &List, progress: bool, visit: &mut dyn FnMut(&Path)) -> Result<Merged> {
    let mut importer = Importer::open(dir, list).context("opening the pipeline catalogue")?;
    let mut meter = Meter::new(progress, game);
    if importer.missing() > 0 {
        search(game, &mut importer, &mut meter, visit)?;
    }
    importer.finish(list).context("writing the pipeline catalogue")
}

/// `PROGRESS import <done> <total>` lines, at most one every 150 ms.
struct Meter {
    on: bool,
    total: usize,
    done: usize,
    last: Option<Instant>,
}

impl Meter {
    fn new(on: bool, game: &Path) -> Meter {
        let total = if on { countable_files(game) } else { 0 };
        let meter = Meter { on, total, done: 0, last: None };
        meter.print();
        meter
    }

    fn print(&self) {
        if self.on {
            println!("{}", progress_line(self.done, self.total));
            let _ = std::io::stdout().flush();
        }
    }

    fn tick(&mut self) {
        self.done += 1;
        if self.on && self.last.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY) {
            self.last = Some(Instant::now());
            self.print();
        }
    }
}

/// The launcher's text for the files read so far out of `total`.
fn progress_line(done: usize, total: usize) -> String {
    format!("PROGRESS import {done} {total}")
}

/// The total of the `PROGRESS import` lines: exactly the files [`search`]
/// reads when nothing is found, so `done` never passes it.
fn countable_files(game: &Path) -> usize {
    seed_files(game).count() + walked_files(game).count()
}

/// The files the seed catalogue reads, read first and whatever their size.
fn seed_files(game: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    INPUTS.iter().map(move |name| game.join(name)).filter(|path| path.is_file())
}

/// The rest of the game folder: regular files up to the size `orla shaders`
/// reads, without the seed files at the top.
fn walked_files(game: &Path) -> impl Iterator<Item = walkdir::DirEntry> {
    WalkDir::new(game).into_iter().filter_map(Result::ok).filter(|entry| {
        let len = entry.metadata().ok().map(|m| m.len());
        walked(entry.depth(), entry.file_name(), entry.file_type().is_file(), len)
    })
}

/// Whether the walk reads a file: not a seed file at the top (the first
/// pass read it), and no larger than `orla shaders` reads.
fn walked(depth: usize, name: &std::ffi::OsStr, is_file: bool, len: Option<u64>) -> bool {
    let seed = depth == 1 && INPUTS.iter().any(|n| name.eq_ignore_ascii_case(n));
    is_file && !seed && len.is_some_and(|len| len <= crate::shader::MAX_FILE)
}

/// Offers the containers in the game's files to `importer`: the files the
/// seed catalogue reads first, then the rest of the game folder, until
/// nothing is missing.
fn search(game: &Path, importer: &mut Importer, meter: &mut Meter, visit: &mut dyn FnMut(&Path)) -> Result<()> {
    for path in seed_files(game) {
        if importer.missing() == 0 {
            return Ok(());
        }
        offer_file(&path, importer, meter, visit)?;
    }
    for entry in walked_files(game) {
        if importer.missing() == 0 {
            break;
        }
        offer_file(entry.path(), importer, meter, visit)?;
    }
    Ok(())
}

fn offer_file(path: &Path, importer: &mut Importer, meter: &mut Meter, visit: &mut dyn FnMut(&Path)) -> Result<()> {
    visit(path);
    if let Ok(data) = fs::read(path) {
        for source in crate::shader::sources(&data) {
            if let Some(container) = source.bytes() {
                importer.offer(&container)?;
            }
            if importer.missing() == 0 {
                break;
            }
        }
    }
    meter.tick();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn container(tag: u8) -> Vec<u8> {
        let mut bytes = vec![0; 48];
        bytes[..4].copy_from_slice(b"DXBC");
        bytes[4] = tag;
        bytes[20] = 1;
        bytes[24..28].copy_from_slice(&48u32.to_le_bytes());
        bytes[28] = 1;
        bytes[32] = 36;
        bytes[36..40].copy_from_slice(b"ACCC");
        bytes[40] = 4;
        bytes[46..48].copy_from_slice(&5u16.to_le_bytes());
        bytes
    }

    /// The record of a compute pipeline of `container`.
    fn compute(container: &[u8]) -> Vec<u8> {
        let hash = blake3::hash(container);
        let mut key = blake3::Hasher::new();
        key.update(b"compute");
        key.update(hash.to_hex()[..16].as_bytes());
        let key = key.finalize();
        let mut record = key.as_bytes()[..16].to_vec();
        record.extend([1, 5]);
        record.extend(hash.as_bytes());
        record.push(0);
        record
    }

    fn list_of(containers: &[Vec<u8>]) -> List {
        let entries: Vec<(bool, Vec<u8>)> = containers.iter().map(|c| (true, compute(c))).collect();
        format::read_list(&format::encode_list(&entries, [0; 32]).unwrap()).unwrap()
    }

    #[test]
    fn list_path_accepts_only_absolute_orlalist_regular_files() {
        let tmp = tempfile::tempdir().unwrap();
        let good = tmp.path().join("a.ORLALIST");
        fs::write(&good, b"x").unwrap();
        assert_eq!(checked_target(&good, true), Ok(()));
        assert_eq!(checked_target(Path::new("a.orlalist"), true), Err("list_path"));
        let text = tmp.path().join("a.txt");
        fs::write(&text, b"x").unwrap();
        assert_eq!(checked_target(&text, true), Err("list_path"));
        let dir = tmp.path().join("d.orlalist");
        fs::create_dir(&dir).unwrap();
        assert_eq!(checked_target(&dir, true), Err("list_missing"));
        assert_eq!(checked_target(&tmp.path().join("none.orlalist"), true), Err("list_missing"));
        let link = tmp.path().join("link.orlalist");
        if std::os::windows::fs::symlink_file(&good, &link).is_ok() {
            assert_eq!(checked_target(&link, true), Err("list_missing"));
        }
        let big = tmp.path().join("big.orlalist");
        fs::File::create(&big).unwrap().set_len(MAX_FILE + 1).unwrap();
        assert_eq!(checked_target(&big, true), Err("list_too_large"));
    }

    #[test]
    fn export_path_refuses_directories_and_missing_parents() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("d.orlalist");
        fs::create_dir(&dir).unwrap();
        assert_eq!(checked_target(&dir, false), Err("list_path"));
        assert_eq!(checked_target(&tmp.path().join("no").join("a.orlalist"), false), Err("list_path"));
        assert_eq!(checked_target(&tmp.path().join("new.orlalist"), false), Ok(()));
        assert_eq!(checked_target(&tmp.path().join("new.txt"), false), Err("list_path"));
    }

    #[test]
    fn written_list_replaces_the_target_and_leaves_no_temporary_file() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.orlalist");
        write_file(&file, b"one").unwrap();
        write_file(&file, b"two").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"two");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    #[test]
    fn containers_are_found_in_seed_inputs_before_the_rest_of_the_game_folder() {
        let (a, b, c) = (container(1), container(2), container(3));
        let game = tempfile::tempdir().unwrap();
        fs::write(game.path().join(INPUTS[0]), &a).unwrap();
        fs::create_dir(game.path().join("sub")).unwrap();
        fs::write(game.path().join("sub").join("other.bin"), &b).unwrap();
        let run = |wanted: &[Vec<u8>]| {
            let root = tempfile::tempdir().unwrap();
            let list = list_of(wanted);
            let mut seen = Vec::new();
            let merged = merge(root.path(), game.path(), &list, false, &mut |p| {
                seen.push(p.strip_prefix(game.path()).unwrap().to_owned());
            })
            .unwrap();
            (merged, seen)
        };
        let (merged, seen) = run(&[a.clone(), b, c]);
        assert_eq!((merged.added, merged.missing), (2, 1));
        assert_eq!(seen[0], Path::new(INPUTS[0]));
        assert_eq!(seen.len(), 2);
        let (merged, seen) = run(&[a]);
        assert_eq!(merged.added, 1);
        assert_eq!(seen, [PathBuf::from(INPUTS[0])]);
    }

    /// The same literal lines as the launcher's parser test
    /// (design/launcher-concepts/bridge.test.js, "pipeline list lines are
    /// the ones the engine prints"): a change on one side fails the other.
    #[test]
    fn lines_for_the_launcher_are_the_ones_it_parses() {
        let counts = |added, known, missing, used| Counts { added, known, missing, used };
        assert_eq!(
            imported_line(&counts(6, 3, 1, 4), "same", false),
            "ORLA_PIPELINES_IMPORTED total=10 added=6 known=3 missing=1 used=4 build=same already=0"
        );
        assert_eq!(
            imported_line(&counts(0, 7, 0, 2), "unknown", true),
            "ORLA_PIPELINES_IMPORTED total=7 added=0 known=7 missing=0 used=2 build=unknown already=1"
        );
        assert_eq!(
            exported_line([5, 2, 1, 0, 900]),
            "ORLA_PIPELINES_EXPORTED entries=5 used=2 skipped_bad=1 skipped_invalid=0 bytes=900"
        );
        assert_eq!(error_line("list_invalid"), "ORLA_PIPELINES_ERROR list_invalid");
        assert_eq!(progress_line(5, 9), "PROGRESS import 5 9");
    }

    /// Every code printed here or by the Aurora supervisor is one the
    /// launcher has a text for (LIST_ERRORS in engine.js, same order).
    #[test]
    fn every_refusal_code_is_one_the_launcher_knows() {
        use format::ListError;
        const LAUNCHER: [&str; 9] = [
            "list_invalid", "list_version", "list_too_large", "list_missing", "list_path", "list_empty", "list_io", "game_missing",
            "shipped_failed",
        ];
        // A new kind of list error must be added here.
        let code = |error: ListError| match error {
            ListError::Invalid(_) | ListError::Version(_) | ListError::TooLarge | ListError::Empty | ListError::Io(_) => error.code(),
        };
        let list = [ListError::Invalid("x"), ListError::Version(9), ListError::TooLarge, ListError::Empty, ListError::Io(std::io::Error::other("x"))];
        let printed: Vec<&str> = list.into_iter().map(code).chain(["list_path", "list_missing", "list_too_large", "game_missing", "list_io"]).collect();
        for code in printed {
            assert!(LAUNCHER.contains(&code), "{code}");
        }
    }

    #[test]
    fn progress_total_is_every_file_the_search_reads() {
        let game = tempfile::tempdir().unwrap();
        fs::write(game.path().join(INPUTS[0]), container(1)).unwrap();
        fs::write(game.path().join("top.bin"), b"no shader").unwrap();
        fs::create_dir(game.path().join("sub")).unwrap();
        fs::write(game.path().join("sub").join("other.bin"), container(2)).unwrap();
        fs::write(game.path().join("sub").join(INPUTS[1]), b"a seed name, deeper").unwrap();
        let root = tempfile::tempdir().unwrap();
        let mut seen = 0;
        let merged = merge(root.path(), game.path(), &list_of(&[container(9)]), false, &mut |_| seen += 1).unwrap();
        assert_eq!(merged.missing, 1);
        assert_eq!((seen, countable_files(game.path())), (4, 4));
    }

    #[test]
    fn a_seed_file_counts_once_whatever_its_size() {
        let name = std::ffi::OsStr::new(INPUTS[0]);
        let over = Some(crate::shader::MAX_FILE + 1);
        // The first pass reads it, so the walk never does, large or not.
        assert!(!walked(1, name, true, Some(10)));
        assert!(!walked(1, name, true, over));
        assert!(walked(2, name, true, Some(10)));
        assert!(!walked(1, std::ffi::OsStr::new("other.bin"), true, over));
        assert!(!walked(1, std::ffi::OsStr::new("other.bin"), false, Some(10)));
        assert!(!walked(1, std::ffi::OsStr::new("other.bin"), true, None));
        let game = tempfile::tempdir().unwrap();
        fs::write(game.path().join(INPUTS[0]), b"seed").unwrap();
        assert_eq!(seed_files(game.path()).count(), 1);
        assert_eq!(walked_files(game.path()).count(), 0);
    }

    #[test]
    fn receipt_skips_a_list_already_imported_for_the_same_game_files() {
        let text = "junk\nabc 10 20 1 2 3 4\nabc 10 20 1 2\nabc x 20 1 2 3 4\n";
        let found = receipt_find(text, "abc", (10, 20));
        assert_eq!(found, Some(Counts { added: 1, known: 2, missing: 3, used: 4 }));
        assert_eq!(receipt_find(text, "abc", (10, 21)), None);
        assert_eq!(receipt_find(text, "abd", (10, 20)), None);
        let next = receipt_with(text, "abc", "abc 10 21 0 0 0 0");
        assert!(next.contains("abc 10 21 0 0 0 0") && !next.contains("abc 10 20 1 2 3 4"));
    }

    #[test]
    fn game_identity_is_zero_without_the_executable() {
        let game = tempfile::tempdir().unwrap();
        assert_eq!(game_identity(Some(game.path())), [0; 32]);
        assert_eq!(game_identity(None), [0; 32]);
        fs::write(game.path().join(GAME_EXE), b"exe bytes").unwrap();
        assert_eq!(game_identity(Some(game.path())), *blake3::hash(b"exe bytes").as_bytes());
    }

    #[test]
    fn build_is_other_only_when_both_identities_are_known_and_differ() {
        assert_eq!(build_of(&[0; 32], &[1; 32]), "unknown");
        assert_eq!(build_of(&[1; 32], &[0; 32]), "unknown");
        assert_eq!(build_of(&[1; 32], &[1; 32]), "same");
        assert_eq!(build_of(&[1; 32], &[2; 32]), "other");
    }
}
