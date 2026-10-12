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

use super::{
    active_token_start, parse_statement, statement_before, CompletionItem, CompletionSnapshot,
    ItemKind, PathCompletionMode,
};

const MAX_PAGE_BYTES: u64 = 1_048_576;
const MAX_COMPRESSED_BYTES: u64 = 524_288;
const MAX_OPTIONS: usize = 256;
const MAX_COMMANDS: usize = 4_096;

type SpecCache = HashMap<String, Option<Spec>>;
static CACHE: OnceLock<Mutex<SpecCache>> = OnceLock::new();
static USER_CACHE: OnceLock<Mutex<HashMap<String, (Instant, Option<Spec>)>>> = OnceLock::new();
static SPA_USER_CACHE: OnceLock<Mutex<SpaUserCache>> = OnceLock::new();

#[derive(Default)]
struct SpaUserCache {
    path: PathBuf,
    signature: Option<(SystemTime, u64)>,
    specs: HashMap<String, Spec>,
}

#[derive(Clone, Debug, Default)]
struct Spec {
    options: Vec<OptionDef>,
    subcommands: Vec<(String, String)>,
    positionals: Vec<PositionalDef>,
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
    Command { argv: Vec<String>, skip: usize },
}

const GIT_REFS: &str = "command:0:git for-each-ref --format=%(refname:short) refs/heads refs/tags refs/remotes";
const ADB_SERIALS: &str = "command:1:adb devices";

impl ValueKind {
    /// Reads the SDK shape (`kind: SparshValueKind`, `extensions`, `command`) or the older
    /// `"kind": "file:apk"` string. `None` is an invalid description.
    fn from_json(entry: &Value) -> Option<Self> {
        let words = |key: &str, limit: usize| -> Vec<String> {
            entry.get(key).and_then(Value::as_array).into_iter().flatten()
                .filter_map(Value::as_str).filter(|w| w.len() <= 256).take(limit).map(str::to_owned).collect()
        };
        let command = words("command", 16);
        let skip = entry.get("commandSkip").and_then(Value::as_u64).unwrap_or(0);
        if skip > 8 {
            return None;
        }
        Some(match entry.get("kind").and_then(Value::as_str) {
            None | Some("Unknown") if command.is_empty() => Self::Unknown,
            Some("Nothing") => Self::Nothing,
            Some("Files") => Self::Files(words("extensions", 16).into_iter().map(|e| e.trim_start_matches('.').to_ascii_lowercase()).collect()),
            Some("Directory") => Self::Directory,
            Some("Executable") => Self::Executable,
            Some("RemotePath") => Self::RemotePath,
            None | Some("Unknown" | "Command") if !command.is_empty() => Self::Command { argv: command, skip: skip as usize },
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
                rest.split(',').filter(|e| !e.is_empty() && e.len() <= 16).map(|e| e.to_ascii_lowercase()).take(16).collect(),
            ),
            "directory" => Self::Directory,
            "executable" => Self::Executable,
            "remote-path" => Self::RemotePath,
            "provider" => match rest {
                "adb-serial" => Self::parse(ADB_SERIALS)?,
                "git-ref" => Self::parse(GIT_REFS)?,
                _ => return None,
            },
            "command" => {
                let (skip, argv) = rest.split_once(':')?;
                let argv: Vec<String> = argv.split_whitespace().take(16).map(str::to_owned).collect();
                if argv.is_empty() || argv.iter().any(|word| word.len() > 256) {
                    return None;
                }
                Self::Command { argv, skip: skip.parse().ok().filter(|n| *n <= 8)? }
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
        })
    }
}

impl Spec {
    /// `self` (more specific) wins; `base` fills in everything it leaves out.
    fn overlay(self, base: Option<Spec>) -> Spec {
        let Some(mut merged) = base else { return self };
        for option in self.options {
            merged.options.retain(|existing| existing.name != option.name);
            merged.options.push(option);
        }
        for (name, description) in self.subcommands {
            merged.subcommands.retain(|(existing, _)| *existing != name);
            merged.subcommands.push((name, description));
        }
        if !self.positionals.is_empty() {
            merged.positionals = self.positionals;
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
        let mut spec = Self::default();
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
                spec.positionals.push(if let Some(values) = entry.as_array() {
                    PositionalDef { choices: words(Some(values)), kind: ValueKind::Unknown }
                } else if entry.is_object() {
                    PositionalDef {
                        choices: words(entry.get("values").or_else(|| entry.get("choices")).and_then(Value::as_array)),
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

fn cache_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(".sparsh/.compiled/completions"))
}

fn generated_man_root() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(".sparsh/.compiled/man"))
}

fn prepare_generated_dir(parts: &[&str]) -> io::Result<PathBuf> {
    let mut path = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is unset"))?;
    for part in [".sparsh", ".compiled"]
        .into_iter()
        .chain(parts.iter().copied())
    {
        path.push(part);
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

fn spa_user_path() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(".sparsh/src/completions.spar"))
}

fn load_spa_user_specs(path: &Path) -> Result<HashMap<String, Spec>, String> {
    let metadata = fs::metadata(path).map_err(|error| error.to_string())?;
    if metadata.len() > 1_048_576 {
        return Err("completions.spar exceeds 1 MiB".into());
    }
    let source = fs::read_to_string(path).map_err(|error| error.to_string())?;
    let emitted = crate::spa_source::emit(&source, path)?;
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

fn spa_user_spec(command: &str) -> Option<Spec> {
    let path = spa_user_path()?;
    let metadata = fs::metadata(&path).ok()?;
    let signature = (metadata.modified().ok()?, metadata.len());
    let cache = SPA_USER_CACHE.get_or_init(|| Mutex::new(SpaUserCache::default()));
    let mut guard = cache.lock().unwrap_or_else(|error| error.into_inner());
    if guard.path != path {
        guard.path = path.clone();
        guard.signature = None;
        guard.specs.clear();
    }
    if guard.signature != Some(signature) {
        if let Ok(specs) = load_spa_user_specs(&path) {
            guard.specs = specs;
        }
        guard.signature = Some(signature);
    }
    guard.specs.get(command).cloned()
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
            spec.positionals = vec![PositionalDef { choices: Vec::new(), kind: ValueKind::parse(GIT_REFS).unwrap_or_default() }];
            for (name, description) in [("-b", "Create branch"), ("-B", "Create or reset branch")] {
                spec.options.push(OptionDef { kind: ValueKind::Nothing, ..option(name, description, &[], true) });
            }
        }
        ("git", Some("commit")) => {
            add("-m", "Commit message", &[], true);
            add("--message", "Commit message", &[], true);
            add("-a", "Stage tracked files", &[], false);
            add("--amend", "Amend commit", &[], false);
        }
        ("git", Some("remote")) => {
            spec.subcommands = [
                "add", "remove", "rename", "set-url", "show", "prune", "update",
            ]
            .into_iter()
            .map(|s| (s.into(), String::new()))
            .collect()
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
                "devices", "connect", "disconnect", "install", "install-multiple", "uninstall", "push",
                "pull", "shell", "logcat", "reboot", "root", "unroot", "forward", "reverse", "tcpip",
                "usb", "start-server", "kill-server", "wait-for-device", "get-state", "get-serialno",
                "bugreport", "sync", "remount", "sideload", "version",
            ]
            .into_iter()
            .map(|s| (s.into(), String::new()))
            .collect();
            for (name, description, takes_value, kind) in [
                ("-s", "Use the device with this serial number", true, ADB_SERIALS),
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
        ("adb", Some(sub @ ("install" | "install-multiple" | "uninstall" | "push" | "pull"))) => {
            let file = |kind: &str| PositionalDef { choices: Vec::new(), kind: ValueKind::parse(kind).unwrap_or_default() };
            spec.positionals = match sub {
                "install" | "install-multiple" => vec![file("file:apk,apks,aab,xapk")],
                "push" => vec![file("file"), file("remote-path")],
                "pull" => vec![file("remote-path"), file("directory")],
                _ => vec![file("none")],
            };
            if sub.starts_with("install") {
                for (name, description) in [("-r", "Replace the existing application"), ("-d", "Allow version downgrade"), ("-t", "Allow test packages"), ("-g", "Grant all runtime permissions")] {
                    spec.options.push(option(name, description, &[], false));
                }
            }
        }
        ("git", Some("merge" | "rebase")) => {
            spec.positionals = vec![PositionalDef { choices: Vec::new(), kind: ValueKind::parse(GIT_REFS).unwrap_or_default() }];
        }
        ("completions", None) => {
            spec.subcommands = ["update", "rebuild", "list", "inspect", "clear-cache"]
                .into_iter()
                .map(|s| (s.into(), String::new()))
                .collect()
        }
        ("abbr", None) => {
            spec.subcommands = ["add", "list", "show", "remove", "rename"]
                .into_iter()
                .map(|s| (s.into(), String::new()))
                .collect()
        }
        _ => return None,
    }
    Some(spec)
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
    let user_root = user_spec(&command);
    let root = user_root.clone().or_else(|| merged_spec(&command, None));
    let subcommand = first_subcommand(&args, root.as_ref());
    let nested_user = subcommand.and_then(|name| user_spec(&format!("{command}.{name}")));
    let nested_other = subcommand.and_then(|name| merged_spec(&command, Some(name)));
    let nested_active = nested_user.is_some() || (user_root.is_none() && nested_other.is_some());
    let spec = nested_user
        .or_else(|| user_root.clone())
        .or(nested_other)
        .or_else(|| root.clone())?;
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
            if !opt.values.is_empty() {
                return Some(
                    opt.values
                        .iter()
                        .filter(|candidate| super::text_matches(value, candidate))
                        .map(|candidate| {
                            make(candidate.clone(), opt.description.clone(), value_span.clone())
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
        if previous.starts_with('-') && previous.len() == 2 && !after_options {
            if spec
                .options
                .iter()
                .any(|o| o.name == *previous && o.takes_value)
            {
                return None;
            }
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
        positional_words(&args, root.as_ref()).len().saturating_sub(1)
    } else {
        super::positional_index(&args.iter().map(String::as_str).collect::<Vec<_>>())
    };
    // An explicitly typed argument outranks man-derived subcommand guesses at the same slot.
    if let Some(positional) = spec.positionals.get(index).filter(|p| !after_options && p.choices.is_empty() && p.kind != ValueKind::Unknown) {
        return kind_items(snapshot, &positional.kind, token, span);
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
            return Some(items);
        }
    }
    if let Some(positional) = spec.positionals.get(index).filter(|_| !after_options) {
        let items: Vec<_> = positional
            .choices
            .iter()
            .filter(|value| super::text_matches(token, value))
            .map(|value| make(value.clone(), String::new(), span.clone()))
            .collect();
        if !items.is_empty() {
            return Some(items);
        }
        if positional.choices.is_empty() {
            return kind_items(snapshot, &positional.kind, token, span);
        }
    }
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
    Some(match kind {
        ValueKind::Unknown => return None,
        ValueKind::Nothing => Vec::new(),
        ValueKind::Directory => {
            super::complete_paths(snapshot, token, span.clone(), PathCompletionMode::DirectoriesOnly)
        }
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
                        let name = entry.replacement.trim_matches(['"', '\'']).to_ascii_lowercase();
                        extensions.iter().any(|ext| name.ends_with(&format!(".{ext}")))
                    }
                });
            }
            items
        }
        ValueKind::Executable if token.contains('/') => {
            super::complete_paths(snapshot, token, span.clone(), PathCompletionMode::FilesAndDirectories)
        }
        ValueKind::Executable => snapshot
            .executables
            .iter()
            .filter(|name| super::text_matches(token, name))
            .map(|name| item(name.clone(), "executable", ItemKind::Command))
            .collect(),
        ValueKind::RemotePath => ["/sdcard/", "/sdcard/Download/", "/storage/emulated/0/", "/data/local/tmp/", "/system/"]
            .into_iter()
            .filter(|root| super::text_matches(token, root) || root.starts_with(token))
            .map(|root| item(root.into(), "remote directory", ItemKind::Directory))
            .collect(),
        ValueKind::Command { argv, skip } => provider_lines(argv, *skip, &snapshot.cwd, PROVIDER_DEADLINE)
            .into_iter()
            .filter(|(name, _)| super::text_matches(token, name))
            .map(|(name, description)| item(name, &description, ItemKind::Parameter))
            .collect(),
    })
}

const PROVIDER_DEADLINE: Duration = Duration::from_millis(1_000);
const PROVIDER_TTL: Duration = Duration::from_secs(3);
const PROVIDER_MAX_BYTES: u64 = 256 * 1024;
const PROVIDER_MAX_LINES: usize = 500;

type ProviderCache = HashMap<(PathBuf, Vec<String>), (Instant, Vec<(String, String)>)>;
static PROVIDER_CACHE: OnceLock<Mutex<ProviderCache>> = OnceLock::new();

thread_local! {
    static CACHED_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` so that providers answer only from their cache and never start a process,
/// for work that happens on every keystroke.
pub(super) fn without_subprocesses<R>(f: impl FnOnce() -> R) -> R {
    let previous = CACHED_ONLY.with(|flag| flag.replace(true));
    let result = f();
    CACHED_ONLY.with(|flag| flag.set(previous));
    result
}

/// Runs a provider command with a hard deadline and bounded output. A missing tool,
/// failure or timeout yields no candidates; the shell never waits longer than the deadline.
fn provider_lines(argv: &[String], skip: usize, cwd: &Path, deadline: Duration) -> Vec<(String, String)> {
    let key = (cwd.to_path_buf(), argv.to_vec());
    let cache = PROVIDER_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((at, lines)) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        if at.elapsed() < PROVIDER_TTL {
            return lines.clone();
        }
    }
    if CACHED_ONLY.with(|flag| flag.get()) {
        return Vec::new();
    }
    let lines = run_provider(argv, skip, cwd, deadline);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= 64 {
        guard.clear();
    }
    guard.insert(key, (Instant::now(), lines.clone()));
    lines
}

fn run_provider(argv: &[String], skip: usize, cwd: &Path, deadline: Duration) -> Vec<(String, String)> {
    let Some((program, arguments)) = argv.split_first() else { return Vec::new() };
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
    let Some(stdout) = child.stdout.take() else { return Vec::new() };
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.take(PROVIDER_MAX_BYTES).read_to_end(&mut bytes);
        let _ = sender.send(bytes);
    });
    let bytes = receiver.recv_timeout(deadline).ok();
    let _ = child.kill();
    let _ = child.wait();
    let Some(bytes) = bytes else { return Vec::new() };
    String::from_utf8_lossy(&bytes)
        .lines()
        .skip(skip)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let name = fields.next()?;
            Some((name.to_owned(), fields.collect::<Vec<_>>().join(" ").chars().take(80).collect()))
        })
        .take(PROVIDER_MAX_LINES)
        .collect()
}

/// Bundled typed knowledge over the cached man-page spec for the same command.
fn merged_spec(command: &str, subcommand: Option<&str>) -> Option<Spec> {
    let manual = match subcommand {
        None => cached_spec(command),
        Some(name) => cached_spec(&format!("{command}-{name}")),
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
    let line = line
        .trim()
        .trim_start_matches(|c: char| c == '.' || c == '\'');
    let line = line.split_once(' ').map_or(line, |(macro_name, rest)| {
        if matches!(
            macro_name,
            "B" | "I" | "BR" | "BI" | "IR" | "RI" | "IP" | "TP" | "SH" | "SS"
        ) {
            rest
        } else {
            line
        }
    });
    line.replace("\\-", "-")
        .replace("\\fB", "")
        .replace("\\fI", "")
        .replace("\\fR", "")
        .replace("\\&", "")
        .replace("\\ ", " ")
        .replace('"', "")
        .trim()
        .to_string()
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
        && choices.iter().all(|c| !c.is_empty() && c.len() <= 24 && c.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-'))
    {
        return (ValueKind::Unknown, choices);
    }
    let kind = match word.to_ascii_uppercase().as_str() {
        "FILE" | "FILENAME" | "PATHNAME" | "PATH" => ValueKind::Files(Vec::new()),
        "DIR" | "DIRECTORY" | "FOLDER" => ValueKind::Directory,
        "CMD" | "COMMAND" | "PROGRAM" => ValueKind::Executable,
        "NUM" | "N" | "NUMBER" | "COUNT" | "INT" | "SECONDS" | "SECS" | "MS" | "BYTES" | "SIZE" | "NAME" | "STRING" | "TEXT" | "PATTERN" | "REGEX" | "REGEXP" | "MSG" | "MESSAGE" => ValueKind::Nothing,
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
            let (kind, values) = if takes_value { metavar_kind(tail) } else { Default::default() };
            found.push(FoundOption { name: name.to_string(), takes_value, kind, values });
        }
    }
    found
}

fn parse_man_page(text: &str) -> Spec {
    let mut spec = Spec::default();
    let mut section = String::new();
    let mut pending: Option<(Vec<FoundOption>, String)> = None;
    for raw in text.lines().take(20_000) {
        let trimmed = raw.trim();
        if trimmed.starts_with(".SH ")
            || trimmed.starts_with(".SS ")
            || matches!(trimmed, "OPTIONS" | "FLAGS" | "COMMANDS" | "SUBCOMMANDS")
        {
            if let Some((names, description)) = pending.take() {
                push_options(&mut spec, names, &description);
            }
            section = plain_roff(trimmed).to_ascii_uppercase();
            pending = None;
            continue;
        }
        if trimmed == ".TP" || trimmed.starts_with(".\"") {
            continue;
        }
        let line = plain_roff(trimmed);
        if line.is_empty() {
            continue;
        }
        let in_options = section.contains("OPTION") || section.contains("FLAG");
        let in_commands = section.contains("COMMAND");
        if in_options {
            let found = options_in(&line);
            if !found.is_empty() {
                if let Some((names, description)) = pending.take() {
                    push_options(&mut spec, names, &description);
                }
                pending = Some((found, String::new()));
            } else if let Some((_, description)) = &mut pending {
                if description.is_empty() && !trimmed.starts_with('.') {
                    *description = line.chars().take(160).collect();
                }
            }
        } else if in_commands {
            let word = line.split_whitespace().next().unwrap_or("");
            if (!trimmed.starts_with('.') && line.split_whitespace().count() != 1)
                || word
                    .chars()
                    .next()
                    .is_some_and(|first| first.is_ascii_uppercase())
            {
                continue;
            }
            if valid_command(word)
                && word.len() > 1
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
        if !spec.options.iter().any(|existing| existing.name == option.name) {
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
    let mut spec = parse_man_page(&page);
    if !subcommands.is_empty() {
        spec.subcommands = subcommands.to_vec();
    }
    if spec.options.is_empty() && spec.subcommands.is_empty() {
        return Ok(false);
    }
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
    Ok(true)
}

/// Parse installed manual pages and publish JSON cache. This never runs on Tab.
pub fn update_man_completions(command: Option<&str>) -> io::Result<usize> {
    if command.is_some_and(|name| !valid_command(name)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid command name",
        ));
    }
    if let Some(path) = spa_user_path().filter(|path| path.is_file()) {
        load_spa_user_specs(&path)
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
        if let Some((parent, child)) = name.rsplit_once('-') {
            if names.contains(parent) {
                children
                    .entry(parent.into())
                    .or_default()
                    .push((child.into(), String::new()));
            }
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
    fn spa_completion_records_can_reuse_imported_variables() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("shared.spar"),
            r##"export var flag: str = "--custom";"##,
        )
        .unwrap();
        let path = dir.path().join("completions.spar");
        fs::write(
            &path,
            r##"import { flag } from "shared.spar";
#[emit] var completions: Record = {
    git: { options: [{ name: flag; description: "custom flag"; }]; };
    "git.checkout": { options: [{ name: "--ours"; }]; };
};"##,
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
#[emit] var completions: Record = {{
    mytool: SparshCommandCompletion(
        options: [
            SparshCompletionOption(name: "--target", takesValue: true, kind: SparshValueKind::Command, command: ["mytool", "targets"], commandSkip: 1),
            SparshCompletionOption(name: "--mode", takesValue: true, choices: ["fast", "safe"]),
        ],
        subcommands: [SparshSubcommand(name: "deploy", description: "Ship it")],
        positionals: [SparshCompletionArgument(kind: SparshValueKind::Files, extensions: [".zip"])],
    );
}};"##,
                include_str!("../../../../examples/sparsh-types.spar")
            ),
        )
        .unwrap();
        let specs = load_spa_user_specs(&path).unwrap();
        let spec = &specs["mytool"];
        assert_eq!(spec.options[0].kind, ValueKind::Command { argv: vec!["mytool".into(), "targets".into()], skip: 1 });
        assert_eq!(spec.options[1].values, ["fast", "safe"]);
        assert_eq!(spec.subcommands[0].0, "deploy");
        assert_eq!(spec.positionals[0].kind, ValueKind::Files(vec!["zip".into()]));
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
        let loaded = ["cargo", "docker", "pacman", "git"].iter().filter_map(|name| read_spec(&dir, name)).count();
        eprintln!("BENCH cold spec load: {loaded} specs in {:?}", started.elapsed());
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
        let lines = run_provider(&["printf".into(), "header\\nalpha one\\nbeta\\n".into()], 1, &cwd, Duration::from_secs(2));
        assert_eq!(lines, [("alpha".to_string(), "one".to_string()), ("beta".to_string(), String::new())]);
        let started = Instant::now();
        assert!(run_provider(&["sleep".into(), "5".into()], 0, &cwd, Duration::from_millis(100)).is_empty());
        assert!(started.elapsed() < Duration::from_secs(2), "deadline must cut the wait");
        assert!(run_provider(&["definitely-not-a-program-sparsh".into()], 0, &cwd, Duration::from_secs(1)).is_empty());
        let big = run_provider(&["seq".into(), "1".into(), "100000".into()], 0, &cwd, Duration::from_secs(2));
        assert_eq!(big.len(), PROVIDER_MAX_LINES);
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
