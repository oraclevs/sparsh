//! Process boundary for prompt modules marked `isolated`.
//! Linux bubblewrap denies network and host writes. Host files remain readable.

use std::io::{BufRead, BufReader, Write};
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
#[cfg(target_os = "linux")]
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::{NativePromptContext, NativePromptSegment, ShellSession};

const MAX_REQUEST: usize = 1024 * 1024;
const MAX_RESPONSE: usize = 64 * 1024;
const IDLE: Duration = Duration::from_secs(30);

#[derive(Serialize, Deserialize)]
struct Request {
    module: String,
    context: NativePromptContext,
}

#[derive(Serialize, Deserialize)]
struct Response {
    segments: Option<Vec<NativePromptSegment>>,
    error: Option<String>,
}

pub struct PromptWorker {
    child: Child,
    stdin: ChildStdin,
    replies: Receiver<Result<Vec<u8>, String>>,
    last_used: Instant,
    cwd: std::path::PathBuf,
}

impl Drop for PromptWorker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl PromptWorker {
    fn start(context: &NativePromptContext) -> Result<Self, String> {
        #[cfg(not(target_os = "linux"))]
        return Err("isolated prompt workers require Linux bubblewrap".into());
        #[cfg(target_os = "linux")]
        {
            let executable = std::env::current_exe().map_err(|error| error.to_string())?;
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
            // A private /tmp hides temporary homes and projects unless mounted explicitly.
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
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            unsafe {
                command.pre_exec(|| {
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
                    Ok(())
                });
            }
            let mut child = command
                .spawn()
                .map_err(|error| format!("isolated worker unavailable: {error}"))?;
            let stdin = child.stdin.take().ok_or("worker stdin unavailable")?;
            let stdout = child.stdout.take().ok_or("worker stdout unavailable")?;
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
                child,
                stdin,
                replies,
                last_used: Instant::now(),
                cwd: context.cwd.clone(),
            })
        }
    }
}

pub fn run(
    worker: &mut Option<PromptWorker>,
    module: &str,
    context: &NativePromptContext,
    deadline: Duration,
) -> Result<Vec<NativePromptSegment>, String> {
    if worker
        .as_mut()
        .is_some_and(|process| process.last_used.elapsed() > IDLE || process.cwd != context.cwd)
    {
        *worker = None;
    }
    let started = Instant::now();
    if worker.is_none() {
        *worker = Some(PromptWorker::start(context)?);
    }
    let process = worker.as_mut().expect("started worker");
    let request = serde_json::to_vec(&Request {
        module: module.to_owned(),
        context: context.clone(),
    })
    .map_err(|error| error.to_string())?;
    if request.len() > MAX_REQUEST {
        return Err("worker request exceeds 1 MiB".into());
    }
    let reply = (|| {
        #[cfg(target_os = "linux")]
        write_deadline(
            &mut process.stdin,
            &[request.as_slice(), b"\n"].concat(),
            started,
            deadline,
        )?;
        #[cfg(not(target_os = "linux"))]
        return Err("isolated prompt workers require Linux bubblewrap".into());
        let remaining = deadline.saturating_sub(started.elapsed());
        let bytes = process
            .replies
            .recv_timeout(remaining)
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => "isolated worker deadline exceeded".to_owned(),
                mpsc::RecvTimeoutError::Disconnected => {
                    "isolated worker exited without reply".to_owned()
                }
            })??;
        if bytes.is_empty() {
            return Err("isolated worker closed IPC".into());
        }
        let response: Response = serde_json::from_slice(&bytes)
            .map_err(|error| format!("invalid worker response: {error}"))?;
        if let Some(error) = response.error {
            return Err(error);
        }
        response
            .segments
            .ok_or_else(|| "worker returned no segments".into())
    })();
    if reply.is_err() {
        *worker = None;
    } else if let Some(process) = worker.as_mut() {
        process.last_used = Instant::now();
    }
    reply
}

#[cfg(target_os = "linux")]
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
            return Err("isolated worker deadline exceeded".into());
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
            return Err("isolated worker deadline exceeded".into());
        }
        if ready < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        match stdin.write(&bytes[offset..]) {
            Ok(0) => return Err("isolated worker closed IPC".into()),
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
    loop {
        let mut bytes = Vec::new();
        if read_bounded_line(&mut reader, &mut bytes, MAX_REQUEST).is_err() {
            return 1;
        }
        if bytes.is_empty() {
            return 0;
        }
        let response = match serde_json::from_slice::<Request>(&bytes) {
            Ok(request) => match engine.render_worker_module(&request.module, &request.context) {
                Ok(segments) => Response {
                    segments: Some(segments),
                    error: None,
                },
                Err(error) => Response {
                    segments: None,
                    error: Some(error),
                },
            },
            Err(error) => Response {
                segments: None,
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
}
