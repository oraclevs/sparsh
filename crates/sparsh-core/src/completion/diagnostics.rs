//! `completions doctor` and `completions debug`: why the engine answered the way it did.
//! Nothing here runs a command except the read-only providers a real Tab would run.

use std::path::{Path, PathBuf};
use std::time::Instant;

use super::{command_specs, complete, match_mode, CompletionRequest, CompletionSnapshot};

/// Explains one completion request. `cursor` is a byte offset; `None` means the end of `line`.
pub fn completion_debug(snapshot: &CompletionSnapshot, line: &str, cursor: Option<usize>) -> String {
    let cursor = cursor.unwrap_or(line.len()).min(line.len());
    if !line.is_char_boundary(cursor) {
        return "cursor is inside a multibyte character\n".into();
    }
    let started = Instant::now();
    let (items, trace) = command_specs::with_trace(|| complete(snapshot, CompletionRequest { line, cursor }));
    let elapsed = started.elapsed();
    let (_, span) = super::classify(line, cursor);
    let row = |label: &str, value: String| format!("  {label:<18}{value}\n");
    let mut out = format!("input     {line:?}   cursor {cursor}\n");
    out += &row("token", format!("{:?} (bytes {}..{})", &line[span.clone()], span.start, span.end));
    out += &row("command", trace.command.clone().unwrap_or_else(|| "(none: not an argument position)".into()));
    if let Some(sub) = &trace.subcommand {
        out += &row("subcommand", format!("{sub} (depth {})", trace.depth));
    }
    if let Some(option) = &trace.option {
        out += &row("active option", option.clone());
    }
    if let Some(position) = trace.position {
        out += &row("argument index", position.to_string());
    }
    out += &row("specification", if trace.sources.is_empty() { "none".into() } else { trace.sources.clone() });
    out += &row("decision", if trace.decision.is_empty() { "-".into() } else { trace.decision.clone() });
    if !trace.kind.is_empty() {
        out += &row("expected value", trace.kind.clone());
    }
    if let Some(provider) = &trace.provider {
        out += &row("provider", provider.clone());
    }
    if let Some(status) = &trace.provider_status {
        out += &row("provider status", status.clone());
    }
    if let Some(cache) = trace.cache {
        out += &row("provider cache", cache.into());
    }
    out += &row(
        "filesystem",
        trace.files_fallback.clone().unwrap_or_else(|| "not used for this position".into()),
    );
    let counts = match (trace.before, trace.after) {
        (Some(before), Some(after)) => format!("{before} before matching, {after} after, {} returned", items.len()),
        _ => format!("{} returned", items.len()),
    };
    out += &row("candidates", counts);
    out += &row("matching", format!("{:?}", match_mode()));
    out += &row("time", format!("{elapsed:?}"));
    for item in items.iter().take(5) {
        out += &format!("    {}\n", item.replacement);
    }
    if items.len() > 5 {
        out += &format!("    … {} more\n", items.len() - 5);
    }
    out
}

fn sha256_of(path: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(path).ok()?;
    Some(Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect())
}

fn on_path(name: &str, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    std::env::split_paths(path?).map(|dir| dir.join(name)).find(|candidate| candidate.is_file())
}

/// Binary identity, configuration and cache state. Tells a stale session from a broken engine.
pub fn completion_doctor(home: Option<&Path>, path_env: Option<&std::ffi::OsStr>) -> String {
    let mut out = String::from("completion doctor\n");
    let exe = std::env::current_exe().ok();
    let running = std::fs::read_link("/proc/self/exe").ok();
    let deleted = running.as_ref().is_some_and(|p| p.to_string_lossy().ends_with(" (deleted)"));
    out += &format!("  running binary    {}\n", exe.as_deref().map_or("?".into(), |p| p.display().to_string()));
    out += &format!("  version           {} {}\n", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
    let running_hash = exe.as_deref().filter(|_| !deleted).and_then(sha256_of);
    if let Some(hash) = &running_hash {
        out += &format!("  running sha256    {}\n", &hash[..16]);
    }
    if let Some(installed) = on_path("sparsh", path_env) {
        let installed_hash = sha256_of(&installed);
        out += &format!("  sparsh on PATH    {}\n", installed.display());
        if deleted || (running_hash.is_some() && installed_hash.is_some() && running_hash != installed_hash) {
            out += "  WARNING           this session runs an older sparsh than the one installed. Open a new shell (exit and start sparsh again) to get current completion.\n";
        } else {
            out += "  up to date        this session runs the installed binary\n";
        }
    }
    out += &format!("  matching          {:?} (completion.matchMode)\n", match_mode());
    if let Some(home) = home {
        let cache = home.join(".sparsh/.compiled/completions");
        let count = std::fs::read_dir(&cache).map(|d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json")).count()).unwrap_or(0);
        out += &format!("  spec cache        {count} specifications in {}\n", cache.display());
        if count == 0 {
            out += "  hint              run `completions update` to build the manual-page and --help cache\n";
        }
        let user = home.join(".sparsh/src/completions.spar");
        out += &format!("  completions.spar  {}\n", if user.is_file() { "present" } else { "absent (optional)" });
        out += &command_specs::user_registration_report();
    } else {
        out += "  HOME              not set\n";
    }
    out
}
