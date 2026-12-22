//! Dynamic completion providers written in Spar.
//!
//! The functions live in the user's `$XDG_CONFIG_HOME/sparsh/completions.spar`. They run in a
//! separate `sparsh --completion-worker` process, never in the shell: the interpreter
//! is single-threaded, a callback that never returns must be killable, and the
//! worker's imports are paid for once rather than on every Tab. The worker is a
//! plain child process with the user's own privileges. It is not a sandbox.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value as Json};

const STARTUP_DEADLINE: Duration = Duration::from_secs(5);
const MAX_LINE: usize = 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 64;
const MAX_TEXT: usize = 512;

/// One callback registration from a specification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CallbackSpec {
    pub function: String,
    pub timeout_ms: u64,
    pub cache_seconds: u64,
    pub limit: usize,
}

impl CallbackSpec {
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.splitn(4, ':');
        let function = parts.next()?;
        let valid = !function.is_empty()
            && function.len() <= 64
            && function
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_');
        valid.then_some(())?;
        Some(Self {
            function: function.to_owned(),
            timeout_ms: parts.next()?.parse::<u64>().ok()?.clamp(50, 5_000),
            cache_seconds: parts.next()?.parse::<u64>().ok()?.min(300),
            limit: parts.next()?.parse::<usize>().ok()?.clamp(1, 1_000),
        })
    }

    pub fn render(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.function, self.timeout_ms, self.cache_seconds, self.limit
        )
    }
}

/// What a callback is told about the request. Mirrors the SDK's `SparshCompletionContext`.
#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct RequestContext {
    pub input: String,
    pub cursor: usize,
    pub command: String,
    pub subcommand: String,
    pub option: String,
    pub position: usize,
    pub token: String,
    pub prefix: String,
    pub cwd: String,
    pub home: String,
    pub words: Vec<String>,
}

/// One candidate as the callback returned it (`SparshCandidate`).
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub text: String,
    pub label: String,
    pub description: String,
    pub category: String,
    pub replace_start: Option<usize>,
    pub replace_end: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SourceId {
    path: PathBuf,
    signature: (SystemTime, u64),
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    replies: Receiver<Json>,
    source: SourceId,
    functions: Vec<String>,
    next_id: u64,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

static WORKER: Mutex<Option<Worker>> = Mutex::new(None);
type BlockedCalls = HashMap<(SourceId, String), (u32, Instant, String)>;
static BLOCKED: OnceLock<Mutex<BlockedCalls>> = OnceLock::new();
type ResultCache = HashMap<(SourceId, String, String), (Instant, Vec<Candidate>)>;
static RESULTS: OnceLock<Mutex<ResultCache>> = OnceLock::new();

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The program that serves `--completion-worker`. Tests point this at a stand-in.
fn worker_program() -> Option<PathBuf> {
    std::env::var_os("SPARSH_COMPLETION_WORKER_EXE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
}

fn spawn(path: &Path) -> Result<Worker, String> {
    let program = worker_program().ok_or("cannot locate the sparsh executable")?;
    let source = source_id(path).ok_or_else(|| format!("{} is unreadable", path.display()))?;
    let mut child = Command::new(program)
        .arg("--completion-worker")
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("cannot start the completion worker: {error}"))?;
    let stdin = child.stdin.take().ok_or("worker has no stdin")?;
    let stdout = child.stdout.take().ok_or("worker has no stdout")?;
    let (sender, replies) = mpsc::sync_channel(16);
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut line = String::new();
            match reader.by_ref().take(MAX_LINE as u64).read_line(&mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            if let Ok(value) = serde_json::from_str::<Json>(&line) {
                if sender.send(value).is_err() {
                    return;
                }
            }
        }
    });
    let mut worker = Worker {
        child,
        stdin,
        replies,
        source,
        functions: Vec::new(),
        next_id: 1,
    };
    match worker.replies.recv_timeout(STARTUP_DEADLINE) {
        Ok(hello) if hello.get("ready").is_some() => {
            worker.functions = hello["functions"]
                .as_array()
                .map(|names| {
                    names
                        .iter()
                        .filter_map(|n| n.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            Ok(worker)
        }
        Ok(failure) => Err(failure["fatal"]
            .as_str()
            .unwrap_or("worker failed to start")
            .to_owned()),
        Err(_) => Err("the completion worker did not become ready in time".into()),
    }
}

fn signature(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn source_id(path: &Path) -> Option<SourceId> {
    Some(SourceId {
        path: path.to_path_buf(),
        signature: signature(path)?,
    })
}

/// Names of the functions `completions.spar` defines, or why it cannot load (for `completions doctor`).
pub(crate) fn defined_functions(path: &Path) -> Result<Vec<String>, String> {
    let mut guard = lock(&WORKER);
    ensure(&mut guard, path)?;
    Ok(guard
        .as_ref()
        .map(|w| w.functions.clone())
        .unwrap_or_default())
}

fn ensure(slot: &mut Option<Worker>, path: &Path) -> Result<(), String> {
    let current = source_id(path);
    if slot
        .as_ref()
        .is_some_and(|w| Some(&w.source) != current.as_ref())
    {
        *slot = None; // the source changed: reload it
    }
    if slot.is_none() {
        *slot = Some(spawn(path)?);
    }
    Ok(())
}

/// Time left in a function's backoff and the failure that caused it.
fn blocked(source: &SourceId, function: &str) -> Option<(Duration, String)> {
    let map = BLOCKED.get_or_init(Default::default);
    let guard = lock(map);
    let (_, until, error) = guard.get(&(source.clone(), function.to_owned()))?;
    until
        .checked_duration_since(Instant::now())
        .map(|left| (left, error.clone()))
}

fn record_failure(source: &SourceId, function: &str, error: &str) {
    let mut guard = lock(BLOCKED.get_or_init(Default::default));
    let key = (source.clone(), function.to_owned());
    let failures = guard.get(&key).map_or(0, |(n, _, _)| *n) + 1;
    if guard.len() >= 64 && !guard.contains_key(&key) {
        guard.clear();
    }
    guard.insert(
        key,
        (
            failures,
            Instant::now() + Duration::from_secs(1 << failures.min(5)),
            error.to_owned(),
        ),
    );
}

fn clear_failure(source: &SourceId, function: &str) {
    lock(BLOCKED.get_or_init(Default::default)).remove(&(source.clone(), function.to_owned()));
}

fn cache_key(context: &RequestContext) -> String {
    format!(
        "{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}",
        context.command,
        context.subcommand,
        context.option,
        context.position,
        context.prefix,
        context.cwd
    )
}

/// Runs a callback and returns its candidates, capped at `spec.limit`.
/// `cached_only` serves from the result cache and never starts or talks to a process.
pub(crate) fn run_callback(
    spec: &CallbackSpec,
    context: &RequestContext,
    path: &Path,
    cached_only: bool,
) -> Result<Vec<Candidate>, String> {
    let source = source_id(path).ok_or_else(|| format!("{} is unreadable", path.display()))?;
    let key = (source.clone(), spec.function.clone(), cache_key(context));
    let results = RESULTS.get_or_init(Default::default);
    if let Some((at, found)) = lock(results).get(&key) {
        if at.elapsed() < Duration::from_secs(spec.cache_seconds) {
            super::command_specs::note(|t| t.cache = Some("hit"));
            return Ok(found.clone());
        }
    }
    if cached_only {
        return Err("not run: keystroke-time lookups use the cache only".into());
    }
    if let Some((wait, error)) = blocked(&source, &spec.function) {
        return Err(format!("backing off for {wait:.1?} after: {error}"));
    }
    super::command_specs::note(|t| t.cache = Some("miss"));
    let outcome = call_worker(spec, context, path);
    match &outcome {
        Ok(found) => {
            clear_failure(&source, &spec.function);
            let mut guard = lock(results);
            if guard.len() >= MAX_CACHE_ENTRIES {
                guard.clear();
            }
            guard.insert(key, (Instant::now(), found.clone()));
        }
        Err(error) => record_failure(&source, &spec.function, error),
    }
    outcome
}

fn call_worker(
    spec: &CallbackSpec,
    context: &RequestContext,
    path: &Path,
) -> Result<Vec<Candidate>, String> {
    let mut guard = lock(&WORKER);
    ensure(&mut guard, path)?;
    let worker = guard.as_mut().ok_or("no worker")?;
    if !worker.functions.contains(&spec.function) {
        return Err(format!(
            "completions.spar defines no function `{}`",
            spec.function
        ));
    }
    let id = worker.next_id;
    worker.next_id += 1;
    let request =
        json!({"id": id, "function": spec.function, "context": context, "limit": spec.limit});
    let sent = writeln!(worker.stdin, "{request}").and_then(|_| worker.stdin.flush());
    if sent.is_err() {
        *guard = None;
        return Err("the completion worker exited".into());
    }
    let deadline = Instant::now() + Duration::from_millis(spec.timeout_ms);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match worker.replies.recv_timeout(remaining) {
            // A reply to an earlier, abandoned request is stale: drop it.
            Ok(reply) if reply["id"].as_u64() != Some(id) => continue,
            Ok(reply) => {
                if let Some(error) = reply["error"].as_str() {
                    return Err(error.to_owned());
                }
                return Ok(parse_candidates(&reply["candidates"], spec.limit));
            }
            Err(_) => {
                // Only killing the process stops a callback that does not return.
                *guard = None;
                return Err(format!(
                    "`{}` timed out after {} ms",
                    spec.function, spec.timeout_ms
                ));
            }
        }
    }
}

fn parse_candidates(value: &Json, limit: usize) -> Vec<Candidate> {
    let text = |item: &Json, key: &str| {
        item[key]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(MAX_TEXT)
            .collect::<String>()
    };
    let offset =
        |item: &Json, key: &str| item[key].as_i64().filter(|n| *n >= 0).map(|n| n as usize);
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let candidate = Candidate {
                text: text(item, "text"),
                label: text(item, "label"),
                description: text(item, "description"),
                category: text(item, "category"),
                replace_start: offset(item, "replaceStart"),
                replace_end: offset(item, "replaceEnd"),
            };
            (!candidate.text.is_empty() && !candidate.text.contains('\n')).then_some(candidate)
        })
        .take(limit)
        .collect()
}

// ---- worker process ------------------------------------------------------------------

/// Entry point of `sparsh --completion-worker FILE`: serves callbacks on stdin/stdout, one
/// JSON object per line. User code that prints must not corrupt the channel, so the real
/// stdout is duplicated for the protocol and fd 1 is pointed at /dev/null.
pub fn serve_completion_worker(path: &Path) -> i32 {
    use std::os::fd::FromRawFd;
    // SAFETY: dup/dup2/open on process-owned descriptors; the duplicate is owned by the File.
    let mut channel = unsafe {
        let duplicate = libc::dup(1);
        if duplicate < 0 {
            return 1;
        }
        let null = libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY);
        if null >= 0 {
            libc::dup2(null, 1);
            libc::close(null);
        }
        std::fs::File::from_raw_fd(duplicate)
    };
    let mut send = |value: Json| {
        let _ = writeln!(channel, "{value}");
        let _ = channel.flush();
    };
    let loaded = match WorkerRuntime::load(path) {
        Ok(runtime) => runtime,
        Err(error) => {
            send(json!({"fatal": error}));
            return 1;
        }
    };
    send(json!({"ready": true, "functions": loaded.functions}));
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    loop {
        let mut line = String::new();
        match reader.by_ref().take(MAX_LINE as u64).read_line(&mut line) {
            Ok(0) | Err(_) => return 0,
            Ok(_) => {}
        }
        let Ok(request) = serde_json::from_str::<Json>(&line) else {
            continue;
        };
        let id = request["id"].clone();
        let limit = request["limit"].as_u64().unwrap_or(200) as usize;
        let reply = match loaded.call(
            request["function"].as_str().unwrap_or(""),
            &request["context"],
            limit,
        ) {
            Ok(candidates) => json!({"id": id, "candidates": candidates}),
            Err(error) => json!({"id": id, "error": error}),
        };
        send(reply);
    }
}

struct WorkerRuntime {
    program: std::sync::Arc<spar::CompiledProgram>,
    prepared: spar::PreparedRuntime,
    functions: Vec<String>,
}

impl WorkerRuntime {
    fn load(path: &Path) -> Result<Self, String> {
        let source =
            std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let base = path
            .parent()
            .ok_or("completions.spar has no parent directory")?;
        let mut engine = spar::Engine::default()
            .with_base_dir(base)
            .with_package_command("pkg");
        if let Some(root) = base
            .ancestors()
            .find(|dir| dir.join("SparManifest.spar").is_file())
        {
            let lock = root.join(spar::package::PACKAGE_LOCK_FILE);
            if lock.is_file() {
                let lockfile = spar::package::Lockfile::read(&lock)
                    .map_err(|e| format!("{}: {e}", lock.display()))?;
                let store = spar::package::PackageStore::new(spar::package::StorePaths::from_env());
                engine =
                    engine.with_locator(spar::package::ModuleLocator::for_root(lockfile, store));
            }
        }
        let mut session = engine.session();
        session.eval(&source).map_err(join_errors)?;
        let functions: Vec<String> = session.function_names().map(str::to_owned).collect();
        let program = session.compile_committed().map_err(join_errors)?;
        let prepared = spar::PreparedRuntime::new(
            std::sync::Arc::clone(&program),
            spar::RuntimeContext::for_base_dir(program.base_dir()),
        )
        .map_err(join_errors)?;
        Ok(Self {
            program,
            prepared,
            functions,
        })
    }

    fn call(&self, function: &str, context: &Json, limit: usize) -> Result<Vec<Json>, String> {
        let entry = self
            .program
            .function_entry(function)
            .ok_or_else(|| format!("no function `{function}`"))?;
        let argument = spar::Value::from_config(to_config(context));
        let result = self
            .prepared
            .call(
                spar::Value::Function(entry),
                vec![argument],
                spar::RuntimeContext::for_base_dir(self.program.base_dir()),
            )
            .map_err(join_errors)?;
        let config = result
            .try_into_config(&spar::Span::dummy())
            .map_err(|e| e.to_string())?;
        let spar::ConfigValue::List(items) = config else {
            return Err(format!("`{function}` must return List<SparshCandidate>"));
        };
        Ok(items
            .into_iter()
            .take(limit)
            .map(|item| from_config(&item))
            .collect())
    }
}

fn join_errors(errors: Vec<spar::SparError>) -> String {
    errors
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

fn to_config(value: &Json) -> spar::ConfigValue {
    use spar::ConfigValue as C;
    match value {
        Json::Null => C::Str(String::new()),
        Json::Bool(b) => C::Bool(*b),
        Json::Number(n) => n
            .as_i64()
            .map_or_else(|| C::Float(n.as_f64().unwrap_or(0.0)), C::Int),
        Json::String(s) => C::Str(s.clone()),
        Json::Array(items) => C::List(items.iter().map(to_config).collect()),
        Json::Object(map) => {
            C::Object(map.iter().map(|(k, v)| (k.clone(), to_config(v))).collect())
        }
    }
}

fn from_config(value: &spar::ConfigValue) -> Json {
    use spar::ConfigValue as C;
    match value {
        C::Str(s) => json!(s),
        C::Int(n) => json!(n),
        C::Float(n) => json!(n),
        C::Bool(b) => json!(b),
        C::List(items) => Json::Array(items.iter().map(from_config).collect()),
        C::Object(map) => Json::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), from_config(v)))
                .collect(),
        ),
        C::Nominal(nominal) => match &nominal.kind {
            spar::evaluator::NominalKind::Struct => from_config(&nominal.value),
            spar::evaluator::NominalKind::Enum(variant) => json!(variant),
        },
        C::Option(Some(inner)) => from_config(inner),
        _ => Json::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_results_are_scoped_to_source_path_and_revision() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.spar");
        let second = dir.path().join("second.spar");
        std::fs::write(&first, "old").unwrap();
        std::fs::write(&second, "old").unwrap();

        let original = source_id(&first).unwrap();
        let other_path = source_id(&second).unwrap();
        let mut results = ResultCache::new();
        let key = |source: SourceId| (source, "targets".into(), "same context".into());
        results.insert(
            key(original.clone()),
            (Instant::now(), vec![Candidate::default()]),
        );
        assert!(!results.contains_key(&key(other_path)));

        std::fs::write(&first, "new revision").unwrap();
        assert!(!results.contains_key(&key(source_id(&first).unwrap())));
        assert!(results.contains_key(&key(original)));
    }

    #[test]
    fn registration_text_round_trips_and_is_bounded() {
        let spec = CallbackSpec {
            function: "targets".into(),
            timeout_ms: 800,
            cache_seconds: 2,
            limit: 200,
        };
        assert_eq!(CallbackSpec::parse(&spec.render()), Some(spec));
        assert_eq!(CallbackSpec::parse("bad name:1:1:1"), None);
        assert_eq!(
            CallbackSpec::parse("f:1:9999:99999").map(|s| (s.timeout_ms, s.cache_seconds, s.limit)),
            Some((50, 300, 1000))
        );
    }

    #[test]
    fn candidates_are_capped_and_malformed_ones_dropped() {
        let reply = json!([{"text": "a"}, {"text": ""}, {"text": "b\nc"}, {"text": "d", "description": "x", "replaceStart": 3, "replaceEnd": -1}, {"text": "e"}]);
        let found = parse_candidates(&reply, 3);
        assert_eq!(
            found.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            ["a", "d", "e"]
        );
        assert_eq!(
            (found[1].replace_start, found[1].replace_end),
            (Some(3), None)
        );
    }

    #[test]
    fn json_and_spar_values_convert_both_ways() {
        let context = json!({"input": "x ", "cursor": 2, "words": ["a", "b"], "ok": true});
        assert_eq!(from_config(&to_config(&context)), context);
    }
}
