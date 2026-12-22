//! Rollback must outlive the process that made it, say plainly how the running generation differs
//! from the source, and compiled-cache compatibility must follow the Spar runtime, not the file
//! timestamp of the executable. Real binary, disposable HOME.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

const VALID: &str =
    "struct SparshConfig {};\nfn configure() -> SparshConfig { return SparshConfig(); };\n";

struct Home(tempfile::TempDir);

impl Home {
    fn new(source: &str) -> Self {
        let home = Home(tempfile::tempdir().unwrap());
        fs::create_dir_all(home.root()).unwrap();
        home.write(source);
        home
    }

    fn root(&self) -> PathBuf {
        self.0.path().join(".config/sparsh")
    }

    fn compiled(&self) -> PathBuf {
        self.0.path().join(".cache/sparsh/.compiled")
    }

    fn write(&self, source: &str) {
        fs::write(self.root().join("config.spar"), source).unwrap();
    }

    fn command_with(&self, exe: &str) -> Command {
        let mut command = Command::new(exe);
        command
            .current_dir(self.0.path())
            .env("HOME", self.0.path())
            .env("XDG_CONFIG_HOME", self.0.path().join(".config"))
            .env("XDG_CACHE_HOME", self.0.path().join(".cache"))
            .env("XDG_STATE_HOME", self.0.path().join(".local/state"))
            .env("XDG_DATA_HOME", self.0.path().join(".local/share"))
            .env("NO_COLOR", "1")
            .env_remove("SPARSH_SAFE");
        command
    }

    fn command(&self) -> Command {
        self.command_with(env!("CARGO_BIN_EXE_sparsh"))
    }

    fn sh(&self, line: &str) -> (String, String, i32) {
        let output: Output = self.command().args(["-c", line]).output().unwrap();
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
            output.status.code().unwrap_or(-1),
        )
    }

    fn status_value(&self, property: &str) -> String {
        let (out, _, _) = self.sh("config status");
        out.lines()
            .find(|line| line.contains(&format!("\"{property}\"")))
            .and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .and_then(|row| row["value"].as_str().map(str::to_string))
            .unwrap_or_else(|| panic!("no `{property}` row in:\n{out}"))
    }
}

fn three_generations(home: &Home) {
    home.sh("true");
    for round in 2..=3 {
        home.write(&format!("{VALID}// edit {round}\n"));
        assert_eq!(home.sh("reload").2, 0);
    }
}

#[test]
fn rollback_survives_restarts_even_though_the_newer_source_is_broken() {
    let home = Home::new(VALID);
    three_generations(&home);
    home.write("this is not spar {{{\n");
    assert_eq!(home.sh("config rollback 1").2, 0);
    for _ in 0..3 {
        let (out, err, code) = home.sh("echo up");
        assert_eq!((out.as_str(), code), ("up\n", 0), "{err}");
        assert!(
            !err.contains("failed to load"),
            "the broken source must not be recompiled on start: {err}"
        );
    }
    assert_eq!(home.status_value("active generation"), "1");
    assert!(home.status_value("pinned (rolled back)").starts_with("yes"));
    assert!(home
        .status_value("source vs active")
        .starts_with("changed since generation 1"));
    assert_eq!(home.status_value("cache"), "hit");
    assert_eq!(home.status_value("state"), "loaded");
}

#[test]
fn reload_is_how_rollback_ends_and_a_broken_source_then_keeps_the_pin() {
    let home = Home::new(VALID);
    three_generations(&home);
    home.sh("config rollback 1");
    home.write("this is not spar {{{\n");
    let (_, err, code) = home.sh("reload");
    assert_ne!(
        code, 0,
        "a broken source must not replace the pinned generation: {err}"
    );
    assert_eq!(home.status_value("active generation"), "1");
    home.write(VALID);
    assert_eq!(home.sh("reload").2, 0);
    assert_eq!(home.status_value("pinned (rolled back)"), "no");
    assert!(home
        .status_value("source vs active")
        .starts_with("unchanged"));
}

#[test]
fn a_reload_that_hangs_leaves_status_pointing_at_the_changed_source() {
    let home = Home::new(VALID);
    home.sh("true");
    let infinite = "struct SparshConfig {};\nfn configure() -> SparshConfig { while true { } return SparshConfig(); };\n";
    home.write(infinite);
    let output = home
        .command()
        .env("SPARSH_CONFIG_TIMEOUT_SECS", "1")
        .args(["-c", "reload"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    // Starts still use generation 1; status says what is wrong with the source.
    assert_eq!(home.status_value("active generation"), "1");
    assert!(home.status_value("source vs active").starts_with("changed"));
}

#[test]
fn a_rebuilt_executable_with_the_same_runtime_keeps_every_generation() {
    let home = Home::new(VALID);
    three_generations(&home);
    // Same bytes, new path and mtime: what `cargo install` of an unchanged runtime produces.
    let copy = home.0.path().join("sparsh-rebuilt");
    fs::copy(env!("CARGO_BIN_EXE_sparsh"), &copy).unwrap();
    let out = home
        .command_with(copy.to_str().unwrap())
        .args(["-c", "config generations"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(text.matches("\"valid\":true").count(), 3, "{text}");
    let out = home
        .command_with(copy.to_str().unwrap())
        .args(["-c", "config status"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"hit\""));
}

#[test]
fn a_generation_from_another_runtime_is_refused_and_the_others_still_work() {
    let home = Home::new(VALID);
    three_generations(&home);
    // Make generation 1's manifest claim another Spar runtime (bytes 44..76 are the compat id).
    let old = home.compiled().join("gen-00000001.bin");
    let mut bytes = fs::read(&old).unwrap();
    bytes[44..76].fill(0xAB);
    fs::write(&old, bytes).unwrap();
    let (out, _, _) = home.sh("config generations");
    let row = out
        .lines()
        .find(|l| l.contains("\"generation\":1,"))
        .unwrap_or_else(|| panic!("{out}"));
    assert!(
        row.contains("\"valid\":false") && row.contains("different Spar runtime"),
        "{row}"
    );
    let (_, err, code) = home.sh("config rollback 1");
    assert_eq!(code, 1);
    assert!(err.contains("cannot be activated"), "{err}");
    assert_eq!(home.sh("config rollback 2").2, 0);
}

#[test]
fn a_pinned_generation_whose_artifact_vanished_falls_back_instead_of_failing_the_start() {
    let home = Home::new(VALID);
    three_generations(&home);
    home.sh("config rollback 2");
    // Damage every artifact generation 2 does not share with the others, and break the source.
    for entry in fs::read_dir(home.compiled()).unwrap().flatten() {
        let name = entry
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        if name.starts_with("config-") || name.starts_with("session-") {
            fs::write(entry.path(), b"damaged").unwrap();
        }
    }
    home.write("this is not spar {{{\n");
    let (out, err, code) = home.sh("echo alive");
    assert_eq!((out.as_str(), code), ("alive\n", 0), "{err}");
    assert!(
        err.contains("built-in defaults") || err.contains("retained generation"),
        "{err}"
    );
}

#[test]
fn simultaneous_starts_with_no_usable_generation_all_succeed_and_leave_a_consistent_store() {
    let home = Home::new(VALID);
    let children: Vec<_> = (0..6)
        .map(|_| {
            home.command()
                .args(["-c", "echo ok"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout), "ok\n");
        assert!(output.status.success());
    }
    let (out, _, _) = home.sh("config generations");
    assert!(
        out.lines().count() >= 1 && out.lines().all(|r| r.contains("\"valid\":true")),
        "{out}"
    );
    assert_eq!(
        out.lines()
            .filter(|r| r.contains("\"active\":true"))
            .count(),
        1,
        "{out}"
    );
}

#[test]
fn disabled_configuration_survives_reconnects_and_enable_restores_it() {
    let home = Home::new(VALID);
    home.sh("true");
    home.sh("config disable");
    for _ in 0..2 {
        let (_, err, code) = home.sh("true");
        assert_eq!(code, 0);
        assert!(err.contains("disabled"), "{err}");
    }
    home.sh("config enable");
    assert_eq!(home.status_value("state"), "loaded");
}
