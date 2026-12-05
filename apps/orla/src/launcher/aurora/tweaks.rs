//! What Aurora adds over its own choices: how far the title draws detail, and the player's own switches.

use anyhow::{Result, bail, ensure};

/// `ORLA_LOD_SCALE`, `ORLA_SMALL_CULL` and `ORLA_VEHICLE_LOD_BIAS` are read by
/// `orla-loader` (`detail.rs`), which accepts 0.05..=1, 0.25..=16 and -2..=4.
pub(super) const DRAW_REDUCED: &[(&str, &str)] = &[("ORLA_LOD_SCALE", "0.70"), ("ORLA_SMALL_CULL", "2.0")];
pub(super) const DRAW_MINIMAL: &[(&str, &str)] = &[("ORLA_LOD_SCALE", "0.35"), ("ORLA_SMALL_CULL", "2.5"), ("ORLA_VEHICLE_LOD_BIAS", "0.5")];

const MAX_TEXT: usize = 1000;
const MAX_PAIRS: usize = 32;
const MAX_NAME: usize = 64;
const MAX_VALUE: usize = 200;

/// Names Aurora or the job environment set after the player's text, and names
/// whose value reaches a file, a folder or a program.
const DENIED_NAMES: &[&str] = &[
    "ORLA_HOME", "ORLA_LAUNCH_ID", "ORLA_LANGUAGE", "ORLA_ENGINE", "ORLA_GAME_ROOT", "ORLA_GAME_DIR", "ORLA_PARENT_SESSION",
    "ORLA_CONFIG", "ORLA_CACHE_DIR", "ORLA_DATA_DIR", "ORLA_D3D12_ADAPTER",
    "ORLA_FIDELITYFX_DIR", "ORLA_STREAMLINE_DIR", "ORLA_DLSS", "ORLA_DLSS_FRAMEGEN",
    "ORLA_LOG", "ORLA_LOG_FILE", "ORLA_SAVE_PROFILE",
    "ORLA_OVERLAY", "ORLA_PANEL", "ORLA_STARTUP_CARD", "ORLA_OUTPUT",
    "ORLA_TEXTURE_NO_WAIT", "ORLA_MOTION_BLUR", "ORLA_TEXTURE_STORE", "ORLA_MEMORY_MAX", "ORLA_PRESENT_SMOOTH",
    "ORLA_THIN_SPLIT", "ORLA_STATS_LOG", "ORLA_HOT",
    "ORLA_WARMUP", "ORLA_WARM_WORKERS", "ORLA_WARMUP_TARGET", "ORLA_WARM_STOP_FILE", "ORLA_WARM_SOURCE_CATALOGUE", "ORLA_WARM_DISCOVER", "ORLA_WARM_TRUST_OLD",
    "ORLA_COMMUNITY_LOGO",
    "ORLA_AUDIO_CAPTURE", "ORLA_BCPACK_CASES", "ORLA_BCPACK_TABLES", "ORLA_CAPTURE", "ORLA_DISPLAY_PROFILE_TEST_IMAGE", "ORLA_DSTORAGE_LOG",
    "ORLA_DXIL", "ORLA_EMIT_DUMP", "ORLA_LAUNCHER_SHOTS", "ORLA_LIGHT_PROBE", "ORLA_MEMORY_DUMP", "ORLA_OVERLAY_SHOTS", "ORLA_PC_DXC",
    "ORLA_PIPELINE_BOOK", "ORLA_POP_FOLDER", "ORLA_RECORD", "ORLA_REC_FOLDER", "ORLA_SAVE_CHILD",
    "ORLA_SHADER_CENSUS", "ORLA_SHADER_SAVE", "ORLA_WRITE_SITES", "ORLA_XMA_REFERENCE", "ORLA_XMA_STREAMS",
    "ORLA_CONSOLE_DXC", "ORLA_FAULT_BOOK", "ORLA_FAULT_BOOK_AT", "ORLA_TRAP_LOG", "ORLA_SAVE_OP",
    "ORLA_TIMELINE", "ORLA_TIMELINE_AT", "ORLA_TIMELINE_FRAMES", "ORLA_BENCH", "ORLA_RELAUNCHED_FROM",
];

const DENIED_PREFIXES: &[&str] = &["ORLA_KEY_", "ORLA_TEST_", "ORLA_BACKGROUND_", "ORLA_CONTINUE", "ORLA_WARM"];

/// A safety net for names added later: any word of the name after `ORLA_`.
const DENIED_WORDS: &[&str] = &[
    "DIR", "DIRS", "FILE", "FILES", "PATH", "PATHS", "ROOT", "HOME", "EXE", "DLL", "DXC", "DXIL",
    "DUMP", "CAPTURE", "SHOT", "SHOTS", "FOLDER", "RECORD", "REC", "CENSUS", "SAVE", "LOG", "STORE",
    "CONFIG", "ENGINE", "SESSION", "CATALOGUE", "PROFILE", "PROBE", "BOOK", "SITES", "REFERENCE", "STREAMS", "TABLES", "CASES", "IMAGE", "CHILD",
];

/// The switches behind a draw distance choice ("" and "console" set nothing).
pub(super) fn draw_pairs(choice: &str) -> Result<&'static [(&'static str, &'static str)]> {
    match choice {
        "" | "console" => Ok(&[]),
        "reduced" => Ok(DRAW_REDUCED),
        "minimal" => Ok(DRAW_MINIMAL),
        _ => bail!("unsupported draw distance"),
    }
}

/// The player's `NAME=value;NAME=value` text, checked, in the order typed.
pub(super) fn checked_extra(text: &str) -> Result<Vec<(String, String)>> {
    ensure!(text.chars().count() <= MAX_TEXT, "extra switches are longer than {MAX_TEXT} characters");
    ensure!(!text.chars().any(char::is_control), "extra switches contain a control character");
    let mut pairs: Vec<(String, String)> = Vec::new();
    for part in text.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let (name, value) = part.split_once('=').map(|(n, v)| (n.trim(), v.trim()))
            .ok_or_else(|| anyhow::anyhow!("extra switch `{part}` needs NAME=value"))?;
        check_name(name)?;
        check_value(name, value)?;
        ensure!(!pairs.iter().any(|(n, _)| n == name), "extra switch {name} is given twice");
        pairs.push((name.to_owned(), value.to_owned()));
        ensure!(pairs.len() <= MAX_PAIRS, "more than {MAX_PAIRS} extra switches");
    }
    Ok(pairs)
}

fn check_name(name: &str) -> Result<()> {
    ensure!(name.len() <= MAX_NAME, "extra switch name is longer than {MAX_NAME} characters");
    let rest = name.strip_prefix("ORLA_").unwrap_or("");
    ensure!(
        !rest.is_empty() && rest.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'),
        "extra switch name `{name}` must be ORLA_ followed by capitals, digits and underscores"
    );
    let denied = DENIED_NAMES.contains(&name)
        || DENIED_PREFIXES.iter().any(|p| name.starts_with(p))
        || rest.split('_').any(|w| DENIED_WORDS.contains(&w));
    ensure!(!denied, "extra switch {name} is not accepted: it names a file, a folder or a program, or Aurora sets it itself");
    Ok(())
}

fn check_value(name: &str, value: &str) -> Result<()> {
    ensure!(!value.is_empty(), "extra switch {name} has no value");
    ensure!(value.len() <= MAX_VALUE, "extra switch {name} has a value longer than {MAX_VALUE} characters");
    let chars: Vec<char> = value.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let plain = c.is_ascii_alphanumeric() || matches!(c, '_' | ',' | '+' | '-' | '=');
        let dot = c == '.'
            && i > 0 && chars[i - 1].is_ascii_digit()
            && chars.get(i + 1).is_some_and(char::is_ascii_digit);
        ensure!(plain || dot, "extra switch {name} has a value with a character that is not accepted");
    }
    Ok(())
}

/// `NAME=value` pairs joined by `;`, the draw distance first so the player's own win.
pub(super) fn extra_text(draw: &[(&str, &str)], extra: &[(String, String)]) -> String {
    let drawn = draw.iter().map(|(n, v)| format!("{n}={v}"));
    let typed = extra.iter().map(|(n, v)| format!("{n}={v}"));
    drawn.chain(typed).collect::<Vec<_>>().join(";")
}

#[cfg(test)]
mod aurora_tweaks_tests {
    use super::*;
    use crate::launcher::Choices;

    fn pair(n: &str, v: &str) -> (String, String) { (n.to_owned(), v.to_owned()) }

    #[test]
    fn console_draws_as_the_title_does() {
        assert!(draw_pairs("").unwrap().is_empty());
        assert!(draw_pairs("console").unwrap().is_empty());
    }

    #[test]
    fn reduced_and_minimal_set_their_values() {
        assert_eq!(draw_pairs("reduced").unwrap(), &[("ORLA_LOD_SCALE", "0.70"), ("ORLA_SMALL_CULL", "2.0")]);
        assert_eq!(draw_pairs("minimal").unwrap(), &[("ORLA_LOD_SCALE", "0.35"), ("ORLA_SMALL_CULL", "2.5"), ("ORLA_VEHICLE_LOD_BIAS", "0.5")]);
    }

    #[test]
    fn an_unknown_draw_distance_is_refused() {
        assert!(draw_pairs("far").is_err());
        assert!(draw_pairs("Console").is_err());
    }

    #[test]
    fn extra_switches_take_spaces_and_empty_parts() {
        let got = checked_extra(" ORLA_A=1 ; ;ORLA_B = 0.5 ").unwrap();
        assert_eq!(got, vec![pair("ORLA_A", "1"), pair("ORLA_B", "0.5")]);
        assert!(checked_extra("").unwrap().is_empty());
        assert!(checked_extra(" ; ;").unwrap().is_empty());
    }

    #[test]
    fn extra_values_keep_numbers_lists_and_settings() {
        for text in [
            "ORLA_TITLE_QUALITY=waterQuality=2,decalQuality=1",
            "ORLA_VEHICLE_LOD_BIAS=-1.5",
            "ORLA_LEAVE_OUT=51e19585b4753814",
            "ORLA_WAVE32_RELAX=1",
            "ORLA_COUNTED_LOOPS=1",
            "ORLA_TEXTURE_AWAY_MS=3000;ORLA_THIN_THREADS=8",
            "ORLA_COMMIT_BACKOFF=0",
            "ORLA_VIEW_SLOT_WATCH=1;ORLA_VIEW_SLOT_HOLD=3",
            "ORLA_TITLE_PRIORITY_MAX=-1",
        ] {
            let got = checked_extra(text).unwrap();
            assert_eq!(extra_text(&[], &got), text);
        }
    }

    #[test]
    fn extra_switches_refuse_paths_programs_and_managed_names() {
        let names = [
            "ORLA_LOG_FILE=x", "ORLA_PC_DXC=x", "ORLA_LIGHT_PROBE=x", "ORLA_CACHE_DIR=x", "ORLA_KEY_MENU=F1", "ORLA_TEST_A=1",
            "ORLA_PANEL=0", "ORLA_HOT=1", "ORLA_OUTPUT=1920x1080", "ORLA_WARM_WORKERS=4", "ORLA_NEW_DIR=x", "ORLA_CONSOLE_DXC=x",
            "ORLA_MEMORY_MAX=1", "ORLA_HOME=x", "ORLA_PIPELINE_LIST_FILE=x",
        ];
        let values = [
            r"ORLA_A=C:\x", "ORLA_A=a/b", r"ORLA_A=..\x", "ORLA_A=x.exe", "ORLA_A=.5", "ORLA_A=%TEMP%", r#"ORLA_A="x""#, "ORLA_A=a b", "ORLA_A=1.",
        ];
        let format = ["orla_a=1", "ORLA_=1", "ORLA_A", "ORLA_A=", "ORLA_A=1;ORLA_A=2", "ORLA_A=1\nORLA_B=2"];
        for text in names.iter().chain(&values).chain(&format) {
            assert!(checked_extra(text).is_err(), "{text:?} was accepted");
        }
        let many = (0..33).map(|i| format!("ORLA_N{i}=1")).collect::<Vec<_>>().join(";");
        assert!(checked_extra(&many).is_err());
        assert!(checked_extra(&many[..many.rfind(';').unwrap()]).is_ok());
        assert!(checked_extra(&format!("ORLA_A={}", "1".repeat(995))).is_err());
        assert!(checked_extra(&"a".repeat(1001)).is_err());
        assert!(checked_extra(&format!("ORLA_A={}", "1".repeat(201))).is_err());
        assert!(checked_extra(&format!("ORLA_{}=1", "A".repeat(60))).is_err());
    }

    #[test]
    fn the_player_overrides_the_draw_distance() {
        let typed = checked_extra("ORLA_LOD_SCALE=0.9").unwrap();
        let c = Choices { extra: extra_text(DRAW_REDUCED, &typed), ..Choices::default() };
        let settings = c.settings(false);
        assert_eq!(settings.get("ORLA_LOD_SCALE").map(String::as_str), Some("0.9"));
        assert_eq!(settings.get("ORLA_SMALL_CULL").map(String::as_str), Some("2.0"));
    }

    #[test]
    fn switches_that_take_a_file_or_a_handle_are_refused_and_the_plain_ones_pass() {
        for name in ["ORLA_TIMELINE", "ORLA_TIMELINE_AT", "ORLA_TIMELINE_FRAMES", "ORLA_BENCH", "ORLA_RELAUNCHED_FROM"] {
            assert!(checked_extra(&format!("{name}=1")).is_err(), "{name} was accepted");
        }
        for text in [
            "ORLA_COMMIT_BACKOFF=0", "ORLA_TITLE_PRIORITY_MAX=1", "ORLA_VIEW_SLOT_WATCH=1", "ORLA_VIEW_SLOT_HOLD=2", "ORLA_COUNTED_LOOPS=1",
        ] {
            assert!(checked_extra(text).is_ok(), "{text} was refused");
        }
        assert!(checked_extra("ORLA_PIPELINE_LIST_FILE=1").is_err());
    }

    #[test]
    fn the_device_removal_switch_is_the_player_to_ask_for() {
        assert_eq!(checked_extra("ORLA_D3D12_DRED=faults").unwrap(), vec![pair("ORLA_D3D12_DRED", "faults")]);
        assert!(checked_extra(r"ORLA_D3D12_DRED=C:\x").is_err());
        assert!(checked_extra("ORLA_D3D12_DRED=faults.log").is_err());
        let typed = checked_extra("ORLA_D3D12_DRED=faults").unwrap();
        let release = Choices { extra: extra_text(&[], &typed), ..Choices::default() }.settings(false);
        assert_eq!(release.get("ORLA_D3D12_DRED").map(String::as_str), Some("faults"));
        let diagnostics = Choices { extra: extra_text(&[], &typed), fast: false, ..Choices::default() }.settings(true);
        assert_eq!(diagnostics.get("ORLA_D3D12_DRED").map(String::as_str), Some("faults"));
        let untouched = Choices { fast: false, ..Choices::default() }.settings(true);
        assert_eq!(untouched.get("ORLA_D3D12_DRED").map(String::as_str), Some("light"));
    }

    /// The quoted strings of one `const NAME: &[&str]` in this file's source.
    fn listed(name: &str) -> Vec<String> {
        let source = include_str!("tweaks.rs");
        let start = source.find(&format!("const {name}: &[&str]")).unwrap();
        let body = &source[start..start + source[start..].find("];").unwrap()];
        body.split('"').skip(1).step_by(2).map(str::to_owned).collect()
    }

    #[test]
    fn every_denied_name_is_refused_and_listed_once() {
        let mut seen = std::collections::BTreeSet::new();
        for name in listed("DENIED_NAMES") {
            assert!(seen.insert(name.clone()), "{name} is listed twice");
            assert!(checked_extra(&format!("{name}=1")).is_err(), "{name} was accepted");
        }
        assert!(listed("DENIED_PREFIXES").len() == 5 && listed("DENIED_WORDS").len() > 30);
    }
}
