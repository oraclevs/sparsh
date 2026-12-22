//! A configuration that hangs or crashes while loading must not cost the user their shell, and the
//! same broken inputs must not be retried on every start. Drives the real binary with a disposable
//! HOME. `SPARSH_TEST_HANG` / `SPARSH_TEST_CRASH` (debug builds) stop the loader at a named phase.
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

const VALID: &str = "struct SparshConfig { aliases: List<Record> = []; };\nfunction configuration() -> SparshConfig { return SparshConfig(); };\n";
const INFINITE: &str = "struct SparshConfig { aliases: List<Record> = []; };\nfunction configuration() -> SparshConfig { while true { } return SparshConfig(); };\n";

struct Home(tempfile::TempDir);

struct Run {
    out: String,
    err: String,
    code: i32,
    took: Duration,
}

impl Home {
    fn new(config: &str) -> Self {
        let home = Home(tempfile::tempdir().unwrap());
        fs::create_dir_all(home.root()).unwrap();
        home.write(config);
        home
    }

    fn root(&self) -> PathBuf {
        self.0.path().join(".config/sparsh")
    }

    fn write(&self, config: &str) {
        fs::write(self.root().join("config.spar"), config).unwrap();
    }

    fn sh(&self, line: &str, env: &[(&str, &str)]) -> Run {
        let started = Instant::now();
        let mut command = Command::new(env!("CARGO_BIN_EXE_sparsh"));
        command
            .current_dir(self.0.path())
            .env("HOME", self.0.path())
            .env("XDG_CONFIG_HOME", self.0.path().join(".config"))
            .env("XDG_CACHE_HOME", self.0.path().join(".cache"))
            .env("XDG_DATA_HOME", self.0.path().join(".local/share"))
            .env("NO_COLOR", "1")
            .env_remove("SPARSH_SAFE")
            .args(["-c", line]);
        for (key, value) in env {
            command.env(key, value);
        }
        let output = command.output().unwrap();
        Run {
            out: String::from_utf8_lossy(&output.stdout).into_owned(),
            err: String::from_utf8_lossy(&output.stderr).into_owned(),
            code: output.status.code().unwrap_or(-1),
            took: started.elapsed(),
        }
    }

    fn failed_markers(&self) -> usize {
        fs::read_dir(self.0.path().join(".local/state/sparsh/.failed"))
            .map_or(0, |entries| entries.count())
    }
}

const FAST: (&str, &str) = ("SPARSH_CONFIG_TIMEOUT_SECS", "1");

#[test]
fn infinite_loop_in_configuration_is_killed_and_the_shell_still_runs() {
    let home = Home::new(INFINITE);
    let run = home.sh("echo alive", &[FAST]);
    assert_eq!(run.out, "alive\n", "{}", run.err);
    assert_eq!(run.code, 0);
    assert!(
        run.err.contains("worker") && run.err.contains("timed out"),
        "{}",
        run.err
    );
    assert!(run.err.contains("built-in defaults"), "{}", run.err);
    assert!(run.took < Duration::from_secs(10), "{:?}", run.took);
    assert_eq!(home.failed_markers(), 1);
}

#[test]
fn the_same_hanging_inputs_are_not_tried_again() {
    let home = Home::new(INFINITE);
    home.sh("true", &[FAST]);
    let second = home.sh("echo again", &[FAST]);
    assert_eq!(second.out, "again\n");
    assert!(second.err.contains("not tried again"), "{}", second.err);
    assert!(
        second.took < Duration::from_millis(900),
        "second start should not wait: {:?}",
        second.took
    );
}

#[test]
fn fixing_the_source_is_picked_up_without_clearing_anything() {
    let home = Home::new(INFINITE);
    home.sh("true", &[FAST]);
    home.write(VALID);
    let run = home.sh("config status", &[FAST]);
    assert!(
        run.out.contains("\"state\"") || run.out.contains("loaded"),
        "{}{}",
        run.out,
        run.err
    );
    assert!(!run.err.contains("not tried again"), "{}", run.err);
}

#[test]
fn explicit_reload_retries_and_a_good_reload_clears_the_record() {
    let home = Home::new(INFINITE);
    home.sh("true", &[FAST]);
    assert_eq!(home.failed_markers(), 1);
    home.write(VALID);
    // The marker was for the old source; reload recompiles the new one and forgets old failures.
    let run = home.sh("reload; echo done", &[FAST]);
    assert!(run.out.ends_with("done\n"), "{}{}", run.out, run.err);
    assert_eq!(home.failed_markers(), 0);
}

#[test]
fn reload_that_hangs_leaves_the_running_shell_alone() {
    let home = Home::new(VALID);
    home.sh("true", &[FAST]);
    home.write(INFINITE);
    let run = home.sh("reload; echo still-here", &[FAST]);
    assert!(run.out.ends_with("still-here\n"), "{}{}", run.out, run.err);
    assert!(run.err.contains("timed out"), "{}", run.err);
}

#[test]
fn a_crashing_worker_is_contained() {
    let home = Home::new(VALID);
    let run = home.sh(
        "echo alive",
        &[
            ("SPARSH_CONFIG_TIMEOUT_SECS", "5"),
            ("SPARSH_TEST_CRASH", "evaluate"),
        ],
    );
    assert_eq!(run.out, "alive\n");
    assert!(run.err.contains("signal 6"), "{}", run.err);
}

#[test]
fn a_hang_after_a_good_compile_is_caught_by_the_start_deadline() {
    // Warm path: the generation exists, restoring it blocks forever in the shell itself, so only
    // the watchdog (restart, then bypass) can help.
    let home = Home::new(VALID);
    home.sh("true", &[]);
    let run = home.sh(
        "echo alive",
        &[
            ("SPARSH_CONFIG_TIMEOUT_SECS", "0.1"),
            ("SPARSH_TEST_HANG", "restore"),
        ],
    );
    assert_eq!(run.out, "alive\n", "{}", run.err);
    assert_eq!(run.code, 0);
    assert!(run.err.contains("timed out"), "{}", run.err);
    assert!(run.took < Duration::from_secs(30), "{:?}", run.took);
}

#[test]
fn safe_mode_never_waits_on_configuration() {
    let home = Home::new(INFINITE);
    let started = Instant::now();
    let run = home.sh("echo safe", &[("SPARSH_SAFE", "1"), FAST]);
    assert_eq!(run.out, "safe\n");
    assert!(started.elapsed() < Duration::from_secs(2));
}
