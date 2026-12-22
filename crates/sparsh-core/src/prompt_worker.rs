//! Process boundary for prompt modules. Every callback has a hard deadline.
//! `isolated` modules additionally use Linux bubblewrap to deny network and host writes.

use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::{native_prompt::NativePromptWorkerResult, NativePromptContext, ShellSession};

const MAX_REQUEST: usize = 1024 * 1024;
const MAX_RESPONSE: usize = 64 * 1024;
// A warm worker is reused across normal pauses between commands. Reload
// drops the engine and its workers immediately.
const IDLE: Duration = Duration::from_secs(30 * 60);
const STARTUP_DEADLINE: Duration = Duration::from_secs(5);
const READY: &[u8] = b"READY\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkerMode {
    #[cfg_attr(test, allow(dead_code))]
    Trusted,
    Isolated,
}

#[derive(Serialize, Deserialize)]
struct Request {
    module: String,
    context: NativePromptContext,
}

#[derive(Serialize, Deserialize)]
struct Response {
    result: Option<NativePromptWorkerResult>,
    error: Option<String>,
}

pub(crate) struct PromptWorker {
    child: Option<Child>,
    stdin: ChildStdin,
    replies: Receiver<Result<Vec<u8>, String>>,
    last_used: Instant,
    cwd: std::path::PathBuf,
    mode: WorkerMode,
    started: Instant,
    ready: bool,
}

impl Drop for PromptWorker {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        // Each worker owns its process group. A timed-out callback may have
        // started children of its own; killing only the worker would leave them.
        #[cfg(unix)]
        unsafe {
            if let Ok(pgid) = i32::try_from(child.id()) {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
        let _ = child.kill();
        // A child stuck in uninterruptible I/O may outlive SIGKILL. Reap it
        // without holding the editor's render thread past the callback deadline.
        let _ = std::thread::Builder::new()
            .name("sparsh-prompt-reaper".into())
            .spawn(move || {
                let _ = child.wait();
            });
    }
}

impl PromptWorker {
    fn start(context: &NativePromptContext, mode: WorkerMode) -> Result<Self, String> {
        let executable = std::env::current_exe().map_err(|error| error.to_string())?;
        let mut command = match mode {
            WorkerMode::Trusted => {
                let mut command = Command::new(executable);
                command.arg("--prompt-worker");
                command
            }
            WorkerMode::Isolated => {
                #[cfg(not(target_os = "linux"))]
                return Err("isolated prompt workers require Linux bubblewrap".into());
                #[cfg(target_os = "linux")]
                {
                    let mut command = Command::new("bwrap");
                    command.args([
                        "--die-with-parent",
                        "--unshare-net",
                        "--unshare-pid",
                        "--ro-bind",
                        "/",
                        "/",
                        "--tmpfs",
                        "/tmp",
                    ]);
                    // A private /tmp hides homes and projects unless mounted explicitly.
                    for path in [
                        std::env::var_os("HOME").map(std::path::PathBuf::from),
                        Some(context.cwd.clone()),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        if path.starts_with("/tmp") && path.is_dir() {
                            command.arg("--ro-bind").arg(&path).arg(&path);
                        }
                    }
                    command.arg("--").arg(executable).arg("--prompt-worker");
                    command
                }
            }
        };
        if mode == WorkerMode::Isolated {
            command.env_clear();
            for name in [
                "HOME",
                "PATH",
                "XDG_DATA_HOME",
                "XDG_CACHE_HOME",
                "XDG_CONFIG_HOME",
                "SPARSH_CONFIG",
            ] {
                if let Some(value) = std::env::var_os(name) {
                    command.env(name, value);
                }
            }
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(target_os = "linux")]
        let parent_pid = unsafe { libc::getpid() };
        #[cfg(unix)]
        unsafe {
            command.pre_exec(move || {
                if libc::setpgid(0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                #[cfg(target_os = "linux")]
                {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() != parent_pid {
                        return Err(std::io::Error::from_raw_os_error(libc::ECHILD));
                    }
                }
                if mode == WorkerMode::Isolated {
                    #[cfg(target_os = "linux")]
                    {
                        let memory = libc::rlimit {
                            rlim_cur: 1024 * 1024 * 1024,
                            rlim_max: 1024 * 1024 * 1024,
                        };
                        let cpu = libc::rlimit {
                            rlim_cur: 3,
                            rlim_max: 3,
                        };
                        if libc::setrlimit(libc::RLIMIT_AS, &memory) != 0
                            || libc::setrlimit(libc::RLIMIT_CPU, &cpu) != 0
                        {
                            return Err(std::io::Error::last_os_error());
                        }
                    }
                }
                Ok(())
            });
        }
        let started = Instant::now();
        let mut child = command
            .spawn()
            .map_err(|error| format!("prompt worker unavailable: {error}"))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            #[cfg(unix)]
            unsafe {
                if let Ok(pgid) = i32::try_from(child.id()) {
                    libc::kill(-pgid, libc::SIGKILL);
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            return Err("prompt worker pipe unavailable".into());
        };
        let (sender, replies) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut bytes = Vec::new();
                let result = read_bounded_line(&mut reader, &mut bytes, MAX_RESPONSE)
                    .map(|_| bytes)
                    .map_err(|error| error.to_string());
                let stop = result.as_ref().map_or(true, |bytes| bytes.is_empty());
                if sender.send(result).is_err() || stop {
                    break;
                }
            }
        });
        Ok(Self {
            child: Some(child),
            stdin,
            replies,
            last_used: Instant::now(),
            cwd: context.cwd.clone(),
            mode,
            started,
            ready: false,
        })
    }
}

pub(crate) fn run(
    worker: &mut Option<PromptWorker>,
    module: &str,
    context: &NativePromptContext,
    deadline: Duration,
    mode: WorkerMode,
) -> Result<Option<NativePromptWorkerResult>, String> {
    if worker.as_mut().is_some_and(|process| {
        process.last_used.elapsed() > IDLE
            || (mode == WorkerMode::Isolated && process.cwd != context.cwd)
            || process.mode != mode
    }) {
        *worker = None;
    }
    let started = Instant::now();
    if worker.is_none() {
        *worker = Some(PromptWorker::start(context, mode)?);
    }
    let process = worker.as_mut().expect("started worker");
    if !process.ready {
        match process.replies.try_recv() {
            Ok(Ok(bytes)) if bytes == READY => process.ready = true,
            Ok(Ok(_)) => {
                *worker = None;
                return Err("prompt worker sent invalid startup reply".into());
            }
            Ok(Err(error)) => {
                *worker = None;
                return Err(error);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                *worker = None;
                return Err("prompt worker exited during startup".into());
            }
            Err(mpsc::TryRecvError::Empty) => {
                if process.started.elapsed() >= STARTUP_DEADLINE {
                    *worker = None;
                    return Err("prompt worker startup deadline exceeded".into());
                }
                return Ok(None);
            }
        }
    }
    let request = serde_json::to_vec(&Request {
        module: module.to_owned(),
        context: context.clone(),
    })
    .map_err(|error| error.to_string())?;
    if request.len() > MAX_REQUEST {
        return Err("worker request exceeds 1 MiB".into());
    }
    let reply = (|| {
        #[cfg(unix)]
        write_deadline(
            &mut process.stdin,
            &[request.as_slice(), b"\n"].concat(),
            started,
            deadline,
        )?;
        #[cfg(not(unix))]
        return Err("prompt workers require Unix process control".into());
        let remaining = deadline.saturating_sub(started.elapsed());
        let bytes = process
            .replies
            .recv_timeout(remaining)
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => "prompt worker deadline exceeded".to_owned(),
                mpsc::RecvTimeoutError::Disconnected => {
                    "prompt worker exited without reply".to_owned()
                }
            })??;
        if bytes.is_empty() {
            return Err("prompt worker closed IPC".into());
        }
        let response: Response = serde_json::from_slice(&bytes)
            .map_err(|error| format!("invalid worker response: {error}"))?;
        if let Some(error) = response.error {
            return Err(error);
        }
        response
            .result
            .map(Some)
            .ok_or_else(|| "worker returned no result".into())
    })();
    if reply.is_err() {
        *worker = None;
    } else if let Some(process) = worker.as_mut() {
        process.last_used = Instant::now();
    }
    reply
}

#[cfg(unix)]
fn write_deadline(
    stdin: &mut ChildStdin,
    bytes: &[u8],
    started: Instant,
    deadline: Duration,
) -> Result<(), String> {
    let fd = stdin.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let mut offset = 0;
    while offset < bytes.len() {
        let remaining = deadline.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Err("prompt worker deadline exceeded".into());
        }
        let mut poll = libc::pollfd {
            fd,
            events: libc::POLLOUT,
            revents: 0,
        };
        let ready = unsafe {
            libc::poll(
                &mut poll,
                1,
                remaining.as_millis().min(i32::MAX as u128) as i32,
            )
        };
        if ready == 0 {
            return Err("prompt worker deadline exceeded".into());
        }
        if ready < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        match stdin.write(&bytes[offset..]) {
            Ok(0) => return Err("prompt worker closed IPC".into()),
            Ok(count) => offset += count,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

fn read_bounded_line(
    reader: &mut impl BufRead,
    bytes: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<()> {
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(());
        }
        let length = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        if bytes.len() + length > limit {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "worker IPC payload too large",
            ));
        }
        bytes.extend_from_slice(&available[..length]);
        reader.consume(length);
        if bytes.last() == Some(&b'\n') {
            return Ok(());
        }
    }
}

/// Hidden worker entry point. One loaded configuration serves repeated requests.
pub fn serve() -> i32 {
    let mut session = match ShellSession::try_new() {
        Ok(session) => session,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    if let Err(error) = session.reload_config() {
        eprintln!("{error}");
        return 1;
    }
    let engine = match session.load_native_prompt() {
        Ok(Some(engine)) => engine,
        Ok(None) => {
            eprintln!("native prompt unavailable");
            return 1;
        }
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let mut stdout = std::io::stdout().lock();
    if stdout
        .write_all(READY)
        .and_then(|_| stdout.flush())
        .is_err()
    {
        return 1;
    }
    loop {
        let mut bytes = Vec::new();
        if read_bounded_line(&mut reader, &mut bytes, MAX_REQUEST).is_err() {
            return 1;
        }
        if bytes.is_empty() {
            return 0;
        }
        let response = match serde_json::from_slice::<Request>(&bytes) {
            Ok(request) => {
                match engine.render_worker_module_with_result(&request.module, &request.context) {
                    Ok(result) => Response {
                        result: Some(result),
                        error: None,
                    },
                    Err(error) => Response {
                        result: None,
                        error: Some(error),
                    },
                }
            }
            Err(error) => Response {
                result: None,
                error: Some(format!("invalid request: {error}")),
            },
        };
        let Ok(encoded) = serde_json::to_vec(&response) else {
            return 1;
        };
        if encoded.len() + 1 > MAX_RESPONSE {
            return 1;
        }
        if stdout
            .write_all(&encoded)
            .and_then(|_| stdout.write_all(b"\n"))
            .and_then(|_| stdout.flush())
            .is_err()
        {
            return 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_line_rejects_oversized_payload() {
        let mut reader = BufReader::new(&b"abcdef\n"[..]);
        assert!(read_bounded_line(&mut reader, &mut Vec::new(), 4).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dropping_worker_returns_promptly_and_reaps_child() {
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        let worker = PromptWorker {
            stdin: child.stdin.take().unwrap(),
            child: Some(child),
            replies: mpsc::channel().1,
            last_used: Instant::now(),
            cwd: std::path::PathBuf::from("/"),
            mode: WorkerMode::Trusted,
            started: Instant::now(),
            ready: false,
        };
        let started = Instant::now();
        drop(worker);
        assert!(started.elapsed() < Duration::from_millis(500));
        let proc_entry = std::path::PathBuf::from(format!("/proc/{pid}"));
        let deadline = Instant::now() + Duration::from_secs(2);
        while proc_entry.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!proc_entry.exists(), "prompt child was not reaped");
    }
}
