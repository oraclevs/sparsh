//! Destructive-failure matrix for startup recovery. Every test runs the real
//! `sparsh` binary against a disposable HOME; the developer's own configuration
//! is never read or written.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A tiny valid configuration. The SDK package is deliberately not imported: a debug-build
/// compile of it takes minutes, and these tests are about recovery, not about the SDK.
const VALID: &str = "struct SparshConfig { aliases: List<Record> = []; };\nfunction configuration() -> SparshConfig { return SparshConfig(); };\n";

struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Self {
        Home(tempfile::tempdir().unwrap())
    }

    fn with_config(source: &str) -> Option<Self> {
        let home = Self::new();
        fs::create_dir_all(home.root()).unwrap();
        fs::write(home.source(), source).unwrap();
        Some(home)
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn root(&self) -> PathBuf {
        self.path().join(".config/sparsh")
    }

    fn source(&self) -> PathBuf {
        self.root().join("config.spar")
    }

    fn compiled(&self) -> PathBuf {
        self.path().join(".cache/sparsh/.compiled")
    }

    fn state(&self) -> PathBuf {
        self.path().join(".local/state/sparsh")
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sparsh"));
        command
            .current_dir(self.path())
            .env("HOME", self.path())
            .env("XDG_CONFIG_HOME", self.path().join(".config"))
            .env("XDG_CACHE_HOME", self.path().join(".cache"))
            .env("XDG_DATA_HOME", self.path().join(".local/share"))
            .env_remove("SPARSH_SAFE")
            .env_remove("NO_COLOR");
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    fn sh(&self, line: &str) -> (String, String, i32) {
        let output = self.run(&["-c", line]);
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
            output.status.code().unwrap_or(-1),
        )
    }

    fn generations(&self) -> Vec<u64> {
        let mut seqs = fs::read_dir(self.compiled())
            .map(|entries| {
                entries
                    .flatten()
                    .filter_map(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        name.strip_prefix("gen-")?
                            .strip_suffix(".bin")?
                            .parse::<u64>()
                            .ok()
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        seqs.sort();
        seqs
    }
}

fn age_all(dir: &Path) {
    let aged = std::time::SystemTime::now() - std::time::Duration::from_secs(300);
    for entry in fs::read_dir(dir).unwrap().flatten() {
        if entry.path().is_file() {
            fs::File::options()
                .write(true)
                .open(entry.path())
                .unwrap()
                .set_modified(aged)
                .unwrap();
        }
    }
}

#[test]
fn missing_configuration_still_runs_commands() {
    let home = Home::new();
    let (out, err, status) = home.sh("echo hi");
    assert_eq!((out.as_str(), status), ("hi\n", 0), "{err}");
}

#[test]
fn invalid_syntax_degrades_to_defaults_and_keeps_stdout_clean() {
    let home = Home::new();
    fs::create_dir_all(home.root()).unwrap();
    fs::write(home.source(), "this is not spar {{{\n").unwrap();
    let (out, err, status) = home.sh("echo hi");
    assert_eq!((out.as_str(), status), ("hi\n", 0));
    assert!(
        err.contains("built-in defaults") && err.contains("--safe"),
        "{err}"
    );
}

#[test]
fn safe_mode_never_reads_the_configuration() {
    let home = Home::new();
    fs::create_dir_all(home.root()).unwrap();
    fs::write(home.source(), "this is not spar {{{\n").unwrap();
    let output = home.run(&["--safe", "-c", "echo hi"]);
    let err = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.stdout, b"hi\n");
    assert!(
        err.contains("safe mode") && !err.contains("error[parse]"),
        "{err}"
    );
    // The flag and the environment variable are equivalent, and `--no-config` is an alias.
    assert!(
        String::from_utf8_lossy(&home.run(&["--no-config", "-c", "true"]).stderr)
            .contains("safe mode")
    );
    let env = home
        .command()
        .env("SPARSH_SAFE", "1")
        .args(["-c", "true"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&env.stderr).contains("safe mode"));
    assert!(
        !home.compiled().exists(),
        "safe mode writes no compiled artifacts"
    );
}

#[test]
fn safe_mode_runs_core_commands_and_absolute_paths_with_an_empty_path() {
    let home = Home::new();
    let output = home
        .command()
        .env("PATH", "")
        .args(["--safe", "-c", "cd /tmp; pwd; /bin/echo absolute"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "/tmp\nabsolute\n");
    let output = home
        .command()
        .env("PATH", "")
        .args([
            "--safe",
            "-c",
            "path append /usr/bin; export CHECK=1; echo $CHECK",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn disable_switch_persists_across_starts_until_enabled() {
    let Some(home) = Home::with_config(VALID) else {
        return;
    };
    assert!(home.sh("config disable").0.contains("disabled"));
    let before = home.generations();
    fs::write(home.source(), format!("{VALID}// changed while disabled\n")).unwrap();
    let (out, err, _) = home.sh("config status");
    assert!(out.contains("\"configuration disabled\""), "{out}");
    assert!(err.contains("config enable"), "{err}");
    assert_eq!(
        home.generations(),
        before,
        "a disabled start must not compile the config"
    );
    assert!(home.sh("config enable").0.contains("enabled"));
    let (out, _, _) = home.sh("config status");
    assert!(out.contains("\"loaded\""), "{out}");
}

#[test]
fn three_generations_are_kept_and_rollback_is_sticky_until_reload() {
    let Some(home) = Home::with_config(VALID) else {
        return;
    };
    assert_eq!(home.sh("true").2, 0);
    assert_eq!(home.generations(), vec![1]);
    for round in 2..=5 {
        fs::write(home.source(), format!("{VALID}// edit {round}\n")).unwrap();
        age_all(&home.compiled());
        let (_, err, status) = home.sh("reload");
        assert_eq!(status, 0, "{err}");
    }
    assert_eq!(home.generations(), vec![3, 4, 5]);
    let (out, _, status) = home.sh("config generations");
    assert_eq!(status, 0);
    assert_eq!(out.lines().count(), 3, "{out}");

    let (out, err, status) = home.sh("config rollback");
    assert_eq!(status, 0, "{err}");
    assert!(out.contains("generation 4"), "{out}");
    // The edit that produced generation 5 is still on disk; the next start loads 4.
    assert!(fs::read_to_string(home.source())
        .unwrap()
        .contains("edit 5"));
    let (out, _, _) = home.sh("config status");
    assert!(
        out.contains("\"active generation\"") && out.contains("\"4\""),
        "{out}"
    );
    assert!(
        out.contains("hit"),
        "a rolled-back start loads the stored generation: {out}"
    );
    let (out, err, status) = home.sh("config rollback 99");
    assert_eq!(status, 1, "{out} {err}");
    assert!(err.contains("does not exist"), "{err}");
}

#[test]
fn corrupt_active_manifest_and_broken_source_fall_back_to_a_retained_generation() {
    let Some(home) = Home::with_config(VALID) else {
        return;
    };
    home.sh("true");
    fs::write(home.source(), format!("{VALID}// second\n")).unwrap();
    assert_eq!(home.sh("reload").2, 0);
    assert_eq!(home.generations(), vec![1, 2]);
    fs::write(home.source(), "broken {{{\n").unwrap();
    fs::write(home.compiled().join("manifest.bin"), b"garbage").unwrap();
    let (out, err, status) = home.sh("echo alive");
    assert_eq!((out.as_str(), status), ("alive\n", 0), "{err}");
    assert!(err.contains("running retained generation 2"), "{err}");
}

#[test]
fn every_generation_unusable_still_reaches_a_working_shell() {
    let Some(home) = Home::with_config(VALID) else {
        return;
    };
    home.sh("true");
    for entry in fs::read_dir(home.compiled()).unwrap().flatten() {
        if entry.file_name().to_string_lossy().ends_with(".bin") {
            fs::write(entry.path(), b"garbage").unwrap();
        }
    }
    fs::write(home.source(), "broken {{{\n").unwrap();
    let (out, err, status) = home.sh("echo alive");
    assert_eq!((out.as_str(), status), ("alive\n", 0), "{err}");
    assert!(err.contains("built-in defaults"), "{err}");
}

#[test]
fn a_start_that_died_loading_configuration_is_bypassed_once() {
    let Some(home) = Home::with_config(VALID) else {
        return;
    };
    home.sh("true");
    fs::create_dir_all(home.state().join(".boot")).unwrap();
    fs::write(home.state().join(".boot/4194300"), b"").unwrap();
    let (_, err, status) = home.sh("echo first");
    assert_eq!(status, 0);
    assert!(
        err.contains("never finished loading configuration"),
        "{err}"
    );
    let (_, err, _) = home.sh("echo second");
    assert!(
        !err.contains("never finished"),
        "only one start is bypassed: {err}"
    );
    assert!(
        fs::read_dir(home.state().join(".boot"))
            .unwrap()
            .next()
            .is_none(),
        "no guard files leak"
    );
}

#[test]
fn doctor_reports_without_loading_user_code_in_safe_mode() {
    let home = Home::new();
    fs::create_dir_all(home.root()).unwrap();
    fs::write(home.source(), "broken {{{\n").unwrap();
    let output = home.run(&["--safe", "-c", "config doctor"]);
    let out = String::from_utf8_lossy(&output.stdout);
    assert!(
        out.contains("skipped: running it would load user code"),
        "{out}"
    );
    let output = home.run(&["--safe", "-c", "config doctor --compile"]);
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("\"source compiles\",\"ok\":false"),
        "compile check reports the failure"
    );
}

#[test]
fn config_works_inside_a_command_list_through_the_text_fallback() {
    let home = Home::new();
    let (out, _, status) = home.sh("true; config status");
    assert_eq!(status, 0);
    assert!(out.contains("configuration:"), "{out}");
}

#[test]
fn an_incompatible_runtime_version_is_rebuilt_or_skipped_never_loaded() {
    let Some(home) = Home::with_config(VALID) else {
        return;
    };
    home.sh("true");
    // Flip the compatibility digest (bytes 44..76 of every envelope): what a different build writes.
    for entry in fs::read_dir(home.compiled()).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "bin") {
            let mut bytes = fs::read(&path).unwrap();
            bytes[44..76].fill(0xAB);
            fs::write(&path, bytes).unwrap();
        }
    }
    let (out, err, status) = home.sh("config generations");
    assert_eq!(status, 0, "{err}");
    // The next start recompiled from source (valid again) instead of trusting the old bytes.
    assert!(out.contains("\"valid\":true"), "{out}");
    // With broken source too there is nothing to fall back to, and the shell still works.
    for entry in fs::read_dir(home.compiled()).unwrap().flatten() {
        if entry.path().extension().is_some_and(|e| e == "bin") {
            let mut bytes = fs::read(entry.path()).unwrap();
            bytes[44..76].fill(0xAB);
            fs::write(entry.path(), bytes).unwrap();
        }
    }
    fs::write(home.source(), "broken {{{\n").unwrap();
    let (out, err, status) = home.sh("echo alive");
    assert_eq!((out.as_str(), status), ("alive\n", 0), "{err}");
    assert!(err.contains("built-in defaults"), "{err}");
}

#[test]
fn concurrent_reloads_leave_a_valid_active_generation() {
    let Some(home) = Home::with_config(VALID) else {
        return;
    };
    home.sh("true");
    let children: Vec<_> = (0..6)
        .map(|round| {
            fs::write(home.source(), format!("{VALID}// racer {round}\n")).unwrap();
            home.command()
                .args(["-c", "reload"])
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let (out, err, status) = home.sh("config generations");
    assert_eq!(status, 0, "{err}");
    let rows: Vec<&str> = out.lines().collect();
    assert!(
        rows.len() <= 4,
        "at most the active plus the retained ones: {out}"
    );
    assert!(
        rows.iter()
            .filter(|r| r.contains("\"active\":true"))
            .count()
            == 1,
        "{out}"
    );
    assert!(rows.iter().all(|r| r.contains("\"valid\":true")), "{out}");
}

#[test]
fn leftover_temp_and_truncated_generation_files_do_not_break_a_start() {
    let Some(home) = Home::with_config(VALID) else {
        return;
    };
    home.sh("true");
    fs::write(home.compiled().join(".manifest.bin.99999.0.tmp"), b"half").unwrap();
    fs::write(home.compiled().join("gen-00000042.bin"), b"trunc").unwrap();
    let (_, err, status) = home.sh("echo fine");
    assert_eq!(status, 0, "{err}");
    let (out, _, _) = home.sh("config generations");
    assert!(
        out.contains("\"generation\":42") && out.contains("\"valid\":false"),
        "the damaged file is reported, not trusted: {out}"
    );
    let (_, _, status) = home.sh("config rollback 42");
    assert_eq!(status, 1, "a damaged generation is never activated");
}

#[test]
fn an_unwritable_store_rejects_reload_but_keeps_the_shell_usable() {
    let Some(home) = Home::with_config(VALID) else {
        return;
    };
    home.sh("true");
    // A directory squatting on the lock file makes every publish fail, like a full or read-only disk.
    fs::remove_file(home.compiled().join(".lock")).unwrap();
    fs::create_dir(home.compiled().join(".lock")).unwrap();
    fs::write(home.source(), format!("{VALID}// changed\n")).unwrap();
    let (_, err, status) = home.sh("reload");
    assert_eq!(status, 1, "{err}");
    assert!(err.contains("could not publish"), "{err}");
    assert!(err.contains("compiled config not saved"), "{err}");
    assert_eq!(
        home.generations(),
        vec![1],
        "the previous generation is untouched"
    );
    let (out, _, status) = home.sh("echo works");
    assert_eq!((out.as_str(), status), ("works\n", 0));
}

#[test]
fn a_missing_package_or_a_bad_export_reports_and_degrades() {
    for (label, source) in [
        (
            "missing package",
            "use pkg no-such-package::{ thing };\nfunction configuration() -> int { return 1; };\n",
        ),
        (
            "bad export",
            "import { nope } from \"missing-file.spar\";\n",
        ),
    ] {
        let Some(home) = Home::with_config(source) else {
            return;
        };
        let (out, err, status) = home.sh("echo alive");
        assert_eq!((out.as_str(), status), ("alive\n", 0), "{label}: {err}");
        assert!(err.contains("built-in defaults"), "{label}: {err}");
        let (_, _, safe) = home.sh("config status");
        assert_eq!(safe, 0, "{label}: config still works to repair it");
    }
}
