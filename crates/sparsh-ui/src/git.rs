use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(not(unix))]
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::prompt::GitState;

const MAX_STATUS_BYTES: usize = 8 * 1024 * 1024;
const MAX_GIT_WORKERS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefreshPolicy {
    OnDirectoryChange,
    Periodic,
    Manual,
}

struct CachedGitState {
    cwd: PathBuf,
    checked_at: Instant,
    state: Option<GitState>,
}

struct PendingGitState {
    cwd: PathBuf,
    epoch: u64,
    task: thread::JoinHandle<Option<GitState>>,
}

pub struct GitProbe {
    executable: OsString,
    timeout: Duration,
    ttl: Duration,
    refresh_policy: RefreshPolicy,
    manual_refresh_requested: bool,
    cache: Option<CachedGitState>,
    pending: Option<PendingGitState>,
    retired: Vec<thread::JoinHandle<Option<GitState>>>,
    epoch: u64,
}

impl GitProbe {
    pub fn new() -> Self {
        let mut probe = Self::with_executable(
            OsString::from("git"),
            Duration::from_millis(100),
            Duration::from_secs(1),
        );
        probe.refresh_policy = RefreshPolicy::OnDirectoryChange;
        probe
    }

    pub fn with_executable(executable: OsString, timeout: Duration, ttl: Duration) -> Self {
        Self {
            executable,
            timeout,
            ttl,
            refresh_policy: RefreshPolicy::Periodic,
            manual_refresh_requested: false,
            cache: None,
            pending: None,
            retired: Vec::new(),
            epoch: 0,
        }
    }

    pub fn configure(&mut self, timeout: Duration, ttl: Duration, refresh_policy: RefreshPolicy) {
        if (self.timeout, self.ttl, self.refresh_policy) != (timeout, ttl, refresh_policy) {
            self.timeout = timeout;
            self.ttl = ttl;
            self.refresh_policy = refresh_policy;
            self.invalidate();
        }
    }

    pub fn refresh(&mut self) {
        self.invalidate();
        self.manual_refresh_requested = true;
    }

    /// A command may change repository state without changing the directory.
    pub fn invalidate(&mut self) {
        // Keep the last value for this cwd visible while a replacement runs.
        self.manual_refresh_requested = self.refresh_policy != RefreshPolicy::Manual;
        self.epoch = self.epoch.wrapping_add(1);
    }

    pub fn state(&mut self, cwd: &Path) -> Option<GitState> {
        if let Some(cache) = &self.cache {
            if !self.manual_refresh_requested
                && cache.cwd == cwd
                && cache.checked_at.elapsed() < self.ttl
            {
                return cache.state.clone();
            }
        }
        let state =
            run_git(&self.executable, cwd, self.timeout).and_then(|output| parse_status(&output));
        self.cache = Some(CachedGitState {
            cwd: cwd.to_path_buf(),
            checked_at: Instant::now(),
            state: state.clone(),
        });
        state
    }

    /// Return the latest result without waiting for Git. Results from an older
    /// working directory or configuration generation are dropped.
    pub fn state_background(&mut self, cwd: &Path) -> Option<GitState> {
        let mut index = 0;
        while index < self.retired.len() {
            if self.retired[index].is_finished() {
                let _ = self.retired.swap_remove(index).join();
            } else {
                index += 1;
            }
        }

        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.task.is_finished())
        {
            let pending = self.pending.take().expect("finished probe exists");
            if let Ok(state) = pending.task.join() {
                if pending.cwd == cwd && pending.epoch == self.epoch {
                    let state = state.or_else(|| {
                        self.cache
                            .as_ref()
                            .filter(|cache| {
                                cache.cwd == cwd && cache.checked_at.elapsed() < self.ttl
                            })
                            .and_then(|cache| cache.state.clone())
                    });
                    self.cache = Some(CachedGitState {
                        cwd: pending.cwd,
                        checked_at: Instant::now(),
                        state,
                    });
                }
            }
        } else if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.cwd != cwd || pending.epoch != self.epoch)
        {
            let pending = self.pending.take().expect("stale probe exists");
            self.retired.push(pending.task);
        }

        let cached = self.cache.as_ref().filter(|cache| cache.cwd == cwd);
        let fresh = !self.manual_refresh_requested
            && cached.is_some_and(|cache| match self.refresh_policy {
                RefreshPolicy::OnDirectoryChange | RefreshPolicy::Manual => true,
                RefreshPolicy::Periodic => cache.checked_at.elapsed() < self.ttl,
            });
        let state = cached.and_then(|cache| cache.state.clone());
        if !fresh
            && self.pending.is_none()
            && self.retired.len() < MAX_GIT_WORKERS
            && (self.refresh_policy != RefreshPolicy::Manual || self.manual_refresh_requested)
        {
            self.manual_refresh_requested = false;
            let executable = self.executable.clone();
            let cwd = cwd.to_path_buf();
            let timeout = self.timeout;
            let task_cwd = cwd.clone();
            self.pending = Some(PendingGitState {
                cwd,
                epoch: self.epoch,
                task: thread::spawn(move || {
                    run_git(&executable, &task_cwd, timeout)
                        .and_then(|output| parse_status(&output))
                }),
            });
        }
        state
    }

    /// Prompt rendering only reads cached results and starts background work.
    pub fn state_for_prompt(&mut self, cwd: &Path) -> Option<GitState> {
        self.state_background(cwd)
    }

    pub fn pending_for(&self, cwd: &Path) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.cwd == cwd)
    }
}

impl Default for GitProbe {
    fn default() -> Self {
        Self::new()
    }
}

fn run_git(executable: &OsStr, cwd: &Path, timeout: Duration) -> Option<String> {
    let mut command = Command::new(executable);
    command
        .args([
            "-c",
            "core.fileMode=false",
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=normal",
        ])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().ok()?;
    let Some(mut stdout) = child.stdout.take() else {
        stop_git(&mut child);
        return None;
    };
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;

        let fd = stdout.as_raw_fd();
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            stop_git(&mut child);
            return None;
        }
        let mut output = Vec::new();
        let mut buffer = [0u8; 8192];
        let mut status = None;
        let mut eof = false;
        let started = Instant::now();
        loop {
            let read_any = match stdout.read(&mut buffer) {
                Ok(0) => {
                    eof = true;
                    false
                }
                Ok(count) => {
                    if output.len().saturating_add(count) > MAX_STATUS_BYTES {
                        stop_git(&mut child);
                        return None;
                    }
                    output.extend_from_slice(&buffer[..count]);
                    true
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => false,
                Err(_) => {
                    stop_git(&mut child);
                    return None;
                }
            };
            if status.is_none() {
                status = match child.try_wait() {
                    Ok(status) => status,
                    Err(_) => {
                        stop_git(&mut child);
                        return None;
                    }
                };
            }
            if let Some(status) = status {
                if !status.success() {
                    stop_git(&mut child);
                    return None;
                }
                if eof {
                    return String::from_utf8(output).ok();
                }
            }
            if started.elapsed() >= timeout {
                stop_git(&mut child);
                return None;
            }
            if !read_any {
                thread::sleep(Duration::from_millis(2));
            }
        }
    }
    #[cfg(not(unix))]
    {
        // shortcut: process-tree cleanup outside Unix is best-effort; use an OS job object if supported.
        let (sender, receiver) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut output = String::new();
            let result = stdout
                .take((MAX_STATUS_BYTES + 1) as u64)
                .read_to_string(&mut output)
                .and_then(|_| {
                    if output.len() > MAX_STATUS_BYTES {
                        Err(std::io::Error::other("Git status exceeds output limit"))
                    } else {
                        Ok(output)
                    }
                });
            let _ = sender.send(result);
        });
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().ok()? {
                break status;
            }
            if started.elapsed() >= timeout {
                stop_git(&mut child);
                return None;
            }
            thread::sleep(Duration::from_millis(2));
        };
        if !status.success() {
            stop_git(&mut child);
            return None;
        }
        let remaining = timeout.saturating_sub(started.elapsed());
        let output = match receiver.recv_timeout(remaining) {
            Ok(Ok(output)) => output,
            _ => {
                stop_git(&mut child);
                return None;
            }
        };
        Some(output)
    }
}

fn stop_git(child: &mut std::process::Child) {
    kill_git_processes(child);
    let _ = child.wait();
}

fn kill_git_processes(child: &mut std::process::Child) {
    #[cfg(unix)]
    if let Ok(group) = i32::try_from(child.id()) {
        // Git and descendants share a dedicated process group, including a
        // shell script that leaves stdout open after its parent exits.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
    let _ = child.kill();
}

pub(crate) fn parse_status(output: &str) -> Option<GitState> {
    let mut state = GitState::default();
    let mut have_branch = false;
    let mut detached = false;
    let mut oid = None;
    for line in output.lines() {
        if let Some(value) = line.strip_prefix("# branch.oid ") {
            oid = Some(value);
            continue;
        }
        if let Some(branch) = line.strip_prefix("# branch.head ") {
            if branch == "(detached)" {
                detached = true;
                have_branch = true;
            } else {
                state.branch = branch.to_string();
                have_branch = true;
            }
            continue;
        }
        if let Some(ab) = line.strip_prefix("# branch.ab ") {
            for item in ab.split_whitespace() {
                if let Some(value) = item.strip_prefix('+') {
                    state.ahead = value.parse().unwrap_or(0);
                }
                if let Some(value) = item.strip_prefix('-') {
                    state.behind = value.parse().unwrap_or(0);
                }
            }
            continue;
        }
        if line.starts_with("? ") {
            state.untracked += 1;
            continue;
        }
        if line.starts_with("u ") {
            state.conflicts += 1;
            continue;
        }
        if line.starts_with("1 ") || line.starts_with("2 ") {
            let xy = line.split_whitespace().nth(1).unwrap_or("..").as_bytes();
            if xy.first().is_some_and(|value| *value != b'.') {
                state.staged += 1;
            }
            if xy.get(1).is_some_and(|value| *value != b'.') {
                state.modified += 1;
            }
        }
    }
    if detached {
        state.branch = oid
            .filter(|oid| *oid != "(initial)")
            .map(|oid| format!("detached@{}", oid.get(..8).unwrap_or(oid)))
            .unwrap_or_else(|| "detached".to_string());
    }
    have_branch.then_some(state)
}

#[cfg(test)]
mod tests {
    use super::{parse_status, RefreshPolicy};

    #[cfg(unix)]
    fn fake_git(directory: &std::path::Path, script: &str) -> std::ffi::OsString {
        use std::os::unix::fs::PermissionsExt;
        let path = directory.join("git");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.into_os_string()
    }

    #[cfg(unix)]
    #[test]
    fn timeout_does_not_wait_for_descendant_holding_stdout() {
        use std::time::{Duration, Instant};

        let directory = tempfile::tempdir().unwrap();
        let executable = fake_git(
            directory.path(),
            "#!/bin/sh\nsleep 2 &\nprintf '# branch.head main\\n'\n",
        );
        let started = Instant::now();
        let output = super::run_git(&executable, directory.path(), Duration::from_millis(40));
        assert!(output.is_none());
        assert!(started.elapsed() < Duration::from_millis(300));
    }

    #[cfg(unix)]
    #[test]
    fn failed_git_terminates_descendants() {
        use std::time::{Duration, Instant};

        let directory = tempfile::tempdir().unwrap();
        let sentinel = directory.path().join("descendant-ran");
        let executable = fake_git(
            directory.path(),
            &format!(
                "#!/bin/sh\n(sleep 0.2; touch '{}') &\nexit 1\n",
                sentinel.display()
            ),
        );
        let started = Instant::now();
        let output = super::run_git(&executable, directory.path(), Duration::from_millis(500));
        assert!(output.is_none());
        assert!(started.elapsed() < Duration::from_millis(150));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!sentinel.exists(), "failed Git left a descendant running");
    }

    #[cfg(unix)]
    #[test]
    fn background_probe_runs_once_and_rejects_old_directory() {
        use std::time::Duration;

        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first");
        let second = directory.path().join("second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let counter = directory.path().join("runs");
        let executable = fake_git(
            directory.path(),
            &format!(
                "#!/bin/sh\nprintf x >> '{}'\nsleep 0.06\nplace=$(pwd)\nprintf '# branch.head %s\\n' \"${{place##*/}}\"\n",
                counter.display()
            ),
        );
        let mut probe = super::GitProbe::with_executable(
            executable,
            Duration::from_millis(500),
            Duration::from_secs(5),
        );

        for _ in 0..10 {
            assert!(probe.state_background(&first).is_none());
        }
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(std::fs::read(&counter).unwrap(), b"x");
        assert!(probe.state_background(&second).is_none());
        std::thread::sleep(Duration::from_millis(120));
        let state = probe
            .state_background(&second)
            .expect("current directory result");
        assert_eq!(state.branch, "second");
        assert_eq!(std::fs::read(&counter).unwrap(), b"xx");
    }

    #[cfg(unix)]
    #[test]
    fn slow_old_directory_does_not_delay_new_repository_probe() {
        use std::time::{Duration, Instant};

        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("first");
        let second = directory.path().join("second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let executable = fake_git(
            directory.path(),
            "#!/bin/sh\nplace=$(pwd)\nplace=${place##*/}\nif [ \"$place\" = first ]; then sleep 0.6; fi\nprintf '# branch.head %s\\n' \"$place\"\n",
        );
        let mut probe = super::GitProbe::with_executable(
            executable,
            Duration::from_secs(1),
            Duration::from_secs(5),
        );
        assert!(probe.state_background(&first).is_none());
        let started = Instant::now();
        assert!(probe.state_background(&second).is_none());
        let deadline = Instant::now() + Duration::from_millis(400);
        loop {
            if let Some(state) = probe.state_background(&second) {
                assert_eq!(state.branch, "second");
                break;
            }
            assert!(
                Instant::now() < deadline,
                "new repository probe waited for old Git"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(started.elapsed() < Duration::from_millis(400));
    }

    #[cfg(unix)]
    #[test]
    fn command_invalidation_keeps_cached_git_until_refresh() {
        use std::time::{Duration, Instant};

        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("branch"), "main\n").unwrap();
        let executable = fake_git(
            directory.path(),
            "#!/bin/sh\nread branch < branch\nprintf '# branch.head %s\\n' \"$branch\"\n",
        );
        let mut probe = super::GitProbe::with_executable(
            executable,
            Duration::from_millis(100),
            Duration::from_secs(60),
        );
        assert_eq!(probe.state(directory.path()).unwrap().branch, "main");

        std::fs::write(directory.path().join("branch"), "next\n").unwrap();
        probe.invalidate();
        assert_eq!(
            probe.state_background(directory.path()).unwrap().branch,
            "main"
        );
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if probe
                .state_background(directory.path())
                .is_some_and(|state| state.branch == "next")
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "refreshed Git status did not arrive"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[cfg(unix)]
    #[test]
    fn slow_git_probe_does_not_delay_prompt() {
        use std::time::{Duration, Instant};

        let directory = tempfile::tempdir().unwrap();
        let executable = fake_git(
            directory.path(),
            "#!/bin/sh\nsleep 2\nprintf '# branch.head main\\n'\n",
        );
        let mut probe = super::GitProbe::with_executable(
            executable,
            Duration::from_millis(40),
            Duration::from_secs(1),
        );
        let started = Instant::now();
        assert!(probe.state_for_prompt(directory.path()).is_none());
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[cfg(unix)]
    #[test]
    fn large_git_status_is_drained_without_pipe_deadlock() {
        use std::ffi::OsString;
        use std::os::unix::fs::PermissionsExt;
        use std::time::Duration;

        let directory = tempfile::tempdir().unwrap();
        let fake_git = directory.path().join("git");
        std::fs::write(
            &fake_git,
            "#!/bin/sh\nprintf '# branch.head main\n'\ni=0\nwhile [ \"$i\" -lt 12000 ]; do printf '? file%s\n' \"$i\"; i=$((i+1)); done\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake_git, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut probe = super::GitProbe::with_executable(
            OsString::from(fake_git),
            Duration::from_secs(5),
            Duration::ZERO,
        );
        let state = probe
            .state(directory.path())
            .expect("large status should complete");

        assert_eq!(state.branch, "main");
        assert_eq!(state.untracked, 12_000);
    }

    #[cfg(unix)]
    #[test]
    fn background_refresh_policy_and_unchanged_configuration() {
        use std::time::{Duration, Instant};

        let directory = tempfile::tempdir().unwrap();
        let counter = directory.path().join("runs");
        let executable = fake_git(
            directory.path(),
            &format!(
                "#!/bin/sh\nprintf x >> '{}'\nprintf '# branch.head main\\n'\n",
                counter.display()
            ),
        );
        let mut probe = super::GitProbe::with_executable(
            executable,
            Duration::from_millis(100),
            Duration::ZERO,
        );
        probe.configure(
            Duration::from_millis(100),
            Duration::ZERO,
            RefreshPolicy::OnDirectoryChange,
        );
        let wait_for = |probe: &mut super::GitProbe| {
            let deadline = Instant::now() + Duration::from_secs(1);
            while probe.state_background(directory.path()).is_none() {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        wait_for(&mut probe);
        probe.configure(
            Duration::from_millis(100),
            Duration::ZERO,
            RefreshPolicy::OnDirectoryChange,
        );
        assert!(probe.state_background(directory.path()).is_some());
        assert_eq!(std::fs::read(&counter).unwrap(), b"x");

        probe.configure(
            Duration::from_millis(100),
            Duration::ZERO,
            RefreshPolicy::Manual,
        );
        assert!(probe.state_background(directory.path()).is_some());
        probe.refresh();
        let deadline = Instant::now() + Duration::from_secs(1);
        while std::fs::read(&counter).unwrap().len() < 2 {
            let _ = probe.state_background(directory.path());
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(std::fs::read(&counter).unwrap().len() >= 2);
    }

    #[cfg(unix)]
    #[test]
    fn oversized_git_status_is_rejected_without_waiting_for_timeout() {
        use std::time::{Duration, Instant};

        let directory = tempfile::tempdir().unwrap();
        let executable = fake_git(
            directory.path(),
            "#!/bin/sh\nprintf '# branch.head main\\n'\nhead -c 9000000 /dev/zero\n",
        );
        let started = Instant::now();
        assert!(super::run_git(&executable, directory.path(), Duration::from_secs(2)).is_none());
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn parses_porcelain_v2_status_counters() {
        let input = "# branch.oid abc\n# branch.head main\n# branch.upstream origin/main\n# branch.ab +2 -1\n1 M. N... 100644 100644 100644 a a staged\n1 .M N... 100644 100644 100644 a a modified\n? notes.txt\nu UU N... 100644 100644 100644 100644 a a a conflict\n";
        let state = parse_status(input).unwrap();
        assert_eq!(state.branch, "main");
        assert_eq!(
            (
                state.staged,
                state.modified,
                state.untracked,
                state.conflicts,
                state.ahead,
                state.behind
            ),
            (1, 1, 1, 1, 2, 1)
        );
    }

    #[test]
    fn detached_head_keeps_commit_identity_and_status() {
        let input = "# branch.oid 0123456789abcdef\n# branch.head (detached)\n1 .M N... 100644 100644 100644 a a changed\n";
        let state = parse_status(input).expect("detached HEAD is a valid repository state");
        assert_eq!(state.branch, "detached@01234567");
        assert_eq!(state.modified, 1);
        assert_eq!(
            parse_status("# branch.head (detached)\n").unwrap().branch,
            "detached"
        );
    }
}
