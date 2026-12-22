//! Compiling a configuration in a child process.
//!
//! Compiling runs user-controlled code (module initialisation, `configuration()`), and an infinite
//! loop or a crash there must not take the shell with it. The supervisor starts
//! `sparsh --config-worker`, waits up to a deadline, and kills the child's whole process group when
//! the deadline passes. The worker publishes the compiled generation itself, under the store lock,
//! so nothing but a one-line status travels back; the shell then restores the generation as it
//! would any other cache hit. One worker at a time, never retried.
//!
//! This contains hangs and crashes. It is not a sandbox: the worker runs as the same user with the
//! same files.
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub const PROTOCOL: &str = "sparsh-config-worker/1";
pub const EXIT_USER_ERROR: i32 = 10;
pub const EXIT_NOT_PUBLISHED: i32 = 11;
const CAPTURE_LIMIT: u64 = 16 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum WorkerOutcome {
    /// A generation is on disk; restore it.
    Published,
    /// The configuration is wrong; the worker's diagnostic is returned without running it again.
    UserError(String),
    /// The worker finished but could not save the result (for example, a full disk).
    NotPublished(String),
    /// Timeout, crash, or an answer that does not follow the protocol. Do not run it again.
    Failed(String),
}

fn drain(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut captured = Vec::new();
        let _ = (&mut pipe).take(CAPTURE_LIMIT).read_to_end(&mut captured);
        // Keep reading so a chatty child never blocks on a full pipe.
        let _ = std::io::copy(&mut pipe, &mut std::io::sink());
        captured
    })
}

fn kill_and_reap(mut child: Child, pgid: libc::pid_t) {
    // SAFETY: a negative pid addresses the worker's own process group.
    unsafe { libc::kill(-pgid, libc::SIGKILL) };
    let _ = child.kill();
    // An uninterruptible child may outlive SIGKILL; waiting here would break
    // the reload deadline and block the interactive shell.
    let _ = std::thread::Builder::new()
        .name("sparsh-config-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        });
}

pub fn run(exe: &Path, explicit: bool, deadline: Duration) -> WorkerOutcome {
    run_for_config_home(exe, explicit, deadline, None, None)
}

pub fn run_for_config_home(
    exe: &Path,
    explicit: bool,
    deadline: Duration,
    config_home: Option<&Path>,
    home: Option<&Path>,
) -> WorkerOutcome {
    let mut command = Command::new(exe);
    command.arg("--config-worker");
    if let Some(config_home) = config_home {
        command
            .env("XDG_CONFIG_HOME", config_home)
            .env("XDG_CACHE_HOME", config_home)
            .env("XDG_STATE_HOME", config_home);
    }
    if let Some(home) = home {
        command.env("HOME", home);
    }
    if explicit {
        command.arg("--explicit");
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Own process group, so a timeout can take down anything the configuration spawned too.
        .process_group(0);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return WorkerOutcome::Failed(format!("could not start {}: {error}", exe.display()))
        }
    };
    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);
    let pgid = child.id() as libc::pid_t;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() >= deadline => break None,
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(error) => {
                kill_and_reap(child, pgid);
                return WorkerOutcome::Failed(format!("waiting for the worker failed: {error}"));
            }
        }
    };
    let Some(status) = status else {
        kill_and_reap(child, pgid);
        return WorkerOutcome::Failed(format!("timed out after {:.0}s", deadline.as_secs_f64()));
    };
    // The worker is gone; stragglers it spawned must not outlive a finished load either.
    // SAFETY: as above; the group may already be empty, which is fine.
    unsafe { libc::kill(-pgid, libc::SIGKILL) };
    let out = String::from_utf8_lossy(&stdout.and_then(|h| h.join().ok()).unwrap_or_default())
        .into_owned();
    let err = String::from_utf8_lossy(&stderr.and_then(|h| h.join().ok()).unwrap_or_default())
        .into_owned();
    let tail = |text: &str| text.lines().last().unwrap_or("").trim().to_string();
    match status.code() {
        Some(0)
            if out
                .lines()
                .any(|line| line == format!("{PROTOCOL} published")) =>
        {
            WorkerOutcome::Published
        }
        Some(0) => WorkerOutcome::Failed(format!("malformed worker response: {:?}", tail(&out))),
        Some(EXIT_USER_ERROR) => WorkerOutcome::UserError(err.trim().to_string()),
        Some(EXIT_NOT_PUBLISHED) => WorkerOutcome::NotPublished(err.trim().to_string()),
        Some(code) => {
            WorkerOutcome::Failed(format!("worker exited with status {code}: {}", tail(&err)))
        }
        None => {
            use std::os::unix::process::ExitStatusExt;
            WorkerOutcome::Failed(format!(
                "worker was killed by signal {}",
                status
                    .signal()
                    .map_or("?".into(), |signal| signal.to_string())
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(dir: &Path, body: &str) -> std::path::PathBuf {
        let path = dir.join("fake-sparsh");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn outcome(body: &str, deadline: Duration) -> WorkerOutcome {
        let dir = tempfile::tempdir().unwrap();
        run(&script(dir.path(), body), false, deadline)
    }

    #[test]
    fn follows_the_protocol() {
        let ok = format!("echo '{PROTOCOL} published'");
        assert_eq!(
            outcome(&ok, Duration::from_secs(5)),
            WorkerOutcome::Published
        );
        assert_eq!(
            outcome("exit 10", Duration::from_secs(5)),
            WorkerOutcome::UserError(String::new())
        );
        assert_eq!(
            outcome("exit 11", Duration::from_secs(5)),
            WorkerOutcome::NotPublished(String::new())
        );
        assert_eq!(
            outcome(
                "echo 'config.spar:4:7: invalid field' >&2; exit 10",
                Duration::from_secs(5)
            ),
            WorkerOutcome::UserError("config.spar:4:7: invalid field".into())
        );
    }

    #[test]
    fn crashes_and_garbage_are_failures_not_retries() {
        assert!(
            matches!(outcome("exit 0", Duration::from_secs(5)), WorkerOutcome::Failed(m) if m.contains("malformed"))
        );
        assert!(
            matches!(outcome("echo oops >&2; exit 101", Duration::from_secs(5)), WorkerOutcome::Failed(m) if m.contains("101") && m.contains("oops"))
        );
        let crash = outcome("kill -SEGV $$", Duration::from_secs(5));
        assert!(
            matches!(&crash, WorkerOutcome::Failed(m) if m.contains("signal 11")),
            "{crash:?}"
        );
    }

    #[test]
    fn a_hung_worker_and_its_children_are_killed_at_the_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("child-alive");
        let body = format!(
            "(while :; do touch {m}; sleep 0.05; done) &\nwhile :; do sleep 1; done",
            m = marker.display()
        );
        let started = Instant::now();
        let result = run(
            &script(dir.path(), &body),
            false,
            Duration::from_millis(400),
        );
        assert!(
            matches!(&result, WorkerOutcome::Failed(m) if m.contains("timed out")),
            "{result:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        std::fs::remove_file(&marker).ok();
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            !marker.exists(),
            "the worker's own child kept running after the kill"
        );
    }

    #[test]
    fn a_missing_executable_is_a_failure() {
        let result = run(
            Path::new("/nonexistent/sparsh"),
            false,
            Duration::from_secs(1),
        );
        assert!(matches!(result, WorkerOutcome::Failed(_)));
    }
}
