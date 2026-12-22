//! Builtin output as data: scripts and pipes get plain text or JSON (never borders or
//! colors), and builtins feed `|` pipelines without a terminal. Disposable HOME throughout.
use std::process::Command;

fn run(home: &std::path::Path, line: &str) -> (String, String, i32) {
    let output = Command::new(env!("CARGO_BIN_EXE_sparsh"))
        .current_dir(home)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env_remove("NO_COLOR")
        .args(["-c", line])
        .output()
        .unwrap();
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code().unwrap_or(-1),
    )
}

#[test]
fn help_for_a_script_is_plain_text_without_escape_codes() {
    let home = tempfile::tempdir().unwrap();
    for name in [
        "config",
        "abbr",
        "completions",
        "theme",
        "cd",
        "history",
        "jobs",
    ] {
        let (out, _, status) = run(home.path(), &format!("help {name}"));
        assert_eq!(status, 0, "{name}");
        assert!(
            out.contains("usage") && out.contains("examples"),
            "{name}: {out}"
        );
        assert!(
            !out.contains('\x1b') && !out.contains('│') && !out.contains('╭'),
            "{name}: {out}"
        );
    }
}

#[test]
fn a_help_page_is_a_record_a_pipeline_can_encode() {
    let home = tempfile::tempdir().unwrap();
    let (out, err, status) = run(home.path(), "help abbr | to json");
    assert_eq!(status, 0, "{err}");
    let json: serde_json::Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
    assert_eq!(json["name"], "abbr");
    assert!(json["usage"].as_array().unwrap().len() >= 5);
    assert!(json["options"]
        .as_array()
        .unwrap()
        .iter()
        .any(|o| o["form"] == "list"));
}

#[test]
fn builtin_tables_are_json_lines_in_scripts_and_text_for_external_pipes() {
    let home = tempfile::tempdir().unwrap();
    let (_, _, status) = run(home.path(), "abbr add gs 'git status'");
    assert_eq!(status, 0);
    // `|` keeps the typed rows; the closure names its parameter `entry`.
    let (out, err, status) = run(
        home.path(),
        "abbr | where(predicate: |entry| entry.name == \"gs\")",
    );
    assert_eq!(status, 0, "{err}");
    let row: serde_json::Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert_eq!(row["expansion"], "git status");
    assert_eq!(out.lines().count(), 1);
    // `|` hands an external program the plain text builtin output, no borders or colors.
    let (out, _, _) = run(home.path(), "abbr | cat");
    assert!(out.contains("gs") && out.contains("git status"), "{out}");
    assert!(!out.contains('\x1b') && !out.contains('│'), "{out}");
}

#[test]
fn scalar_and_record_sources_encode_and_errors_are_typed() {
    let home = tempfile::tempdir().unwrap();
    let (out, _, status) = run(home.path(), "pwd | to json");
    assert_eq!(status, 0);
    assert!(
        out.trim().starts_with('"')
            && out.contains(home.path().file_name().unwrap().to_str().unwrap()),
        "{out}"
    );
    let (out, _, _) = run(home.path(), "type echo | to json");
    let json: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(json["kind"], "builtin");
    // A typed diagnostic: code, message and help on stderr; status 1; stdout stays empty.
    let (out, err, status) = run(home.path(), "config rollback 99");
    assert_eq!((out.as_str(), status), ("", 1));
    assert!(
        err.contains("error[config.rollback]") && err.contains("help:"),
        "{err}"
    );
}
