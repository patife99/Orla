//! The pipeline list stages of an Aurora request: `export` and `import` run
//! `orla pipelines ...` as a supervised child, and the list included with the
//! package is added before a run, prepare or warm without ever stopping it.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};

/// File extension of a pipeline list.
const EXTENSION: &str = "orlalist";
const MAX_PATH_CHARS: usize = 1024;

/// A list path from a request: 1 to 1024 characters, no control characters,
/// absolute, with the `.orlalist` extension.
pub(super) fn checked_list(text: &str) -> Result<PathBuf> {
    let length = text.chars().count();
    ensure!((1..=MAX_PATH_CHARS).contains(&length), "the pipeline list path has an unsupported length");
    ensure!(!text.chars().any(char::is_control), "the pipeline list path has control characters");
    let path = PathBuf::from(text);
    ensure!(path.is_absolute(), "the pipeline list path must be absolute");
    let named = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION));
    ensure!(named, "the pipeline list must have the .{EXTENSION} extension");
    Ok(path)
}

/// What this supervisor prints when the included list could not be added.
const SHIPPED_FAILED: &str = "ORLA_PIPELINES_ERROR shipped_failed";

fn stage_line(action: &str) -> String {
    format!("ORLA_STAGE {action}")
}

/// Runs `orla pipelines <action>` on `list` as a supervised child.
pub(super) fn stage(action: &str, list: &Path, once: bool, env: &BTreeMap<String, (String, String)>, home: &Path) -> Result<()> {
    ensure!(matches!(action, "export" | "import"), "unknown pipeline list action");
    println!("{}", stage_line(action));
    std::io::stdout().flush()?;
    let mut cmd = super::base_command(env, home)?;
    cmd.args(["pipelines", action, "--progress", "--file"]).arg(list);
    if once {
        cmd.arg("--once");
    }
    super::supervised(action, cmd, |_| {})
}

/// Adds the list included with the package, once. A failure is reported
/// and never stops the launch.
pub(super) fn import_shipped(list: &Path, env: &BTreeMap<String, (String, String)>, home: &Path) {
    if let Err(error) = stage("import", list, true, env, home) {
        println!("{SHIPPED_FAILED}");
        tracing::warn!(%error, "included pipeline list skipped");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_list_takes_only_absolute_orlalist_paths() {
        assert!(checked_list("C:/lists/a.orlalist").is_ok());
        assert!(checked_list("C:\\lists\\a.OrlaList").is_ok());
        for bad in ["", "a.orlalist", "C:/a.txt", "C:/a", "C:/a\r.orlalist", "C:/\u{7}.orlalist"] {
            assert!(checked_list(bad).is_err(), "{bad:?}");
        }
        assert!(checked_list(&format!("C:/{}.orlalist", "a".repeat(1012))).is_ok());
        assert!(checked_list(&format!("C:/{}.orlalist", "a".repeat(1013))).is_err());
    }

    /// The same literal lines as the launcher's tests (bridge.test.js and
    /// pipeline-list.test.js in design/launcher-concepts).
    #[test]
    fn lines_for_the_launcher_are_the_ones_it_parses() {
        assert_eq!(stage_line("import"), "ORLA_STAGE import");
        assert_eq!(stage_line("export"), "ORLA_STAGE export");
        assert_eq!(SHIPPED_FAILED, "ORLA_PIPELINES_ERROR shipped_failed");
    }

    #[test]
    fn only_export_and_import_are_list_actions() {
        let env = BTreeMap::new();
        let home = std::env::temp_dir();
        assert!(stage("run", Path::new("C:/a.orlalist"), false, &env, &home).is_err());
    }
}
