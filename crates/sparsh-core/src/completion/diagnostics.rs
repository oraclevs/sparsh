//! `completions doctor` and `completions debug`: why the engine answered the way it did.
//! Nothing here runs a command except the read-only providers a real Tab would run.

use std::path::{Path, PathBuf};
use std::time::Instant;

use super::{command_specs, complete, match_mode, CompletionRequest, CompletionSnapshot};
use crate::output::Report;

/// Explains one completion request. `cursor` is a byte offset; `None` means the end of `line`.
pub fn completion_debug(
    snapshot: &CompletionSnapshot,
    line: &str,
    cursor: Option<usize>,
) -> Report {
    let cursor = cursor.unwrap_or(line.len()).min(line.len());
    if !line.is_char_boundary(cursor) {
        let mut report = Report::new("completion debug");
        report.note("cursor is inside a multibyte character");
        return report;
    }
    let started = Instant::now();
    let (items, trace) =
        command_specs::with_trace(|| complete(snapshot, CompletionRequest { line, cursor }));
    let elapsed = started.elapsed();
    let (_, span) = super::classify(line, cursor);
    let mut report = Report::new(format!("input     {line:?}   cursor {cursor}"));
    report.field(
        "token",
        format!(
            "{:?} (bytes {}..{})",
            &line[span.clone()],
            span.start,
            span.end
        ),
    );
    report.field(
        "command",
        trace
            .command
            .clone()
            .unwrap_or_else(|| "(none: not an argument position)".into()),
    );
    if let Some(sub) = &trace.subcommand {
        report.field("subcommand", format!("{sub} (depth {})", trace.depth));
    }
    if let Some(option) = &trace.option {
        report.field("active option", option.clone());
    }
    if let Some(position) = trace.position {
        report.field("argument index", position.to_string());
    }
    report.field(
        "specification",
        if trace.sources.is_empty() {
            "none".into()
        } else {
            trace.sources.clone()
        },
    );
    report.field(
        "decision",
        if trace.decision.is_empty() {
            "-".into()
        } else {
            trace.decision.clone()
        },
    );
    if !trace.kind.is_empty() {
        report.field("expected value", trace.kind.clone());
    }
    if let Some(provider) = &trace.provider {
        report.field("provider", provider.clone());
    }
    if let Some(status) = &trace.provider_status {
        report.field("provider status", status.clone());
    }
    if let Some(cache) = trace.cache {
        report.field("provider cache", cache);
    }
    report.field(
        "filesystem",
        trace
            .files_fallback
            .clone()
            .unwrap_or_else(|| "not used for this position".into()),
    );
    let counts = match (trace.before, trace.after) {
        (Some(before), Some(after)) => format!(
            "{before} before matching, {after} after, {} returned",
            items.len()
        ),
        _ => format!("{} returned", items.len()),
    };
    report.field("candidates", counts);
    report.field("matching", format!("{:?}", match_mode()));
    report.field("time", format!("{elapsed:?}"));
    for item in items.iter().take(5) {
        report.note(format!("  {}", item.replacement));
    }
    if items.len() > 5 {
        report.note(format!("  … {} more", items.len() - 5));
    }
    report
}

fn sha256_of(path: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(path).ok()?;
    Some(
        Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

fn on_path(name: &str, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    std::env::split_paths(path?)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// Binary identity, configuration and cache state. Tells a stale session from a broken engine.
pub fn completion_doctor(home: Option<&Path>, path_env: Option<&std::ffi::OsStr>) -> Report {
    let mut report = Report::new("completion doctor");
    let exe = std::env::current_exe().ok();
    let running = std::fs::read_link("/proc/self/exe").ok();
    let deleted = running
        .as_ref()
        .is_some_and(|p| p.to_string_lossy().ends_with(" (deleted)"));
    report.field(
        "running binary",
        exe.as_deref()
            .map_or("?".into(), |p| p.display().to_string()),
    );
    report.field(
        "version",
        format!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION")),
    );
    let identity = |path: &Path| {
        std::fs::metadata(path)
            .ok()
            .map(|m| (m.len(), m.modified().ok()))
    };
    let running_id = exe.as_deref().filter(|_| !deleted).and_then(identity);
    if let Some((len, _)) = running_id {
        report.field("running size", format!("{len} bytes"));
    }
    if let Some(installed) = on_path("sparsh", path_env) {
        report.field("sparsh on PATH", installed.display().to_string());
        // Different length or an identical mtime settles it; only equal-length files with
        // different mtimes (a plain copy) are compared by content, because hashing is slow.
        let differs = match (running_id, identity(&installed)) {
            (Some((a, ta)), Some((b, tb))) if a == b && ta != tb => {
                exe.as_deref().and_then(sha256_of) != sha256_of(&installed)
            }
            (Some((a, _)), Some((b, _))) => a != b,
            _ => false,
        };
        if deleted || differs {
            report.field("WARNING", "this session runs an older sparsh than the one installed. Open a new shell (exit and start sparsh again) to get current completion.");
        } else {
            report.field("up to date", "this session runs the installed binary");
        }
    }
    report.field(
        "matching",
        format!("{:?} (completion.matchMode)", match_mode()),
    );
    if let Some(home) = home {
        let cache = command_specs::cache_dir()
            .unwrap_or_else(|| home.join(".cache/sparsh/.compiled/completions"));
        let count = std::fs::read_dir(&cache)
            .map(|d| {
                d.flatten()
                    .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
                    .count()
            })
            .unwrap_or(0);
        report.field(
            "spec cache",
            format!("{count} specifications in {}", cache.display()),
        );
        if count == 0 {
            report.field(
                "hint",
                "run `completions update` to build the manual-page and --help cache",
            );
        }
        let user = command_specs::spa_user_path()
            .unwrap_or_else(|| home.join(".config/sparsh/completions.spar"));
        report.field(
            "completions.spar",
            if user.is_file() {
                "present"
            } else {
                "absent (optional)"
            },
        );
        for line in command_specs::user_registration_report()
            .lines()
            .filter(|line| !line.trim().is_empty())
        {
            report.note(line.trim_start());
        }
    } else {
        report.field("HOME", "not set");
    }
    report
}
