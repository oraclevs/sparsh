//! Compiled SPA prompt modules. A loaded engine keeps callable values from the
//! same program; reloading constructs a new engine and drops its cache.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use spar::{
    CompiledProgram, PreparedRuntime, Record, RuntimeContext, RuntimeInput, RuntimeOutput, Session,
    Value,
};

/// Maximum time spent waiting for all prompt callbacks on one redraw.
/// Slow workers warm in the background and contribute no segment until ready.
const PROMPT_CALLBACK_BUDGET: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct NativePromptContext {
    pub cwd: PathBuf,
    pub previous_cwd: Option<PathBuf>,
    pub status: i32,
    pub duration_ms: u64,
    pub width: usize,
    pub height: usize,
    pub jobs: usize,
    pub user: Option<String>,
    pub hostname: Option<String>,
    pub editor_mode: String,
    pub ssh: bool,
    pub home: Option<PathBuf>,
    pub path: Option<String>,
    pub repository_root: Option<PathBuf>,
    pub project_root: Option<PathBuf>,
    pub environment: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct NativePromptSegment {
    pub module: String,
    pub text: String,
    pub icon: Option<String>,
    pub ascii_icon: Option<String>,
    pub style: Option<String>,
    pub foreground: Option<String>,
    pub background: Option<String>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativePromptLayoutNode {
    pub kind: String,
    pub value: String,
    pub children: Vec<usize>,
    /// Theme style id for `text` and `slot` nodes.
    pub style: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativePromptStyle {
    pub extends: Option<String>,
    pub foreground: Option<String>,
    pub background: Option<String>,
    pub bold: Option<bool>,
    pub dim: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativePromptTheme {
    pub name: String,
    pub palette: HashMap<String, String>,
    pub styles: HashMap<String, NativePromptStyle>,
    pub foreground: Option<String>,
    pub background: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativePromptLayout {
    pub separator: String,
    pub marker: String,
    pub continuation: String,
    pub right_modules: Vec<String>,
    pub multiline: bool,
    pub layout: Vec<NativePromptLayoutNode>,
    /// Glyph replacements keyed by semantic style id; profile structure owns them.
    pub icons: HashMap<String, String>,
    /// Cap before the first left segment (painted with that segment's background as foreground).
    pub left_start: String,
    /// Cap after the last left segment (painted with that segment's background as foreground).
    pub left_end: String,
    /// Text added inside both sides of every segment that has a background.
    pub segment_padding: String,
    pub marker_style: Option<String>,
    pub marker_failure: Option<String>,
    pub marker_failure_style: Option<String>,
    pub marker_normal: Option<String>,
    pub marker_normal_style: Option<String>,
    pub continuation_style: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum NativeDetectorOutcome {
    #[default]
    Unknown,
    Detected,
    NotApplicable,
    Failed,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum NativeDetectorSkipReason {
    NotGitRepository,
    NotRustProject,
    NotFlutterProject,
    NoActiveContext,
    Disabled,
    RuleMismatch,
    NoProjectMarker,
}

impl NativeDetectorSkipReason {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "NotGitRepository" => Some(Self::NotGitRepository),
            "NotRustProject" => Some(Self::NotRustProject),
            "NotFlutterProject" => Some(Self::NotFlutterProject),
            "NoActiveContext" => Some(Self::NoActiveContext),
            "Disabled" => Some(Self::Disabled),
            "RuleMismatch" => Some(Self::RuleMismatch),
            "NoProjectMarker" => Some(Self::NoProjectMarker),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeDetectorErrorKind {
    ExecutableMissing,
    Timeout,
    PermissionDenied,
    CommandFailed,
    InvalidOutput,
    UnsupportedPlatform,
    Internal,
}

impl NativeDetectorErrorKind {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "ExecutableMissing" => Some(Self::ExecutableMissing),
            "Timeout" => Some(Self::Timeout),
            "PermissionDenied" => Some(Self::PermissionDenied),
            "CommandFailed" => Some(Self::CommandFailed),
            "InvalidOutput" => Some(Self::InvalidOutput),
            "UnsupportedPlatform" => Some(Self::UnsupportedPlatform),
            "Internal" => Some(Self::Internal),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeDetectorError {
    pub kind: NativeDetectorErrorKind,
    pub message: String,
    pub detector_id: String,
    pub command: Option<String>,
    pub exit_code: Option<i64>,
    pub retryable: bool,
    pub source_context: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct NativePromptTiming {
    pub module: String,
    pub elapsed: Duration,
    pub detection: Duration,
    pub callback: Duration,
    pub rendering: Duration,
    pub matched: bool,
    pub segments: usize,
    pub cached: bool,
    pub error: Option<String>,
    pub outcome: NativeDetectorOutcome,
    pub skip_reason: Option<NativeDetectorSkipReason>,
    pub diagnostic: Option<NativeDetectorError>,
    pub backoff: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativePromptModuleInfo {
    pub id: String,
    pub enabled: bool,
    pub files: Vec<String>,
    pub directories: Vec<String>,
    pub rules: usize,
    pub callback: bool,
    pub cache_ms: u64,
    pub execution: String,
    pub deadline_ms: u64,
    pub allowed_environment: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct NativePromptOutput {
    pub segments: Vec<NativePromptSegment>,
    pub theme: NativePromptTheme,
    pub layout: NativePromptLayout,
    pub timings: Vec<NativePromptTiming>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct NativePromptWorkerResult {
    pub segments: Vec<NativePromptSegment>,
    pub outcome: NativeDetectorOutcome,
    pub skip_reason: Option<NativeDetectorSkipReason>,
    pub matched: bool,
}

#[derive(Clone)]
struct Module {
    id: String,
    enabled: bool,
    files: Vec<String>,
    directories: Vec<String>,
    rules: Vec<DetectorRule>,
    detector: Option<Value>,
    typed_detector: Option<Value>,
    render: Value,
    cache_ms: u64,
    cache_context: Vec<String>,
    execution: String,
    deadline_ms: u64,
    allowed_environment: Vec<String>,
    settings: Option<spar::Shared<Record>>,
}

#[derive(Clone)]
struct DetectorRule {
    kind: String,
    value: String,
    children: Vec<usize>,
    depth: usize,
}

enum TypedDetectorResult {
    Detected(Value),
    NotApplicable(NativeDetectorSkipReason),
    Failed(NativeDetectorError),
}

fn parse_typed_detector_result(
    value: &Value,
    module_id: &str,
) -> Result<TypedDetectorResult, String> {
    let fields = match value {
        Value::Nominal(nominal)
            if matches!(nominal.kind, spar::evaluator::NominalKind::Enum(_)) =>
        {
            let fields = object(&nominal.value, "detector outcome")?;
            let variant = string(required(fields, "$variant")?, "detector outcome kind")?;
            if nominal.kind != spar::evaluator::NominalKind::Enum(variant.to_owned()) {
                return Err(format!(
                    "module {module_id}: detector outcome variant mismatch"
                ));
            }
            fields
        }
        _ => object(value, "detector outcome")?,
    };
    // `kind` is the struct form; a `DetectorOutcome` enum value carries its variant under `$variant`.
    let kind = fields
        .get("kind")
        .or_else(|| fields.get("$variant"))
        .ok_or("missing detector outcome kind")?;
    match string(kind, "detector outcome kind")? {
        "Detected" => {
            let data = required(fields, "data")?;
            object(data, "detected data")?;
            Ok(TypedDetectorResult::Detected(data.clone()))
        }
        "NotApplicable" => {
            let reason = string(
                optional(fields.get("reason")).ok_or("missing skip reason")?,
                "skip reason",
            )?;
            let reason = NativeDetectorSkipReason::parse(reason)
                .ok_or_else(|| format!("module {module_id}: unknown skip reason"))?;
            Ok(TypedDetectorResult::NotApplicable(reason))
        }
        "Failed" => {
            let error = object(
                optional(fields.get("error")).ok_or("missing detector error")?,
                "detector error",
            )?;
            let kind = string(required(error, "kind")?, "detector error kind")?;
            let kind = NativeDetectorErrorKind::parse(kind)
                .ok_or_else(|| format!("module {module_id}: unknown detector error kind"))?;
            let detector_id = string(required(error, "detectorId")?, "detector ID")?.to_owned();
            if detector_id != module_id {
                return Err(format!("module {module_id}: detector error ID mismatch"));
            }
            let message = string(required(error, "message")?, "detector message")?.to_owned();
            let command = optional(error.get("command"))
                .map(|value| string(value, "detector command").map(str::to_owned))
                .transpose()?;
            let exit_code = optional(error.get("exitCode"))
                .map(|value| integer(value, "detector exit code"))
                .transpose()?;
            let retryable = match required(error, "retryable")? {
                Value::Bool(value) => *value,
                _ => return Err(format!("module {module_id}: retryable must be bool")),
            };
            let source_context = optional(error.get("sourceContext"))
                .map(|value| string(value, "detector source context").map(str::to_owned))
                .transpose()?;
            Ok(TypedDetectorResult::Failed(NativeDetectorError {
                kind,
                message,
                detector_id,
                command,
                exit_code,
                retryable,
                source_context,
            }))
        }
        _ => Err(format!("module {module_id}: unknown detector outcome")),
    }
}

struct Cached {
    cwd: PathBuf,
    previous_cwd: Option<PathBuf>,
    project_root: Option<PathBuf>,
    repository_root: Option<PathBuf>,
    height: usize,
    user: Option<String>,
    hostname: Option<String>,
    editor_mode: String,
    ssh: bool,
    home: Option<PathBuf>,
    path: Option<String>,
    status: i32,
    duration_ms: u64,
    width: usize,
    jobs: usize,
    environment: Vec<(String, String)>,
    expires: Instant,
    segments: Vec<NativePromptSegment>,
    matched: bool,
    outcome: NativeDetectorOutcome,
    skip_reason: Option<NativeDetectorSkipReason>,
}

pub struct NativePromptEngine {
    program: Arc<CompiledProgram>,
    prepared: PreparedRuntime,
    modules: Vec<Module>,
    all_modules: HashMap<String, Module>,
    profiles: Vec<NativePromptProfile>,
    active_profile: Option<String>,
    theme_override: Option<String>,
    follow_shell_theme: bool,
    theme: NativePromptTheme,
    base_theme: NativePromptTheme,
    layout: NativePromptLayout,
    base_layout: NativePromptLayout,
    layout_override: Option<String>,
    theme_config: Record,
    available_themes: Vec<String>,
    cache: HashMap<String, Cached>,
    /// Consecutive failures and the instant a failing module may run again.
    backoff: Backoff,
    module_info: Vec<NativePromptModuleInfo>,
    disabled_modules: HashSet<String>,
    worker: RefCell<Option<crate::prompt_worker::PromptWorker>>,
    #[cfg_attr(test, allow(dead_code))]
    trusted_worker: RefCell<Option<crate::prompt_worker::PromptWorker>>,
}

#[derive(Clone, Debug)]
pub struct NativePromptProfile {
    pub name: String,
    pub source: String,
    pub enabled: Vec<String>,
    pub theme: String,
    pub layout: Option<Vec<NativePromptLayoutNode>>,
    pub icons: HashMap<String, String>,
    pub separator: Option<String>,
    pub marker: Option<String>,
    pub continuation: Option<String>,
    pub left_start: Option<String>,
    pub left_end: Option<String>,
    pub segment_padding: Option<String>,
    pub marker_failure: Option<String>,
    pub marker_normal: Option<String>,
    pub multiline: Option<bool>,
    pub right_modules: Option<Vec<String>>,
}

impl NativePromptEngine {
    /// `Ok(None)` means the config has no `promptConfig()` factory.
    pub fn load(session: &Session) -> Result<Option<Self>, String> {
        if !session.function_names().any(|name| name == "promptConfig") {
            return Ok(None);
        }
        Self::load_named(session, "promptConfig")
    }

    pub fn load_named(session: &Session, factory: &str) -> Result<Option<Self>, String> {
        if !session.function_names().any(|name| name == factory) {
            return Err(format!("native prompt factory is not defined: {factory}"));
        }
        let program = session.compile_committed().map_err(errors)?;
        let prepared = PreparedRuntime::new(
            Arc::clone(&program),
            RuntimeContext::for_base_dir(program.base_dir()),
        )
        .map_err(errors)?;
        let entry = program
            .function_entry(factory)
            .ok_or_else(|| format!("{factory} is unavailable"))?;
        let value = call(
            &program,
            &prepared,
            Value::Function(entry),
            vec![],
            program.base_dir(),
            None,
        )?;
        Self::from_value(program, prepared, &value)
    }

    pub fn load_from_configuration(session: &Session) -> Result<Option<Self>, String> {
        if !session
            .function_names()
            .any(|name| name == "configure" || name == "configuration")
        {
            return Ok(None);
        }
        let program = session.compile_committed().map_err(errors)?;
        let value = crate::config::configuration_runtime_value(&program)
            .map_err(|error| error.to_string())?;
        let prepared = PreparedRuntime::new(
            Arc::clone(&program),
            RuntimeContext::for_base_dir(program.base_dir()),
        )
        .map_err(errors)?;
        let root = object(&value, "configure() result")?;
        let Some(prompt) = optional(root.get("prompt")) else {
            return Ok(None);
        };
        Self::from_value(program, prepared, prompt)
    }

    pub fn load_compiled_configuration(
        program: Arc<CompiledProgram>,
        configuration: &Value,
    ) -> Result<Option<Self>, String> {
        let root = object(configuration, "configure() result")?;
        let Some(prompt) = optional(root.get("prompt")) else {
            return Ok(None);
        };
        let prepared = PreparedRuntime::new(
            Arc::clone(&program),
            RuntimeContext::for_base_dir(program.base_dir()),
        )
        .map_err(errors)?;
        Self::from_value(program, prepared, prompt)
    }

    fn from_value(
        program: Arc<CompiledProgram>,
        prepared: PreparedRuntime,
        value: &Value,
    ) -> Result<Option<Self>, String> {
        let config = object(value, "prompt configuration")?;
        let modules = list(config.get("modules"), "modules")?;
        let mut enabled = list(config.get("enabled"), "enabled")?
            .iter()
            .map(|value| terminal_text(string(value, "enabled module id")?, "enabled module id"))
            .collect::<Result<Vec<_>, _>>()?;
        let mut seen = HashSet::new();
        let mut registry = HashMap::new();
        let mut module_info = Vec::new();
        for value in modules {
            let fields = object(value, "module")?;
            let id = terminal_text(string(required(fields, "id")?, "module id")?, "module id")?;
            if !seen.insert(id.clone()) {
                return Err(format!("duplicate prompt module id: {id}"));
            }
            let version = integer(required(fields, "apiVersion")?, "apiVersion")?;
            if version != 1 {
                return Err(format!(
                    "module {id}: unsupported prompt API version {version}"
                ));
            }
            let detector = optional(fields.get("detector"));
            let (files, directories, rules, callback, typed_callback) =
                if let Some(detector) = detector {
                    let detector = object(detector, "detector")?;
                    let names = |key| -> Result<Vec<String>, String> {
                        list(detector.get(key), key)?
                            .iter()
                            .map(|value| string(value, key).map(str::to_owned))
                            .collect()
                    };
                    let files = names("files")?;
                    let directories = names("directories")?;
                    for name in files.iter().chain(&directories) {
                        let path = Path::new(name);
                        if path.as_os_str().is_empty()
                            || path
                                .components()
                                .any(|part| !matches!(part, std::path::Component::Normal(_)))
                        {
                            return Err(format!(
                                "module {id}: detector path must stay inside cwd: {name}"
                            ));
                        }
                    }
                    let rules = parse_rules(detector.get("rules"), &id)?;
                    (
                        files,
                        directories,
                        rules,
                        optional(detector.get("callback")).cloned(),
                        optional(detector.get("outcome")).cloned(),
                    )
                } else {
                    (vec![], vec![], vec![], None, None)
                };
            if callback.as_ref().is_some_and(|value| !callable(value)) {
                return Err(format!("module {id}: detector callback is not callable"));
            }
            if typed_callback
                .as_ref()
                .is_some_and(|value| !callable(value))
            {
                return Err(format!(
                    "module {id}: typed detector outcome is not callable"
                ));
            }
            let render = required(fields, "render")?.clone();
            if !callable(&render) {
                return Err(format!("module {id}: render is not callable"));
            }
            let execution = optional(fields.get("execution"))
                .map(|value| string(value, "execution").map(str::to_owned))
                .transpose()?
                .unwrap_or_else(|| "trusted".into());
            if execution != "trusted" && execution != "isolated" {
                return Err(format!(
                    "module {id}: execution must be trusted or isolated"
                ));
            }
            let deadline_ms = optional(fields.get("deadlineMs"))
                .map(|value| integer(value, "deadlineMs"))
                .transpose()?
                .unwrap_or(1500);
            if !(1..=10_000).contains(&deadline_ms) {
                return Err(format!("module {id}: deadlineMs must be 1..10000"));
            }
            let allow_host_read = match fields.get("allowHostRead") {
                Some(Value::Bool(value)) => *value,
                None => false,
                _ => return Err(format!("module {id}: allowHostRead must be bool")),
            };
            if execution == "isolated" && !allow_host_read {
                return Err(format!("module {id}: isolated execution requires explicit allowHostRead: true; worker can read host files"));
            }
            let allowed_environment = optional(fields.get("allowedEnvironment"))
                .map(|value| list(Some(value), "allowedEnvironment"))
                .transpose()?
                .unwrap_or(&[])
                .iter()
                .map(|value| string(value, "allowedEnvironment item").map(str::to_owned))
                .collect::<Result<Vec<_>, _>>()?;
            for name in &allowed_environment {
                if name.is_empty() || name.contains('=') || name.contains('\0') {
                    return Err(format!("module {id}: invalid allowedEnvironment name"));
                }
            }
            let cache_ms = optional(fields.get("cacheMs"))
                .map(|value| integer(value, "cacheMs"))
                .transpose()?
                .unwrap_or(0);
            if cache_ms < 0 {
                return Err(format!("module {id}: cacheMs must be nonnegative"));
            }
            let cache_context = optional(fields.get("cacheContext"))
                .map(|value| {
                    list(Some(value), "cacheContext")?
                        .iter()
                        .map(|value| string(value, "cacheContext field").map(str::to_owned))
                        .collect::<Result<Vec<_>, _>>()
                })
                .transpose()?
                .unwrap_or_else(|| {
                    ["status", "durationMs", "width", "jobs", "environment"]
                        .iter()
                        .map(|name| (*name).to_owned())
                        .collect()
                });
            for field in &cache_context {
                if !matches!(
                    field.as_str(),
                    "status" | "durationMs" | "width" | "jobs" | "environment"
                ) {
                    return Err(format!("module {id}: unknown cacheContext field: {field}"));
                }
            }
            let module_enabled = match fields.get("enabled") {
                Some(Value::Bool(value)) => *value,
                None => true,
                _ => return Err(format!("module {id}: enabled must be bool")),
            };
            module_info.push(NativePromptModuleInfo {
                id: id.clone(),
                enabled: false,
                files: files.clone(),
                directories: directories.clone(),
                rules: rules.len(),
                callback: callback.is_some() || typed_callback.is_some(),
                cache_ms: cache_ms as u64,
                execution: execution.clone(),
                deadline_ms: deadline_ms as u64,
                allowed_environment: allowed_environment.clone(),
            });
            let settings = match optional(fields.get("settings")) {
                Some(Value::Object(settings)) if !settings.is_empty() => Some(settings.clone()),
                Some(Value::Object(_)) | None => None,
                Some(_) => return Err(format!("module {id}: settings must be a record")),
            };
            registry.insert(
                id.clone(),
                Module {
                    id,
                    enabled: module_enabled,
                    files,
                    directories,
                    rules,
                    detector: callback,
                    typed_detector: typed_callback,
                    render,
                    cache_ms: cache_ms as u64,
                    cache_context,
                    execution,
                    deadline_ms: deadline_ms as u64,
                    allowed_environment,
                    settings,
                },
            );
        }
        let theme = resolve_theme(config)?;
        let layout = parse_prompt_layout(
            config
                .get("layoutConfig")
                .unwrap_or(required(config, "theme")?),
        )?;
        if enabled.is_empty() && !layout.layout.is_empty() {
            enabled = layout_module_ids(&layout.layout, &layout.right_modules);
        }
        let mut active = Vec::with_capacity(enabled.len());
        let mut used = HashSet::new();
        for id in enabled {
            if !used.insert(id.clone()) {
                return Err(format!("duplicate enabled module id: {id}"));
            }
            active.push(
                registry
                    .remove(&id)
                    .ok_or_else(|| format!("unknown enabled module id: {id}"))?,
            );
        }
        let all_modules = active
            .iter()
            .cloned()
            .chain(registry.into_values())
            .map(|module| (module.id.clone(), module))
            .collect();
        let mut available_themes = vec![theme.name.clone()];
        for value in config
            .get("themes")
            .map(|value| list(Some(value), "themes"))
            .transpose()?
            .unwrap_or(&[])
        {
            let fields = object(value, "theme")?;
            let name = terminal_text(
                string(required(fields, "name")?, "theme name")?,
                "theme name",
            )?;
            if !available_themes.contains(&name) {
                available_themes.push(name);
            }
        }
        let mut theme_config = Record::new();
        if let Some(themes) = config.get("themes") {
            theme_config.insert("themes", themes.clone());
        }
        if let Some(overrides) = config.get("themeOverrides") {
            theme_config.insert("themeOverrides", overrides.clone());
        }
        for id in &layout.right_modules {
            if !used.contains(id) {
                return Err(format!("right prompt module is not enabled: {id}"));
            }
        }
        if !layout.layout.is_empty() {
            let layout_modules: HashSet<_> = layout
                .layout
                .iter()
                .filter(|node| {
                    node.kind == "module" || node.kind == "conditional" || node.kind == "slot"
                })
                .map(|node| node.value.as_str())
                .collect();
            for id in &layout_modules {
                if !used.contains(*id) {
                    return Err(format!("layout module is not enabled: {id}"));
                }
            }
        }
        for info in &mut module_info {
            info.enabled = active
                .iter()
                .any(|module| module.id == info.id && module.enabled);
        }
        let profiles = parse_profiles(config.get("profiles"))?;
        let active_profile = optional(config.get("activeProfile"))
            .map(|value| string(value, "activeProfile").map(str::to_owned))
            .transpose()?;
        let disabled_modules = active
            .iter()
            .filter(|module| !module.enabled)
            .map(|module| module.id.clone())
            .collect();
        let mut engine = Self {
            program,
            prepared,
            modules: active,
            all_modules,
            profiles,
            active_profile: None,
            theme_override: None,
            follow_shell_theme: matches!(config.get("followShellTheme"), Some(Value::Bool(true))),
            base_theme: theme.clone(),
            base_layout: layout.clone(),
            layout_override: None,
            layout,
            theme,
            theme_config,
            available_themes,
            cache: HashMap::new(),
            backoff: Backoff::default(),
            module_info,
            disabled_modules,
            worker: RefCell::new(None),
            trusted_worker: RefCell::new(None),
        };
        if let Some(name) = active_profile {
            if !name.is_empty() {
                engine.select_profile(&name)?;
            }
        }
        Ok(Some(engine))
    }

    pub fn profiles(&self) -> &[NativePromptProfile] {
        &self.profiles
    }

    pub fn active_profile(&self) -> Option<&str> {
        self.active_profile.as_deref()
    }

    pub fn select_profile(&mut self, name: &str) -> Result<(), String> {
        let profile = self
            .profiles
            .iter()
            .find(|profile| profile.name == name)
            .ok_or_else(|| format!("unknown prompt profile: {name}"))?;
        let enabled = if profile.enabled.is_empty() {
            profile
                .layout
                .as_ref()
                .filter(|layout| !layout.is_empty())
                .map(|layout| {
                    layout_module_ids(layout, profile.right_modules.as_deref().unwrap_or(&[]))
                })
        } else {
            None
        };
        let enabled = enabled.as_ref().unwrap_or(&profile.enabled);
        let modules = enabled
            .iter()
            .map(|id| {
                self.all_modules
                    .get(id)
                    .cloned()
                    .ok_or_else(|| format!("profile {name}: unknown module: {id}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let theme_name = self.theme_override.as_deref().unwrap_or(&profile.theme);
        let theme = self
            .resolve_named_theme(theme_name)
            .map_err(|error| format!("profile {name}: {error}"))?;
        let layout = if let Some(name) = &self.layout_override {
            named_layout(name, &self.base_layout)
                .ok_or_else(|| format!("unknown prompt layout: {name}"))?
        } else {
            profile_layout(profile, self.base_layout.clone())
        };
        validate_layout_modules(&layout, &modules)?;
        self.disabled_modules = modules
            .iter()
            .filter(|module| !module.enabled)
            .map(|module| module.id.clone())
            .collect();
        self.modules = modules;
        self.theme = theme;
        self.layout = layout;
        self.active_profile = Some(name.to_owned());
        self.clear_cache();
        for info in &mut self.module_info {
            info.enabled = self.modules.iter().any(|module| module.id == info.id)
                && !self.disabled_modules.contains(&info.id);
        }
        Ok(())
    }

    pub fn preview_profile(
        &mut self,
        name: &str,
        theme: Option<&str>,
        context: &NativePromptContext,
    ) -> Result<NativePromptOutput, String> {
        let previous_modules = self.modules.clone();
        let previous_theme = self.theme.clone();
        let previous_layout = self.layout.clone();
        let previous_profile = self.active_profile.clone();
        let previous_theme_override = self.theme_override.take();
        let previous_layout_override = self.layout_override.take();
        let previous_disabled = self.disabled_modules.clone();
        let previous_enabled = self
            .module_info
            .iter()
            .map(|info| info.enabled)
            .collect::<Vec<_>>();
        let result = (|| {
            self.select_profile(name)?;
            if let Some(theme) = theme {
                self.select_theme(theme)?;
            }
            Ok(self.render(context))
        })();
        self.modules = previous_modules;
        self.theme = previous_theme;
        self.layout = previous_layout;
        self.active_profile = previous_profile;
        self.theme_override = previous_theme_override;
        self.layout_override = previous_layout_override;
        self.disabled_modules = previous_disabled;
        for (info, enabled) in self.module_info.iter_mut().zip(previous_enabled) {
            info.enabled = enabled;
        }
        self.clear_cache();
        result
    }

    pub fn modules(&self) -> &[NativePromptModuleInfo] {
        &self.module_info
    }

    pub fn theme(&self) -> &NativePromptTheme {
        &self.theme
    }

    pub fn follows_shell_theme(&self) -> bool {
        self.follow_shell_theme && self.theme_override.is_none()
    }

    pub fn layout(&self) -> &NativePromptLayout {
        &self.layout
    }

    /// Changes the prompt structure for this session without changing its palette.
    pub fn select_layout(&mut self, name: &str) -> Result<(), String> {
        let layout = named_layout(name, &self.base_layout)
            .ok_or_else(|| format!("unknown prompt layout: {name}"))?;
        validate_layout_modules(&layout, &self.modules)?;
        self.layout = layout;
        self.layout_override = Some(name.to_owned());
        self.clear_cache();
        Ok(())
    }

    pub fn available_themes(&self) -> &[String] {
        &self.available_themes
    }

    pub fn resolve_named_theme(&self, name: &str) -> Result<NativePromptTheme, String> {
        if name == self.base_theme.name {
            return Ok(self.base_theme.clone());
        }
        let selected = self
            .theme_config
            .get("themes")
            .map(|value| list(Some(value), "themes"))
            .transpose()?
            .unwrap_or(&[])
            .iter()
            .find(|value| {
                object(value, "theme")
                    .ok()
                    .and_then(|fields| fields.get("name"))
                    .and_then(|value| string(value, "theme name").ok())
                    == Some(name)
            })
            .ok_or_else(|| format!("unknown prompt theme: {name}"))?;
        resolve_theme_value(&self.theme_config, selected)
    }

    /// Drops a theme chosen with `select_theme`, so the next profile shows with its own theme.
    pub fn clear_theme_override(&mut self) {
        self.theme_override = None;
    }

    pub fn select_theme(&mut self, name: &str) -> Result<(), String> {
        let theme = self.resolve_named_theme(name)?;
        self.theme = theme;
        self.theme_override = Some(name.to_owned());
        Ok(())
    }

    pub fn resolve_module_id(&self, name: &str) -> Result<&str, String> {
        if let Some(module) = self.module_info.iter().find(|module| module.id == name) {
            return Ok(&module.id);
        }
        let mut matches = self
            .module_info
            .iter()
            .filter(|module| module.id.rsplit('/').next() == Some(name));
        let first = matches
            .next()
            .ok_or_else(|| format!("unknown prompt module: {name}"))?;
        if matches.next().is_some() {
            return Err(format!("ambiguous prompt module: {name}; use its full ID"));
        }
        Ok(&first.id)
    }

    pub fn set_module_enabled(&mut self, name: &str, enabled: bool) -> Result<(), String> {
        let id = self.resolve_module_id(name)?.to_owned();
        if !self.modules.iter().any(|module| module.id == id) {
            return Err(format!("module is not in the active profile: {name}"));
        }
        self.backoff.forget_module(&id);
        if enabled {
            self.disabled_modules.remove(&id);
        } else {
            self.disabled_modules.insert(id.clone());
        }
        self.cache.remove(&id);
        if let Some(info) = self.module_info.iter_mut().find(|info| info.id == id) {
            info.enabled = enabled;
        }
        Ok(())
    }

    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }

    pub fn cache_age(&self, id: &str) -> Option<Duration> {
        let cached = self.cache.get(id)?;
        let ttl = self.modules.iter().find(|module| module.id == id)?.cache_ms;
        let remaining = cached.expires.saturating_duration_since(Instant::now());
        Some(Duration::from_millis(ttl).saturating_sub(remaining))
    }

    pub fn render(&mut self, context: &NativePromptContext) -> NativePromptOutput {
        let mut output = NativePromptOutput {
            theme: self.theme.clone(),
            layout: self.layout.clone(),
            ..Default::default()
        };
        enum Entry {
            Ready(Vec<NativePromptSegment>, Box<NativePromptTiming>),
            Job(usize),
        }
        struct Job<'m> {
            module: &'m Module,
            start: Instant,
            phase: NativePromptTiming,
            filesystem_rule: bool,
            scope: PathBuf,
            result: Option<Result<Vec<NativePromptSegment>, String>>,
            warming: bool,
            budget_exhausted: bool,
        }
        let mut entries: Vec<Entry> = Vec::new();
        let mut jobs: Vec<Job> = Vec::new();
        for module in &self.modules {
            if self.disabled_modules.contains(&module.id) {
                entries.push(Entry::Ready(
                    vec![],
                    Box::new(NativePromptTiming {
                        module: module.id.clone(),
                        outcome: NativeDetectorOutcome::NotApplicable,
                        skip_reason: Some(NativeDetectorSkipReason::Disabled),
                        ..Default::default()
                    }),
                ));
                continue;
            }
            if !self.layout.layout.is_empty()
                && !self.layout.layout.iter().any(|node| {
                    (node.kind == "module" || node.kind == "conditional" || node.kind == "slot")
                        && node.value == module.id
                })
            {
                continue;
            }
            let start = Instant::now();
            let filesystem_rule =
                depends_on_filesystem(&module.files, &module.directories, &module.rules);
            let environment_rule = module
                .rules
                .iter()
                .any(|rule| matches!(rule.kind.as_str(), "env" | "envValue" | "executable"));
            if let Some(cached) = self.cache.get(&module.id) {
                let depends = |field| module.cache_context.iter().any(|name| name == field);
                if !filesystem_rule
                    && cached.cwd == context.cwd
                    && cached.previous_cwd == context.previous_cwd
                    && cached.project_root == context.project_root
                    && cached.repository_root == context.repository_root
                    && cached.height == context.height
                    && cached.user == context.user
                    && cached.hostname == context.hostname
                    && cached.editor_mode == context.editor_mode
                    && cached.ssh == context.ssh
                    && cached.home == context.home
                    && cached.path == context.path
                    && (!depends("status") || cached.status == context.status)
                    && (!depends("durationMs") || cached.duration_ms == context.duration_ms)
                    && (!depends("width") || cached.width == context.width)
                    && (!depends("jobs") || cached.jobs == context.jobs)
                    && (!(depends("environment") || environment_rule)
                        || cached.environment == context.environment)
                    && start < cached.expires
                {
                    entries.push(Entry::Ready(
                        cached.segments.clone(),
                        Box::new(NativePromptTiming {
                            module: module.id.clone(),
                            elapsed: start.elapsed(),
                            matched: cached.matched,
                            segments: cached.segments.len(),
                            cached: true,
                            outcome: cached.outcome,
                            skip_reason: cached.skip_reason,
                            error: None,
                            ..Default::default()
                        }),
                    ));
                    continue;
                }
            }
            let mut phase = NativePromptTiming {
                module: module.id.clone(),
                ..Default::default()
            };
            let scope = context
                .repository_root
                .as_ref()
                .or(context.project_root.as_ref())
                .unwrap_or(&context.cwd)
                .clone();
            if let Some(until) = self.backoff.blocked_until(&module.id, &scope, start) {
                phase.outcome = NativeDetectorOutcome::Failed;
                phase.backoff = Some(until.duration_since(start));
                entries.push(Entry::Ready(vec![], Box::new(phase)));
                continue;
            }
            entries.push(Entry::Job(jobs.len()));
            jobs.push(Job {
                module,
                start,
                phase,
                filesystem_rule,
                scope,
                result: None,
                warming: false,
                budget_exhausted: false,
            });
        }

        // Detection and callbacks run in killable workers; no filesystem probe
        // belongs on the editor's render path.
        let callbacks_started = Instant::now();
        for job in &mut jobs {
            let remaining = PROMPT_CALLBACK_BUDGET.saturating_sub(callbacks_started.elapsed());
            if remaining.is_zero() {
                job.warming = true;
                job.budget_exhausted = true;
                job.result = Some(Ok(vec![]));
                continue;
            }
            let result = if job.module.execution == "isolated" {
                self.render_module_isolated(job.module, context, &mut job.phase, remaining)
            } else {
                self.render_module_trusted(job.module, context, &mut job.phase, remaining)
            };
            match result {
                Ok(Some(segments)) => job.result = Some(Ok(segments)),
                Ok(None) => {
                    job.warming = true;
                    job.result = Some(Ok(vec![]));
                }
                Err(error) => job.result = Some(Err(error)),
            }
        }

        let mut jobs: Vec<Option<Job>> = jobs.into_iter().map(Some).collect();
        for entry in entries {
            let index = match entry {
                Entry::Ready(segments, timing) => {
                    output.segments.extend(segments);
                    output.timings.push(*timing);
                    continue;
                }
                Entry::Job(index) => index,
            };
            let Job {
                module,
                start,
                mut phase,
                filesystem_rule,
                scope,
                result,
                warming,
                budget_exhausted,
                ..
            } = jobs[index].take().expect("each job is finalized once");
            let result = result.unwrap_or_else(|| Err("prompt module produced no result".into()));
            let (segments, error) = match result {
                Ok(mut segments) => {
                    for segment in &mut segments {
                        segment.module = module.id.clone();
                    }
                    (segments, None)
                }
                Err(error) => {
                    phase.outcome = NativeDetectorOutcome::Failed;
                    (vec![], Some(error))
                }
            };
            if !warming {
                match &error {
                    Some(_) => self.backoff.failed(&module.id, &scope, Instant::now()),
                    None => self.backoff.succeeded(&module.id, &scope),
                }
            }
            if let Some(expires) =
                (!warming && error.is_none() && module.cache_ms > 0 && !filesystem_rule)
                    .then(|| start.checked_add(Duration::from_millis(module.cache_ms)))
                    .flatten()
            {
                self.cache.insert(
                    module.id.clone(),
                    Cached {
                        cwd: context.cwd.clone(),
                        previous_cwd: context.previous_cwd.clone(),
                        project_root: context.project_root.clone(),
                        repository_root: context.repository_root.clone(),
                        height: context.height,
                        user: context.user.clone(),
                        hostname: context.hostname.clone(),
                        editor_mode: context.editor_mode.clone(),
                        ssh: context.ssh,
                        home: context.home.clone(),
                        path: context.path.clone(),
                        status: context.status,
                        duration_ms: context.duration_ms,
                        width: context.width,
                        jobs: context.jobs,
                        environment: context.environment.clone(),
                        expires,
                        segments: segments.clone(),
                        matched: phase.matched,
                        outcome: phase.outcome,
                        skip_reason: phase.skip_reason,
                    },
                );
            } else {
                self.cache.remove(&module.id);
            }
            phase.segments = segments.len();
            output.segments.extend(segments);
            phase.elapsed = start.elapsed();
            phase.error = error
                .or_else(|| budget_exhausted.then(|| "prompt callback budget exceeded".into()));
            output.timings.push(phase);
        }
        output
    }

    /// Execute one selected module inside the worker after its configuration is loaded.
    pub fn render_worker_module(
        &self,
        id: &str,
        context: &NativePromptContext,
    ) -> Result<Vec<NativePromptSegment>, String> {
        self.render_worker_module_with_result(id, context)
            .map(|result| result.segments)
    }

    pub(crate) fn render_worker_module_with_result(
        &self,
        id: &str,
        context: &NativePromptContext,
    ) -> Result<NativePromptWorkerResult, String> {
        let module = self
            .all_modules
            .get(id)
            .ok_or_else(|| format!("unknown prompt module: {id}"))?;
        let mut scans = HashMap::new();
        let mut timing = NativePromptTiming::default();
        let trusted = Module {
            id: module.id.clone(),
            enabled: module.enabled,
            files: module.files.clone(),
            directories: module.directories.clone(),
            rules: module.rules.clone(),
            detector: module.detector.clone(),
            typed_detector: module.typed_detector.clone(),
            render: module.render.clone(),
            cache_ms: module.cache_ms,
            cache_context: module.cache_context.clone(),
            execution: "trusted".into(),
            deadline_ms: module.deadline_ms,
            allowed_environment: module.allowed_environment.clone(),
            settings: module.settings.clone(),
        };
        if !Self::applicable(&trusted, context, &mut scans, &mut timing) {
            return Ok(NativePromptWorkerResult {
                segments: vec![],
                outcome: timing.outcome,
                skip_reason: timing.skip_reason,
                matched: timing.matched,
            });
        }
        let mut segments = Self::run_trusted(
            &self.program,
            &self.prepared,
            &trusted,
            context,
            context_value(context),
            &mut timing,
        )?;
        for segment in &mut segments {
            segment.module = id.to_owned();
        }
        Ok(NativePromptWorkerResult {
            segments,
            outcome: timing.outcome,
            skip_reason: timing.skip_reason,
            matched: timing.matched,
        })
    }

    /// File/rule detection. Returns false (with `phase` filled in) when the module does not apply.
    fn applicable(
        module: &Module,
        context: &NativePromptContext,
        scans: &mut HashMap<usize, Vec<PathBuf>>,
        phase: &mut NativePromptTiming,
    ) -> bool {
        let detection_started = Instant::now();
        if (!module.files.is_empty()
            && !module
                .files
                .iter()
                .any(|name| detected_path(&context.cwd, name, false)))
            || (!module.directories.is_empty()
                && !module
                    .directories
                    .iter()
                    .any(|name| detected_path(&context.cwd, name, true)))
        {
            phase.detection = detection_started.elapsed();
            phase.outcome = NativeDetectorOutcome::NotApplicable;
            phase.skip_reason = Some(match module.id.as_str() {
                "sparsh-detectors/rust" => NativeDetectorSkipReason::NotRustProject,
                "sparsh-detectors/flutter" => NativeDetectorSkipReason::NotFlutterProject,
                _ => NativeDetectorSkipReason::NoProjectMarker,
            });
            return false;
        }
        if !module.rules.is_empty() && !evaluate_rules(&module.rules, context, scans) {
            phase.detection = detection_started.elapsed();
            phase.outcome = NativeDetectorOutcome::NotApplicable;
            phase.skip_reason = Some(if module.rules.iter().any(|rule| rule.kind == "git") {
                NativeDetectorSkipReason::NotGitRepository
            } else if matches!(
                module.id.as_str(),
                "sparsh-detectors/aws"
                    | "sparsh-detectors/docker-context"
                    | "sparsh-detectors/kubernetes-context"
            ) {
                NativeDetectorSkipReason::NoActiveContext
            } else {
                NativeDetectorSkipReason::RuleMismatch
            });
            return false;
        }
        phase.detection = detection_started.elapsed();
        phase.matched = true;
        true
    }

    fn render_module_isolated(
        &self,
        module: &Module,
        context: &NativePromptContext,
        phase: &mut NativePromptTiming,
        budget: Duration,
    ) -> Result<Option<Vec<NativePromptSegment>>, String> {
        let started = Instant::now();
        let mut worker = self.worker.borrow_mut();
        let mut snapshot = context.clone();
        snapshot.environment.retain(|(name, _)| {
            module
                .allowed_environment
                .iter()
                .any(|allowed| allowed == name)
        });
        let result = crate::prompt_worker::run(
            &mut worker,
            &module.id,
            &snapshot,
            Duration::from_millis(module.deadline_ms).min(budget),
            crate::prompt_worker::WorkerMode::Isolated,
        );
        phase.callback = started.elapsed();
        result.map(|result| {
            result.map(|result| {
                phase.outcome = result.outcome;
                phase.skip_reason = result.skip_reason;
                phase.matched = result.matched;
                result.segments
            })
        })
    }

    fn render_module_trusted(
        &self,
        module: &Module,
        context: &NativePromptContext,
        phase: &mut NativePromptTiming,
        budget: Duration,
    ) -> Result<Option<Vec<NativePromptSegment>>, String> {
        // Library unit tests run in the Cargo test harness, which has no
        // `--prompt-worker` entry point. The binary integration test covers
        // the real process boundary and deadline.
        #[cfg(test)]
        let _ = budget;
        #[cfg(test)]
        if !Self::applicable(module, context, &mut HashMap::new(), phase) {
            return Ok(Some(vec![]));
        }
        #[cfg(test)]
        return Self::run_trusted(
            &self.program,
            &self.prepared,
            module,
            context,
            context_value(context),
            phase,
        )
        .map(Some);
        #[cfg(not(test))]
        {
            let started = Instant::now();
            let mut worker = self.trusted_worker.borrow_mut();
            let result = crate::prompt_worker::run(
                &mut worker,
                &module.id,
                context,
                Duration::from_millis(module.deadline_ms).min(budget),
                crate::prompt_worker::WorkerMode::Trusted,
            );
            phase.callback = started.elapsed();
            result.map(|result| {
                result.map(|result| {
                    phase.outcome = result.outcome;
                    phase.skip_reason = result.skip_reason;
                    phase.matched = result.matched;
                    result.segments
                })
            })
        }
    }

    fn run_trusted(
        program: &Arc<CompiledProgram>,
        prepared: &PreparedRuntime,
        module: &Module,
        context: &NativePromptContext,
        argument: Value,
        phase: &mut NativePromptTiming,
    ) -> Result<Vec<NativePromptSegment>, String> {
        let data = if let Some(callback) = &module.typed_detector {
            let started = Instant::now();
            let value = call(
                program,
                prepared,
                callback.clone(),
                vec![argument.clone()],
                &context.cwd,
                Some(context),
            )?;
            phase.callback = started.elapsed();
            match parse_typed_detector_result(&value, &module.id)? {
                TypedDetectorResult::Detected(data) => {
                    phase.outcome = NativeDetectorOutcome::Detected;
                    data
                }
                TypedDetectorResult::NotApplicable(reason) => {
                    phase.outcome = NativeDetectorOutcome::NotApplicable;
                    phase.skip_reason = Some(reason);
                    phase.matched = false;
                    return Ok(vec![]);
                }
                TypedDetectorResult::Failed(diagnostic) => {
                    phase.outcome = NativeDetectorOutcome::Failed;
                    let kind = diagnostic.kind;
                    phase.diagnostic = Some(diagnostic);
                    return Err(format!("detector {kind:?}"));
                }
            }
        } else {
            match &module.detector {
                Some(callback) => {
                    let started = Instant::now();
                    let result = call(
                        program,
                        prepared,
                        callback.clone(),
                        vec![argument.clone()],
                        &context.cwd,
                        Some(context),
                    );
                    phase.callback = started.elapsed();
                    match result? {
                        Value::Result(Ok(ok)) => match *ok.value {
                            Value::Object(value) => {
                                phase.outcome = NativeDetectorOutcome::Detected;
                                Value::Object(value)
                            }
                            _ => return Err("detector must return an Ok record".into()),
                        },
                        Value::Result(Err(err)) => {
                            return Err(format!("detector error: {:?}", err.value))
                        }
                        _ => return Err("detector must return ShellResult<Record, string>".into()),
                    }
                }
                None => {
                    phase.outcome = NativeDetectorOutcome::Detected;
                    Value::Object(Record::new().into())
                }
            }
        };
        let data = match (&module.settings, data) {
            (Some(settings), Value::Object(detected)) => {
                let mut merged: Record = (**settings).clone();
                for (key, value) in detected.iter() {
                    merged.insert(key.clone(), value.clone());
                }
                Value::Object(merged.into())
            }
            (_, data) => data,
        };
        let render_started = Instant::now();
        let rendered = call(
            program,
            prepared,
            module.render.clone(),
            vec![argument, data],
            &context.cwd,
            Some(context),
        );
        phase.rendering = render_started.elapsed();
        let rendered = rendered?;
        list(Some(&rendered), "render result")?
            .iter()
            .map(parse_segment)
            .collect()
    }
}

fn call(
    program: &Arc<CompiledProgram>,
    prepared: &PreparedRuntime,
    callback: Value,
    args: Vec<Value>,
    cwd: &Path,
    snapshot: Option<&NativePromptContext>,
) -> Result<Value, String> {
    let mut context = RuntimeContext::for_base_dir(program.base_dir());
    context.set_cwd(cwd.to_path_buf());
    if let Some(snapshot) = snapshot {
        context.set_last_exit_code(snapshot.status);
        context.replace_environment(snapshot.environment.clone());
    }
    context.set_stdin(RuntimeInput::from_bytes(Vec::new()));
    context.set_stdout(RuntimeOutput::Buffer(Default::default()));
    context.set_stderr(RuntimeOutput::Buffer(Default::default()));
    prepared.call(callback, args, context).map_err(errors)
}

fn detected_path(cwd: &Path, name: &str, directory: bool) -> bool {
    let (Ok(root), Ok(path)) = (cwd.canonicalize(), cwd.join(name).canonicalize()) else {
        return false;
    };
    path.starts_with(root)
        && if directory {
            path.is_dir()
        } else {
            path.is_file()
        }
}

fn depends_on_filesystem(files: &[String], directories: &[String], rules: &[DetectorRule]) -> bool {
    !files.is_empty()
        || !directories.is_empty()
        || rules.iter().any(|rule| {
            matches!(
                rule.kind.as_str(),
                "file" | "directory" | "extension" | "glob" | "executable"
            )
        })
}

fn parse_rules(value: Option<&Value>, id: &str) -> Result<Vec<DetectorRule>, String> {
    let Some(value) = optional(value) else {
        return Ok(vec![]);
    };
    let mut rules = Vec::new();
    for item in list(Some(value), "rules")? {
        let fields = object(item, "rule")?;
        let kind = string(required(fields, "kind")?, "rule kind")?.to_owned();
        let value = optional(fields.get("value"))
            .map(|value| string(value, "rule value").map(str::to_owned))
            .transpose()?
            .unwrap_or_default();
        let depth = optional(fields.get("depth"))
            .map(|value| integer(value, "rule depth"))
            .transpose()?
            .unwrap_or(0);
        if !(0..=6).contains(&depth) {
            return Err(format!("module {id}: rule depth must be between 0 and 6"));
        }
        let children = optional(fields.get("children"))
            .map(|value| list(Some(value), "rule children"))
            .transpose()?
            .unwrap_or(&[])
            .iter()
            .map(|value| {
                let index = integer(value, "rule child")?;
                if index < 0 || index as usize >= rules.len() {
                    return Err(format!(
                        "module {id}: rule children must refer to earlier rules"
                    ));
                }
                Ok(index as usize)
            })
            .collect::<Result<Vec<_>, String>>()?;
        match kind.as_str() {
            "all" | "any" if !children.is_empty() && value.is_empty() => {}
            "not" if children.len() == 1 && value.is_empty() => {}
            "file" | "directory" | "extension" | "glob" | "env" | "envValue" | "executable"
            | "os" | "arch" | "cwd" | "projectRoot" | "gitRepository"
                if children.is_empty() =>
            {
                if matches!(kind.as_str(), "file" | "directory" | "glob") && !safe_relative(&value)
                {
                    return Err(format!(
                        "module {id}: rule path must stay inside cwd: {value}"
                    ));
                }
                if matches!(
                    kind.as_str(),
                    "extension" | "env" | "executable" | "os" | "arch"
                ) && (value.is_empty() || value.contains('/') || value.contains('\\'))
                {
                    return Err(format!("module {id}: invalid {kind} rule value: {value}"));
                }
                if kind == "envValue"
                    && !value
                        .split_once('=')
                        .is_some_and(|(key, _)| !key.is_empty() && !key.contains('/'))
                {
                    return Err(format!("module {id}: envValue requires NAME=VALUE"));
                }
            }
            _ => return Err(format!("module {id}: invalid rule {kind}")),
        }
        rules.push(DetectorRule {
            kind,
            value,
            children,
            depth: depth as usize,
        });
    }
    Ok(rules)
}

fn safe_relative(value: &str) -> bool {
    !value.is_empty()
        && Path::new(value)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
}

fn evaluate_rules(
    rules: &[DetectorRule],
    context: &NativePromptContext,
    scans: &mut HashMap<usize, Vec<PathBuf>>,
) -> bool {
    fn evaluate_at(
        index: usize,
        rules: &[DetectorRule],
        context: &NativePromptContext,
        scans: &mut HashMap<usize, Vec<PathBuf>>,
        results: &mut [Option<bool>],
    ) -> bool {
        if let Some(matched) = results[index] {
            return matched;
        }
        let rule = &rules[index];
        let matched = match rule.kind.as_str() {
            "all" => rule
                .children
                .iter()
                .all(|&child| evaluate_at(child, rules, context, scans, results)),
            "any" => rule
                .children
                .iter()
                .any(|&child| evaluate_at(child, rules, context, scans, results)),
            "not" => !evaluate_at(rule.children[0], rules, context, scans, results),
            "file" | "directory" if rule.depth == 0 => {
                detected_path(&context.cwd, &rule.value, rule.kind == "directory")
            }
            "file" | "directory" | "extension" | "glob" => {
                let paths = scans
                    .entry(rule.depth)
                    .or_insert_with(|| scan_paths(&context.cwd, rule.depth));
                paths.iter().any(|relative| {
                    let path = context.cwd.join(relative);
                    let file = path.is_file();
                    let directory = path.is_dir();
                    match rule.kind.as_str() {
                        "file" => {
                            file && (relative == Path::new(&rule.value)
                                || !rule.value.contains('/')
                                    && relative
                                        .file_name()
                                        .is_some_and(|name| name == rule.value.as_str()))
                        }
                        "directory" => {
                            directory
                                && (relative == Path::new(&rule.value)
                                    || !rule.value.contains('/')
                                        && relative
                                            .file_name()
                                            .is_some_and(|name| name == rule.value.as_str()))
                        }
                        "extension" => {
                            file && relative
                                .extension()
                                .is_some_and(|ext| ext == rule.value.trim_start_matches('.'))
                        }
                        "glob" => {
                            (file || directory)
                                && glob_match(&rule.value, &relative.to_string_lossy())
                        }
                        _ => false,
                    }
                })
            }
            "env" => context
                .environment
                .iter()
                .any(|(key, _)| key == &rule.value),
            "envValue" => rule.value.split_once('=').is_some_and(|(key, value)| {
                context
                    .environment
                    .iter()
                    .any(|(name, actual)| name == key && actual == value)
            }),
            "executable" => executable_available(context, &rule.value),
            "os" => std::env::consts::OS == rule.value,
            "arch" => std::env::consts::ARCH == rule.value,
            "cwd" => path_matches(&context.cwd, &rule.value),
            "projectRoot" => context
                .project_root
                .as_ref()
                .is_some_and(|path| rule.value.is_empty() || path_matches(path, &rule.value)),
            "gitRepository" => context
                .repository_root
                .as_ref()
                .is_some_and(|path| rule.value.is_empty() || path_matches(path, &rule.value)),
            _ => false,
        };
        results[index] = Some(matched);
        matched
    }
    let Some(last) = rules.len().checked_sub(1) else {
        return true;
    };
    evaluate_at(last, rules, context, scans, &mut vec![None; rules.len()])
}

fn path_matches(path: &Path, value: &str) -> bool {
    path == Path::new(value) || path.file_name().is_some_and(|name| name == value)
}

fn executable_available(context: &NativePromptContext, name: &str) -> bool {
    let path = context.path.as_deref().or_else(|| {
        context
            .environment
            .iter()
            .find(|(key, _)| key == "PATH")
            .map(|(_, value)| value.as_str())
    });
    path.is_some_and(|path| {
        std::env::split_paths(path).any(|dir| {
            let candidate = if dir.is_absolute() {
                dir.join(name)
            } else {
                context.cwd.join(dir).join(name)
            };
            let Ok(metadata) = candidate.metadata() else {
                return false;
            };
            if !metadata.is_file() {
                return false;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                metadata.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            {
                true
            }
        })
    })
}

// shortcut: scans stop after 4096 entries; add indexed search if very large projects need deeper matching.
fn scan_paths(cwd: &Path, depth: usize) -> Vec<PathBuf> {
    let Ok(root) = cwd.canonicalize() else {
        return vec![];
    };
    let mut paths = Vec::new();
    let mut stack = vec![(root.clone(), 0)];
    while let Some((directory, level)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            if paths.len() >= 4096 {
                return paths;
            }
            let path = entry.path();
            let Ok(target) = path.canonicalize() else {
                continue;
            };
            if !target.starts_with(&root) {
                continue;
            }
            let Ok(relative) = path.strip_prefix(&root) else {
                continue;
            };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            paths.push(relative.to_path_buf());
            if kind.is_dir() && level < depth {
                stack.push((path, level + 1));
            }
        }
    }
    paths
}

fn glob_match(pattern: &str, path: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let path: Vec<char> = path.chars().collect();
    let mut memo = HashMap::new();
    fn matches(
        pattern: &[char],
        path: &[char],
        p: usize,
        s: usize,
        memo: &mut HashMap<(usize, usize), bool>,
    ) -> bool {
        if let Some(value) = memo.get(&(p, s)) {
            return *value;
        }
        let result = if p == pattern.len() {
            s == path.len()
        } else if pattern[p] == '*' {
            let double = pattern.get(p + 1) == Some(&'*');
            let next = p + if double { 2 } else { 1 };
            matches(pattern, path, next, s, memo)
                || (double
                    && pattern.get(next) == Some(&'/')
                    && matches(pattern, path, next + 1, s, memo))
                || (s < path.len()
                    && (double || path[s] != '/')
                    && matches(pattern, path, p, s + 1, memo))
        } else if s < path.len() && (pattern[p] == path[s] || pattern[p] == '?' && path[s] != '/') {
            matches(pattern, path, p + 1, s + 1, memo)
        } else {
            false
        };
        memo.insert((p, s), result);
        result
    }
    matches(&pattern, &path, 0, 0, &mut memo)
}

fn context_value(context: &NativePromptContext) -> Value {
    let mut fields = Record::new();
    let path_value = |path: Option<&PathBuf>| {
        Value::Option(path.map(|path| Box::new(Value::String(path.to_string_lossy().into_owned()))))
    };
    let string_value = |value: Option<&String>| {
        Value::Option(value.map(|value| Box::new(Value::String(value.clone()))))
    };
    fields.insert(
        "cwd",
        Value::String(context.cwd.to_string_lossy().into_owned()),
    );
    fields.insert("previousCwd", path_value(context.previous_cwd.as_ref()));
    fields.insert("status", Value::Int(i64::from(context.status)));
    fields.insert("success", Value::Bool(context.status == 0));
    fields.insert(
        "durationMs",
        Value::Int(context.duration_ms.min(i64::MAX as u64) as i64),
    );
    fields.insert(
        "width",
        Value::Int(context.width.min(i64::MAX as usize) as i64),
    );
    fields.insert(
        "height",
        Value::Int(context.height.min(i64::MAX as usize) as i64),
    );
    fields.insert(
        "jobs",
        Value::Int(context.jobs.min(i64::MAX as usize) as i64),
    );
    fields.insert("user", string_value(context.user.as_ref()));
    fields.insert("hostname", string_value(context.hostname.as_ref()));
    fields.insert("editorMode", Value::String(context.editor_mode.clone()));
    fields.insert("interactive", Value::Bool(true));
    fields.insert("ssh", Value::Bool(context.ssh));
    fields.insert("home", path_value(context.home.as_ref()));
    fields.insert("path", string_value(context.path.as_ref()));
    fields.insert("os", Value::String(std::env::consts::OS.into()));
    fields.insert("arch", Value::String(std::env::consts::ARCH.into()));
    fields.insert(
        "repositoryRoot",
        path_value(context.repository_root.as_ref()),
    );
    fields.insert("projectRoot", path_value(context.project_root.as_ref()));
    Value::Object(fields.into())
}

fn parse_segment(value: &Value) -> Result<NativePromptSegment, String> {
    let fields = object(value, "segment")?;
    let text = terminal_text(
        string(required(fields, "text")?, "segment text")?,
        "segment text",
    )?;
    let option_string = |name| {
        optional(fields.get(name))
            .map(|value| terminal_text(string(value, name)?, name))
            .transpose()
    };
    let boolean = |name| match fields.get(name) {
        Some(Value::Bool(value)) => Ok(*value),
        None => Ok(false),
        _ => Err(format!("segment {name} must be bool")),
    };
    let foreground = option_string("foreground")?;
    let background = option_string("background")?;
    for color in [&foreground, &background].into_iter().flatten() {
        crate::parse_color(color)?;
    }
    Ok(NativePromptSegment {
        module: String::new(),
        text,
        icon: option_string("icon")?,
        ascii_icon: option_string("asciiIcon")?,
        style: option_string("style")?,
        foreground,
        background,
        bold: boolean("bold")?,
        dim: boolean("dim")?,
        italic: boolean("italic")?,
        underline: boolean("underline")?,
    })
}

fn parse_palette(value: Option<&Value>) -> Result<HashMap<String, String>, String> {
    let mut palette = HashMap::new();
    let Some(value) = value else {
        return Ok(palette);
    };
    for item in list(Some(value), "theme palette")? {
        let fields = object(item, "palette color")?;
        let name = terminal_text(
            string(required(fields, "name")?, "palette name")?,
            "palette name",
        )?;
        if name.is_empty() {
            return Err("palette name must not be empty".into());
        }
        let color = terminal_text(
            string(required(fields, "color")?, "palette color")?,
            "palette color",
        )?;
        crate::parse_color(&color)?;
        if palette.insert(name.clone(), color).is_some() {
            return Err(format!("duplicate palette color: {name}"));
        }
    }
    Ok(palette)
}

fn parse_styles(value: Option<&Value>) -> Result<HashMap<String, NativePromptStyle>, String> {
    let mut styles = HashMap::new();
    let Some(value) = value else {
        return Ok(styles);
    };
    for item in list(Some(value), "theme styles")? {
        let fields = object(item, "prompt style")?;
        let id = terminal_text(string(required(fields, "id")?, "style id")?, "style id")?;
        if id.is_empty() {
            return Err("style id must not be empty".into());
        }
        let optional_text = |name| {
            optional(fields.get(name))
                .map(|value| terminal_text(string(value, name)?, name))
                .transpose()
        };
        let optional_bool = |name| match optional(fields.get(name)) {
            Some(Value::Bool(value)) => Ok(Some(*value)),
            None => Ok(None),
            _ => Err(format!("style {name} must be bool")),
        };
        if optional(fields.get("icon")).is_some() {
            return Err(format!("theme style {id}: icon belongs to prompt layout"));
        }
        let style = NativePromptStyle {
            extends: optional_text("extends")?,
            foreground: optional_text("foreground")?,
            background: optional_text("background")?,
            bold: optional_bool("bold")?,
            dim: optional_bool("dim")?,
            italic: optional_bool("italic")?,
            underline: optional_bool("underline")?,
        };
        if styles.insert(id.clone(), style).is_some() {
            return Err(format!("duplicate prompt style: {id}"));
        }
        if styles.len() > 256 {
            return Err("theme exceeds 256 styles".into());
        }
    }
    Ok(styles)
}

fn merge_style(base: &mut NativePromptStyle, overlay: NativePromptStyle) {
    if overlay.extends.is_some() {
        base.extends = overlay.extends;
    }
    if overlay.foreground.is_some() {
        base.foreground = overlay.foreground;
    }
    if overlay.background.is_some() {
        base.background = overlay.background;
    }
    if overlay.bold.is_some() {
        base.bold = overlay.bold;
    }
    if overlay.dim.is_some() {
        base.dim = overlay.dim;
    }
    if overlay.italic.is_some() {
        base.italic = overlay.italic;
    }
    if overlay.underline.is_some() {
        base.underline = overlay.underline;
    }
}

fn resolve_style_colors(theme: &mut NativePromptTheme) -> Result<(), String> {
    fn resolve_color(
        color: &mut Option<String>,
        palette: &HashMap<String, String>,
    ) -> Result<(), String> {
        if let Some(value) = color {
            if let Some(name) = value.strip_prefix('$') {
                *value = palette
                    .get(name)
                    .ok_or_else(|| format!("missing palette color: {name}"))?
                    .clone();
            }
            crate::parse_color(value)?;
        }
        Ok(())
    }
    fn resolve(
        id: &str,
        styles: &HashMap<String, NativePromptStyle>,
        resolved: &mut HashMap<String, NativePromptStyle>,
        visiting: &mut HashSet<String>,
        palette: &HashMap<String, String>,
    ) -> Result<NativePromptStyle, String> {
        if let Some(style) = resolved.get(id) {
            return Ok(style.clone());
        }
        if !visiting.insert(id.to_owned()) {
            return Err(format!("prompt style inheritance cycle: {id}"));
        }
        let mut style = styles
            .get(id)
            .ok_or_else(|| format!("missing prompt style: {id}"))?
            .clone();
        if let Some(parent) = &style.extends {
            let mut inherited = resolve(parent, styles, resolved, visiting, palette)?;
            merge_style(&mut inherited, style);
            style = inherited;
        }
        style.extends = None;
        resolve_color(&mut style.foreground, palette)?;
        resolve_color(&mut style.background, palette)?;
        visiting.remove(id);
        resolved.insert(id.to_owned(), style.clone());
        Ok(style)
    }
    let mut resolved = HashMap::new();
    for id in theme.styles.keys() {
        resolve(
            id,
            &theme.styles,
            &mut resolved,
            &mut HashSet::new(),
            &theme.palette,
        )?;
    }
    theme.styles = resolved;
    Ok(())
}

fn parse_theme(value: &Value) -> Result<NativePromptTheme, String> {
    let fields = object(value, "theme")?;
    let color = |name| {
        let value = optional(fields.get(name))
            .map(|value| string(value, name).map(str::to_owned))
            .transpose()?;
        if let Some(value) = &value {
            crate::parse_color(value)?;
        }
        Ok::<_, String>(value)
    };
    Ok(NativePromptTheme {
        name: terminal_text(
            string(required(fields, "name")?, "theme name")?,
            "theme name",
        )?,
        palette: parse_palette(fields.get("palette"))?,
        styles: parse_styles(fields.get("styles"))?,
        foreground: color("foreground")?,
        background: color("background")?,
    })
}

fn parse_prompt_layout(value: &Value) -> Result<NativePromptLayout, String> {
    let fields = object(value, "prompt layout")?;
    Ok(NativePromptLayout {
        separator: terminal_text(
            string(
                fields
                    .get("separator")
                    .unwrap_or(&Value::String(" ".into())),
                "prompt separator",
            )?,
            "prompt separator",
        )?,
        marker: terminal_text(
            string(
                fields.get("marker").unwrap_or(&Value::String("❯ ".into())),
                "prompt marker",
            )?,
            "prompt marker",
        )?,
        continuation: terminal_text(
            string(
                fields
                    .get("continuation")
                    .unwrap_or(&Value::String("... ".into())),
                "prompt continuation",
            )?,
            "prompt continuation",
        )?,
        right_modules: optional(fields.get("rightModules"))
            .map(|value| {
                list(Some(value), "rightModules")?
                    .iter()
                    .map(|value| {
                        terminal_text(string(value, "right module id")?, "right module id")
                    })
                    .collect()
            })
            .transpose()?
            .unwrap_or_default(),
        multiline: match fields.get("multiline") {
            Some(Value::Bool(value)) => *value,
            None => false,
            _ => return Err("prompt multiline must be bool".into()),
        },
        layout: parse_layout(fields.get("layout"))?,
        icons: parse_icons(fields.get("icons"))?,
        left_start: optional_text(fields, "leftStart")?.unwrap_or_default(),
        left_end: optional_text(fields, "leftEnd")?.unwrap_or_default(),
        segment_padding: optional_text(fields, "segmentPadding")?.unwrap_or_default(),
        marker_style: optional_text(fields, "markerStyle")?,
        marker_failure: optional_text(fields, "markerFailure")?,
        marker_failure_style: optional_text(fields, "markerFailureStyle")?,
        marker_normal: optional_text(fields, "markerNormal")?,
        marker_normal_style: optional_text(fields, "markerNormalStyle")?,
        continuation_style: optional_text(fields, "continuationStyle")?,
    })
}

fn optional_text(fields: &Record, name: &str) -> Result<Option<String>, String> {
    optional(fields.get(name))
        .map(|value| terminal_text(string(value, name)?, name))
        .transpose()
}

fn parse_layout(value: Option<&Value>) -> Result<Vec<NativePromptLayoutNode>, String> {
    let Some(value) = value else {
        return Ok(vec![]);
    };
    let mut nodes = Vec::new();
    for node in list(Some(value), "layout")? {
        let fields = object(node, "layout node")?;
        let kind = string(required(fields, "kind")?, "layout kind")?;
        if !matches!(
            kind,
            "module"
                | "text"
                | "separator"
                | "row"
                | "column"
                | "left"
                | "right"
                | "continuation"
                | "conditional"
                | "slot"
                | "fill"
                | "spacer"
                | "lineBreak"
        ) {
            return Err(format!("unknown layout kind: {kind}"));
        }
        let value = terminal_text(
            string(required(fields, "value")?, "layout value")?,
            "layout value",
        )?;
        let children = list(fields.get("children"), "layout children")?
            .iter()
            .map(|value| {
                let index = integer(value, "layout child index")?;
                if index < 0 || index as usize >= nodes.len() {
                    return Err("layout child must refer to an earlier node".into());
                }
                Ok(index as usize)
            })
            .collect::<Result<Vec<_>, String>>()?;
        if matches!(
            kind,
            "module" | "text" | "separator" | "spacer" | "lineBreak" | "slot"
        ) && !children.is_empty()
        {
            return Err(format!("layout {kind} must not have children"));
        }
        if kind == "conditional" && value.is_empty() {
            return Err("layout conditional requires a module id".into());
        }
        nodes.push(NativePromptLayoutNode {
            kind: kind.into(),
            value,
            children,
            style: optional_text(fields, "style")?.unwrap_or_default(),
        });
        if nodes.len() > 256 {
            return Err("layout exceeds 256 nodes".into());
        }
    }
    Ok(nodes)
}

fn parse_icons(value: Option<&Value>) -> Result<HashMap<String, String>, String> {
    let mut icons = HashMap::new();
    let Some(value) = optional(value) else {
        return Ok(icons);
    };
    for entry in list(Some(value), "prompt icons")? {
        let fields = object(entry, "prompt icon")?;
        let id = terminal_text(
            string(required(fields, "id")?, "prompt icon id")?,
            "prompt icon id",
        )?;
        let icon = terminal_text(
            string(required(fields, "icon")?, "prompt icon")?,
            "prompt icon",
        )?;
        if id.is_empty() || icons.insert(id.clone(), icon).is_some() {
            return Err(format!("duplicate or empty prompt icon id: {id}"));
        }
    }
    Ok(icons)
}

fn apply_theme_overrides(
    theme: &mut NativePromptTheme,
    value: Option<&Value>,
) -> Result<(), String> {
    let Some(value) = value else {
        return Ok(());
    };
    let fields = object(value, "theme overrides")?;
    if let Some(value) = optional(fields.get("palette")) {
        theme.palette.extend(parse_palette(Some(value))?);
    }
    if let Some(value) = optional(fields.get("styles")) {
        for (id, style) in parse_styles(Some(value))? {
            merge_style(theme.styles.entry(id).or_default(), style);
        }
    }
    for (name, target) in [
        ("foreground", &mut theme.foreground),
        ("background", &mut theme.background),
    ] {
        if let Some(value) = optional(fields.get(name)) {
            let value = terminal_text(string(value, name)?, name)?;
            crate::parse_color(&value)?;
            *target = Some(value);
        }
    }
    Ok(())
}

fn resolve_theme(config: &Record) -> Result<NativePromptTheme, String> {
    if let Some(selected) = optional(config.get("activeTheme")) {
        let name = string(selected, "activeTheme")?;
        for value in list(config.get("themes"), "themes")? {
            let fields = object(value, "theme")?;
            if string(required(fields, "name")?, "theme name")? == name {
                return resolve_theme_value(config, value);
            }
        }
        return Err(format!("unknown active prompt theme: {name}"));
    }
    resolve_theme_value(config, required(config, "theme")?)
}

fn resolve_theme_value(config: &Record, selected: &Value) -> Result<NativePromptTheme, String> {
    let mut themes = HashMap::new();
    if let Some(value) = config.get("themes") {
        for theme in list(Some(value), "themes")? {
            let fields = object(theme, "theme")?;
            let name = string(required(fields, "name")?, "theme name")?;
            if themes.insert(name.to_owned(), theme).is_some() {
                return Err(format!("duplicate prompt theme: {name}"));
            }
        }
    }
    fn resolve(
        value: &Value,
        themes: &HashMap<String, &Value>,
        visiting: &mut HashSet<String>,
    ) -> Result<NativePromptTheme, String> {
        let fields = object(value, "theme")?;
        let name = string(required(fields, "name")?, "theme name")?.to_owned();
        if !visiting.insert(name.clone()) {
            return Err(format!("prompt theme inheritance cycle: {name}"));
        }
        let result = if let Some(parent) = optional(fields.get("extends")) {
            let parent = string(parent, "theme parent")?;
            let parent_value = themes
                .get(parent)
                .ok_or_else(|| format!("missing prompt theme parent: {parent}"))?;
            let mut resolved = resolve(parent_value, themes, visiting)?;
            resolved.name = name.clone();
            apply_theme_overrides(&mut resolved, fields.get("overrides"))?;
            resolved
        } else {
            let mut resolved = parse_theme(value)?;
            apply_theme_overrides(&mut resolved, fields.get("overrides"))?;
            resolved
        };
        visiting.remove(&name);
        Ok(result)
    }
    let mut resolved = resolve(selected, &themes, &mut HashSet::new())?;
    apply_theme_overrides(&mut resolved, config.get("themeOverrides"))?;
    resolve_style_colors(&mut resolved)?;
    Ok(resolved)
}

fn layout_module_ids(layout: &[NativePromptLayoutNode], right_modules: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for node in layout {
        if matches!(node.kind.as_str(), "module" | "conditional" | "slot")
            && seen.insert(node.value.as_str())
        {
            ids.push(node.value.clone());
        }
    }
    for id in right_modules {
        if seen.insert(id.as_str()) {
            ids.push(id.clone());
        }
    }
    ids
}

fn parse_profiles(value: Option<&Value>) -> Result<Vec<NativePromptProfile>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let mut profiles = Vec::new();
    for value in list(Some(value), "profiles")? {
        let fields = object(value, "profile")?;
        let name = terminal_text(
            string(required(fields, "name")?, "profile name")?,
            "profile name",
        )?;
        if name.is_empty()
            || profiles
                .iter()
                .any(|profile: &NativePromptProfile| profile.name == name)
        {
            return Err(format!("duplicate or empty prompt profile: {name}"));
        }
        let enabled = list(fields.get("enabled"), "profile enabled")?
            .iter()
            .map(|value| terminal_text(string(value, "module id")?, "module id"))
            .collect::<Result<Vec<_>, _>>()?;
        if enabled.len() != enabled.iter().collect::<HashSet<_>>().len() {
            return Err(format!("profile {name}: duplicate module id"));
        }
        let theme = terminal_text(
            string(required(fields, "theme")?, "profile theme")?,
            "profile theme",
        )?;
        let marker = optional(fields.get("marker"))
            .map(|value| terminal_text(string(value, "profile marker")?, "profile marker"))
            .transpose()?;
        let multiline = match optional(fields.get("multiline")) {
            Some(Value::Bool(value)) => Some(*value),
            None => None,
            _ => return Err(format!("profile {name}: multiline must be bool")),
        };
        let right_modules = optional(fields.get("rightModules"))
            .map(|value| {
                list(Some(value), "profile rightModules")?
                    .iter()
                    .map(|value| {
                        terminal_text(string(value, "right module id")?, "right module id")
                    })
                    .collect::<Result<Vec<_>, String>>()
            })
            .transpose()?;
        let source = optional(fields.get("source"))
            .map(|value| terminal_text(string(value, "profile source")?, "profile source"))
            .transpose()?
            .unwrap_or_else(|| "user".into());
        profiles.push(NativePromptProfile {
            name,
            source,
            enabled,
            theme,
            layout: optional(fields.get("layout"))
                .map(|value| parse_layout(Some(value)))
                .transpose()?,
            icons: parse_icons(fields.get("icons"))?,
            separator: optional_text(fields, "separator")?,
            marker,
            continuation: optional_text(fields, "continuation")?,
            left_start: optional_text(fields, "leftStart")?,
            left_end: optional_text(fields, "leftEnd")?,
            segment_padding: optional_text(fields, "segmentPadding")?,
            marker_failure: optional_text(fields, "markerFailure")?,
            marker_normal: optional_text(fields, "markerNormal")?,
            multiline,
            right_modules,
        });
        if profiles.len() > 32 {
            return Err("prompt exceeds 32 profiles".into());
        }
    }
    Ok(profiles)
}

fn profile_layout(
    profile: &NativePromptProfile,
    mut layout: NativePromptLayout,
) -> NativePromptLayout {
    if let Some(nodes) = &profile.layout {
        layout.layout = nodes.clone();
    }
    layout.icons.extend(profile.icons.clone());
    if let Some(marker) = &profile.marker {
        layout.marker = marker.clone();
    }
    if let Some(value) = &profile.separator {
        layout.separator = value.clone();
    }
    if let Some(value) = &profile.continuation {
        layout.continuation = value.clone();
    }
    if let Some(value) = &profile.left_start {
        layout.left_start = value.clone();
    }
    if let Some(value) = &profile.left_end {
        layout.left_end = value.clone();
    }
    if let Some(value) = &profile.segment_padding {
        layout.segment_padding = value.clone();
    }
    if let Some(value) = &profile.marker_failure {
        layout.marker_failure = Some(value.clone());
    }
    if let Some(value) = &profile.marker_normal {
        layout.marker_normal = Some(value.clone());
    }
    if let Some(multiline) = profile.multiline {
        layout.multiline = multiline;
    }
    if let Some(modules) = &profile.right_modules {
        layout.right_modules = modules.clone();
    }
    layout
}

fn named_layout(name: &str, base: &NativePromptLayout) -> Option<NativePromptLayout> {
    let mut layout = base.clone();
    match name {
        "compact" => layout.multiline = false,
        "twoLine" => layout.multiline = true,
        _ => return None,
    }
    layout.layout.clear();
    Some(layout)
}

fn validate_layout_modules(layout: &NativePromptLayout, modules: &[Module]) -> Result<(), String> {
    for id in layout.right_modules.iter().chain(
        layout
            .layout
            .iter()
            .filter(|node| {
                node.kind == "module" || node.kind == "conditional" || node.kind == "slot"
            })
            .map(|node| &node.value),
    ) {
        if !modules.iter().any(|module| &module.id == id) {
            return Err(format!("layout module is not enabled: {id}"));
        }
    }
    Ok(())
}

fn terminal_text(value: &str, name: &str) -> Result<String, String> {
    if value.chars().any(char::is_control) {
        return Err(format!(
            "{name} must not contain terminal control characters"
        ));
    }
    Ok(value.to_owned())
}

fn callable(value: &Value) -> bool {
    matches!(value, Value::Function(_) | Value::Closure(_))
}
fn optional(value: Option<&Value>) -> Option<&Value> {
    match value {
        Some(Value::Option(None)) | None => None,
        Some(Value::Option(Some(value))) => Some(value),
        other => other,
    }
}
fn object<'a>(value: &'a Value, name: &str) -> Result<&'a Record, String> {
    match value {
        Value::Object(fields) => Ok(fields),
        Value::Nominal(nominal) if matches!(nominal.kind, spar::evaluator::NominalKind::Struct) => {
            match &nominal.value {
                Value::Object(fields) => Ok(fields),
                _ => Err(format!("{name} must be a record")),
            }
        }
        _ => Err(format!("{name} must be a record")),
    }
}
fn list<'a>(value: Option<&'a Value>, name: &str) -> Result<&'a [Value], String> {
    match value {
        Some(Value::List(items)) => Ok(items),
        _ => Err(format!("{name} must be a list")),
    }
}
fn string<'a>(value: &'a Value, name: &str) -> Result<&'a str, String> {
    match value {
        Value::String(value) => Ok(value),
        _ => Err(format!("{name} must be a string")),
    }
}
fn integer(value: &Value, name: &str) -> Result<i64, String> {
    match value {
        Value::Int(value) => Ok(*value),
        _ => Err(format!("{name} must be an int")),
    }
}
fn required<'a>(fields: &'a Record, name: &str) -> Result<&'a Value, String> {
    fields.get(name).ok_or_else(|| format!("missing {name}"))
}
fn errors(errors: Vec<spar::SparError>) -> String {
    errors
        .into_iter()
        .map(|error| error.to_string())
        .collect::<Vec<_>>()
        .join("; ")
}

/// Failure containment per (module, project): 2, 4, 8 … 64 s, never a permanent disable.
#[derive(Default)]
struct Backoff {
    entries: HashMap<(String, PathBuf), (u32, Instant)>,
}

impl Backoff {
    const MAX_ENTRIES: usize = 512;

    fn blocked_until(&self, module: &str, scope: &Path, now: Instant) -> Option<Instant> {
        self.entries
            .get(&(module.to_owned(), scope.to_owned()))
            .map(|(_, until)| *until)
            .filter(|until| now < *until)
    }

    fn failed(&mut self, module: &str, scope: &Path, now: Instant) {
        if self.entries.len() >= Self::MAX_ENTRIES {
            self.entries.clear();
        }
        let key = (module.to_owned(), scope.to_owned());
        let failures = self.entries.get(&key).map_or(0, |(n, _)| *n) + 1;
        self.entries.insert(
            key,
            (failures, now + Duration::from_secs(1 << failures.min(6))),
        );
    }

    fn succeeded(&mut self, module: &str, scope: &Path) {
        self.entries.remove(&(module.to_owned(), scope.to_owned()));
    }

    fn forget_module(&mut self, module: &str) {
        self.entries.retain(|(id, _), _| id != module);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spar::Engine;

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn backoff_doubles_from_two_to_sixty_four_seconds_and_caps() {
        let (mut backoff, t0, scope) = (Backoff::default(), Instant::now(), Path::new("/p"));
        for expected in [2, 4, 8, 16, 32, 64, 64, 64] {
            backoff.failed("rust", scope, t0);
            assert_eq!(
                backoff.blocked_until("rust", scope, t0),
                Some(t0 + secs(expected))
            );
            assert_eq!(
                backoff.blocked_until("rust", scope, t0 + secs(expected)),
                None,
                "retries, not disabled"
            );
        }
    }

    #[test]
    fn backoff_resets_on_success_and_is_isolated_by_module_and_project() {
        let (mut backoff, t0) = (Backoff::default(), Instant::now());
        let (a, b) = (Path::new("/a"), Path::new("/b"));
        backoff.failed("rust", a, t0);
        backoff.failed("rust", a, t0);
        assert_eq!(backoff.blocked_until("rust", a, t0), Some(t0 + secs(4)));
        assert_eq!(
            backoff.blocked_until("rust", b, t0),
            None,
            "other project unaffected"
        );
        assert_eq!(
            backoff.blocked_until("node", a, t0),
            None,
            "other detector unaffected"
        );
        backoff.succeeded("rust", a);
        assert_eq!(backoff.blocked_until("rust", a, t0), None);
        backoff.failed("rust", a, t0);
        assert_eq!(
            backoff.blocked_until("rust", a, t0),
            Some(t0 + secs(2)),
            "failure count restarted"
        );
    }

    #[test]
    fn disabling_and_reenabling_a_module_clears_its_backoff_only() {
        let (mut backoff, t0, scope) = (Backoff::default(), Instant::now(), Path::new("/p"));
        backoff.failed("rust", scope, t0);
        backoff.failed("node", scope, t0);
        backoff.forget_module("rust");
        assert_eq!(backoff.blocked_until("rust", scope, t0), None);
        assert!(backoff.blocked_until("node", scope, t0).is_some());
    }

    #[test]
    fn layout_enables_each_referenced_module_once_in_order() {
        let node = |kind: &str, value: &str| NativePromptLayoutNode {
            kind: kind.into(),
            value: value.into(),
            children: vec![],
            style: String::new(),
        };
        let layout = vec![
            node("module", "directory"),
            node("module", "git"),
            node("conditional", "git"),
            node("module", "directory"),
            node("text", "literal"),
        ];
        assert_eq!(
            layout_module_ids(&layout, &["time".into(), "git".into()]),
            ["directory", "git", "time"]
        );
    }

    #[test]
    fn isolated_module_requires_explicit_host_read() {
        let mut session = Engine::default().session();
        session.eval(r#"
            struct Segment { text: string; };
            struct Theme { name: string; separator: string; marker: string; continuation: string; foreground: Option<string> = none(); };
            struct Module { id: string; apiVersion: int; render: fn(Record, Record) -> List<Segment>;
                execution: string; allowHostRead: bool; };
            struct Prompt { modules: List<Module>; enabled: List<string>; theme: Theme; };
            fn render(context: Record, data: Record) -> List<Segment> { return [Segment(text: "ok")]; };
            fn promptConfig() -> Prompt {
                return Prompt(modules: [Module(id: "test", apiVersion: 1, render: render,
                    execution: "isolated", allowHostRead: false)], enabled: ["test"],
                    theme: Theme(name: "test", separator: " ", marker: ">", continuation: ".."));
            };
        "#).unwrap();
        let error = NativePromptEngine::load(&session).err().unwrap();
        assert!(
            error.contains("requires explicit allowHostRead: true"),
            "{error}"
        );
    }

    #[test]
    fn named_factory_loads_prompt_without_legacy_entry() {
        let mut session = Engine::default().session();
        session.eval(r#"
            struct Theme { name: string; separator: string; marker: string; continuation: string; };
            struct Prompt { theme: Theme; modules: List<Record>; enabled: List<string>; };
            fn shellPromptConfig() -> Prompt {
                return Prompt(theme: Theme(name: "custom", separator: " ", marker: ">", continuation: ".."), modules: [], enabled: []);
            };
        "#).unwrap();
        assert!(NativePromptEngine::load(&session).unwrap().is_none());
        let engine = NativePromptEngine::load_named(&session, "shellPromptConfig")
            .unwrap()
            .unwrap();
        assert_eq!(engine.theme().name, "custom");
        assert!(NativePromptEngine::load_named(&session, "missing")
            .err()
            .unwrap()
            .contains("missing"));
    }

    #[test]
    fn inactive_theme_is_parsed_only_when_selected() {
        let mut session = Engine::default().session();
        session.eval(r#"
            struct Theme { name: string; separator: string; marker: string; continuation: string; foreground: Option<string> = none(); };
            struct Prompt { theme: Theme; themes: List<Theme>; modules: List<Record>; enabled: List<string>; };
            fn promptConfig() -> Prompt {
                return Prompt(
                    theme: Theme(name: "default", separator: " ", marker: ">", continuation: ".."),
                    themes: [
                        Theme(name: "valid", separator: " ", marker: "*", continuation: ".."),
                        Theme(name: "invalid", separator: " ", marker: ">", continuation: "..", foreground: some(value: "bad-color")),
                    ],
                    modules: [],
                    enabled: [],
                );
            };
        "#).unwrap();

        let mut engine = NativePromptEngine::load(&session).unwrap().unwrap();
        assert_eq!(engine.available_themes(), &["default", "valid", "invalid"]);
        engine.select_theme("valid").unwrap();
        assert_eq!(engine.theme().name, "valid");
        assert!(engine.select_theme("invalid").is_err());
        assert_eq!(engine.theme().name, "valid");
    }

    #[test]
    fn theme_and_layout_switches_are_independent() {
        let mut session = Engine::default().session();
        session
            .eval(
                r#"
            struct Theme { name: string; foreground: string; };
            struct Layout { marker: string; multiline: bool; };
            struct Prompt { theme: Theme; themes: List<Theme>; layoutConfig: Layout;
                modules: List<Record>; enabled: List<string>; };
            fn promptConfig() -> Prompt {
                return Prompt(
                    theme: Theme(name: "graphite", foreground: "white"),
                    themes: [Theme(name: "amber", foreground: "yellow")],
                    layoutConfig: Layout(marker: "λ ", multiline: false),
                    modules: [], enabled: [],
                );
            };
        "#,
            )
            .unwrap();
        let mut engine = NativePromptEngine::load(&session).unwrap().unwrap();
        let original_layout = engine.layout().clone();
        let graphite = engine.theme().clone();
        engine.select_theme("amber").unwrap();
        assert_eq!(engine.layout(), &original_layout);
        assert_ne!(engine.theme().foreground, graphite.foreground);
        let amber = engine.theme().clone();
        engine.select_layout("twoLine").unwrap();
        assert!(engine.layout().multiline);
        assert_eq!(engine.theme(), &amber);
        engine.select_layout("compact").unwrap();
        assert!(!engine.layout().multiline);
        assert_eq!(engine.theme(), &amber);
        assert_eq!(engine.layout().marker, "λ ");
    }

    #[test]
    fn trusted_detector_results_keep_layout_order() {
        let mut session = Engine::default().session();
        session
            .eval(
                r#"
            struct Segment { text: string; };
            struct Detector { files: List<string> = []; directories: List<string> = []; callback: fn(Record) -> ShellResult<Record, string>; };
            struct Theme { name: string; separator: string; marker: string; continuation: string; };
            struct Module {
                id: string;
                apiVersion: int;
                detector: Detector;
                render: fn(Record, Record) -> List<Segment>;
                cacheMs: int = 0;
            };
            struct Prompt { modules: List<Module>; enabled: List<string>; theme: Theme; };
            fn detect(context: Record) -> ShellResult<Record, string> {
                return ok(value: { v: "x"; });
            };
            fn one(context: Record, data: Record) -> List<Segment> { return [Segment(text: "one")]; };
            fn two(context: Record, data: Record) -> List<Segment> { return [Segment(text: "two")]; };
            fn three(context: Record, data: Record) -> List<Segment> { return [Segment(text: "three")]; };
            fn promptConfig() -> Prompt {
                return Prompt(
                    modules: [
                        Module(id: "a", apiVersion: 1, detector: Detector(callback: detect), render: one),
                        Module(id: "b", apiVersion: 1, detector: Detector(callback: detect), render: two),
                        Module(id: "c", apiVersion: 1, detector: Detector(callback: detect), render: three),
                    ],
                    enabled: ["a", "b", "c"],
                    theme: Theme(name: "test", separator: " ", marker: ">", continuation: ".."),
                );
            };
        "#,
            )
            .unwrap();
        let mut engine = NativePromptEngine::load(&session).unwrap().unwrap();
        let context = NativePromptContext {
            cwd: std::env::current_dir().unwrap(),
            previous_cwd: None,
            status: 0,
            duration_ms: 0,
            width: 80,
            height: 24,
            jobs: 0,
            user: None,
            hostname: None,
            editor_mode: "normal".into(),
            ssh: false,
            home: None,
            path: None,
            repository_root: None,
            project_root: None,
            environment: vec![],
        };
        let output = engine.render(&context);
        let texts: Vec<_> = output.segments.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, ["one", "two", "three"]);
    }

    #[test]
    fn compiled_prompt_renders_only_enabled_module() {
        let mut session = Engine::default().session();
        session
            .eval(
                r#"
            struct Segment { text: string; };
            struct Theme {
                name: string;
                separator: string;
                marker: string;
                continuation: string;
            };
            struct Module {
                id: string;
                apiVersion: int;
                detector: Option<Record> = none();
                render: fn(Record, Record) -> List<Segment>;
                cacheMs: int = 1000;
                cacheContext: List<string> = ["status", "durationMs", "width", "jobs", "environment"];
            };
            struct Prompt {
                modules: List<Module>;
                enabled: List<string>;
                theme: Theme;
            };
            fn active(context: Record, data: Record) -> List<Segment> {
                return [Segment(text: "active")];
            };
            fn inactive(context: Record, data: Record) -> List<Segment> {
                return [Segment(text: "inactive")];
            };
            fn promptConfig() -> Prompt {
                return Prompt(
                    modules: [
                        Module(id: "active", apiVersion: 1, render: active, cacheContext: []),
                        Module(id: "inactive", apiVersion: 1, render: inactive),
                    ],
                    enabled: ["active"],
                    theme: Theme(name: "test", separator: " ", marker: ">", continuation: ".."),
                );
            };
        "#,
            )
            .unwrap();
        let mut engine = NativePromptEngine::load(&session).unwrap().unwrap();
        let context = NativePromptContext {
            cwd: std::env::current_dir().unwrap(),
            previous_cwd: None,
            status: 0,
            duration_ms: 0,
            width: 80,
            height: 24,
            jobs: 0,
            user: None,
            hostname: None,
            editor_mode: "normal".into(),
            ssh: false,
            home: None,
            path: None,
            repository_root: None,
            project_root: None,
            environment: vec![],
        };
        let first = engine.render(&context);
        assert_eq!(
            first
                .segments
                .iter()
                .map(|segment| segment.text.as_str())
                .collect::<Vec<_>>(),
            ["active"]
        );
        assert_eq!(first.timings.len(), 1);
        assert!(!first.timings[0].cached);
        assert!(first.timings[0].matched);
        assert_eq!(first.timings[0].segments, 1);
        assert_eq!(engine.modules().len(), 2);
        assert!(engine.modules()[0].enabled);
        assert!(!engine.modules()[1].enabled);
        let second = engine.render(&NativePromptContext {
            status: 1,
            duration_ms: 87,
            ..context.clone()
        });
        assert!(second.timings[0].cached);
        assert!(engine.cache_age("active").is_some());
        let changed_user = engine.render(&NativePromptContext {
            user: Some("another-user".into()),
            ..context.clone()
        });
        assert!(!changed_user.timings[0].cached);
        assert!(!engine.render(&context).timings[0].cached);
        engine.clear_cache();
        assert!(engine.cache_age("active").is_none());
        assert!(!engine.render(&context).timings[0].cached);
        engine.set_module_enabled("active", false).unwrap();
        assert!(engine.render(&context).segments.is_empty());
        let disabled = engine.render(&context);
        assert_eq!(disabled.timings.len(), 1);
        assert_eq!(
            disabled.timings[0].skip_reason,
            Some(NativeDetectorSkipReason::Disabled)
        );
        assert!(disabled.timings[0].error.is_none());
        assert!(!engine.modules()[0].enabled);
        engine.set_module_enabled("active", true).unwrap();
        assert_eq!(engine.render(&context).segments[0].text, "active");
        assert!(engine.set_module_enabled("inactive", true).is_err());
        engine.module_info[0].id = "package/active".into();
        assert_eq!(
            engine.resolve_module_id("active").unwrap(),
            "package/active"
        );
    }

    #[cfg(unix)]
    #[test]
    fn detector_does_not_follow_symlink_outside_cwd() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let outside = root.path().join("Cargo.toml");
        std::fs::write(&outside, "[package]").unwrap();
        std::os::unix::fs::symlink(&outside, project.join("Cargo.toml")).unwrap();
        assert!(!detected_path(&project, "Cargo.toml", false));
        std::fs::remove_file(project.join("Cargo.toml")).unwrap();
        std::fs::write(project.join("Cargo.toml"), "[package]").unwrap();
        assert!(detected_path(&project, "Cargo.toml", false));
    }

    fn rule(kind: &str, value: &str, children: &[i64], depth: i64) -> Value {
        let mut fields = Record::new();
        fields.insert("kind", Value::String(kind.into()));
        fields.insert("value", Value::String(value.into()));
        fields.insert(
            "children",
            Value::List(children.iter().copied().map(Value::Int).collect()),
        );
        fields.insert("depth", Value::Int(depth));
        Value::Object(fields.into())
    }

    #[test]
    fn nested_rules_match_files_environment_and_exclusions() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("src")).unwrap();
        std::fs::write(root.path().join("Cargo.toml"), "[package]").unwrap();
        std::fs::write(root.path().join("src/main.rs"), "fn main() {}").unwrap();
        let values = Value::List(
            vec![
                rule("file", "Cargo.toml", &[], 0),
                rule("glob", "**/*.rs", &[], 1),
                rule("any", "", &[0, 1], 0),
                rule("envValue", "PROMPT_TEST=on", &[], 0),
                rule("directory", "target", &[], 0),
                rule("not", "", &[4], 0),
                rule("all", "", &[2, 3, 5], 0),
            ]
            .into(),
        );
        let rules = parse_rules(Some(&values), "test").unwrap();
        let mut context = NativePromptContext {
            cwd: root.path().to_path_buf(),
            previous_cwd: None,
            status: 0,
            duration_ms: 0,
            width: 80,
            height: 24,
            jobs: 0,
            user: None,
            hostname: None,
            editor_mode: String::new(),
            ssh: false,
            home: None,
            path: None,
            repository_root: None,
            project_root: None,
            environment: vec![("PROMPT_TEST".into(), "on".into())],
        };
        assert!(evaluate_rules(&rules, &context, &mut HashMap::new()));
        std::fs::create_dir(root.path().join("target")).unwrap();
        assert!(!evaluate_rules(&rules, &context, &mut HashMap::new()));
        std::fs::remove_dir(root.path().join("target")).unwrap();
        context.environment[0].1 = "off".into();
        assert!(!evaluate_rules(&rules, &context, &mut HashMap::new()));
        assert!(glob_match("**/*.rs", "main.rs"));
        assert!(glob_match("**/*.rs", "src/main.rs"));
    }

    #[test]
    fn filesystem_dependent_modules_bypass_foreground_cache() {
        assert!(depends_on_filesystem(&["marker".into()], &[], &[]));
        assert!(depends_on_filesystem(&[], &["src".into()], &[]));
        for kind in ["file", "directory", "extension", "glob", "executable"] {
            let rules = vec![DetectorRule {
                kind: kind.into(),
                value: "marker".into(),
                children: vec![],
                depth: 0,
            }];
            assert!(depends_on_filesystem(&[], &[], &rules), "{kind}");
        }
        assert!(!depends_on_filesystem(&[], &[], &[]));
    }

    #[test]
    fn nested_rules_skip_unneeded_filesystem_scans() {
        let context = NativePromptContext {
            cwd: std::env::current_dir().unwrap(),
            previous_cwd: None,
            status: 0,
            duration_ms: 0,
            width: 80,
            height: 24,
            jobs: 0,
            user: None,
            hostname: None,
            editor_mode: "normal".into(),
            ssh: false,
            home: None,
            path: None,
            repository_root: None,
            project_root: None,
            environment: vec![("READY".into(), "1".into())],
        };
        let rules = vec![
            DetectorRule {
                kind: "env".into(),
                value: "READY".into(),
                children: vec![],
                depth: 0,
            },
            DetectorRule {
                kind: "extension".into(),
                value: "rs".into(),
                children: vec![],
                depth: 1,
            },
            DetectorRule {
                kind: "any".into(),
                value: String::new(),
                children: vec![0, 1],
                depth: 0,
            },
        ];
        let mut scans = HashMap::new();
        assert!(evaluate_rules(&rules, &context, &mut scans));
        assert!(scans.is_empty());
    }

    #[test]
    fn rules_reject_unsafe_paths_and_invalid_graphs() {
        for value in [
            rule("file", "../secret", &[], 0),
            rule("glob", "/etc/*", &[], 0),
            rule("file", "safe", &[], 7),
            rule("not", "", &[0], 0),
        ] {
            assert!(parse_rules(Some(&Value::List(vec![value].into())), "test").is_err());
        }
    }

    #[test]
    fn typed_struct_rules_decode_but_enum_values_do_not() {
        use spar::evaluator::{ConfigNominal, NominalId, NominalKind};

        let mut fields = indexmap::IndexMap::new();
        fields.insert("kind".into(), spar::ConfigValue::Str("file".into()));
        fields.insert("value".into(), spar::ConfigValue::Str("Cargo.toml".into()));
        let nominal = ConfigNominal {
            identity: NominalId {
                module: "test.spar".into(),
                name: "Rule".into(),
            },
            kind: NominalKind::Struct,
            type_arguments: vec![],
            private_fields: vec![],
            private_owner_file: 0,
            value: spar::ConfigValue::Object(fields),
        };
        let typed_rule = Value::from_config(spar::ConfigValue::Nominal(Box::new(nominal.clone())));
        assert_eq!(
            parse_rules(Some(&Value::List(vec![typed_rule].into())), "test").unwrap()[0].kind,
            "file"
        );

        let enum_value = Value::from_config(spar::ConfigValue::Nominal(Box::new(ConfigNominal {
            kind: NominalKind::Enum("Some".into()),
            ..nominal
        })));
        assert!(object(&enum_value, "rule").is_err());
    }

    #[test]
    fn typed_detector_outcome_checks_enum_payload_tag() {
        use spar::evaluator::{ConfigNominal, NominalId, NominalKind};

        let mut fields = indexmap::IndexMap::new();
        fields.insert("$variant".into(), spar::ConfigValue::Str("Detected".into()));
        fields.insert("data".into(), spar::ConfigValue::Object(Default::default()));
        let outcome = ConfigNominal {
            identity: NominalId {
                module: "outcome.spar".into(),
                name: "DetectorOutcome".into(),
            },
            kind: NominalKind::Enum("Detected".into()),
            type_arguments: vec![],
            private_fields: vec![],
            private_owner_file: 0,
            value: spar::ConfigValue::Object(fields),
        };
        let value = Value::from_config(spar::ConfigValue::Nominal(Box::new(outcome.clone())));
        assert!(matches!(
            parse_typed_detector_result(&value, "test"),
            Ok(TypedDetectorResult::Detected(_))
        ));

        let mismatch = Value::from_config(spar::ConfigValue::Nominal(Box::new(ConfigNominal {
            kind: NominalKind::Enum("Failed".into()),
            ..outcome
        })));
        assert!(parse_typed_detector_result(&mismatch, "test")
            .err()
            .unwrap()
            .contains("variant mismatch"));
    }

    #[test]
    fn segment_keeps_styling_structured() {
        let mut fields = Record::new();
        fields.insert("text", Value::String("Rust 1.2".into()));
        fields.insert(
            "foreground",
            Value::Option(Some(Box::new(Value::String("cyan".into())))),
        );
        fields.insert("bold", Value::Bool(true));
        let segment = parse_segment(&Value::Object(fields.into())).unwrap();
        assert_eq!(segment.text, "Rust 1.2");
        assert_eq!(segment.foreground.as_deref(), Some("cyan"));
        assert!(segment.bold);
        assert!(segment.background.is_none());
    }

    #[test]
    fn theme_inheritance_preserves_base_and_applies_user_override() {
        fn record(fields: &[(&str, Value)]) -> Value {
            let mut result = Record::new();
            for (name, value) in fields {
                result.insert(*name, value.clone());
            }
            Value::Object(result.into())
        }
        let base = record(&[
            ("name", Value::String("base".into())),
            (
                "foreground",
                Value::Option(Some(Box::new(Value::String("cyan".into())))),
            ),
            ("separator", Value::String(" | ".into())),
            ("marker", Value::String("> ".into())),
            ("continuation", Value::String(".. ".into())),
        ]);
        let child = record(&[
            ("name", Value::String("child".into())),
            (
                "extends",
                Value::Option(Some(Box::new(Value::String("base".into())))),
            ),
            (
                "overrides",
                record(&[(
                    "marker",
                    Value::Option(Some(Box::new(Value::String("# ".into())))),
                )]),
            ),
        ]);
        let mut config = Record::new();
        config.insert("theme", child);
        config.insert("themes", Value::List(vec![base].into()));
        config.insert(
            "themeOverrides",
            record(&[(
                "separator",
                Value::Option(Some(Box::new(Value::String(" ".into())))),
            )]),
        );
        let resolved = resolve_theme(&config).unwrap();
        assert_eq!(resolved.name, "child");
        assert_eq!(resolved.foreground.as_deref(), Some("cyan"));
        assert_eq!(resolved.background, None);
    }

    #[test]
    fn theme_inheritance_rejects_missing_parent_and_cycle() {
        fn theme(name: &str, parent: &str) -> Value {
            let mut fields = Record::new();
            fields.insert("name", Value::String(name.into()));
            fields.insert(
                "extends",
                Value::Option(Some(Box::new(Value::String(parent.into())))),
            );
            Value::Object(fields.into())
        }
        let mut config = Record::new();
        config.insert("theme", theme("child", "missing"));
        config.insert("themes", Value::List(vec![].into()));
        assert!(resolve_theme(&config)
            .unwrap_err()
            .contains("missing prompt theme parent"));
        config.insert("theme", theme("child", "base"));
        config.insert(
            "themes",
            Value::List(vec![theme("base", "child"), theme("child", "base")].into()),
        );
        assert!(resolve_theme(&config).unwrap_err().contains("cycle"));
    }

    #[test]
    fn layout_rejects_forward_reference() {
        let mut fields = Record::new();
        fields.insert("kind", Value::String("row".into()));
        fields.insert("value", Value::String("".into()));
        fields.insert("children", Value::List(vec![Value::Int(0)].into()));
        assert!(parse_layout(Some(&Value::List(
            vec![Value::Object(fields.into())].into()
        )))
        .is_err());
    }

    #[test]
    fn powerline_theme_fields_and_slot_nodes_parse() {
        let mut fields = Record::new();
        fields.insert("name", Value::String("pl".into()));
        fields.insert("separator", Value::String("\u{e0b0}".into()));
        fields.insert("marker", Value::String("> ".into()));
        fields.insert("continuation", Value::String(".. ".into()));
        fields.insert("leftStart", Value::String("\u{e0b6}".into()));
        fields.insert("leftEnd", Value::String("\u{e0b0} ".into()));
        fields.insert("segmentPadding", Value::String(" ".into()));
        fields.insert(
            "markerFailure",
            Value::Option(Some(Box::new(Value::String("x ".into())))),
        );
        fields.insert("markerNormalStyle", Value::Option(None));
        let mut node = Record::new();
        node.insert("kind", Value::String("slot".into()));
        node.insert("value", Value::String("m".into()));
        node.insert("children", Value::List(vec![].into()));
        node.insert("style", Value::String("s".into()));
        fields.insert(
            "layout",
            Value::List(vec![Value::Object(node.into())].into()),
        );
        let layout = parse_prompt_layout(&Value::Object(fields.into())).unwrap();
        assert_eq!(
            (layout.left_start.as_str(), layout.left_end.as_str()),
            ("\u{e0b6}", "\u{e0b0} ")
        );
        assert_eq!(layout.segment_padding, " ");
        assert_eq!(layout.marker_failure.as_deref(), Some("x "));
        assert_eq!(layout.marker_normal_style, None);
        assert_eq!(
            (
                layout.layout[0].kind.as_str(),
                layout.layout[0].style.as_str()
            ),
            ("slot", "s")
        );
        assert_eq!(
            layout_module_ids(&layout.layout, &[]),
            vec!["m".to_string()]
        );
    }

    #[test]
    fn invalid_theme_color_rejects_reload() {
        let mut fields = Record::new();
        fields.insert("name", Value::String("broken".into()));
        fields.insert("foreground", Value::String("not-a-color".into()));
        fields.insert("separator", Value::String(" ".into()));
        fields.insert("marker", Value::String(">".into()));
        fields.insert("continuation", Value::String("..".into()));
        assert!(parse_theme(&Value::Object(fields.into())).is_err());
    }

    #[test]
    fn invalid_segment_color_and_control_text_fail_only_the_module() {
        let mut fields = Record::new();
        fields.insert("text", Value::String("safe".into()));
        fields.insert("foreground", Value::String("not-a-color".into()));
        assert!(parse_segment(&Value::Object(fields.into())).is_err());

        let mut fields = Record::new();
        fields.insert("text", Value::String("bad\u{1b}[31m".into()));
        assert!(parse_segment(&Value::Object(fields.into())).is_err());
    }

    #[test]
    fn context_value_preserves_command_state() {
        let snapshot = NativePromptContext {
            cwd: PathBuf::from("/tmp/project"),
            previous_cwd: Some(PathBuf::from("/tmp/other")),
            status: 42,
            duration_ms: 313,
            width: 80,
            height: 32,
            jobs: 2,
            user: Some("ada".into()),
            hostname: Some("workstation".into()),
            editor_mode: "normal".into(),
            ssh: false,
            home: Some(PathBuf::from("/home/ada")),
            path: Some("/bin".into()),
            repository_root: Some(PathBuf::from("/tmp/project")),
            project_root: Some(PathBuf::from("/tmp/project")),
            environment: vec![],
        };
        let value = context_value(&snapshot);
        let fields = object(&value, "context").unwrap();
        assert_eq!(fields.get("status"), Some(&Value::Int(42)));
        assert_eq!(fields.get("durationMs"), Some(&Value::Int(313)));
        assert_eq!(fields.get("success"), Some(&Value::Bool(false)));
        assert_eq!(fields.get("height"), Some(&Value::Int(32)));
        assert_eq!(
            fields.get("user"),
            Some(&Value::Option(Some(Box::new(Value::String("ada".into())))))
        );
        assert_eq!(
            fields.get("cwd"),
            Some(&Value::String("/tmp/project".into()))
        );
    }
    #[test]
    fn named_styles_resolve_palette_inheritance_and_user_overrides() {
        let mut theme = NativePromptTheme::default();
        theme.palette.insert("accent".into(), "cyan".into());
        theme.styles.insert(
            "git.branch".into(),
            NativePromptStyle {
                foreground: Some("$accent".into()),
                bold: Some(true),
                ..Default::default()
            },
        );
        theme.styles.insert(
            "git.dirty".into(),
            NativePromptStyle {
                extends: Some("git.branch".into()),
                italic: Some(true),
                ..Default::default()
            },
        );
        let mut palette = Record::new();
        palette.insert("name", Value::String("accent".into()));
        palette.insert("color", Value::String("magenta".into()));
        let mut style = Record::new();
        style.insert("id", Value::String("git.branch".into()));
        style.insert(
            "underline",
            Value::Option(Some(Box::new(Value::Bool(true)))),
        );
        let mut overrides = Record::new();
        overrides.insert(
            "palette",
            Value::Option(Some(Box::new(Value::List(
                vec![Value::Object(palette.into())].into(),
            )))),
        );
        overrides.insert(
            "styles",
            Value::Option(Some(Box::new(Value::List(
                vec![Value::Object(style.into())].into(),
            )))),
        );
        apply_theme_overrides(&mut theme, Some(&Value::Object(overrides.into()))).unwrap();
        resolve_style_colors(&mut theme).unwrap();
        let branch = &theme.styles["git.branch"];
        assert_eq!(branch.foreground.as_deref(), Some("magenta"));
        assert_eq!(branch.bold, Some(true));
        assert_eq!(branch.underline, Some(true));
        let dirty = &theme.styles["git.dirty"];
        assert_eq!(dirty.foreground.as_deref(), Some("magenta"));
        assert_eq!(dirty.italic, Some(true));
    }

    #[test]
    fn named_styles_reject_cycles_missing_palette_and_bad_colors() {
        let mut theme = NativePromptTheme::default();
        theme.styles.insert(
            "a".into(),
            NativePromptStyle {
                extends: Some("b".into()),
                ..Default::default()
            },
        );
        theme.styles.insert(
            "b".into(),
            NativePromptStyle {
                extends: Some("a".into()),
                ..Default::default()
            },
        );
        assert!(resolve_style_colors(&mut theme)
            .unwrap_err()
            .contains("cycle"));
        theme.styles.clear();
        theme.styles.insert(
            "a".into(),
            NativePromptStyle {
                foreground: Some("$missing".into()),
                ..Default::default()
            },
        );
        assert!(resolve_style_colors(&mut theme)
            .unwrap_err()
            .contains("missing palette"));
        theme.styles.get_mut("a").unwrap().foreground = Some("invalid-color".into());
        assert!(resolve_style_colors(&mut theme).is_err());
    }
}
