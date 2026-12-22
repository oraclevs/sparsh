//! Fail-safe startup support: the persistent disable switch, the boot guard
//! that notices a start that never finished loading configuration, and the
//! `config` operations that only need the config root, so they keep working in
//! safe mode and in noninteractive runs.
use std::fs;
use std::path::{Path, PathBuf};

use crate::compiled_config::{self, GenerationInfo};

const DISABLED: &str = ".disabled";
const BOOT_DIR: &str = ".boot";
const FAILED_DIR: &str = ".failed";
const KEEP_FAILED: usize = 8;

/// Inputs every compiled generation must still match to be activated: the package lock. (The
/// Spar runtime that wrote it is checked separately, through the artifact's compatibility id.)
pub(crate) fn required_inputs(root: &Path) -> Vec<PathBuf> {
    let lock = root.join("SparLock.spar");
    if lock.is_file() {
        vec![lock]
    } else {
        Vec::new()
    }
}

pub fn is_disabled(root: &Path) -> bool {
    root.join(DISABLED).exists()
}

/// Returns whether the state changed.
pub fn set_disabled(root: &Path, disabled: bool) -> Result<bool, String> {
    let marker = root.join(DISABLED);
    if disabled {
        if marker.exists() {
            return Ok(false);
        }
        fs::create_dir_all(root).map_err(|error| format!("{}: {error}", root.display()))?;
        fs::write(
            &marker,
            "sparsh configuration disabled; run `config enable`\n",
        )
        .map_err(|error| format!("{}: {error}", marker.display()))?;
        Ok(true)
    } else {
        match fs::remove_file(&marker) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(format!("{}: {error}", marker.display())),
        }
    }
}

/// One file per starting process in `<root>/.boot/<pid>`, removed when the
/// process finishes loading configuration and its startup hook. A file whose
/// process is gone means that start crashed or was killed mid-load.
pub struct BootGuard(PathBuf);

impl Drop for BootGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn process_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn stale_boots(root: &Path) -> Vec<(u32, PathBuf)> {
    let Ok(entries) = fs::read_dir(root.join(BOOT_DIR)) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_string_lossy().parse::<u32>().ok()?;
            (!process_alive(pid)).then(|| (pid, entry.path()))
        })
        .collect()
}

/// Arms a guard for this process. The second value is the pid of an earlier
/// start that never finished; its leftover file is cleared so only the next
/// start is bypassed. Nothing is created when the config root does not exist.
pub fn arm_boot_guard(root: &Path) -> (Option<BootGuard>, Option<u32>) {
    if fs::create_dir_all(root).is_err() {
        return (None, None);
    }
    let crashed = stale_boots(root)
        .into_iter()
        .map(|(pid, path)| {
            let _ = fs::remove_file(path);
            pid
        })
        .next();
    let dir = root.join(BOOT_DIR);
    let path = dir.join(std::process::id().to_string());
    let armed = fs::create_dir_all(&dir)
        .and_then(|()| fs::write(&path, b""))
        .is_ok();
    (armed.then(|| BootGuard(path)), crashed)
}

/// Names one load attempt: the config sources, lock and package manifests, the active compiled
/// generation and the running binary, by path, length and modification time. Equal fingerprints mean
/// "the same inputs as last time", cheap enough to compute on every start.
pub fn fingerprint(root: &Path, inputs: &[PathBuf]) -> String {
    use sha2::{Digest, Sha256};
    let mut files = inputs.to_vec();
    files.push(root.join(".compiled/manifest.bin"));
    files.sort();
    files.dedup();
    let mut hasher = Sha256::new();
    hasher.update(compiled_config::RUNTIME_ID.as_bytes());
    for file in files {
        hasher.update(file.to_string_lossy().as_bytes());
        match fs::metadata(&file) {
            Ok(meta) => {
                let nanos = meta
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |elapsed| elapsed.as_nanos());
                hasher.update(meta.len().to_le_bytes());
                hasher.update(nanos.to_le_bytes());
            }
            Err(_) => hasher.update(b"missing"),
        }
    }
    hasher
        .finalize()
        .iter()
        .take(12)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A start of these exact inputs did not finish loading (timeout or crash). The next start uses a
/// retained generation or the defaults instead of trying again; an explicit `reload` retries.
pub struct FailedLoad {
    pub when: u64,
    pub phase: String,
    pub reason: String,
}

pub fn mark_failed(root: &Path, fingerprint: &str, phase: &str, reason: &str) {
    if !root.is_dir() {
        return;
    }
    let dir = root.join(FAILED_DIR);
    let when = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let body = format!("{when}\n{phase}\n{}\n", reason.replace('\n', " "));
    let _ = fs::create_dir_all(&dir).and_then(|()| fs::write(dir.join(fingerprint), body));
    // Bounded: keep the newest few so repeated edits cannot grow the directory.
    let mut entries = failed_loads(root);
    entries.sort_by_key(|(_, failed)| std::cmp::Reverse(failed.when));
    for (name, _) in entries.into_iter().skip(KEEP_FAILED) {
        let _ = fs::remove_file(dir.join(name));
    }
}

pub fn failed_loads(root: &Path) -> Vec<(String, FailedLoad)> {
    let Ok(entries) = fs::read_dir(root.join(FAILED_DIR)) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let text = fs::read_to_string(entry.path()).ok()?;
            let mut lines = text.lines();
            let failed = FailedLoad {
                when: lines.next()?.parse().ok()?,
                phase: lines.next()?.to_string(),
                reason: lines.next().unwrap_or("").to_string(),
            };
            Some((entry.file_name().to_string_lossy().into_owned(), failed))
        })
        .collect()
}

pub fn failed_load(root: &Path, fingerprint: &str) -> Option<FailedLoad> {
    failed_loads(root)
        .into_iter()
        .find(|(name, _)| name == fingerprint)
        .map(|(_, failed)| failed)
}

pub fn clear_failed(root: &Path) {
    let _ = fs::remove_dir_all(root.join(FAILED_DIR));
}

pub struct Check {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

fn check(name: &'static str, ok: bool, detail: impl Into<String>) -> Check {
    Check {
        name,
        ok,
        detail: detail.into(),
    }
}

/// Static diagnostics: nothing here runs user code.
pub fn doctor_checks(
    config_root: &Path,
    state_root: &Path,
    cache_root: &Path,
    entry: &Path,
    path_dirs: &[PathBuf],
) -> Vec<Check> {
    let mut checks = Vec::new();
    checks.push(check(
        "config root",
        config_root.is_dir(),
        config_root.display().to_string(),
    ));
    checks.push(check(
        "configuration enabled",
        !is_disabled(state_root),
        if is_disabled(state_root) {
            "disabled; run `config enable`"
        } else {
            "enabled"
        },
    ));
    checks.push(check(
        "config source",
        entry.is_file(),
        entry.display().to_string(),
    ));
    let lock = config_root.join("SparLock.spar");
    checks.push(check(
        "package lock",
        lock.is_file(),
        lock.display().to_string(),
    ));
    match compiled_config::generations(cache_root, &required_inputs(config_root)) {
        Ok(generations) => {
            let usable = generations.iter().filter(|g| g.valid).count();
            let active = generations.iter().find(|g| g.active);
            checks.push(check(
                "compiled generations",
                usable > 0,
                format!("{usable} usable of {} retained", generations.len()),
            ));
            checks.push(check(
                "active generation",
                active.is_some_and(|g| g.valid),
                match active {
                    Some(g) => g
                        .problem
                        .clone()
                        .unwrap_or_else(|| format!("generation {}", g.seq)),
                    None => "none (the next start compiles the source)".into(),
                },
            ));
        }
        Err(error) => checks.push(check("compiled generations", false, error)),
    }
    let crashed = stale_boots(state_root);
    checks.push(check(
        "previous starts finished",
        crashed.is_empty(),
        if crashed.is_empty() {
            "yes".to_string()
        } else {
            format!(
                "{} earlier start(s) never finished loading configuration",
                crashed.len()
            )
        },
    ));
    let failed = failed_loads(state_root);
    checks.push(check(
        "no recorded load failures",
        failed.is_empty(),
        match failed.iter().max_by_key(|(_, f)| f.when) {
            None => "none".to_string(),
            Some((_, f)) => format!(
                "last at {}: {} ({}); `reload` retries the current source",
                created_text(f.when),
                f.reason,
                f.phase
            ),
        },
    ));
    let has = |dir: &str| path_dirs.iter().any(|entry| entry == Path::new(dir));
    checks.push(check(
        "PATH has system directories",
        has("/usr/bin") || has("/bin"),
        if has("/usr/bin") || has("/bin") {
            "yes"
        } else {
            "missing /usr/bin and /bin; run `path append /usr/bin`"
        },
    ));
    checks.push(check(
        "fallback system shell",
        Path::new("/bin/sh").exists(),
        "/bin/sh (keep an independent recovery path before using sparsh as a login shell)",
    ));
    checks
}

pub fn created_text(seconds: u64) -> String {
    if seconds == 0 {
        "unknown".into()
    } else {
        crate::listing::format_iso8601(seconds as i64)
    }
}

/// Plain text for `config` when it runs somewhere the session cannot answer
/// with a table (a Spar function body, a pipeline).
pub fn run_text(
    args: &[String],
    config_root: Option<&Path>,
    state_root: Option<&Path>,
    cache_root: Option<&Path>,
    path_dirs: &[PathBuf],
) -> (String, String, i32) {
    let (Some(config_root), Some(state_root), Some(cache_root)) =
        (config_root, state_root, cache_root)
    else {
        return (String::new(), "config: HOME is not set\n".into(), 1);
    };
    let fail = |message: String| (String::new(), format!("config: {message}\n"), 1);
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] | ["status"] => {
            let list = compiled_config::generations(cache_root, &required_inputs(config_root))
                .unwrap_or_default();
            let active = list
                .iter()
                .find(|g| g.active)
                .map_or("none".to_string(), |g| g.seq.to_string());
            (
                format!(
                    "config root: {}\nconfiguration: {}\nactive generation: {active}\nretained generations: {} ({} usable)\n",
                    config_root.display(),
                    if is_disabled(state_root) { "disabled" } else { "enabled" },
                    list.len(),
                    list.iter().filter(|g| g.valid).count(),
                ),
                String::new(),
                0,
            )
        }
        ["doctor", ..] => {
            let entry = config_root.join("config.spar");
            let mut out = String::new();
            let mut failed = false;
            for c in doctor_checks(config_root, state_root, cache_root, &entry, path_dirs) {
                failed |= !c.ok;
                out.push_str(&format!(
                    "{} {}: {}\n",
                    if c.ok { "ok  " } else { "FAIL" },
                    c.name,
                    c.detail
                ));
            }
            (out, String::new(), i32::from(failed))
        }
        ["generations"] => {
            match compiled_config::generations(cache_root, &required_inputs(config_root)) {
                Ok(list) => (generation_lines(&list), String::new(), 0),
                Err(error) => fail(error),
            }
        }
        ["disable"] => match set_disabled(state_root, true) {
            Ok(_) => (
                "configuration disabled; run `config enable` to restore it\n".into(),
                String::new(),
                0,
            ),
            Err(error) => fail(error),
        },
        ["enable"] => match set_disabled(state_root, false) {
            Ok(_) => ("configuration enabled\n".into(), String::new(), 0),
            Err(error) => fail(error),
        },
        ["rollback"] | ["rollback", _] => {
            let target = match args.get(1).map(|id| id.parse::<u64>()) {
                None => None,
                Some(Ok(id)) => Some(id),
                Some(Err(_)) => return fail("rollback takes a generation number".into()),
            };
            match compiled_config::rollback(cache_root, target, &required_inputs(config_root)) {
                Ok(seq) => (
                    format!("generation {seq} is active; restart sparsh to apply it\n"),
                    String::new(),
                    0,
                ),
                Err(error) => fail(error),
            }
        }
        _ => fail(
            "usage: config [status | generations | rollback [ID] | disable | enable | doctor]"
                .into(),
        ),
    }
}

fn generation_lines(list: &[GenerationInfo]) -> String {
    let mut out = String::new();
    for g in list {
        out.push_str(&format!(
            "{} {:>4}  {}  {}  {}/{}  {}\n",
            if g.active { "*" } else { " " },
            g.seq,
            if g.valid { "valid  " } else { "invalid" },
            created_text(g.created),
            g.profile,
            g.theme,
            g.problem.as_deref().unwrap_or(""),
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disable_switch_is_persistent_and_idempotent() {
        let root = tempfile::tempdir().unwrap();
        assert!(!is_disabled(root.path()));
        assert!(set_disabled(root.path(), true).unwrap());
        assert!(!set_disabled(root.path(), true).unwrap());
        assert!(is_disabled(root.path()));
        assert!(set_disabled(root.path(), false).unwrap());
        assert!(!set_disabled(root.path(), false).unwrap());
    }

    #[test]
    fn boot_guard_flags_only_dead_earlier_starts_and_clears_them() {
        let root = tempfile::tempdir().unwrap();
        let (guard, crashed) = arm_boot_guard(root.path());
        assert!(guard.is_some() && crashed.is_none());
        // A live concurrent shell is not a crash.
        let (second, crashed) = arm_boot_guard(root.path());
        assert!(crashed.is_none());
        drop(second);
        // A pid that cannot exist stands for a start that died mid-load.
        fs::write(root.path().join(BOOT_DIR).join("4194300"), b"").unwrap();
        let (third, crashed) = arm_boot_guard(root.path());
        assert_eq!(crashed, Some(4194300));
        drop(third);
        let (_, crashed) = arm_boot_guard(root.path());
        assert_eq!(
            crashed, None,
            "the stale file is cleared, so only one start is bypassed"
        );
        drop(guard);
        assert_eq!(fs::read_dir(root.path().join(BOOT_DIR)).unwrap().count(), 0);
    }

    #[test]
    fn failed_load_markers_are_keyed_bounded_and_clearable() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("config.spar");
        fs::write(&src, "a").unwrap();
        let first = fingerprint(root.path(), std::slice::from_ref(&src));
        assert_eq!(first, fingerprint(root.path(), std::slice::from_ref(&src)));
        mark_failed(root.path(), &first, "evaluate", "timed out after 20s");
        let found = failed_load(root.path(), &first).unwrap();
        assert_eq!(
            (found.phase.as_str(), found.reason.as_str()),
            ("evaluate", "timed out after 20s")
        );
        // Editing the source changes the fingerprint, so the new source is tried.
        fs::write(&src, "different length").unwrap();
        let second = fingerprint(root.path(), &[src]);
        assert_ne!(first, second);
        assert!(failed_load(root.path(), &second).is_none());
        for n in 0..20 {
            mark_failed(root.path(), &format!("fp{n:02}"), "p", "r");
        }
        assert!(failed_loads(root.path()).len() <= KEEP_FAILED);
        clear_failed(root.path());
        assert!(failed_loads(root.path()).is_empty());
    }

    #[test]
    fn guard_creates_a_missing_state_root() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("sparsh-state");
        assert!(arm_boot_guard(&root).0.is_some());
        assert!(root.is_dir());
    }
}
