//! `orla pipelines` as the launcher reads it: a refused export or import
//! prints one `ORLA_PIPELINES_ERROR <code>` line and exits non-zero
//! (design/launcher-concepts/engine.js, listLine).
#![cfg(windows)]

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Output};

/// The engine with no `ORLA_*` settings of the caller, its user folder in `home`.
fn pipelines(home: &Path, action: &str, file: &OsStr) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_Orla"));
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().to_ascii_uppercase().starts_with("ORLA_") {
            cmd.env_remove(name);
        }
    }
    cmd.current_dir(home).env("ORLA_HOME", home);
    cmd.args(["pipelines", action, "--progress", "--file"]).arg(file);
    cmd.output().unwrap()
}

fn markers(output: &Output) -> Vec<String> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.starts_with("ORLA_PIPELINES_"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn refusals_print_their_marker_and_exit_non_zero() {
    let home = tempfile::tempdir().unwrap();
    let missing = home.path().join("none.orlalist");
    let nowhere = home.path().join("no-folder").join("out.orlalist");
    for (action, file, line) in [
        ("import", missing.as_os_str(), "ORLA_PIPELINES_ERROR list_missing"),
        ("import", OsStr::new("lists/a.orlalist"), "ORLA_PIPELINES_ERROR list_path"),
        ("export", nowhere.as_os_str(), "ORLA_PIPELINES_ERROR list_path"),
    ] {
        let output = pipelines(home.path(), action, file);
        assert!(!output.status.success(), "{output:?}");
        assert_eq!(markers(&output), [line], "{output:?}");
    }
    assert!(!nowhere.exists());
}
