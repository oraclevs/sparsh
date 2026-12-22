//! Command argument completions. Man pages are parsed only by an explicit update.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use super::callback::{self, CallbackSpec, RequestContext};
use super::{
    active_token_start, parse_statement, statement_before, CompletionItem, CompletionSnapshot,
    ItemKind, PathCompletionMode,
};

const MAX_PAGE_BYTES: u64 = 1_048_576;
const MAX_COMPRESSED_BYTES: u64 = 524_288;
const MAX_OPTIONS: usize = 256;
const MAX_COMMANDS: usize = 4_096;
const MAX_SPEC_OUTPUT_BYTES: u64 = 4 * 1_048_576;
const SPEC_LOAD_DEADLINE: Duration = Duration::from_secs(5);
const SPEC_FRESHNESS_INTERVAL: Duration = Duration::from_millis(500);

/// What the engine decided for one completion request; filled only while `with_trace` runs.
#[derive(Clone, Debug, Default)]
pub(crate) struct Trace {
    pub command: Option<String>,
    pub subcommand: Option<String>,
    pub depth: usize,
    pub position: Option<usize>,
    pub option: Option<String>,
    pub sources: String,
    pub decision: String,
    pub kind: String,
    pub before: Option<usize>,
    pub after: Option<usize>,
    pub provider: Option<String>,
    pub provider_status: Option<String>,
    pub cache: Option<&'static str>,
    pub files_fallback: Option<String>,
}

thread_local! {
    static TRACE: std::cell::RefCell<Option<Trace>> = const { std::cell::RefCell::new(None) };
}

thread_local! {
    static REQUEST: std::cell::RefCell<RequestContext> = std::cell::RefCell::new(RequestContext::default());
}

fn request(f: impl FnOnce(&mut RequestContext)) {
    REQUEST.with(|r| f(&mut r.borrow_mut()));
}

pub(super) fn note(f: impl FnOnce(&mut Trace)) {
    TRACE.with(|trace| {
        if let Some(trace) = trace.borrow_mut().as_mut() {
            f(trace);
        }
    });
}

pub(super) fn with_trace<R>(f: impl FnOnce() -> R) -> (R, Trace) {
    TRACE.with(|trace| *trace.borrow_mut() = Some(Trace::default()));
    let result = f();
    let trace = TRACE
        .with(|trace| trace.borrow_mut().take())
        .unwrap_or_default();
    (result, trace)
}

/// Where the specification for `command` (optionally `sub`) comes from, in priority order.
pub(super) fn describe_sources(
    command: &str,
    sub: Option<&str>,
    user_completions_disabled: bool,
) -> String {
    let key = match sub {
        None => command.to_owned(),
        Some(name) => format!("{command}.{name}"),
    };
    let manual_key = match sub {
        None => command.to_owned(),
        Some(name) => format!("{command}-{}", name.replace(' ', "-")),
    };
    let mut sources = Vec::new();
    if !user_completions_disabled && user_spec(&key).is_some() {
        sources.push("your completions.spar / completions JSON");
    }
    if bundled_spec(command, sub).is_some() {
        sources.push("bundled typed knowledge");
    }
    if cached_spec(&manual_key).is_some() {
        sources.push("manual-page/help cache");
    }
    if sources.is_empty() {
        "none".into()
    } else {
        sources.join(" + ")
    }
}

impl ValueKind {
    fn label(&self) -> String {
        match self {
            Self::Unknown => "unknown (generic fallback)".into(),
            Self::Nothing => "free text (no completion)".into(),
            Self::Files(ext) if ext.is_empty() => "local file or directory".into(),
            Self::Files(ext) => format!("local file ({}) or directory", ext.join("/")),
            Self::Directory => "local directory".into(),
            Self::Executable => "executable".into(),
            Self::RemotePath => "remote path (never local files)".into(),
            Self::Command { argv, .. } => format!("provider: {}", argv.join(" ")),
            Self::Hosts => "ssh host".into(),
            Self::Callback(spec) => format!("SPA callback {}()", spec.function),
        }
    }
}

type SpecCache = HashMap<String, Option<Spec>>;
type UserSpecCache = HashMap<String, (Instant, Option<Spec>)>;
static CACHE: OnceLock<Mutex<SpecCache>> = OnceLock::new();
static USER_CACHE: OnceLock<Mutex<UserSpecCache>> = OnceLock::new();
static SPA_USER_CACHE: OnceLock<Mutex<SpaUserCache>> = OnceLock::new();

#[derive(Default)]
struct SpaUserCache {
    path: PathBuf,
    signature: Option<(SystemTime, u64)>,
    loading: Option<PathBuf>,
    generation: u64,
    checked_at: Option<Instant>,
    specs: HashMap<String, Spec>,
}

impl SpaUserCache {
    fn set_path(&mut self, path: &Path) {
        if self.path != path {
            self.path = path.to_path_buf();
            self.signature = None;
            self.loading = None;
            self.generation = self.generation.wrapping_add(1);
            self.checked_at = None;
            self.specs.clear();
        }
    }

    fn is_current_load(&self, path: &Path, generation: u64) -> bool {
        self.path == path && self.loading.as_deref() == Some(path) && self.generation == generation
    }

    fn set_loaded(
        &mut self,
        signature: Option<(SystemTime, u64)>,
        loaded: Result<HashMap<String, Spec>, String>,
    ) {
        match loaded {
            Ok(specs) => {
                self.specs = specs;
                self.signature = signature;
            }
            Err(_) => {
                self.specs.clear();
                self.signature = None;
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Spec {
    options: Vec<OptionDef>,
    subcommands: Vec<(String, String)>,
    positionals: Vec<PositionalDef>,
    /// The last positional repeats (`systemctl start UNIT...`).
    variadic: bool,
}

#[derive(Clone, Debug)]
struct OptionDef {
    name: String,
    description: String,
    values: Vec<String>,
    takes_value: bool,
    kind: ValueKind,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct PositionalDef {
    choices: Vec<String>,
    kind: ValueKind,
}

/// What a value may be. `Unknown` means the documentation did not say, so the
/// generic fallback applies; every other kind is a firm statement that
/// suppresses unrelated suggestions.
#[derive(Clone, Debug, Default, PartialEq)]
enum ValueKind {
    #[default]
    Unknown,
    /// No completion makes sense (a new name, a number, free text).
    Nothing,
    /// Local files, optionally only these extensions; directories stay for navigation.
    Files(Vec<String>),
    Directory,
    Executable,
    /// A path on another machine or device; local files are never offered.
    RemotePath,
    /// Candidates from a bounded subprocess: first field of each line after `skip` lines.
    Command {
        argv: Vec<String>,
        skip: usize,
    },
    /// Host names from `~/.ssh/config` and `~/.ssh/known_hosts`.
    Hosts,
    /// A function in `completions.spar`, run in the completion worker process.
    Callback(CallbackSpec),
}

const GIT_REFS: &str =
    "command:0:git for-each-ref --format=%(refname:short) refs/heads refs/tags refs/remotes";
const ADB_SERIALS: &str = "command:1:adb devices";

/// Named read-only listings that back typed positions and option values.
fn provider(name: &str) -> Option<ValueKind> {
    let spec = match name {
        "adb-serial" => ADB_SERIALS,
        "git-ref" => GIT_REFS,
        "git-branch" => "command:0:git for-each-ref --format=%(refname:short) refs/heads",
        "git-remote" => "command:0:git remote",
        "systemd-unit" => {
            "command:0:systemctl list-units --all --plain --no-legend --no-pager --full"
        }
        "systemd-unit-file" => "command:0:systemctl list-unit-files --plain --no-legend --no-pager",
        "rustup-toolchain" => "command:0:rustup toolchain list",
        "rustup-target" => "command:0:rustup target list",
        "ssh-host" => return Some(ValueKind::Hosts),
        _ => return None,
    };
    ValueKind::parse(spec)
}

impl ValueKind {
    /// Reads the SDK shape (`kind: SparshValueKind`, `extensions`, `command`) or the older
    /// `"kind": "file:apk"` string. `None` is an invalid description.
    fn from_json(entry: &Value) -> Option<Self> {
        let words = |key: &str, limit: usize| -> Vec<String> {
            entry
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|w| w.len() <= 256)
                .take(limit)
                .map(str::to_owned)
                .collect()
        };
        let command = words("command", 16);
        let skip = entry
            .get("commandSkip")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if skip > 8 {
            return None;
        }
        Some(match entry.get("kind").and_then(Value::as_str) {
            None | Some("Unknown") if command.is_empty() => Self::Unknown,
            Some("Nothing") => Self::Nothing,
            Some("Files") => Self::Files(
                words("extensions", 16)
                    .into_iter()
                    .map(|e| e.trim_start_matches('.').to_ascii_lowercase())
                    .collect(),
            ),
            Some("Directory") => Self::Directory,
            Some("Executable") => Self::Executable,
            Some("RemotePath") => Self::RemotePath,
            Some("Callback") => {
                let callback = entry.get("callback")?;
                Self::Callback(CallbackSpec::parse(&format!(
                    "{}:{}:{}:{}",
                    callback
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())?,
                    callback
                        .get("timeoutMs")
                        .and_then(Value::as_u64)
                        .unwrap_or(800),
                    callback
                        .get("cacheSeconds")
                        .and_then(Value::as_u64)
                        .unwrap_or(2),
                    callback.get("limit").and_then(Value::as_u64).unwrap_or(200),
                ))?)
            }
            None | Some("Unknown" | "Command") if !command.is_empty() => Self::Command {
                argv: command,
                skip: skip as usize,
            },
            Some("Command") => return None,
            Some(text) => Self::parse(text)?,
            None => Self::Unknown,
        })
    }

    /// `file`, `file:apk,aab`, `directory`, `executable`, `remote-path`, `none`,
    /// `provider:adb-serial|git-ref`, `command:SKIP:argv words`.
    fn parse(text: &str) -> Option<Self> {
        let (head, rest) = text.split_once(':').map_or((text, ""), |(h, r)| (h, r));
        Some(match head {
            "unknown" => Self::Unknown,
            "none" => Self::Nothing,
            "file" => Self::Files(
                rest.split(',')
                    .filter(|e| !e.is_empty() && e.len() <= 16)
                    .map(|e| e.to_ascii_lowercase())
                    .take(16)
                    .collect(),
            ),
            "directory" => Self::Directory,
            "executable" => Self::Executable,
            "remote-path" => Self::RemotePath,
            "provider" => provider(rest)?,
            "callback" => Self::Callback(CallbackSpec::parse(rest)?),
            "command" => {
                let (skip, argv) = rest.split_once(':')?;
                let argv: Vec<String> = argv
                    .split_whitespace()
                    .take(16)
                    .map(str::to_owned)
                    .collect();
                if argv.is_empty() || argv.iter().any(|word| word.len() > 256) {
                    return None;
                }
                Self::Command {
                    argv,
                    skip: skip.parse().ok().filter(|n| *n <= 8)?,
                }
            }
            _ => return None,
        })
    }

    fn render(&self) -> Option<String> {
        Some(match self {
            Self::Unknown => return None,
            Self::Nothing => "none".into(),
            Self::Files(ext) if ext.is_empty() => "file".into(),
            Self::Files(ext) => format!("file:{}", ext.join(",")),
            Self::Directory => "directory".into(),
            Self::Executable => "executable".into(),
            Self::RemotePath => "remote-path".into(),
            Self::Command { argv, skip } => format!("command:{skip}:{}", argv.join(" ")),
            Self::Hosts => "provider:ssh-host".into(),
            Self::Callback(spec) => format!("callback:{}", spec.render()),
        })
    }
}

impl Spec {
    /// `self` (more specific) wins; `base` fills in everything it leaves out.
    fn overlay(self, base: Option<Spec>) -> Spec {
        let Some(mut merged) = base else { return self };
        for mut option in self.options {
            if let Some(existing) = merged
                .options
                .iter()
                .find(|existing| existing.name == option.name)
            {
                if option.description.is_empty() {
                    option.description = existing.description.clone();
                }
                option.takes_value |= existing.takes_value;
                if option.values.is_empty() {
                    option.values = existing.values.clone();
                }
            }
            merged
                .options
                .retain(|existing| existing.name != option.name);
            merged.options.push(option);
        }
        for (name, description) in self.subcommands {
            merged.subcommands.retain(|(existing, _)| *existing != name);
            merged.subcommands.push((name, description));
        }
        if !self.positionals.is_empty() {
            merged.positionals = self.positionals;
            merged.variadic = self.variadic;
        }
        merged
    }
}

impl Spec {
    fn from_json(value: &Value) -> Option<Self> {
        let options = value.get("options").and_then(Value::as_array);
        if options.is_some_and(|options| options.len() > MAX_OPTIONS) {
            return None;
        }
        let mut spec = Self {
            variadic: value
                .get("variadic")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            ..Self::default()
        };
        for option in options.into_iter().flatten() {
            let name = option.get("name")?.as_str()?;
            if !valid_option(name) {
                return None;
            }
            let description = option
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let values = option
                .get("values")
                .or_else(|| option.get("choices"))
                .and_then(Value::as_array)
                .map(|v| {
                    v.iter()
                        .filter_map(Value::as_str)
                        .filter(|s| s.len() <= 128)
                        .take(64)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            spec.options.push(OptionDef {
                name: name.into(),
                description: description.chars().take(160).collect(),
                values,
                takes_value: option
                    .get("takes_value")
                    .or_else(|| option.get("takesValue"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                kind: ValueKind::from_json(option)?,
            });
        }
        if let Some(commands) = value.get("subcommands").and_then(Value::as_array) {
            for item in commands.iter().take(256) {
                let Some(name) = item.get("name").and_then(Value::as_str) else {
                    continue;
                };
                if valid_command(name) {
                    spec.subcommands.push((
                        name.into(),
                        item.get("description")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .chars()
                            .take(160)
                            .collect(),
                    ));
                }
            }
        }
        if let Some(positionals) = value.get("positionals").and_then(Value::as_array) {
            for entry in positionals.iter().take(16) {
                let words = |list: Option<&Vec<Value>>| -> Vec<String> {
                    list.into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .filter(|s| s.len() <= 128)
                        .take(64)
                        .map(str::to_string)
                        .collect()
                };
                spec.positionals
                    .push(if let Some(values) = entry.as_array() {
                        PositionalDef {
                            choices: words(Some(values)),
                            kind: ValueKind::Unknown,
                        }
                    } else if entry.is_object() {
                        PositionalDef {
                            choices: words(
                                entry
                                    .get("values")
                                    .or_else(|| entry.get("choices"))
                                    .and_then(Value::as_array),
                            ),
                            kind: ValueKind::from_json(entry)?,
                        }
                    } else {
                        return None;
                    });
            }
        }
        Some(spec)
    }

    fn as_json(&self) -> Value {
        json!({
            "options": self.options.iter().map(|o| {
                let mut entry = json!({"name": o.name, "description": o.description, "values": o.values, "takes_value": o.takes_value});
                if let Some(kind) = o.kind.render() { entry["kind"] = json!(kind); }
                entry
            }).collect::<Vec<_>>(),
            "subcommands": self.subcommands.iter().map(|(name, description)| json!({"name": name, "description": description})).collect::<Vec<_>>(),
            "variadic": self.variadic,
            "positionals": self.positionals.iter().map(|p| match p.kind.render() {
                None => json!(p.choices),
                Some(kind) => json!({"values": p.choices, "kind": kind}),
            }).collect::<Vec<_>>()
        })
    }
}

fn valid_command(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.+-".contains(&c))
}

fn valid_option(name: &str) -> bool {
    name.starts_with('-')
        && name.len() <= 80
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

/// Tests and benchmarks must never delete or rewrite the developer's real completion cache.
/// Destructive operations refuse to run in test builds unless HOME is a throwaway directory.
#[cfg(test)]
fn is_disposable(home: &Path) -> bool {
    home.starts_with(std::env::temp_dir()) || home.starts_with("/tmp")
}

#[cfg(test)]
fn assert_disposable_home() {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    assert!(is_disposable(&home), "test attempted a destructive completion-cache operation on the real HOME ({}); set HOME to a temp dir", home.display());
}
#[cfg(not(test))]
fn assert_disposable_home() {}

fn cache_root() -> Option<PathBuf> {
    let root = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
    Some(root.join("sparsh"))
}

pub(super) fn cache_dir() -> Option<PathBuf> {
    cache_root().map(|root| root.join(".compiled/completions"))
}

fn generated_man_root() -> Option<PathBuf> {
    cache_root().map(|root| root.join(".compiled/man"))
}

fn prepare_generated_dir(parts: &[&str]) -> io::Result<PathBuf> {
    let root =
        cache_root().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is unset"))?;
    fs::create_dir_all(root.parent().expect("cache root has parent"))?;
    let mut path = root.clone();
    for part in [None, Some(".compiled")]
        .into_iter()
        .chain(parts.iter().copied().map(Some))
    {
        if let Some(part) = part {
            path.push(part);
        }
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} is not a regular directory", path.display()),
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(&path)?,
            Err(error) => return Err(error),
        }
    }
    Ok(path)
}

fn publish_spar_manuals() -> io::Result<()> {
    let directory = prepare_generated_dir(&["man", "man1"])?;
    for (name, source) in [
        ("sparsh", include_str!("../../../../man/man1/sparsh.1")),
        ("spar", include_str!("../../../../man/man1/spar.1")),
        ("spar-ls", include_str!("../../../../man/man1/spar-ls.1")),
    ] {
        let path = directory.join(format!("{name}.1"));
        if path.is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is a symlink", path.display()),
            ));
        }
        if fs::read_to_string(&path).ok().as_deref() != Some(source) {
            fs::write(path, source)?;
        }
    }
    Ok(())
}

fn user_dir() -> Option<PathBuf> {
    let root = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|v| PathBuf::from(v).join(".config")))?;
    Some(root.join("sparsh").join("completions"))
}

fn read_spec(dir: &Path, command: &str) -> Option<Spec> {
    let path = dir.join(format!("{command}.json"));
    if fs::metadata(&path).ok()?.len() > 131_072 {
        return None;
    }
    let value: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    Spec::from_json(&value)
}

pub(super) fn spa_user_path() -> Option<PathBuf> {
    let root = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(root.join("sparsh/completions.spar"))
}

fn emit_spa_user_specs(path: &Path) -> Result<Value, String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > 1_048_576 {
        return Err("completions.spar exceeds 1 MiB".into());
    }
    let source = fs::read_to_string(path).map_err(|error| error.to_string())?;
    crate::spa_source::emit(&source, path)
}

fn parse_spa_user_specs(emitted: &Value) -> Result<HashMap<String, Spec>, String> {
    let root = emitted
        .as_object()
        .ok_or("completions.spar must emit a Record")?;
    if root.len() != 1 {
        return Err("completions.spar must emit only `completions`".into());
    }
    let records = root
        .get("completions")
        .and_then(Value::as_object)
        .ok_or("completions.spar must emit `completions: Record`")?;
    let mut specs = HashMap::new();
    for (name, value) in records {
        if !valid_command(name) {
            return Err(format!("invalid completion command name: {name}"));
        }
        let spec = Spec::from_json(value)
            .ok_or_else(|| format!("invalid completion record for `{name}`"))?;
        specs.insert(name.clone(), spec);
    }
    Ok(specs)
}

#[cfg(test)]
fn load_spa_user_specs(path: &Path) -> Result<HashMap<String, Spec>, String> {
    parse_spa_user_specs(&emit_spa_user_specs(path)?)
}

/// Private child entry point. User output is redirected away from the JSON channel.
pub(super) fn serve_completion_specs(path: &Path) -> i32 {
    use std::os::fd::FromRawFd;
    // SAFETY: the duplicate belongs to this process and is wrapped in an owned File.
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
        fs::File::from_raw_fd(duplicate)
    };
    let response = match emit_spa_user_specs(path) {
        Ok(emitted) => json!({ "ok": emitted }),
        Err(error) => json!({ "error": error }),
    };
    if serde_json::to_writer(&mut channel, &response).is_ok() {
        0
    } else {
        1
    }
}

fn load_spa_user_specs_bounded(path: &Path) -> Result<HashMap<String, Spec>, String> {
    use std::os::unix::process::CommandExt;

    let program = std::env::var_os("SPARSH_COMPLETION_SPECS_EXE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .ok_or("cannot locate the sparsh executable")?;
    let mut command = Command::new(program);
    command
        .arg("--completion-specs")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let parent_pid = unsafe { libc::getpid() };
    // SAFETY: child setup before exec; no Rust allocations or locks are used here.
    unsafe {
        command.pre_exec(move || {
            if libc::setpgid(0, 0) != 0 || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent_pid {
                return Err(io::Error::from_raw_os_error(libc::ECHILD));
            }
            Ok(())
        });
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot start completion source worker: {error}"))?;
    let pgid = child.id() as libc::pid_t;
    let Some(stdout) = child.stdout.take() else {
        kill_completion_spec_group(&mut child, pgid);
        return Err("completion source worker has no stdout".into());
    };
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout
            .take(MAX_SPEC_OUTPUT_BYTES + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes);
        let _ = sender.send(result);
    });
    let started = Instant::now();
    let output = receiver.recv_timeout(SPEC_LOAD_DEADLINE);
    let output = match output {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => {
            kill_completion_spec_group(&mut child, pgid);
            return Err(error.to_string());
        }
        Err(_) => {
            kill_completion_spec_group(&mut child, pgid);
            return Err("completion source evaluation exceeded 5 seconds".into());
        }
    };
    if output.len() as u64 > MAX_SPEC_OUTPUT_BYTES {
        kill_completion_spec_group(&mut child, pgid);
        return Err("completion source output exceeds 4 MiB".into());
    }
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < SPEC_LOAD_DEADLINE => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(None) => {
                kill_completion_spec_group(&mut child, pgid);
                return Err("completion source evaluation exceeded 5 seconds".into());
            }
            Err(error) => {
                kill_completion_spec_group(&mut child, pgid);
                return Err(error.to_string());
            }
        }
    };
    // A source may have launched children; none should outlive its evaluation.
    // SAFETY: this is the child's own process group, created above.
    unsafe { libc::kill(-pgid, libc::SIGKILL) };
    if !status.success() {
        return Err("completion source worker failed".into());
    }
    let response: Value = serde_json::from_slice(&output).map_err(|error| error.to_string())?;
    if let Some(error) = response.get("error").and_then(Value::as_str) {
        return Err(error.to_owned());
    }
    let emitted = response
        .get("ok")
        .ok_or("completion source worker sent no result")?;
    parse_spa_user_specs(emitted)
}

fn kill_completion_spec_group(child: &mut std::process::Child, pgid: libc::pid_t) {
    // SAFETY: a negative pid targets the child's own process group, created above.
    unsafe { libc::kill(-pgid, libc::SIGKILL) };
    let _ = child.kill();
    let _ = child.wait();
}

fn with_cached_spa_user_specs<T>(read: impl FnOnce(&SpaUserCache) -> T) -> Option<T> {
    let path = spa_user_path()?;
    let cache = SPA_USER_CACHE.get_or_init(|| Mutex::new(SpaUserCache::default()));
    let mut guard = cache.lock().unwrap_or_else(|error| error.into_inner());
    guard.set_path(&path);
    if guard.loading.is_none()
        && guard
            .checked_at
            .is_none_or(|checked| checked.elapsed() >= SPEC_FRESHNESS_INTERVAL)
    {
        guard.loading = Some(path.clone());
        let generation = guard.generation;
        // Only one freshness check per current path stays active. Tab reads
        // only the in-memory cache.
        let spawned = std::thread::Builder::new()
            .name("sparsh-completion-source".into())
            .spawn(move || {
                let signature = fs::metadata(&path)
                    .ok()
                    .and_then(|metadata| Some((metadata.modified().ok()?, metadata.len())));
                let cached_signature = {
                    let guard = cache.lock().unwrap_or_else(|error| error.into_inner());
                    guard.signature
                };
                let loaded = match signature {
                    Some(signature) if Some(signature) != cached_signature => {
                        Some(load_spa_user_specs_bounded(&path))
                    }
                    _ => None,
                };
                let current_signature = fs::metadata(&path)
                    .ok()
                    .and_then(|metadata| Some((metadata.modified().ok()?, metadata.len())));
                let mut guard = cache.lock().unwrap_or_else(|error| error.into_inner());
                if !guard.is_current_load(&path, generation) {
                    return;
                }
                guard.loading = None;
                if current_signature != signature {
                    guard.specs.clear();
                    guard.signature = None;
                    guard.checked_at = None;
                    return;
                }
                guard.checked_at = Some(Instant::now());
                let changed = loaded.is_some();
                if let Some(loaded) = loaded {
                    guard.set_loaded(signature, loaded);
                } else if signature.is_none() {
                    guard.specs.clear();
                    guard.signature = None;
                }
                let has_callback = guard.specs.values().any(|spec| {
                    spec.options
                        .iter()
                        .map(|option| &option.kind)
                        .chain(spec.positionals.iter().map(|argument| &argument.kind))
                        .any(|kind| matches!(kind, ValueKind::Callback(_)))
                });
                drop(guard);
                if changed && has_callback {
                    let _ = callback::defined_functions(&path);
                }
            });
        if spawned.is_err() {
            guard.loading = None;
        }
    }
    Some(read(&guard))
}

fn spa_user_spec(command: &str) -> Option<Spec> {
    with_cached_spa_user_specs(|cache| cache.specs.get(command).cloned()).flatten()
}

pub(super) fn prewarm_user_completions() {
    let _ = with_cached_spa_user_specs(|_| ());
}

/// One line per problem or registration in the user's `completions.spar` (for `completions doctor`).
pub(super) fn user_registration_report() -> String {
    let Some(path) = spa_user_path().filter(|p| p.is_file()) else {
        return String::new();
    };
    match load_spa_user_specs_bounded(&path) {
        Ok(specs) => {
            let mut names: Vec<_> = specs.keys().cloned().collect();
            names.sort();
            let mut report = format!(
                "  registered        {} command(s): {}\n",
                names.len(),
                names.join(", ")
            );
            let mut wanted: Vec<String> = specs
                .values()
                .flat_map(|spec| {
                    let options = spec.options.iter().map(|o| &o.kind);
                    let positionals = spec.positionals.iter().map(|p| &p.kind);
                    options.chain(positionals).filter_map(|kind| match kind {
                        ValueKind::Callback(callback) => Some(callback.function.clone()),
                        _ => None,
                    })
                })
                .collect();
            wanted.sort();
            wanted.dedup();
            if !wanted.is_empty() {
                match callback::defined_functions(&path) {
                    Ok(defined) => {
                        for name in &wanted {
                            let state = if defined.contains(name) {
                                "ok"
                            } else {
                                "MISSING: completions.spar defines no such function"
                            };
                            report += &format!("  callback          {name}(): {state}\n");
                        }
                    }
                    Err(error) => {
                        report += &format!("  ERROR             callback worker: {error}\n")
                    }
                }
            }
            report
        }
        Err(error) => format!(
            "  ERROR             completions.spar does not load: {}\n",
            error.lines().next().unwrap_or("")
        ),
    }
}

fn user_spec(command: &str) -> Option<Spec> {
    if !valid_command(command) {
        return None;
    }
    if let Some(spec) = spa_user_spec(command) {
        return Some(spec);
    }
    let cache = USER_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|error| error.into_inner());
    if let Some((checked, spec)) = guard.get(command) {
        if checked.elapsed() < Duration::from_secs(1) {
            return spec.clone();
        }
    }
    let spec = user_dir().and_then(|dir| read_spec(&dir, command));
    if guard.len() >= 256 {
        guard.clear();
    }
    guard.insert(command.into(), (Instant::now(), spec.clone()));
    spec
}

fn cached_spec(command: &str) -> Option<Spec> {
    if !valid_command(command) {
        return None;
    }
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(spec) = guard.get(command) {
        return spec.clone();
    }
    let spec = cache_dir().and_then(|dir| read_spec(&dir, command));
    guard.insert(command.into(), spec.clone());
    spec
}

fn option(name: &str, description: &str, values: &[&str], takes_value: bool) -> OptionDef {
    OptionDef {
        name: name.into(),
        description: description.into(),
        values: values.iter().map(|v| (*v).into()).collect(),
        takes_value,
        kind: ValueKind::Unknown,
    }
}

fn bundled_spec(command: &str, subcommand: Option<&str>) -> Option<Spec> {
    let mut spec = Spec::default();
    let mut add = |name: &str, description: &str, values: &[&str], takes_value| {
        spec.options
            .push(option(name, description, values, takes_value))
    };
    match (command, subcommand) {
        ("git", None) => {
            spec.subcommands = [
                "add", "branch", "checkout", "clone", "commit", "diff", "fetch", "init", "log",
                "merge", "pull", "push", "rebase", "remote", "reset", "restore", "show", "status",
                "switch", "tag",
            ]
            .into_iter()
            .map(|s| (s.into(), String::new()))
            .collect();
            add("--version", "Show version", &[], false);
            add("--help", "Show help", &[], false);
            add("--git-dir", "Repository directory", &[], true);
            add("--work-tree", "Working tree", &[], true);
            add("-C", "Run in directory", &[], true);
        }
        ("git", Some("checkout" | "switch")) => {
            add("--detach", "Detach HEAD", &[], false);
            add("--force", "Discard local changes", &[], false);
            add("--track", "Set upstream branch", &[], false);
            spec.positionals = vec![PositionalDef {
                choices: Vec::new(),
                kind: ValueKind::parse(GIT_REFS).unwrap_or_default(),
            }];
            for (name, description) in [("-b", "Create branch"), ("-B", "Create or reset branch")] {
                spec.options.push(OptionDef {
                    kind: ValueKind::Nothing,
                    ..option(name, description, &[], true)
                });
            }
        }
        ("git", Some("commit")) => {
            add("-m", "Commit message", &[], true);
            add("--message", "Commit message", &[], true);
            add("-a", "Stage tracked files", &[], false);
            add("--amend", "Amend commit", &[], false);
        }
        ("cargo", None) => {
            spec.subcommands = [
                "add",
                "bench",
                "build",
                "check",
                "clean",
                "clippy",
                "doc",
                "fetch",
                "fix",
                "fmt",
                "generate-lockfile",
                "install",
                "metadata",
                "new",
                "publish",
                "remove",
                "run",
                "test",
                "tree",
                "update",
                "vendor",
            ]
            .into_iter()
            .map(|s| (s.into(), String::new()))
            .collect();
            add("--version", "Show version", &[], false);
            add("--help", "Show help", &[], false);
        }
        ("cargo", Some("build" | "check" | "test" | "run" | "clippy")) => {
            add("--release", "Use release profile", &[], false);
            add("--workspace", "All workspace members", &[], false);
            add("--package", "Package name", &[], true);
            add("-p", "Package name", &[], true);
            add("--features", "Features to activate", &[], true);
            add("--target", "Target triple", &[], true);
            add("--jobs", "Parallel jobs", &[], true);
            add("-j", "Parallel jobs", &[], true);
            if subcommand == Some("test") {
                add("--no-fail-fast", "Run all tests", &[], false);
            }
        }
        ("gcc" | "clang" | "cc", None) => {
            add("-I", "Header search directory", &[], true);
            add("-D", "Define macro", &[], true);
            add("-o", "Output file", &[], true);
            add("--help", "Show help", &[], false);
        }
        ("ls" | "grep", None) => {
            add(
                "--color",
                "Color output",
                &["auto", "always", "never"],
                true,
            );
            add("--help", "Show help", &[], false);
        }
        ("adb", None) => {
            spec.subcommands = [
                "devices",
                "connect",
                "disconnect",
                "install",
                "install-multiple",
                "uninstall",
                "push",
                "pull",
                "shell",
                "logcat",
                "reboot",
                "root",
                "unroot",
                "forward",
                "reverse",
                "tcpip",
                "usb",
                "start-server",
                "kill-server",
                "wait-for-device",
                "get-state",
                "get-serialno",
                "bugreport",
                "sync",
                "remount",
                "sideload",
                "version",
            ]
            .into_iter()
            .map(|s| (s.into(), String::new()))
            .collect();
            for (name, description, takes_value, kind) in [
                (
                    "-s",
                    "Use the device with this serial number",
                    true,
                    ADB_SERIALS,
                ),
                ("-d", "Use the only USB device", false, "none"),
                ("-e", "Use the only emulator", false, "none"),
                ("-a", "Listen on all network interfaces", false, "none"),
                ("-H", "Server host name", true, "none"),
                ("-P", "Server port", true, "none"),
                ("-L", "Server socket", true, "none"),
            ] {
                spec.options.push(OptionDef {
                    kind: ValueKind::parse(kind).unwrap_or_default(),
                    ..option(name, description, &[], takes_value)
                });
            }
        }
        // The rest of the line runs on the device: never a local path.
        ("adb", Some("shell")) => {
            spec.positionals = vec![PositionalDef {
                choices: Vec::new(),
                kind: ValueKind::Nothing,
            }];
            spec.variadic = true;
        }
        ("adb", Some(sub @ ("install" | "install-multiple" | "uninstall" | "push" | "pull"))) => {
            let file = |kind: &str| PositionalDef {
                choices: Vec::new(),
                kind: ValueKind::parse(kind).unwrap_or_default(),
            };
            spec.positionals = match sub {
                "install" | "install-multiple" => vec![file("file:apk,apks,aab,xapk")],
                "push" => vec![file("file"), file("remote-path")],
                "pull" => vec![file("remote-path"), file("directory")],
                _ => vec![file("none")],
            };
            if sub.starts_with("install") {
                for (name, description) in [
                    ("-r", "Replace the existing application"),
                    ("-d", "Allow version downgrade"),
                    ("-t", "Allow test packages"),
                    ("-g", "Grant all runtime permissions"),
                ] {
                    spec.options.push(option(name, description, &[], false));
                }
            }
        }
        ("git", Some("merge" | "rebase")) => {
            spec.positionals = vec![PositionalDef {
                choices: Vec::new(),
                kind: ValueKind::parse(GIT_REFS).unwrap_or_default(),
            }];
        }
        ("ssh", None) => {
            for (name, description, takes_value, kind) in [
                ("-i", "Identity file", true, "file"),
                ("-F", "Configuration file", true, "file"),
                ("-J", "Jump host", true, "provider:ssh-host"),
                ("-p", "Port", true, "none"),
                ("-l", "Login name", true, "none"),
                ("-o", "Option", true, "none"),
                ("-L", "Local forward", true, "none"),
                ("-R", "Remote forward", true, "none"),
                ("-D", "Dynamic forward port", true, "none"),
            ] {
                spec.options.push(OptionDef {
                    kind: ValueKind::parse(kind).unwrap_or_default(),
                    ..option(name, description, &[], takes_value)
                });
            }
            spec.positionals = vec![PositionalDef {
                choices: Vec::new(),
                kind: ValueKind::Hosts,
            }];
        }
        ("systemctl", None) => {
            spec.subcommands = [
                "start",
                "stop",
                "restart",
                "reload",
                "status",
                "try-restart",
                "reload-or-restart",
                "is-active",
                "is-failed",
                "show",
                "cat",
                "mask",
                "unmask",
                "kill",
                "isolate",
                "edit",
                "reset-failed",
                "enable",
                "disable",
                "reenable",
                "is-enabled",
                "preset",
                "link",
            ]
            .into_iter()
            .map(|name| (name.into(), String::new()))
            .collect();
        }
        ("systemctl", Some(sub)) => {
            let kind = match sub {
                "start" | "stop" | "restart" | "reload" | "status" | "try-restart"
                | "reload-or-restart" | "is-active" | "is-failed" | "show" | "cat" | "mask"
                | "unmask" | "kill" | "isolate" | "edit" | "reset-failed" => {
                    "provider:systemd-unit"
                }
                "enable" | "disable" | "reenable" | "is-enabled" | "preset" | "link" => {
                    "provider:systemd-unit-file"
                }
                _ => return None,
            };
            spec.positionals = vec![PositionalDef {
                choices: Vec::new(),
                kind: ValueKind::parse(kind).unwrap_or_default(),
            }];
            spec.variadic = true;
        }
        ("journalctl", None) => {
            let unit = ValueKind::parse("provider:systemd-unit").unwrap_or_default();
            for name in ["-u", "--unit", "--user-unit"] {
                spec.options.push(OptionDef {
                    kind: unit.clone(),
                    ..option(name, "Show entries for this unit", &[], true)
                });
            }
            for name in ["-p", "--priority"] {
                spec.options.push(option(
                    name,
                    "Minimum priority",
                    &[
                        "emerg", "alert", "crit", "err", "warning", "notice", "info", "debug",
                    ],
                    true,
                ));
            }
            for name in ["-o", "--output"] {
                spec.options.push(option(
                    name,
                    "Output format",
                    &[
                        "short",
                        "short-full",
                        "short-iso",
                        "short-iso-precise",
                        "short-precise",
                        "short-monotonic",
                        "short-unix",
                        "verbose",
                        "export",
                        "json",
                        "json-pretty",
                        "json-sse",
                        "json-seq",
                        "cat",
                        "with-unit",
                    ],
                    true,
                ));
            }
            for name in ["-D", "--directory"] {
                spec.options.push(OptionDef {
                    kind: ValueKind::Directory,
                    ..option(name, "Journal directory", &[], true)
                });
            }
            {
                let name = "--file";
                spec.options.push(OptionDef {
                    kind: ValueKind::Files(Vec::new()),
                    ..option(name, "Journal file", &[], true)
                });
            }
            for name in [
                "-n",
                "--lines",
                "-S",
                "--since",
                "-U",
                "--until",
                "-t",
                "--identifier",
                "-g",
                "--grep",
                "-b",
                "--boot",
                "-m",
                "--merge",
            ] {
                if !name.starts_with("-m") && !name.starts_with("--merge") {
                    spec.options.push(OptionDef {
                        kind: ValueKind::Nothing,
                        ..option(name, "", &[], !matches!(name, "-b" | "--boot"))
                    });
                }
            }
            // MATCHES are FIELD=value pairs, never file names.
            spec.positionals = vec![PositionalDef {
                choices: Vec::new(),
                kind: ValueKind::Nothing,
            }];
            spec.variadic = true;
        }
        (
            "rustup",
            Some(
                "default"
                | "run"
                | "update"
                | "check"
                | "which"
                | "toolchain uninstall"
                | "toolchain link",
            ),
        ) => {
            spec.positionals = vec![PositionalDef {
                choices: Vec::new(),
                kind: ValueKind::parse("provider:rustup-toolchain").unwrap_or_default(),
            }];
            spec.variadic = matches!(subcommand, Some("update" | "toolchain uninstall"));
        }
        ("rustup", Some("target add" | "target remove")) => {
            spec.positionals = vec![PositionalDef {
                choices: Vec::new(),
                kind: ValueKind::parse("provider:rustup-target").unwrap_or_default(),
            }];
            spec.variadic = true;
        }
        ("git", Some("branch")) => {
            spec.positionals = vec![PositionalDef {
                choices: Vec::new(),
                kind: ValueKind::parse("provider:git-branch").unwrap_or_default(),
            }];
            spec.variadic = true;
        }
        ("git", Some("remote")) => {
            spec.subcommands = [
                ("add", "Add a remote"),
                ("remove", "Remove a remote"),
                ("rm", "Remove a remote"),
                ("rename", "Rename a remote"),
                ("show", "Show a remote"),
                ("prune", "Prune stale branches"),
                ("get-url", "Show a remote URL"),
                ("set-url", "Change a remote URL"),
                ("set-head", "Set the remote HEAD"),
                ("update", "Fetch remotes"),
            ]
            .into_iter()
            .map(|(n, d)| (n.into(), d.into()))
            .collect();
        }
        (
            "git",
            Some(
                "remote show" | "remote remove" | "remote rm" | "remote rename" | "remote prune"
                | "remote get-url" | "remote set-url" | "remote set-head" | "remote update",
            ),
        ) => {
            spec.positionals = vec![PositionalDef {
                choices: Vec::new(),
                kind: ValueKind::parse("provider:git-remote").unwrap_or_default(),
            }];
        }
        ("git", Some("add")) => {
            spec.positionals = vec![PositionalDef {
                choices: Vec::new(),
                kind: ValueKind::Files(Vec::new()),
            }];
            spec.variadic = true;
        }
        _ => return builtin_spec(command, subcommand),
    }
    Some(spec)
}

/// First-class completion for Sparsh builtins, read from their help page usage lines so the
/// two cannot drift apart: `path prepend DIR` makes `prepend` a subcommand whose argument is a directory.
fn builtin_spec(command: &str, subcommand: Option<&str>) -> Option<Spec> {
    let page = crate::help_pages::written(command)?;
    let lines: Vec<Vec<&str>> = page
        .usage
        .iter()
        .map(|u| u.split_whitespace().skip(1).collect())
        .collect();
    let described = |word: &str| {
        page.options
            .iter()
            .find(|(key, _)| key.split_whitespace().next() == Some(word))
            .map(|(_, d)| d.clone())
            .unwrap_or_default()
    };
    let is_sub = |word: &str| {
        subcommand_word(word)
            && page
                .options
                .iter()
                .any(|(k, _)| k.split_whitespace().next() == Some(word))
    };
    let mut spec = Spec::default();
    for tokens in &lines {
        let mut tokens: &[&str] = tokens;
        if let Some(sub) = subcommand {
            match tokens.first() {
                Some(first) if *first == sub => tokens = &tokens[1..],
                _ => continue,
            }
        }
        let mut position = 0;
        let mut index = 0;
        while index < tokens.len() {
            let raw = tokens[index];
            index += 1;
            let bare = raw.trim_matches(['[', ']']);
            if bare.starts_with('-')
                && valid_option(bare.split('=').next().unwrap_or(bare))
                && !bare.chars().skip(1).all(|c| c.is_ascii_uppercase())
            {
                let name = bare.split('=').next().unwrap_or(bare).to_owned();
                let value = tokens
                    .get(index)
                    .map(|t| t.trim_matches(['[', ']']))
                    .filter(|t| {
                        t.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                            && !t.starts_with("...")
                    });
                let takes_value = value.is_some();
                if takes_value {
                    index += 1;
                }
                if !spec.options.iter().any(|o| o.name == name) {
                    spec.options.push(OptionDef {
                        description: described(&name).chars().take(160).collect(),
                        kind: value.map_or(ValueKind::Unknown, |v| metavar_kind(v).0),
                        ..option(&name, "", &[], takes_value)
                    });
                }
            } else if bare.contains('|') {
                let (_, choices) = metavar_kind(bare);
                spec.positionals
                    .resize(position + 1, PositionalDef::default());
                spec.positionals[position].choices = choices;
                position += 1;
            } else if subcommand.is_none() && position == 0 && !raw.starts_with('[') && is_sub(bare)
            {
                if !spec.subcommands.iter().any(|(n, _)| n == bare) {
                    spec.subcommands.push((bare.to_owned(), described(bare)));
                }
                break; // the rest of the line belongs to the subcommand
            } else if bare
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_uppercase() || c == '%')
                && !bare.starts_with("...")
            {
                if spec.positionals.len() <= position {
                    spec.positionals
                        .resize(position + 1, PositionalDef::default());
                }
                spec.positionals[position].kind = metavar_kind(bare).0;
                position += 1;
            }
        }
    }
    (!spec.options.is_empty() || !spec.subcommands.is_empty() || !spec.positionals.is_empty())
        .then_some(spec)
}

fn positional_words<'a>(args: &'a [String], root: Option<&Spec>) -> Vec<&'a str> {
    let mut words = Vec::new();
    let mut skip_value = false;
    for arg in args {
        if skip_value {
            skip_value = false;
            continue;
        }
        if arg == "--" {
            continue;
        }
        if arg.starts_with('-') {
            skip_value = root.is_some_and(|spec| {
                spec.options
                    .iter()
                    .any(|opt| opt.takes_value && opt.name == *arg)
            });
            continue;
        }
        words.push(arg.as_str());
    }
    words
}

fn first_subcommand<'a>(args: &'a [String], root: Option<&Spec>) -> Option<&'a str> {
    positional_words(args, root).into_iter().next()
}

/// Fast inline words from the in-code specification only. This never opens a
/// spec file, invokes a provider, or runs a callback.
pub(super) fn inline_bundled_tail(line: &str, span: Range<usize>) -> Option<String> {
    let token = &line[span.clone()];
    let (command, args) = parse_statement(statement_before(line, span.start))?;
    let root = bundled_spec(&command, None)?;
    let subcommand = first_subcommand(&args, Some(&root));
    let nested = subcommand.and_then(|name| bundled_spec(&command, Some(name)));
    let spec = nested.as_ref().unwrap_or(&root);
    let candidate = if let Some((option, typed)) = token.split_once('=') {
        spec.options
            .iter()
            .find(|entry| entry.name == option)?
            .values
            .iter()
            .find(|value| value.starts_with(typed))?
            .strip_prefix(typed)?
    } else if token.starts_with('-') {
        spec.options
            .iter()
            .chain(root.options.iter())
            .map(|entry| entry.name.as_str())
            .find_map(|name| name.strip_prefix(token).filter(|tail| !tail.is_empty()))?
    } else if let Some(option) = args.last().and_then(|last| {
        spec.options
            .iter()
            .chain(root.options.iter())
            .find(|entry| entry.name == *last && entry.takes_value)
    }) {
        option
            .values
            .iter()
            .find_map(|value| value.strip_prefix(token).filter(|tail| !tail.is_empty()))?
    } else if args.is_empty() {
        root.subcommands
            .iter()
            .map(|(name, _)| name.as_str())
            .find_map(|name| name.strip_prefix(token).filter(|tail| !tail.is_empty()))?
    } else {
        return None;
    };
    (!candidate.contains(char::is_whitespace)).then(|| candidate.to_owned())
}

/// Like `complete_arguments`, but only answers when the position has an explicit type, so
/// a path-looking word at an untyped position still gets ordinary path completion.
pub(super) fn complete_typed_arguments(
    snapshot: &CompletionSnapshot,
    line: &str,
    span: Range<usize>,
) -> Option<Vec<CompletionItem>> {
    complete_arguments_with(snapshot, line, span, true)
}

pub(super) fn complete_arguments(
    snapshot: &CompletionSnapshot,
    line: &str,
    span: Range<usize>,
) -> Option<Vec<CompletionItem>> {
    complete_arguments_with(snapshot, line, span, false)
}

fn complete_arguments_with(
    snapshot: &CompletionSnapshot,
    line: &str,
    span: Range<usize>,
    typed_only: bool,
) -> Option<Vec<CompletionItem>> {
    let token = &line[span.clone()];
    let before = statement_before(line, span.start);
    let (command, args) = parse_statement(before)?;
    let after_options = args.iter().any(|arg| arg == "--");
    let user_root = (!snapshot.user_completions_disabled)
        .then(|| user_spec(&command))
        .flatten();
    let root = user_root.clone().or_else(|| merged_spec(&command, None));
    let subcommand = first_subcommand(&args, root.as_ref());
    let nested_user = (!snapshot.user_completions_disabled)
        .then(|| subcommand.and_then(|name| user_spec(&format!("{command}.{name}"))))
        .flatten();
    let nested_other = subcommand.and_then(|name| merged_spec(&command, Some(name)));
    // `git remote show <remote>`: a second level exists only where something is known about it.
    let second = positional_words(&args, root.as_ref()).get(1).copied();
    let nested_deep = subcommand
        .zip(second)
        .filter(|_| user_root.is_none())
        .and_then(|(first, second)| merged_spec(&command, Some(&format!("{first} {second}"))));
    let depth = if nested_deep.is_some() { 2 } else { 1 };
    let nested_active =
        nested_user.is_some() || (user_root.is_none() && (nested_other.is_some() || depth == 2));
    let spec = nested_user
        .or_else(|| user_root.clone())
        .or(nested_deep)
        .or(nested_other)
        .or_else(|| root.clone())?;
    request(|r| {
        *r = RequestContext {
            input: line.to_owned(),
            cursor: span.end,
            command: command.clone(),
            subcommand: subcommand.map(str::to_owned).unwrap_or_default(),
            option: String::new(),
            position: 0,
            token: token.to_owned(),
            prefix: token.to_owned(),
            cwd: snapshot.cwd.display().to_string(),
            home: snapshot
                .home
                .as_ref()
                .map(|h| h.display().to_string())
                .unwrap_or_default(),
            words: args.clone(),
        };
    });
    note(|t| {
        t.command = Some(command.clone());
        t.subcommand = subcommand.map(str::to_owned);
        t.depth = if nested_active { depth } else { 0 };
        t.sources = describe_sources(
            &command,
            subcommand.filter(|_| nested_active),
            snapshot.user_completions_disabled,
        );
    });
    let make = |replacement: String, description: String, span: Range<usize>| CompletionItem {
        replacement,
        span,
        description: (!description.is_empty()).then_some(description),
        kind: Some(ItemKind::Keyword),
    };
    let value_for =
        |name: &str, value: &str, value_span: Range<usize>| -> Option<Vec<CompletionItem>> {
            let opt = spec
                .options
                .iter()
                .chain(root.as_ref().into_iter().flat_map(|r| r.options.iter()))
                .find(|o| o.name == name && o.takes_value)?;
            request(|r| r.option = name.to_owned());
            note(|t| {
                t.option = Some(name.to_owned());
                t.decision = "value of an option".into();
                t.kind = if opt.values.is_empty() {
                    opt.kind.label()
                } else {
                    format!("choices ({})", opt.values.len())
                };
            });
            if !opt.values.is_empty() {
                return Some(
                    opt.values
                        .iter()
                        .filter(|candidate| super::text_matches(value, candidate))
                        .map(|candidate| {
                            make(
                                candidate.clone(),
                                opt.description.clone(),
                                value_span.clone(),
                            )
                        })
                        .collect(),
                );
            }
            kind_items(snapshot, &opt.kind, value, value_span)
        };
    if let Some(previous) = args.last() {
        if let Some(items) = value_for(previous, token, span.clone()) {
            return Some(items);
        }
        if previous.starts_with('-')
            && previous.len() == 2
            && !after_options
            && spec
                .options
                .iter()
                .any(|o| o.name == *previous && o.takes_value)
        {
            return None;
        }
    }
    if span.start > 0 && line[..span.start].ends_with('=') {
        let prefix = &line[..span.start - 1];
        let option_start = active_token_start(prefix);
        let name = &prefix[option_start..];
        if let Some(items) = value_for(name, token, span.clone()) {
            return Some(items);
        }
        if spec.options.iter().any(|o| o.name == name && o.takes_value) {
            return None;
        }
    }
    if !after_options && token.starts_with('-') {
        if let Some(opt) = spec
            .options
            .iter()
            .find(|opt| opt.name == "-I" && opt.takes_value)
        {
            if let Some(suffix) = token.strip_prefix(&opt.name) {
                let value_span = (span.start + opt.name.len())..span.end;
                return Some(super::complete_paths(
                    snapshot,
                    suffix,
                    value_span,
                    PathCompletionMode::DirectoriesOnly,
                ));
            }
        }
        note(|t| t.decision = "option names".into());
        let mut options: BTreeMap<String, String> = BTreeMap::new();
        for opt in root
            .as_ref()
            .into_iter()
            .flat_map(|r| r.options.iter())
            .chain(spec.options.iter())
        {
            if super::text_matches(token, &opt.name) {
                options.insert(opt.name.clone(), opt.description.clone());
            }
        }
        return Some(
            options
                .into_iter()
                .map(|(name, description)| make(name, description, span.clone()))
                .collect(),
        );
    }
    let index = if nested_active {
        positional_words(&args, root.as_ref())
            .len()
            .saturating_sub(depth)
    } else {
        super::positional_index(&args.iter().map(String::as_str).collect::<Vec<_>>())
    };
    // An explicitly typed argument outranks man-derived subcommand guesses at the same slot.
    let mut typed_empty = false;
    let positional_at = |index: usize| {
        spec.positionals
            .get(index)
            .or_else(|| spec.variadic.then(|| spec.positionals.last()).flatten())
    };
    note(|t| t.position = Some(index));
    request(|r| r.position = index);
    if let Some(positional) = positional_at(index)
        .filter(|p| !after_options && p.choices.is_empty() && p.kind != ValueKind::Unknown)
    {
        note(|t| {
            t.decision = format!("typed positional argument #{index}");
            t.kind = positional.kind.label();
        });
        let typed = kind_items(snapshot, &positional.kind, token, span.clone());
        let at_subcommand_slot = !after_options
            && !typed_only
            && !spec.subcommands.is_empty()
            && positional_words(&args, root.as_ref()).len() == if nested_active { 1 } else { 0 };
        if !at_subcommand_slot {
            return typed;
        }
        // A subcommand and a typed argument share this slot (`mytool deploy` / `mytool file.zip`): offer both.
        let mut items: Vec<_> = spec
            .subcommands
            .iter()
            .filter(|(name, _)| super::text_matches(token, name))
            .map(|(name, description)| make(name.clone(), description.clone(), span.clone()))
            .collect();
        if items.is_empty() && typed.as_ref().is_none_or(|t| t.is_empty()) {
            typed_empty = true;
        } else {
            items.extend(typed.unwrap_or_default());
            note(|t| t.decision = format!("subcommand or typed argument #{index}"));
            return Some(items);
        }
    }
    // Subcommands belong only at their command depth. After `theme use`,
    // `theme` actions must not be offered again as preset names.
    let subcommand_slot = if nested_active { 1 } else { 0 };
    if !after_options
        && !typed_only
        && !spec.subcommands.is_empty()
        && positional_words(&args, root.as_ref()).len() == subcommand_slot
    {
        let items: Vec<_> = spec
            .subcommands
            .iter()
            .filter(|(name, _)| super::text_matches(token, name))
            .map(|(name, description)| make(name.clone(), description.clone(), span.clone()))
            .collect();
        if !items.is_empty() {
            note(|t| t.decision = "subcommand".into());
            return Some(items);
        }
    }
    if typed_empty {
        return Some(Vec::new());
    }
    if let Some(positional) = positional_at(index).filter(|_| !after_options) {
        let items: Vec<_> = positional
            .choices
            .iter()
            .filter(|value| super::text_matches(token, value))
            .map(|value| make(value.clone(), String::new(), span.clone()))
            .collect();
        if !items.is_empty() {
            note(|t| t.decision = format!("enumerated choice for argument #{index}"));
            return Some(items);
        }
        if positional.choices.is_empty() {
            return kind_items(snapshot, &positional.kind, token, span);
        }
    }
    note(|t| t.decision = format!("specification has nothing for argument #{index}"));
    None
}

/// Candidates for a typed value. `None` means the kind says nothing, so the caller
/// falls back to its generic behavior; `Some` is final, even when empty.
fn kind_items(
    snapshot: &CompletionSnapshot,
    kind: &ValueKind,
    token: &str,
    span: Range<usize>,
) -> Option<Vec<CompletionItem>> {
    let item = |replacement: String, description: &str, kind: ItemKind| CompletionItem {
        replacement,
        span: span.clone(),
        description: (!description.is_empty()).then(|| description.to_owned()),
        kind: Some(kind),
    };
    note(|t| t.kind = kind.label());
    Some(match kind {
        ValueKind::Unknown => return None,
        ValueKind::Nothing => Vec::new(),
        ValueKind::Directory => super::complete_paths(
            snapshot,
            token,
            span.clone(),
            PathCompletionMode::DirectoriesOnly,
        ),
        ValueKind::Files(extensions) => {
            let mut items = super::complete_paths(
                snapshot,
                token,
                span.clone(),
                PathCompletionMode::FilesAndDirectories,
            );
            if !extensions.is_empty() {
                items.retain(|entry| {
                    entry.kind == Some(ItemKind::Directory) || {
                        let name = entry
                            .replacement
                            .trim_matches(['"', '\''])
                            .to_ascii_lowercase();
                        extensions
                            .iter()
                            .any(|ext| name.ends_with(&format!(".{ext}")))
                    }
                });
            }
            items
        }
        ValueKind::Executable if token.contains('/') => super::complete_paths(
            snapshot,
            token,
            span.clone(),
            PathCompletionMode::FilesAndDirectories,
        ),
        ValueKind::Executable => snapshot
            .executables
            .iter()
            .filter(|name| super::text_matches(token, name))
            .map(|name| item(name.clone(), "executable", ItemKind::Command))
            .collect(),
        ValueKind::RemotePath => [
            "/sdcard/",
            "/sdcard/Download/",
            "/storage/emulated/0/",
            "/data/local/tmp/",
            "/system/",
        ]
        .into_iter()
        .filter(|root| super::text_matches(token, root) || root.starts_with(token))
        .map(|root| item(root.into(), "remote directory", ItemKind::Directory))
        .collect(),
        ValueKind::Hosts => {
            let hosts = ssh_hosts(snapshot.home.as_deref());
            note(|t| t.before = Some(hosts.len()));
            let items: Vec<_> = hosts
                .into_iter()
                .filter(|host| super::text_matches(token, host))
                .map(|host| item(host, "ssh host", ItemKind::Parameter))
                .collect();
            note(|t| t.after = Some(items.len()));
            items
        }
        ValueKind::Callback(spec) => callback_items(spec, token, &span),
        ValueKind::Command { argv, skip } => {
            let lines = provider_lines(argv, *skip, &snapshot.cwd, PROVIDER_DEADLINE);
            note(|t| {
                t.provider = Some(argv.join(" "));
                t.before = Some(lines.len());
            });
            let items: Vec<_> = lines
                .into_iter()
                .filter(|(name, _)| super::text_matches(token, name))
                .map(|(name, description)| item(name, &description, ItemKind::Parameter))
                .collect();
            note(|t| t.after = Some(items.len()));
            items
        }
    })
}

fn callback_items(spec: &CallbackSpec, token: &str, span: &Range<usize>) -> Vec<CompletionItem> {
    let Some(path) = spa_user_path() else {
        return Vec::new();
    };
    let context = REQUEST.with(|r| r.borrow().clone());
    let started = Instant::now();
    note(|t| t.provider = Some(format!("{}()", spec.function)));
    let found = match callback::run_callback(spec, &context, &path, false) {
        Ok(found) => {
            note(|t| t.provider_status = Some(format!("ok in {:?}", started.elapsed())));
            found
        }
        Err(error) => {
            note(|t| t.provider_status = Some(error));
            return Vec::new();
        }
    };
    note(|t| t.before = Some(found.len()));
    let items: Vec<_> = found
        .into_iter()
        .filter(|c| c.replace_start.is_some() || super::text_matches(token, &c.text))
        .map(|c| {
            let custom = c.replace_start.zip(c.replace_end).filter(|(a, b)| a <= b);
            let mut description = c.description.clone();
            if !c.label.is_empty() && c.label != c.text {
                description = if description.is_empty() {
                    c.label.clone()
                } else {
                    format!("{} - {description}", c.label)
                };
            }
            CompletionItem {
                replacement: c.text,
                span: custom.map_or_else(|| span.clone(), |(a, b)| a..b),
                description: (!description.is_empty()).then_some(description),
                kind: Some(match c.category.as_str() {
                    "File" => ItemKind::File,
                    "Directory" => ItemKind::Directory,
                    "Command" => ItemKind::Command,
                    "Option" => ItemKind::Keyword,
                    _ => ItemKind::Parameter,
                }),
            }
        })
        .collect();
    note(|t| t.after = Some(items.len()));
    items
}

const PROVIDER_DEADLINE: Duration = Duration::from_millis(1_000);
const PROVIDER_TTL: Duration = Duration::from_secs(3);
const PROVIDER_MAX_BYTES: u64 = 256 * 1024;
const PROVIDER_MAX_LINES: usize = 500;

type ProviderCache = HashMap<(PathBuf, Vec<String>), (Instant, Vec<(String, String)>)>;
static PROVIDER_CACHE: OnceLock<Mutex<ProviderCache>> = OnceLock::new();

/// Concrete host names from ssh_config `Host` lines and plain known_hosts entries.
/// Patterns (`*`, `?`, `!`) and hashed entries are skipped.
fn ssh_hosts(home: Option<&Path>) -> Vec<String> {
    let Some(ssh) = home.map(|h| h.join(".ssh")) else {
        return Vec::new();
    };
    let read = |name: &str| -> String {
        fs::File::open(ssh.join(name))
            .and_then(|f| {
                let mut text = String::new();
                f.take(1_048_576).read_to_string(&mut text)?;
                Ok(text)
            })
            .unwrap_or_default()
    };
    let mut hosts = std::collections::BTreeSet::new();
    for line in read("config").lines() {
        let mut words = line.split_whitespace();
        if words.next().is_some_and(|k| k.eq_ignore_ascii_case("host")) {
            hosts.extend(
                words
                    .filter(|w| !w.contains(['*', '?', '!']))
                    .map(str::to_owned),
            );
        }
    }
    for line in read("known_hosts").lines() {
        let Some(field) = line.split_whitespace().next() else {
            continue;
        };
        if field.starts_with(['|', '@', '#']) {
            continue;
        }
        for name in field.split(',') {
            let name = name
                .trim_start_matches('[')
                .split(']')
                .next()
                .unwrap_or(name);
            if !name.is_empty() && !name.contains(['*', '?', '!']) {
                hosts.insert(name.to_owned());
            }
        }
    }
    hosts.into_iter().take(PROVIDER_MAX_LINES).collect()
}

/// Runs a provider command with a hard deadline and bounded output. A missing tool,
/// failure or timeout yields no candidates; the shell never waits longer than the deadline.
fn provider_lines(
    argv: &[String],
    skip: usize,
    cwd: &Path,
    deadline: Duration,
) -> Vec<(String, String)> {
    let key = (cwd.to_path_buf(), argv.to_vec());
    let cache = PROVIDER_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((at, lines)) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        if at.elapsed() < PROVIDER_TTL {
            note(|t| t.cache = Some("hit"));
            return lines.clone();
        }
    }
    note(|t| t.cache = Some("miss"));
    let started = Instant::now();
    let lines = run_provider(argv, skip, cwd, deadline);
    note(|t| {
        t.provider_status = Some(if lines.is_empty() && started.elapsed() >= deadline {
            format!("timed out after {deadline:?}")
        } else if lines.is_empty() {
            "no output (tool missing, failed, or nothing to list)".into()
        } else {
            format!("ok in {:?}", started.elapsed())
        });
    });
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= 64 {
        guard.clear();
    }
    guard.insert(key, (Instant::now(), lines.clone()));
    lines
}

fn run_provider(
    argv: &[String],
    skip: usize,
    cwd: &Path,
    deadline: Duration,
) -> Vec<(String, String)> {
    let Some((program, arguments)) = argv.split_first() else {
        return Vec::new();
    };
    let Ok(mut child) = Command::new(program)
        .args(arguments)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return Vec::new();
    };
    let Some(stdout) = child.stdout.take() else {
        return Vec::new();
    };
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.take(PROVIDER_MAX_BYTES).read_to_end(&mut bytes);
        let _ = sender.send(bytes);
    });
    let bytes = receiver.recv_timeout(deadline).ok();
    let _ = child.kill();
    let _ = child.wait();
    let Some(bytes) = bytes else {
        return Vec::new();
    };
    String::from_utf8_lossy(&bytes)
        .lines()
        .skip(skip)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let name = fields.next()?;
            Some((
                name.to_owned(),
                fields
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(80)
                    .collect(),
            ))
        })
        .take(PROVIDER_MAX_LINES)
        .collect()
}

/// Bundled typed knowledge over the cached man-page spec for the same command.
fn merged_spec(command: &str, subcommand: Option<&str>) -> Option<Spec> {
    let manual = match subcommand {
        None => cached_spec(command),
        Some(name) => cached_spec(&format!("{command}-{}", name.replace(' ', "-"))),
    };
    match bundled_spec(command, subcommand) {
        Some(bundled) => Some(bundled.overlay(manual)),
        None => manual,
    }
}

fn man_paths(command: Option<&str>) -> io::Result<Vec<(String, PathBuf)>> {
    let mut roots: Vec<PathBuf> = std::env::var_os("MANPATH")
        .map(|value| std::env::split_paths(&value).collect())
        .unwrap_or_default();
    roots.extend(
        ["/usr/share/man", "/usr/local/share/man", "/usr/man"]
            .into_iter()
            .map(PathBuf::from),
    );
    if let Some(root) = generated_man_root() {
        roots.insert(0, root);
    }
    let mut found = BTreeMap::new();
    for root in roots {
        for section in ["man1", "man8"] {
            let Ok(entries) = fs::read_dir(root.join(section)) else {
                continue;
            };
            for entry in entries.flatten() {
                if found.len() >= MAX_COMMANDS {
                    break;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let Some((stem, _)) = name.rsplit_once('.') else {
                    continue;
                };
                let stem = stem.split('.').next().unwrap_or(stem);
                if !valid_command(stem)
                    || command.is_some_and(|wanted| {
                        wanted != stem && !stem.starts_with(&format!("{wanted}-"))
                    })
                {
                    continue;
                }
                found.entry(stem.to_string()).or_insert(entry.path());
            }
        }
    }
    Ok(found.into_iter().collect())
}

fn read_page(path: &Path) -> io::Result<String> {
    let metadata = fs::metadata(path)?;
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    let bytes = if matches!(ext, "gz" | "xz" | "bz2") {
        if metadata.len() > MAX_COMPRESSED_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "compressed man page too large",
            ));
        }
        let program = match ext {
            "gz" => "gzip",
            "xz" => "xz",
            _ => "bzip2",
        };
        let mut child = Command::new(program)
            .arg("-dc")
            .arg("--")
            .arg(path)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child.stdout.take().expect("piped stdout");
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = stdout
                .take(MAX_PAGE_BYTES + 1)
                .read_to_end(&mut bytes)
                .map(|_| bytes);
            let _ = sender.send(result);
        });
        let result = receiver.recv_timeout(Duration::from_secs(2));
        let _ = child.kill();
        let _ = child.wait();
        result.map_err(|_| {
            io::Error::new(io::ErrorKind::TimedOut, "man page decompression timed out")
        })??
    } else {
        if metadata.len() > MAX_PAGE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "man page too large",
            ));
        }
        fs::read(path)?
    };
    if bytes.len() as u64 > MAX_PAGE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "man page too large",
        ));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn plain_roff(line: &str) -> String {
    let line = line.trim().trim_start_matches(['.', '\'']);
    let line = line.split_once(' ').map_or(line, |(macro_name, rest)| {
        if matches!(
            macro_name,
            "B" | "I" | "BR" | "BI" | "IR" | "RI" | "IP" | "TP" | "SH" | "SS" | "NOP"
        ) {
            rest
        } else {
            line
        }
    });
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            if ch != '"' {
                out.push(ch);
            }
            continue;
        }
        match chars.next() {
            Some('f') => {
                // \fB \fI \fR \f(CW ...: font changes carry no text.
                match chars.next() {
                    Some('\\') => {
                        // \f\*[B-Font] and \f\*(xx: a font named by a string register.
                        if chars.next() == Some('*') {
                            match chars.next() {
                                Some('[') => {
                                    for c in chars.by_ref() {
                                        if c == ']' {
                                            break;
                                        }
                                    }
                                }
                                Some('(') => {
                                    chars.next();
                                    chars.next();
                                }
                                _ => {}
                            }
                        }
                    }
                    Some('(') => {
                        chars.next();
                        chars.next();
                    }
                    Some('[') => {
                        for c in chars.by_ref() {
                            if c == ']' {
                                break;
                            }
                        }
                    }
                    _ => {}
                }
            }
            Some('h' | 'v' | 'l' | 's' | 'k' | 'z' | 'o' | 'w' | 'b' | 'x' | 'X' | 'Z')
                if chars.peek() == Some(&'\'') =>
            {
                chars.next();
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                }
            }
            Some('(') => {
                let name: String = [chars.next(), chars.next()].into_iter().flatten().collect();
                out.push_str(match name.as_str() {
                    "em" | "en" | "hy" => "-",
                    "aq" => "'",
                    "lq" | "rq" | "dq" => "",
                    _ => "",
                });
            }
            Some('*') => {
                // \*(xx and \*x string registers.
                if chars.next() == Some('(') {
                    chars.next();
                    chars.next();
                }
            }
            Some('-') => out.push('-'),
            Some(' ') => out.push(' '),
            Some('e') => out.push('\\'),
            Some('c' | '&' | '|' | '^' | '/' | ',' | '%' | ':') | None => {}
            Some(other) => out.push(other),
        }
    }
    out.trim().to_string()
}

struct FoundOption {
    name: String,
    takes_value: bool,
    kind: ValueKind,
    values: Vec<String>,
}

/// What the placeholder after an option says about its value. Only unambiguous
/// placeholders produce a type; anything else stays `Unknown` rather than guessed.
fn metavar_kind(tail: &str) -> (ValueKind, Vec<String>) {
    let word: String = tail
        .trim_start_matches(['=', ' ', '[', '<', '{'])
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '|' | ','))
        .collect();
    let choices: Vec<String> = word.split(['|', ',']).map(str::to_owned).collect();
    if choices.len() >= 2
        && choices.len() <= 32
        && choices.iter().all(|c| {
            !c.is_empty()
                && c.len() <= 24
                && c.chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
        })
    {
        return (ValueKind::Unknown, choices);
    }
    let kind = match word.to_ascii_uppercase().as_str() {
        "FILE" | "FILENAME" | "PATHNAME" | "PATH" => ValueKind::Files(Vec::new()),
        "DIR" | "DIRECTORY" | "FOLDER" => ValueKind::Directory,
        "CMD" | "COMMAND" | "PROGRAM" => ValueKind::Executable,
        "NUM" | "N" | "NUMBER" | "COUNT" | "INT" | "SECONDS" | "SECS" | "MS" | "BYTES" | "SIZE"
        | "NAME" | "STRING" | "TEXT" | "PATTERN" | "REGEX" | "REGEXP" | "MSG" | "MESSAGE" => {
            ValueKind::Nothing
        }
        _ => ValueKind::Unknown,
    };
    (kind, Vec::new())
}

fn options_in(line: &str) -> Vec<FoundOption> {
    let mut found: Vec<FoundOption> = Vec::new();
    let bytes = line.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] != b'-'
            || (i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'-'))
        {
            continue;
        }
        let long = i + 1 < bytes.len() && bytes[i + 1] == b'-';
        let mut end = i + if long { 2 } else { 1 };
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric() || b"-_".contains(&bytes[end]))
        {
            end += 1;
        }
        let name = &line[i..end];
        if (long && name.len() < 4) || (!long && name.len() != 2) || !valid_option(name) {
            continue;
        }
        let tail = line[end..].trim_start();
        let takes_value = tail.starts_with('=')
            || tail.starts_with('<')
            || tail.starts_with('[')
            || tail.chars().next().is_some_and(|c| c.is_ascii_uppercase());
        if !found.iter().any(|existing| existing.name == name) {
            let (kind, values) = if takes_value {
                metavar_kind(tail)
            } else {
                Default::default()
            };
            found.push(FoundOption {
                name: name.to_string(),
                takes_value,
                kind,
                values,
            });
        }
    }
    found
}

/// A plausible subcommand word: lowercase, short, no punctuation beyond `-` `_`.
fn subcommand_word(word: &str) -> bool {
    (2..=32).contains(&word.len())
        && word.starts_with(|c: char| c.is_ascii_lowercase())
        && word
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && !word.ends_with('-')
}

/// What may follow a subcommand name on its definition line: nothing or argument placeholders.
fn placeholders_only(rest: &str) -> bool {
    rest.split_whitespace().all(|token| {
        if token.starts_with(['<', '[']) {
            return true; // <device>, [options]: explicitly marked as a placeholder
        }
        let token = token.trim_matches(['[', ']', '<', '>', '(', ')', '{', '}', '|', ',']);
        token.is_empty()
            || token.contains("...")
            || token
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_uppercase() || c == '-')
            || token.chars().all(|c| {
                c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '|')
            })
    })
}

/// `-p spec, --package spec...` yes; `--all is ignored when` no. Only option names, each with at most one placeholder.
fn option_tag_line(line: &str) -> bool {
    let mut tokens = line
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|t| !t.is_empty())
        .peekable();
    if !tokens.peek().is_some_and(|t| t.starts_with('-')) {
        return false;
    }
    let mut metavars = 0;
    for token in tokens {
        if token.starts_with('-') {
            metavars = 0;
        } else {
            metavars += 1;
            if metavars > 1 || token.len() > 24 {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
fn parse_man_page(text: &str) -> Spec {
    parse_man_page_named(text, "")
}

/// `name` is the command the page documents: `direnv allow PATH` then defines the subcommand `allow`.
fn parse_man_page_named(text: &str, name: &str) -> Spec {
    let mut spec = Spec::default();
    let mut section = String::new();
    let mut pending: Option<(Vec<FoundOption>, String)> = None;
    // Definition lines (an option, a subcommand) start a paragraph: they follow a
    // paragraph macro, never a line of running text.
    let mut starts_paragraph = true;
    let mut tag_next = false;
    for raw in text.lines().take(20_000) {
        let mut trimmed = raw.trim();
        // POD pages say everything twice: `.ie n .IP ...` for terminals and `.el .IP ...` for typesetters.
        if trimmed.starts_with(".el ") {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix(".ie ") {
            trimmed = rest.find('.').map_or("", |at| &rest[at..]);
        }
        if trimmed.starts_with(".SH ")
            || trimmed.starts_with(".SS ")
            || matches!(trimmed, "OPTIONS" | "FLAGS" | "COMMANDS" | "SUBCOMMANDS")
        {
            if let Some((names, description)) = pending.take() {
                push_options(&mut spec, names, &description);
            }
            section = plain_roff(trimmed).to_ascii_uppercase();
            pending = None;
            starts_paragraph = true;
            tag_next = false;
            continue;
        }
        if trimmed == ".TP" || trimmed.starts_with(".TP ") || trimmed.starts_with(".\\\"") {
            tag_next = trimmed.starts_with(".TP");
            starts_paragraph = true;
            continue;
        }
        let is_macro = trimmed.starts_with('.');
        let macro_name = trimmed
            .trim_start_matches('.')
            .split_whitespace()
            .next()
            .unwrap_or("");
        // `.IP \[bu] 2` (bullets) and `.IP "tag" 4` start a paragraph; a tag that is itself an option is a definition.
        let ip_tag = macro_name == "IP" && plain_roff(trimmed).starts_with('-');
        let text_macro =
            matches!(macro_name, "B" | "BR" | "I" | "IR" | "BI" | "RI" | "NOP") || ip_tag;
        if is_macro && !text_macro {
            starts_paragraph = matches!(
                macro_name,
                "PP" | "P" | "LP" | "IP" | "sp" | "br" | "RE" | "RS" | "SS" | "SH" | "ne"
            );
            continue;
        }
        let line = plain_roff(trimmed);
        if line.is_empty() {
            continue;
        }
        let definition = tag_next || starts_paragraph || text_macro;
        let was_tag = tag_next;
        tag_next = false;
        starts_paragraph = false;
        let in_options = section.contains("OPTION") || section.contains("FLAG");
        let in_commands = section.contains("COMMAND") || section.contains("ACTION");
        // GNU help2man pages put options under DESCRIPTION: a `.TP` tag that starts with `-` is one anywhere.
        let prose_section = [
            "DESCRIPTION",
            "SYNOPSIS",
            "NAME",
            "EXAMPLE",
            "SEE ALSO",
            "ENVIRONMENT",
            "FILES",
            "NOTES",
            "BUGS",
        ]
        .iter()
        .any(|name| section.contains(name));
        let option_tag = line.starts_with('-')
            && (was_tag || (definition && !prose_section && option_tag_line(&line)));
        if !(in_options || option_tag) {
            if let Some((_, description)) = &mut pending {
                if description.is_empty() && !is_macro && line.len() > 3 {
                    *description = line.chars().take(160).collect();
                }
            }
        }
        if in_options || option_tag {
            let found = if line.starts_with('-') && (definition || was_tag) {
                options_in(&line)
            } else {
                Vec::new()
            };
            if !found.is_empty() {
                if let Some((names, description)) = pending.take() {
                    push_options(&mut spec, names, &description);
                }
                pending = Some((found, String::new()));
            } else if let Some((_, description)) = &mut pending {
                if description.is_empty() && !is_macro && line.len() > 3 {
                    *description = line.chars().take(160).collect();
                }
            }
        } else if in_commands && definition {
            let mut words = line.split_whitespace();
            let mut word = words.next().unwrap_or("");
            if !name.is_empty() && word == name {
                word = words.next().unwrap_or("");
            }
            let rest = words.collect::<Vec<_>>().join(" ");
            if subcommand_word(word)
                && placeholders_only(&rest)
                && !spec.subcommands.iter().any(|(name, _)| name == word)
            {
                spec.subcommands.push((word.into(), String::new()));
            }
        }
        if spec.options.len() >= MAX_OPTIONS {
            break;
        }
    }
    if let Some((names, description)) = pending {
        push_options(&mut spec, names, &description);
    }
    spec
}

fn push_options(spec: &mut Spec, found: Vec<FoundOption>, description: &str) {
    for option in found {
        if spec.options.len() >= MAX_OPTIONS {
            break;
        }
        if !spec
            .options
            .iter()
            .any(|existing| existing.name == option.name)
        {
            spec.options.push(OptionDef {
                name: option.name,
                description: description.into(),
                values: option.values,
                takes_value: option.takes_value,
                kind: option.kind,
            });
        }
    }
}

fn write_generated(
    dir: &Path,
    name: &str,
    path: &Path,
    subcommands: &[(String, String)],
) -> io::Result<bool> {
    let Ok(page) = read_page(path) else {
        return Ok(false);
    };
    let mut spec = parse_man_page_named(&page, name);
    if !subcommands.is_empty() {
        spec.subcommands = subcommands.to_vec();
    }
    if spec.options.is_empty() && spec.subcommands.is_empty() {
        return Ok(false);
    }
    publish_spec(dir, name, &spec)?;
    Ok(true)
}

fn publish_spec(dir: &Path, name: &str, spec: &Spec) -> io::Result<()> {
    let data = serde_json::to_vec(&spec.as_json())?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temp = dir.join(format!(".{name}.{}.{}.tmp", std::process::id(), nonce));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let published = file
        .write_all(&data)
        .and_then(|_| fs::rename(&temp, dir.join(format!("{name}.json"))));
    if published.is_err() {
        let _ = fs::remove_file(&temp);
    }
    published?;
    if let Some(cache) = CACHE.get() {
        cache
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(name);
    }
    Ok(())
}

/// Commands with no manual page whose `--help` is learned during `completions update`.
const HELP_LEARNED: &[&str] = &["rustup", "spar", "sparsh", "spar-ls"];

/// Reads a clap-style or custom `--help` screen: `Commands:` and `Options:` sections.
fn parse_help_text(text: &str) -> Spec {
    let mut spec = Spec::default();
    let mut section = String::new();
    let gap = |line: &str| -> (String, String) {
        match line.find("  ") {
            Some(at) => (line[..at].to_owned(), line[at..].trim().to_owned()),
            None => (line.to_owned(), String::new()),
        }
    };
    for raw in text.lines().take(2_000) {
        if raw.trim().is_empty() {
            continue;
        }
        if !raw.starts_with(char::is_whitespace) {
            section = raw.trim().trim_end_matches(':').to_ascii_uppercase();
            continue;
        }
        let line = raw.trim();
        if section.contains("COMMAND") {
            let (left, right) = gap(line);
            let word = left.split_whitespace().next().unwrap_or("");
            let rest = left[word.len()..].to_owned();
            let description = if right.starts_with(['<', '[']) {
                right
                    .split("  ")
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .nth(1)
                    .unwrap_or("")
                    .chars()
                    .take(160)
                    .collect()
            } else {
                right.chars().take(160).collect()
            };
            if subcommand_word(word) && placeholders_only(&rest) {
                match spec.subcommands.iter_mut().find(|(name, _)| name == word) {
                    Some(existing) => {
                        if existing.1.is_empty() {
                            existing.1 = description;
                        }
                    }
                    None => spec.subcommands.push((word.into(), description)),
                }
            }
        } else if (section.contains("OPTION") || section.contains("FLAG")) && line.starts_with('-')
        {
            let (left, right) = gap(line);
            let found = options_in(&left);
            if !found.is_empty() {
                push_options(&mut spec, found, &right);
            }
        }
        if spec.options.len() >= MAX_OPTIONS || spec.subcommands.len() >= MAX_COMMANDS {
            break;
        }
    }
    spec
}

/// Runs `command --help` once, on request, with a deadline and a size cap.
fn learn_help(dir: &Path, command: &str) -> io::Result<bool> {
    let mut child = Command::new(command)
        .arg("--help")
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(pipe) = pipe {
                let _ = pipe.take(PROVIDER_MAX_BYTES).read_to_end(&mut bytes);
            }
            let _ = sender.send(bytes);
        });
        receiver
    };
    let out = read(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let err = read(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    let stdout = out
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .unwrap_or_default();
    let stderr = err
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .unwrap_or_default();
    let _ = child.kill();
    let _ = child.wait();
    let text =
        String::from_utf8_lossy(if stdout.is_empty() { &stderr } else { &stdout }).into_owned();
    let spec = parse_help_text(&text);
    if spec.options.is_empty() && spec.subcommands.is_empty() {
        return Ok(false);
    }
    publish_spec(dir, command, &spec)?;
    Ok(true)
}

/// Tools whose `tool-word(1)` pages document the subcommand `tool word`. Other families
/// (`ssh-add`, `pacman-key`, `systemd-analyze`) are separate programs, not subcommands.
const COMPANION_ROOTS: &[&str] = &[
    "git", "cargo", "npm", "gh", "nmcli", "kubectl", "perf", "apt", "docker", "podman",
];
/// Roots whose subcommands nest (`docker container ls`).
const NESTED_ROOTS: &[&str] = &["docker", "podman", "gh"];

/// The command a manual page `name` is a subcommand of, and its subcommand word.
fn companion_of(name: &str, pages: &std::collections::HashSet<String>) -> Option<(String, String)> {
    let (root, tail) = name.split_once('-')?;
    if !COMPANION_ROOTS.contains(&root) || !pages.contains(root) {
        return None;
    }
    if NESTED_ROOTS.contains(&root) {
        let (parent, child) = name.rsplit_once('-')?;
        return pages
            .contains(parent)
            .then(|| (parent.to_owned(), child.to_owned()));
    }
    // `git-checkout-index` is `git checkout-index`, not a subcommand of `git checkout`.
    Some((root.to_owned(), tail.to_owned()))
}

/// Parse installed manual pages and publish JSON cache. This never runs on Tab.
pub fn update_man_completions(command: Option<&str>) -> io::Result<usize> {
    assert_disposable_home();
    if command.is_some_and(|name| !valid_command(name)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid command name",
        ));
    }
    if let Some(path) = spa_user_path().filter(|path| path.is_file()) {
        load_spa_user_specs_bounded(&path)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    }
    let dir = prepare_generated_dir(&["completions"])?;
    publish_spar_manuals()?;
    let pages = man_paths(command)?;
    let names = pages
        .iter()
        .map(|(name, _)| name.clone())
        .collect::<std::collections::HashSet<_>>();
    let mut children: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (name, _) in &pages {
        if let Some((parent, child)) = companion_of(name, &names) {
            children
                .entry(parent)
                .or_default()
                .push((child, String::new()));
        }
    }
    let mut count = 0;
    let mut published = std::collections::HashSet::new();
    for (name, path) in pages {
        if write_generated(
            &dir,
            &name,
            &path,
            children
                .get(name.as_str())
                .map(Vec::as_slice)
                .unwrap_or(&[]),
        )? {
            published.insert(name);
            count += 1;
        }
    }
    for name in HELP_LEARNED {
        if (command.is_none() || command == Some(name))
            && !published.contains(*name)
            && learn_help(&dir, name).unwrap_or(false)
        {
            published.insert((*name).to_owned());
            count += 1;
        }
    }
    if command.is_none() {
        for name in completion_cache_entries()? {
            if !published.contains(&name) {
                fs::remove_file(dir.join(format!("{name}.json")))?;
                if let Some(cache) = CACHE.get() {
                    cache
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .remove(&name);
                }
            }
        }
    }
    Ok(count)
}

pub fn completion_cache_entries() -> io::Result<Vec<String>> {
    let Some(dir) = cache_dir() else {
        return Ok(Vec::new());
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    let mut names: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let name = name.strip_suffix(".json")?;
            valid_command(name).then(|| name.to_string())
        })
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

pub fn inspect_completion_spec(command: &str) -> Option<String> {
    if !valid_command(command) {
        return None;
    }
    let spec = user_spec(command)
        .or_else(|| bundled_spec(command, None))
        .or_else(|| cached_spec(command))?;
    serde_json::to_string_pretty(&spec.as_json()).ok()
}

pub fn clear_completion_cache() -> io::Result<usize> {
    assert_disposable_home();
    let Some(dir) = cache_dir() else {
        return Ok(0);
    };
    let entries = completion_cache_entries()?;
    for name in &entries {
        fs::remove_file(dir.join(format!("{name}.json")))?;
    }
    if let Some(cache) = CACHE.get() {
        cache
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }
    Ok(entries.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_completion_source_path_discards_inflight_load() {
        let first = Path::new("/tmp/first/completions.spar");
        let second = Path::new("/tmp/second/completions.spar");
        let mut cache = SpaUserCache::default();
        cache.set_path(first);
        let old_generation = cache.generation;
        cache.loading = Some(first.to_path_buf());
        cache.signature = Some((SystemTime::UNIX_EPOCH, 1));
        cache.specs.insert("old".into(), Spec::default());

        cache.set_path(second);
        assert!(cache.loading.is_none(), "the new path must be able to load");
        assert!(cache.signature.is_none());
        assert!(cache.specs.is_empty());
        cache.set_path(first);
        assert_ne!(
            cache.generation, old_generation,
            "the old worker must not publish after switching back"
        );
        assert!(!cache.is_current_load(first, old_generation));
    }

    #[test]
    fn failed_completion_source_load_retries_without_source_edit() {
        let signature = (SystemTime::UNIX_EPOCH, 32);
        let mut cache = SpaUserCache::default();
        cache.set_loaded(Some(signature), Err("temporary worker timeout".into()));
        assert!(
            cache.signature.is_none(),
            "a failed load cannot mark the source current"
        );

        let mut specs = HashMap::new();
        specs.insert("mytool".into(), Spec::default());
        cache.set_loaded(Some(signature), Ok(specs));
        assert_eq!(cache.signature, Some(signature));
        assert!(cache.specs.contains_key("mytool"));
    }

    #[test]
    fn spa_completion_records_can_reuse_imported_variables() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("shared.spar"),
            r##"export var flag: string = "--custom";"##,
        )
        .unwrap();
        let path = dir.path().join("completions.spar");
        fs::write(
            &path,
            r##"use mod shared::{ flag };
var completions: Record = {
    git: { options: [{ name: flag; description: "custom flag"; }]; };
    "git.checkout": { options: [{ name: "--ours"; }]; };
};
var sparOutput: Record = { completions: completions; };"##,
        )
        .unwrap();
        let specs = load_spa_user_specs(&path).unwrap();
        assert_eq!(specs["git"].options[0].name, "--custom");
        assert_eq!(specs["git.checkout"].options[0].name, "--ours");
    }

    #[test]
    fn sdk_typed_constructors_register_custom_completions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("completions.spar");
        fs::write(
            &path,
            format!(
                r##"{}
var completions: Record = {{
    mytool: SparshCommandCompletion(
        options: [
            SparshCompletionOption(name: "--target", takesValue: true, kind: SparshValueKind::Command, command: ["mytool", "targets"], commandSkip: 1),
            SparshCompletionOption(name: "--mode", takesValue: true, choices: ["fast", "safe"]),
        ],
        subcommands: [SparshSubcommand(name: "deploy", description: "Ship it")],
        positionals: [SparshCompletionArgument(kind: SparshValueKind::Files, extensions: [".zip"])],
    );
}};
var sparOutput: Record = {{ completions: completions; }};"##,
                include_str!("../../../../examples/sparsh_types.spar")
            ),
        )
        .unwrap();
        let specs = load_spa_user_specs(&path).unwrap();
        let spec = &specs["mytool"];
        assert_eq!(
            spec.options[0].kind,
            ValueKind::Command {
                argv: vec!["mytool".into(), "targets".into()],
                skip: 1
            }
        );
        assert_eq!(spec.options[1].values, ["fast", "safe"]);
        assert_eq!(spec.subcommands[0].0, "deploy");
        assert_eq!(
            spec.positionals[0].kind,
            ValueKind::Files(vec!["zip".into()])
        );
    }

    #[test]
    fn command_descriptions_do_not_become_subcommands() {
        let spec = parse_man_page(".SH COMMANDS\n.TP\n.B theme\nManage the active theme.\n.TP\n.B update\nUse installed manuals.\n");
        assert_eq!(
            spec.subcommands
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            vec!["theme", "update"]
        );
    }

    #[test]
    fn parses_roff_options_and_commands() {
        let page = ".SH OPTIONS\n.TP\n.B --force, -f\nForce operation.\n.TP\n.B --output=FILE\nWrite file.\n.SH COMMANDS\n.TP\n.B checkout\n";
        let spec = parse_man_page(page);
        assert!(spec
            .options
            .iter()
            .any(|o| o.name == "--force" && o.description == "Force operation."));
        assert!(spec.options.iter().any(|o| o.name == "-f"));
        assert!(spec
            .options
            .iter()
            .any(|o| o.name == "--output" && o.takes_value));
        assert!(spec.subcommands.iter().any(|(name, _)| name == "checkout"));
        assert!(!spec.subcommands.iter().any(|(name, _)| name == "TP"));
    }
    #[test]
    fn man_placeholders_become_types_only_when_unambiguous() {
        let spec = parse_man_page(".SH OPTIONS\n.B --config=FILE\nc\n.B --out-dir DIR\nd\n.B --jobs=N\ne\n.B --color={auto,always,never}\nf\n.B --weird=FROB\ng\n.B --run <command>\nh\n");
        let kind = |name: &str| spec.options.iter().find(|o| o.name == name).unwrap();
        assert_eq!(kind("--config").kind, ValueKind::Files(Vec::new()));
        assert_eq!(kind("--out-dir").kind, ValueKind::Directory);
        assert_eq!(kind("--jobs").kind, ValueKind::Nothing);
        assert_eq!(kind("--color").values, ["auto", "always", "never"]);
        assert_eq!(kind("--weird").kind, ValueKind::Unknown);
        assert_eq!(kind("--run").kind, ValueKind::Executable);
    }

    /// Cold load of one cached specification from disk (read-only): file read + JSON + validation.
    #[test]
    #[ignore]
    fn cold_specification_load_benchmark() {
        let Some(dir) = cache_dir() else { return };
        let started = Instant::now();
        let loaded = ["cargo", "docker", "pacman", "git"]
            .iter()
            .filter_map(|name| read_spec(&dir, name))
            .count();
        eprintln!(
            "BENCH cold spec load: {loaded} specs in {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn typed_spec_round_trips_through_the_cache_json() {
        let value = json!({"options":[{"name":"--serial","takes_value":true,"kind":"provider:adb-serial"},{"name":"--apk","takes_value":true,"kind":"file:apk"}],
            "positionals":[{"values":[],"kind":"remote-path"},["a","b"]]});
        let spec = Spec::from_json(&value).unwrap();
        assert_eq!(spec.options[0].kind, ValueKind::parse(ADB_SERIALS).unwrap());
        let again = Spec::from_json(&spec.as_json()).unwrap();
        assert_eq!(again.options[1].kind, ValueKind::Files(vec!["apk".into()]));
        assert_eq!(again.positionals[0].kind, ValueKind::RemotePath);
        assert_eq!(again.positionals[1].choices, ["a", "b"]);
        assert!(Spec::from_json(&json!({"options":[{"name":"--x","kind":"bogus"}]})).is_none());
    }

    #[test]
    fn provider_output_is_bounded_and_a_slow_provider_times_out() {
        let cwd = std::env::temp_dir();
        let lines = run_provider(
            &["printf".into(), "header\\nalpha one\\nbeta\\n".into()],
            1,
            &cwd,
            Duration::from_secs(2),
        );
        assert_eq!(
            lines,
            [
                ("alpha".to_string(), "one".to_string()),
                ("beta".to_string(), String::new())
            ]
        );
        let started = Instant::now();
        assert!(run_provider(
            &["sleep".into(), "5".into()],
            0,
            &cwd,
            Duration::from_millis(100)
        )
        .is_empty());
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "deadline must cut the wait"
        );
        assert!(run_provider(
            &["definitely-not-a-program-sparsh".into()],
            0,
            &cwd,
            Duration::from_secs(1)
        )
        .is_empty());
        let big = run_provider(
            &["seq".into(), "1".into(), "100000".into()],
            0,
            &cwd,
            Duration::from_secs(2),
        );
        assert_eq!(big.len(), PROVIDER_MAX_LINES);
    }

    #[test]
    fn companion_pages_only_nest_for_tools_that_nest() {
        let pages: std::collections::HashSet<String> = [
            "git",
            "git-checkout",
            "git-checkout-index",
            "docker",
            "docker-container",
            "ssh",
            "ssh-add",
        ]
        .map(String::from)
        .into();
        assert_eq!(
            companion_of("git-checkout", &pages),
            Some(("git".into(), "checkout".into()))
        );
        assert_eq!(
            companion_of("git-checkout-index", &pages),
            Some(("git".into(), "checkout-index".into()))
        );
        assert_eq!(
            companion_of("docker-container", &pages),
            Some(("docker".into(), "container".into()))
        );
        assert_eq!(companion_of("ssh-add", &pages), None);
    }

    #[test]
    fn systemd_style_command_lines_are_read_and_prose_is_not() {
        let page = ".SH \"COMMANDS\"\n.PP\nThe following commands are understood:\n.SS \"Unit Commands\"\n.PP\n\\fBlist\\-units\\fR [\\fIPATTERN\\fR\\&...]\n.RS 4\nList units that\n\\fBsystemd\\fR\ncurrently has in memory\\&.\n.sp\n.fi\n.RE\n.PP\n\\fBstart\\fR \\fIUNIT\\fR\\&...\n.RS 4\nStart\n.RE\n";
        let names: Vec<_> = parse_man_page(page)
            .subcommands
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(names, ["list-units", "start"]);
    }

    #[test]
    fn other_roff_dialects_yield_options_and_commands() {
        // help2man (GNU): options are `.TP` tags under DESCRIPTION.
        let gnu = ".SH DESCRIPTION\nText.\n.TP\n\\fB\\-\\-backup[=CONTROL]\\fP\nMake a backup.\n.TP\n\\fB\\-b\\fR\nlike --backup\n";
        let spec = parse_man_page(gnu);
        assert!(
            spec.options.iter().any(|o| o.name == "--backup"
                && o.takes_value
                && o.description == "Make a backup."),
            "{spec:?}"
        );
        // POD: `.ie n .IP "tag"` and its `.el` twin.
        let pod = ".SH OPTIONS\n.ie n .IP \"\"\"\\-A[\\fIsymspec\\fR]\"\"\" 4\n.el .IP \\f(CW\\-A[\\fR\\f(CIsymspec\\fR\\f(CW]\\fR 4\nThe -A option.\n";
        assert!(parse_man_page(pod).options.iter().any(|o| o.name == "-A"));
        // Pandoc bullets and a command line that repeats the program name.
        let pandoc = ".SH OPTIONS\n.IP \\[bu] 2\n\\f[B]-c\\f[R], \\f[B]--stdout\\f[R]: write on standard output\n";
        assert!(parse_man_page(pandoc)
            .options
            .iter()
            .any(|o| o.name == "--stdout"));
        let direnv = ".SH COMMANDS\n.TP\n\\fBdirenv allow [PATH_TO_RC]\\fR\nGrants permission.\n";
        assert_eq!(
            parse_man_page_named(direnv, "direnv").subcommands[0].0,
            "allow"
        );
        // gnulib-style font registers must not leak.
        assert_eq!(
            plain_roff("\\f\\*[B-Font]\\-d\\f[] \\f\\*[I-Font]num\\f[]"),
            "-d num"
        );
    }

    #[test]
    fn roff_escapes_do_not_leak_into_descriptions() {
        assert_eq!(plain_roff("\\h'-04' 2.\\h'+01'\\c"), "2.");
        assert_eq!(plain_roff("\\fB\\-\\-all\\fR \\(em show"), "--all - show");
    }

    #[test]
    fn builtin_specs_are_derived_from_help_usage() {
        let path = builtin_spec("path", None).unwrap();
        assert_eq!(
            path.subcommands
                .iter()
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>(),
            ["prepend", "append", "remove"]
        );
        assert_eq!(
            builtin_spec("path", Some("prepend")).unwrap().positionals[0].kind,
            ValueKind::Directory
        );
        assert_eq!(
            builtin_spec("stealth", None).unwrap().positionals[0].choices,
            ["on", "off", "status"]
        );
        let history = builtin_spec("history", None).unwrap();
        assert!(history
            .options
            .iter()
            .any(|o| o.name == "--search" && o.takes_value && o.kind == ValueKind::Nothing));
        assert!(
            builtin_spec("echo", None).is_some_and(|s| s.subcommands.is_empty()),
            "`argument` is a placeholder, not a subcommand"
        );
    }

    #[test]
    fn help_screens_yield_subcommands_and_typed_options() {
        let help = "The Rust toolchain installer\n\nUsage: rustup [OPTIONS] [COMMAND]\n\nCommands:\n  install      Install or update toolchains\n  toolchain    Install, uninstall, or list toolchains\n  help         Print this message\n\nOptions:\n  -v, --verbose  Enable verbose output\n      --config <FILE>  Read config\n  -h, --help     Print help\n";
        let spec = parse_help_text(help);
        assert_eq!(
            spec.subcommands
                .iter()
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>(),
            ["install", "toolchain", "help"]
        );
        assert_eq!(spec.subcommands[0].1, "Install or update toolchains");
        assert!(spec.options.iter().any(|o| o.name == "--verbose"));
        assert!(spec
            .options
            .iter()
            .any(|o| o.name == "--config" && o.kind == ValueKind::Files(Vec::new())));
        let custom = parse_help_text("COMMANDS:\n    check         <file.spar>           Validate a file\n    fmt --check   <file.spar>           Exit non-zero\n    <task>        [args...]             Shorthand\nOPTIONS:\n    -h, --help        Show this help\n");
        assert_eq!(
            custom
                .subcommands
                .iter()
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>(),
            ["check", "fmt"]
        );
        assert_eq!(custom.subcommands[0].1, "Validate a file");
    }

    #[test]
    fn debug_explains_why_adb_serial_never_gets_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.txt"), "").unwrap();
        let snapshot = CompletionSnapshot {
            cwd: dir.path().to_path_buf(),
            ..CompletionSnapshot::default()
        };
        let report = super::super::completion_debug(&snapshot, "adb -s ", None).to_text();
        assert!(
            report.contains("active option   -s") || report.contains("-s"),
            "{report}"
        );
        assert!(report.contains("provider: adb devices"), "{report}");
        assert!(
            report.contains("not used for this position"),
            "files must not be allowed: {report}"
        );
        assert!(!report.contains("notes.txt"));
        let generic = super::super::completion_debug(&snapshot, "nosuchtool ", None).to_text();
        assert!(
            generic.contains("yes: no specification constrains this position"),
            "{generic}"
        );
        assert!(generic.contains("notes.txt"));
        let typed = super::super::completion_debug(&snapshot, "git checkout ", None).to_text();
        assert!(typed.contains("typed positional argument #0"), "{typed}");
    }

    #[test]
    fn only_throwaway_homes_may_be_modified_by_tests() {
        assert!(!is_disposable(Path::new("/home/someone")));
        assert!(!is_disposable(Path::new("")));
        assert!(is_disposable(&std::env::temp_dir().join("h")));
    }

    #[test]
    fn parses_formatted_man_page() {
        let spec =
            parse_man_page("OPTIONS\n  -q, --quiet\n      Suppress output.\nCOMMANDS\n  install\n");
        assert!(spec.options.iter().any(|o| o.name == "--quiet"));
        assert!(spec.subcommands.iter().any(|(name, _)| name == "install"));
    }
    #[test]
    fn companion_pages_replace_prose_with_real_subcommands() {
        let dir = tempfile::tempdir().unwrap();
        let page = dir.path().join("docker.1");
        fs::write(&page, ".SH COMMANDS\nUse docker help for commands.\n").unwrap();
        let children = [
            ("run".into(), String::new()),
            ("container".into(), String::new()),
        ];
        assert!(write_generated(dir.path(), "docker", &page, &children).unwrap());
        let spec = read_spec(dir.path(), "docker").unwrap();
        assert_eq!(spec.subcommands, children);
    }

    #[test]
    fn user_spec_values_round_trip() {
        let value = json!({"options":[{"name":"--color","values":["auto","always"],"takes_value":true}],"positionals":[["dev","prod"]]});
        let spec = Spec::from_json(&value).unwrap();
        assert_eq!(
            Spec::from_json(&spec.as_json()).unwrap().positionals[0].choices,
            ["dev", "prod"]
        );
        assert_eq!(
            first_subcommand(
                &["--color".into(), "auto".into(), "run".into()],
                Some(&spec)
            ),
            Some("run")
        );
    }
    #[test]
    fn nested_bundled_completion_and_values() {
        let at = |line: &str| {
            complete_arguments(
                &CompletionSnapshot::default(),
                line,
                super::super::active_token_start(line)..line.len(),
            )
            .unwrap_or_default()
        };
        assert!(at("git --ver").iter().any(|i| i.replacement == "--version"));
        assert!(at("git checkout -").iter().any(|i| i.replacement == "-b"));
        assert!(at("cargo build --")
            .iter()
            .any(|i| i.replacement == "--release"));
        assert!(at("cargo build -- ").is_empty());
        assert!(at("cargo build --rel")
            .iter()
            .any(|i| i.replacement == "--release"));
    }
    #[test]
    fn reads_bounded_uncompressed_and_gzip_pages() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("sample.1");
        fs::write(&raw, ".SH OPTIONS\n.B --quiet\n").unwrap();
        assert!(parse_man_page(&read_page(&raw).unwrap())
            .options
            .iter()
            .any(|o| o.name == "--quiet"));
        let compressed = dir.path().join("sample.1.gz");
        if let Ok(output) = Command::new("gzip").arg("-c").arg(&raw).output() {
            assert!(output.status.success());
            fs::write(&compressed, output.stdout).unwrap();
            assert!(parse_man_page(&read_page(&compressed).unwrap())
                .options
                .iter()
                .any(|o| o.name == "--quiet"));
        }
        fs::write(&raw, vec![b'x'; (MAX_PAGE_BYTES + 1) as usize]).unwrap();
        assert_eq!(
            read_page(&raw).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn cache_json_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let spec = parse_man_page(".SH OPTIONS\n.B --quiet\n");
        fs::write(
            dir.path().join("sample.json"),
            serde_json::to_vec(&spec.as_json()).unwrap(),
        )
        .unwrap();
        assert!(read_spec(dir.path(), "sample")
            .unwrap()
            .options
            .iter()
            .any(|o| o.name == "--quiet"));
    }

    #[test]
    fn rejects_unsafe_cache_names() {
        assert!(!valid_command("../foo"));
        assert!(!valid_option("--bad/option"));
        assert!(Spec::from_json(&json!({"options":[{"name":"--bad/option"}]})).is_none());
    }
}
