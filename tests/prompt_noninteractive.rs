//! `prompt` queries and diagnostics work without a terminal (`sparsh -c`, ssh remote commands):
//! structured output on stdout, diagnostics on stderr, no escape sequences, stable exit codes.
//! Positive profile/theme/module cases need the SDK config and run in tests/tty/prompt_noninteractive.py.
use std::fs;
use std::process::Command;

const VALID: &str =
    "struct SparshConfig {};\nfn configure() -> SparshConfig { return SparshConfig(); };\n";

fn sh(line: &str) -> (String, String, i32) {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir_all(home.path().join(".config/sparsh")).unwrap();
    fs::write(home.path().join(".config/sparsh/config.spar"), VALID).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_sparsh"))
        .current_dir(home.path())
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .env("XDG_CACHE_HOME", home.path().join(".cache"))
        .env("XDG_STATE_HOME", home.path().join(".local/state"))
        .env("XDG_DATA_HOME", home.path().join(".local/share"))
        .env_remove("NO_COLOR")
        .env_remove("SPARSH_SAFE")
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
fn doctor_and_status_are_records_on_stdout_without_escape_codes() {
    for (line, key) in [
        ("prompt doctor", "native configuration"),
        ("prompt status", "active backend"),
    ] {
        let (out, err, code) = sh(line);
        assert_eq!(code, 0, "{line}: {err}");
        assert!(out.contains(key), "{line}: {out}");
        assert!(
            !out.contains('\x1b') && !err.contains('\x1b'),
            "{line}: escape codes in non-tty output"
        );
        for row in out.lines().filter(|l| l.starts_with('{')) {
            serde_json::from_str::<serde_json::Value>(row)
                .unwrap_or_else(|e| panic!("{line}: {row}: {e}"));
        }
    }
}

#[test]
fn the_reply_is_data_that_a_pipeline_receives() {
    // A record, not drawn text: the data verbs see it (and say what they got).
    let (out, err, code) = sh("prompt status | collect()");
    assert_eq!((out.as_str(), code), ("", 1), "{err}");
    assert!(err.contains("got a record"), "{err}");
}

#[test]
fn explicit_encoder_sends_prompt_data_to_a_byte_command() {
    let (out, err, code) = sh("prompt status | to json | cat");
    assert_eq!(code, 0, "{err}");
    let value: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert!(value.get("active backend").is_some(), "{out}");

    let (out, err, code) = sh("prompt status | cat");
    assert_eq!(code, 2, "{err}");
    assert!(out.is_empty());
    assert!(err.contains("to FORMAT"), "{err}");

    let (out, err, code) = sh("prompt status | to json | sh -c 'exit 7'");
    assert_eq!(code, 7, "{err}");
    assert!(out.is_empty(), "{out}");
}

#[test]
fn help_goes_to_stdout() {
    for line in ["prompt", "prompt profile --help", "help prompt"] {
        let (out, err, code) = sh(line);
        assert_eq!(code, 0, "{line}: {err}");
        assert!(
            out.contains("usage") && out.contains("prompt"),
            "{line}: {out}"
        );
        assert!(!out.contains('\x1b'), "{line}");
    }
}

#[test]
fn missing_native_configuration_is_one_diagnostic_on_stderr_and_a_failure_status() {
    for line in [
        "prompt profile list",
        "prompt theme list",
        "prompt module list",
    ] {
        let (out, err, code) = sh(line);
        assert_eq!(out, "", "{line}");
        assert_eq!(code, 1, "{line}: {err}");
        assert!(
            err.contains("no native prompt configuration"),
            "{line}: {err}"
        );
    }
}

#[test]
fn terminal_only_operations_say_so_instead_of_doing_nothing() {
    for line in ["prompt profile preview x", "prompt theme preview x"] {
        let (out, err, code) = sh(line);
        assert_eq!((out.as_str(), code), ("", 2), "{line}: {err}");
        assert!(err.contains("interactive shell"), "{line}: {err}");
    }
}

#[test]
fn set_changes_and_keeps_the_prompt_so_it_works_without_a_terminal_and_save_is_gone() {
    for line in [
        "prompt set x",
        "prompt use x",
        "prompt theme set x",
        "prompt module disable git",
    ] {
        let (_, err, code) = sh(line);
        assert_eq!(code, 1, "{line}: {err}");
        assert!(
            err.contains("no native prompt configuration"),
            "{line}: {err}"
        );
    }
    for line in ["prompt save x", "prompt theme save x"] {
        let (_, err, code) = sh(line);
        assert_eq!(code, 1, "{line}: {err}");
        assert!(err.contains("`save` no longer exists"), "{line}: {err}");
    }
}

#[test]
fn prompt_inside_a_list_is_refused_explicitly() {
    for line in [
        "prompt status; echo after",
        "prompt status > /dev/null",
        "prompt status | cat",
    ] {
        let (out, err, code) = sh(line);
        assert_eq!((out.as_str(), code), ("", 2), "{line}");
        assert!(
            err.contains("prompt.whole-line") && err.contains("to FORMAT"),
            "{line}: {err}"
        );
    }
}

#[test]
fn unknown_subcommands_are_diagnostics_with_a_suggestion() {
    let (_, err, code) = sh("prompt profil list");
    assert_eq!(code, 1);
    assert!(err.contains("did you mean `profile`"), "{err}");
}
