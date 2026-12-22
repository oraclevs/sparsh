//! Deadline for loading user configuration.
//!
//! A timer checked from the blocked thread cannot fire, so the deadline runs on its own thread and,
//! when it expires, *replaces the whole process* (`exec`) with a fresh `sparsh`. That reliably
//! removes a thread stuck in an infinite loop, a blocking read or native code, none of which can be
//! interrupted from inside. Nothing is lost: expiry happens before the prompt exists.
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// What the loader is doing; shown in the timeout diagnostic. Index into [`PHASES`].
static PHASE: AtomicU8 = AtomicU8::new(0);

const PHASES: &[(&str, &str)] = &[
    ("idle", "starting"),
    ("prepare", "preparing the configuration directory"),
    ("restore", "restoring a compiled configuration generation"),
    ("worker", "compiling the configuration in a worker process"),
    ("evaluate", "evaluating the configuration source"),
    ("compile", "compiling the configuration"),
    ("apply", "applying the configuration"),
    ("publish", "saving the compiled configuration"),
];

/// Records the current phase. In debug builds `SPARSH_TEST_HANG=<id>` blocks here forever and
/// `SPARSH_TEST_CRASH=<id>` aborts, so tests can exercise the recovery without a pathological
/// configuration.
pub fn phase(id: &'static str) {
    if let Some(index) = PHASES.iter().position(|(name, _)| *name == id) {
        PHASE.store(index as u8, Ordering::SeqCst);
    }
    #[cfg(debug_assertions)]
    if std::env::var("SPARSH_TEST_CRASH").is_ok_and(|value| value == id) {
        std::process::abort();
    }
    #[cfg(debug_assertions)]
    if std::env::var("SPARSH_TEST_HANG").is_ok_and(|value| value == id) {
        loop {
            std::thread::sleep(Duration::from_secs(3600));
        }
    }
}

pub fn current_phase() -> (&'static str, &'static str) {
    PHASES[PHASE.load(Ordering::SeqCst) as usize % PHASES.len()]
}

/// Seconds a worker may spend compiling a configuration. `SPARSH_CONFIG_TIMEOUT_SECS` overrides it.
/// The default is generous: a cold compile of the full 30-profile catalog takes about 30 s, and the
/// result is cached afterwards, so anything near this is a hang, not a slow disk.
pub fn config_timeout() -> Duration {
    let seconds = std::env::var("SPARSH_CONFIG_TIMEOUT_SECS")
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(90.0);
    Duration::from_secs_f64(seconds.min(3600.0))
}

/// Deadline for the whole start-up load: the worker's deadline plus room for restoring and applying.
pub fn load_deadline() -> Duration {
    config_timeout() * 2 + Duration::from_secs(5)
}

pub struct Watchdog {
    cancel: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl Watchdog {
    /// `on_expire` receives the phase that was running; it normally never returns.
    pub fn arm(
        deadline: Duration,
        on_expire: impl FnOnce((&'static str, &'static str)) + Send + 'static,
    ) -> Self {
        let cancel = Arc::new((Mutex::new(false), Condvar::new()));
        let shared = Arc::clone(&cancel);
        let thread = std::thread::Builder::new()
            .name("sparsh-config-watchdog".into())
            .spawn(move || {
                let (lock, signal) = &*shared;
                let notice_after = Duration::from_secs(3).min(deadline / 2);
                let wait = |duration: Duration| {
                    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    let (guard, _) = signal
                        .wait_timeout_while(guard, duration, |cancelled| !*cancelled)
                        .unwrap_or_else(|e| e.into_inner());
                    *guard
                };
                if wait(notice_after) {
                    return;
                }
                if deadline > Duration::from_secs(6) {
                    eprintln!(
                        "sparsh: still loading configuration ({}); giving up in {}s",
                        current_phase().1,
                        (deadline - notice_after).as_secs()
                    );
                }
                if wait(deadline - notice_after) {
                    return;
                }
                on_expire(current_phase());
            })
            .ok();
        Self { cancel, thread }
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        let (lock, signal) = &*self.cancel;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        signal.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn expiry_reports_the_running_phase() {
        if std::env::var_os("SPARSH_WATCHDOG_TEST_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "watchdog::tests::expiry_reports_the_running_phase",
                    "--test-threads=1",
                ])
                .env("SPARSH_WATCHDOG_TEST_CHILD", "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "isolated watchdog test failed:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let fired = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&fired);
        phase("evaluate");
        let guard = Watchdog::arm(Duration::from_millis(100), move |(id, _)| {
            assert_eq!(id, "evaluate");
            seen.store(true, Ordering::SeqCst);
        });
        std::thread::sleep(Duration::from_millis(500));
        assert!(fired.load(Ordering::SeqCst));
        drop(guard);
    }

    #[test]
    fn dropping_the_guard_cancels_without_firing() {
        let fired = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&fired);
        let started = std::time::Instant::now();
        let guard = Watchdog::arm(Duration::from_secs(30), move |_| {
            seen.store(true, Ordering::SeqCst)
        });
        drop(guard);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "cancel must not wait for the deadline"
        );
        assert!(!fired.load(Ordering::SeqCst));
    }
}
