use indexmap::IndexMap;
use std::fmt;
use std::path::{Path, PathBuf};

use spar::{ConfigValue, SparError};

use crate::alias::AliasService;
use crate::environment::EnvironmentService;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptPathConfig {
    pub enabled: bool,
    pub parent_length: usize,
    pub max_last_length: usize,
    pub max_width: usize,
}

impl Default for PromptPathConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            parent_length: 2,
            max_last_length: 30,
            // Unbounded by default. The prompt uses the actual terminal width and
            // only applies maxWidth when the user explicitly configures one.
            max_width: usize::MAX,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptGitConfig {
    pub enabled: bool,
    pub show_branch: bool,
    pub show_ahead_behind: bool,
    pub show_staged: bool,
    pub show_modified: bool,
    pub show_untracked: bool,
    pub show_conflicts: bool,
}

impl Default for PromptGitConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            show_branch: true,
            show_ahead_behind: true,
            show_staged: true,
            show_modified: true,
            show_untracked: true,
            show_conflicts: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptTimeConfig {
    pub enabled: bool,
    pub format: String,
}

impl Default for PromptTimeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            format: "HH:mm:ss".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PromptBackend {
    Builtin,
    #[default]
    Native,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum V1SegmentKind {
    Path,
    Git,
    Project,
    Runtime,
    PackageVersion,
    Clock,
    Status,
    Duration,
    Literal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum V1ColorRole {
    Foreground,
    Muted,
    Accent,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum V1Alignment {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum V1PathFolding {
    None,
    Home,
    Middle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct V1PromptSegment {
    pub kind: V1SegmentKind,
    pub text: String,
    pub role: V1ColorRole,
    pub visible: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct V1PromptRow {
    pub segments: Vec<V1PromptSegment>,
    pub right_segments: Vec<V1PromptSegment>,
    pub alignment: V1Alignment,
    pub separator: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct V1PromptLayout {
    pub name: String,
    pub rows: Vec<V1PromptRow>,
    pub prompt_symbol: String,
    pub continuation_symbol: String,
    pub spacing: usize,
    pub path_folding: V1PathFolding,
    pub icons: bool,
    pub nerd_font: bool,
    pub glyph_width: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum V1DetectorRefresh {
    OnDirectoryChange,
    Periodic,
    Manual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct V1DetectorPolicy {
    pub enabled: bool,
    pub refresh: V1DetectorRefresh,
    pub timeout_ms: u64,
    pub cache_ttl_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct V1DetectorConfig {
    pub git: V1DetectorPolicy,
    pub project: V1DetectorPolicy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptConfig {
    pub v1_layout: Option<V1PromptLayout>,
    pub v1_detectors: Option<V1DetectorConfig>,
    pub backend: PromptBackend,
    pub native_factory: Option<String>,
    pub show_status: bool,
    pub show_duration: bool,
    pub duration_threshold_ms: u64,
    pub path: PromptPathConfig,
    pub git: PromptGitConfig,
    pub time: PromptTimeConfig,
    /// The right side of the first prompt line. Built from `prompt.right`, or
    /// from the legacy `showDuration`/`time` keys when `right` is absent.
    pub right: crate::prompt_config::RightPromptConfig,
}

impl Default for PromptConfig {
    fn default() -> Self {
        Self {
            v1_layout: None,
            v1_detectors: None,
            backend: PromptBackend::Native,
            native_factory: None,
            show_status: true,
            show_duration: true,
            duration_threshold_ms: 2_000,
            path: PromptPathConfig::default(),
            git: PromptGitConfig::default(),
            time: PromptTimeConfig::default(),
            right: crate::prompt_config::RightPromptConfig::legacy_default(true, true, "%H:%M:%S"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellSettings {
    pub confirm_multiline_paste: bool,
    pub confirm_all_paste: bool,
    pub syntax_highlighting: bool,
}

impl Default for ShellSettings {
    fn default() -> Self {
        Self {
            confirm_multiline_paste: true,
            confirm_all_paste: false,
            syntax_highlighting: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryConfig {
    pub path: Option<PathBuf>,
    pub enabled: bool,
    pub max_entries: usize,
    pub dedupe_consecutive: bool,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            path: None,
            enabled: true,
            max_entries: 10_000,
            dedupe_consecutive: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionConfig {
    pub enabled: bool,
    pub max_items: usize,
    pub match_mode: crate::MatchMode,
}

impl Default for CompletionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_items: 100,
            match_mode: crate::MatchMode::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvironmentVariableConfig {
    pub name: String,
    pub value: Option<String>,
    pub prepend: Vec<String>,
    pub append: Vec<String>,
}

impl EnvironmentVariableConfig {
    pub fn value(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: Some(value.into()),
            prepend: Vec::new(),
            append: Vec::new(),
        }
    }
}

/// One entry of `configuration.themes`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeKindConfig {
    pub name: String,
    pub description: Option<String>,
    pub layer: crate::ThemeLayer,
    /// Package module and export (`module#symbol`) loaded when selected.
    pub source: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SparshConfig {
    pub aliases: Vec<(String, Vec<String>)>,
    pub abbreviations: Vec<crate::Abbreviation>,
    pub environment: Vec<EnvironmentVariableConfig>,
    pub shell: ShellSettings,
    pub prompt: PromptConfig,
    pub history: HistoryConfig,
    pub completion: CompletionConfig,
    pub bookmark_completion: Option<bool>,
    pub theme: crate::ThemeLayer,
    pub theme_name: Option<String>,
    /// Named themes registered in `configuration.themes`.
    pub themes: Vec<ThemeKindConfig>,
    pub keybindings: Vec<crate::KeybindingConfig>,
    pub pager_keybindings: Vec<crate::PagerKeybindingConfig>,
    /// Problems found in the `prompt` section. They never fail the load: bad
    /// settings fall back to defaults and are reported to the user instead.
    pub prompt_issues: Vec<crate::prompt_config::PromptIssue>,
}

impl SparshConfig {
    pub fn validate(&self) -> Result<(), String> {
        let mut seen = std::collections::BTreeSet::new();
        for (index, theme) in self.themes.iter().enumerate() {
            let valid = !theme.name.is_empty()
                && theme.name.len() <= 64
                && theme
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
            if !valid {
                return Err(format!(
                    "config.themes[{index}].name must be 1-64 letters, digits, `-` or `_`"
                ));
            }
            if theme.name == "default" {
                return Err(format!("config.themes[{index}].name `default` is reserved"));
            }
            if !seen.insert(theme.name.clone()) {
                return Err(format!(
                    "config.themes[{index}].name `{}` is a duplicate",
                    theme.name
                ));
            }
        }
        let mut aliases = AliasService::new();
        aliases.define_many(&self.aliases)?;
        let mut names = std::collections::BTreeSet::new();
        for abbreviation in &self.abbreviations {
            crate::abbreviation::validate(abbreviation)?;
            if !names.insert(&abbreviation.name) {
                return Err(format!("duplicate abbreviation `{}`", abbreviation.name));
            }
        }

        let mut environment = EnvironmentService::from_pairs_for_validation();
        environment.ensure_many(
            &self
                .environment
                .iter()
                .map(|entry| entry.name.clone())
                .collect::<Vec<_>>(),
        )?;
        for entry in &self.environment {
            if matches!(
                entry.name.as_str(),
                "HOME" | "XDG_CONFIG_HOME" | "XDG_CACHE_HOME" | "XDG_STATE_HOME" | "XDG_DATA_HOME"
            ) {
                return Err(format!(
                    "config.environment cannot set `{}`: it selects Sparsh configuration, cache, state, or package roots; set it before starting Sparsh instead",
                    entry.name
                ));
            }
            let has_value = entry.value.is_some();
            let has_path_edits = !entry.prepend.is_empty() || !entry.append.is_empty();
            if !has_value && !has_path_edits {
                return Err(format!(
                    "environment variable `{}` requires value, prepend, or append",
                    entry.name
                ));
            }
            if has_value && has_path_edits {
                return Err(format!(
                    "environment variable `{}` cannot combine value with prepend/append",
                    entry.name
                ));
            }
            if has_path_edits && entry.name != "PATH" {
                return Err(format!(
                    "environment prepend/append is currently supported only for PATH, not `{}`",
                    entry.name
                ));
            }
        }

        if self.history.max_entries == 0 {
            return Err("history.maxEntries must be greater than zero".into());
        }
        if self.completion.max_items == 0 {
            return Err("completion.maxItems must be greater than zero".into());
        }
        crate::keybinding::validate_keybindings(&self.keybindings)?;
        crate::keybinding::validate_pager_keybindings(&self.pager_keybindings)?;
        Ok(())
    }
}

#[derive(Debug)]
pub enum ConfigLoadError {
    Io { path: PathBuf, message: String },
    Spar(Vec<SparError>),
    Invalid(String),
}

impl fmt::Display for ConfigLoadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, message } => {
                write!(formatter, "failed to read {}: {message}", path.display())
            }
            Self::Spar(errors) => {
                for (index, error) in errors.iter().enumerate() {
                    if index > 0 {
                        writeln!(formatter)?;
                    }
                    write!(formatter, "{error}")?;
                }
                Ok(())
            }
            Self::Invalid(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for ConfigLoadError {}

pub(crate) fn config_path(environment: &EnvironmentService) -> Option<PathBuf> {
    crate::config_home::entry_for(environment)
}

pub(crate) fn read_source(path: &Path) -> Result<String, ConfigLoadError> {
    match std::fs::read_to_string(path) {
        Ok(source) => Ok(source),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(ConfigLoadError::Io {
            path: path.to_path_buf(),
            message: error.to_string(),
        }),
    }
}

/// Evaluates the Sparsh configuration into a candidate session. `configure()`
/// returns a typed `ShellConfig`; older entry points remain migration inputs.
pub(crate) fn evaluate_source_in_session(
    session: &mut spar::Session,
    source: &str,
) -> Result<SparshConfig, ConfigLoadError> {
    if !source.trim().is_empty() {
        session.eval(source).map_err(ConfigLoadError::Spar)?;
    }

    let config = if session
        .function_names()
        .any(|name| name == "configure" || name == "configuration")
    {
        config_from_function(session)?
    } else if let Some(value) = session.value("configuration") {
        config_from_value(value).map_err(ConfigLoadError::Invalid)?
    } else {
        match session
            .construct_default("Config")
            .map_err(ConfigLoadError::Spar)?
        {
            Some(value) => config_from_value(&value).map_err(ConfigLoadError::Invalid)?,
            None => SparshConfig::default(),
        }
    };
    config.validate().map_err(ConfigLoadError::Invalid)?;
    Ok(config)
}

fn config_from_function(session: &spar::Session) -> Result<SparshConfig, ConfigLoadError> {
    let program = session.compile_committed().map_err(ConfigLoadError::Spar)?;
    let value = configuration_runtime_value(&program)?;
    config_from_runtime_value(value)
}

pub(crate) fn configuration_runtime_value(
    program: &std::sync::Arc<spar::CompiledProgram>,
) -> Result<spar::Value, ConfigLoadError> {
    let prepared = spar::PreparedRuntime::new(
        std::sync::Arc::clone(program),
        spar::RuntimeContext::for_base_dir(program.base_dir()),
    )
    .map_err(ConfigLoadError::Spar)?;
    let typed = program.function_entry("configure");
    let entry = typed
        .or_else(|| program.function_entry("configuration"))
        .ok_or_else(|| ConfigLoadError::Invalid("configure() is unavailable".into()))?;
    let value = prepared
        .call(
            spar::Value::Function(entry),
            vec![],
            spar::RuntimeContext::for_base_dir(program.base_dir()),
        )
        .map_err(ConfigLoadError::Spar)?;
    if typed.is_some() {
        if !matches!(&value, spar::Value::Nominal(nominal)
            if (nominal.identity.name == "ShellConfig" || nominal.identity.name == "SparshConfig")
                && matches!(nominal.kind, spar::evaluator::NominalKind::Struct))
        {
            return Err(ConfigLoadError::Invalid(
                "configure() must return ShellConfig".into(),
            ));
        }
        if let Some(wire) = program.function_entry("sparshConfigWire")
            .filter(|_| matches!(&value, spar::Value::Nominal(nominal) if nominal.identity.name == "SparshConfig"))
        {
            return prepared
                .call(
                    spar::Value::Function(wire),
                    vec![value],
                    spar::RuntimeContext::for_base_dir(program.base_dir()),
                )
                .map_err(ConfigLoadError::Spar);
        }
    }
    Ok(value)
}

pub(crate) fn config_from_runtime_value(
    value: spar::Value,
) -> Result<SparshConfig, ConfigLoadError> {
    if matches!(&value, spar::Value::Nominal(nominal) if nominal.identity.name == "ShellConfig") {
        return config_from_shell_value(value);
    }
    let mut root = match value {
        spar::Value::Object(root) => root,
        spar::Value::Nominal(nominal)
            if nominal.identity.name == "SparshConfig"
                && matches!(nominal.kind, spar::evaluator::NominalKind::Struct) =>
        {
            let spar::Value::Object(root) = &nominal.value else {
                return Err(ConfigLoadError::Invalid(
                    "configure() must return SparshConfig".into(),
                ));
            };
            root.clone()
        }
        _ => {
            return Err(ConfigLoadError::Invalid(
                "configure() must return SparshConfig".into(),
            ));
        }
    };
    let prompt = root.remove("prompt");
    let static_value = spar::Value::Object(root)
        .try_into_config(&spar::Span::dummy())
        .map_err(|error| ConfigLoadError::Spar(vec![error]))?;
    let mut config = config_from_value(&static_value).map_err(ConfigLoadError::Invalid)?;
    if let Some(spar::Value::Option(Some(prompt))) = prompt {
        let prompt = match *prompt {
            spar::Value::Nominal(nominal)
                if matches!(nominal.kind, spar::evaluator::NominalKind::Struct) =>
            {
                nominal.value.clone()
            }
            prompt => prompt,
        };
        if let spar::Value::Object(fields) = prompt {
            if let Some(settings) = fields.get("settings") {
                let static_settings = settings
                    .clone()
                    .try_into_config(&spar::Span::dummy())
                    .map_err(|error| ConfigLoadError::Spar(vec![error]))?;
                let (parsed, issues) =
                    crate::prompt_config::parse_prompt(&normalize_optional_config(static_settings));
                config.prompt = parsed;
                config.prompt_issues = issues;
            }
        }
    }
    config.validate().map_err(ConfigLoadError::Invalid)?;
    Ok(config)
}

fn config_from_shell_value(value: spar::Value) -> Result<SparshConfig, ConfigLoadError> {
    let value = value
        .try_into_config(&spar::Span::dummy())
        .map(normalize_optional_config)
        .map_err(|error| ConfigLoadError::Spar(vec![error]))?;
    let root = expect_section(&value, "config").map_err(ConfigLoadError::Invalid)?;
    ensure_allowed_fields(
        root,
        "config",
        &["prompt", "theme", "detectors", "settings"],
    )
    .map_err(ConfigLoadError::Invalid)?;
    let mut config = SparshConfig::default();
    config.prompt.backend = PromptBackend::Builtin;
    config.prompt.v1_layout = Some(
        parse_v1_prompt(required(root, "prompt", "config").map_err(ConfigLoadError::Invalid)?)
            .map_err(ConfigLoadError::Invalid)?,
    );
    let prompt = expect_section(
        required(root, "prompt", "config").map_err(ConfigLoadError::Invalid)?,
        "config.prompt",
    )
    .map_err(ConfigLoadError::Invalid)?;
    config.prompt.show_status = prompt
        .get("showStatus")
        .map(|value| expect_bool(value, "config.prompt.showStatus"))
        .transpose()
        .map_err(ConfigLoadError::Invalid)?
        .unwrap_or(true);
    config.prompt.show_duration = prompt
        .get("showDuration")
        .map(|value| expect_bool(value, "config.prompt.showDuration"))
        .transpose()
        .map_err(ConfigLoadError::Invalid)?
        .unwrap_or(true);
    config.prompt.duration_threshold_ms = prompt
        .get("durationThresholdMs")
        .map(|value| expect_int(value, "config.prompt.durationThresholdMs"))
        .transpose()
        .map_err(ConfigLoadError::Invalid)?
        .unwrap_or(2000)
        .try_into()
        .map_err(|_| {
            ConfigLoadError::Invalid("config.prompt.durationThresholdMs must be nonnegative".into())
        })?;
    let detectors = parse_v1_detectors(
        required(root, "detectors", "config").map_err(ConfigLoadError::Invalid)?,
    )
    .map_err(ConfigLoadError::Invalid)?;
    config.prompt.git.enabled = detectors.git.enabled;
    config.prompt.v1_detectors = Some(detectors);
    let settings = expect_section(
        required(root, "settings", "config").map_err(ConfigLoadError::Invalid)?,
        "config.settings",
    )
    .map_err(ConfigLoadError::Invalid)?;
    ensure_allowed_fields(
        settings,
        "config.settings",
        &[
            "aliases",
            "abbreviations",
            "environment",
            "keybindings",
            "editor",
            "history",
            "completion",
            "navigation",
            "pastePolicy",
        ],
    )
    .map_err(ConfigLoadError::Invalid)?;
    if let Some(value) = settings.get("aliases") {
        config.aliases = expect_list(value, "config.settings.aliases")
            .and_then(|entries| {
                entries
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| {
                        let path = format!("config.settings.aliases[{index}]");
                        let entry = expect_section(entry, &path)?;
                        ensure_allowed_fields(entry, &path, &["name", "command", "args"])?;
                        let name = expect_string(
                            required(entry, "name", &path)?,
                            &format!("{path}.name"),
                        )?;
                        let command = expect_string(
                            required(entry, "command", &path)?,
                            &format!("{path}.command"),
                        )?;
                        let mut words = vec![command];
                        if let Some(args) = entry.get("args") {
                            words.extend(string_list(args, &format!("{path}.args"))?);
                        }
                        Ok((name, words))
                    })
                    .collect()
            })
            .map_err(ConfigLoadError::Invalid)?;
    }
    if let Some(value) = settings.get("abbreviations") {
        config.abbreviations = expect_list(value, "config.settings.abbreviations")
            .and_then(|entries| {
                entries
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| {
                        let path = format!("config.settings.abbreviations[{index}]");
                        let entry = expect_section(entry, &path)?;
                        ensure_allowed_fields(
                            entry,
                            &path,
                            &["trigger", "expansion", "anywhere", "command"],
                        )?;
                        Ok(crate::Abbreviation {
                            name: expect_string(
                                required(entry, "trigger", &path)?,
                                &format!("{path}.trigger"),
                            )?,
                            expansion: expect_string(
                                required(entry, "expansion", &path)?,
                                &format!("{path}.expansion"),
                            )?,
                            anywhere: entry
                                .get("anywhere")
                                .map(|value| expect_bool(value, &format!("{path}.anywhere")))
                                .transpose()?
                                .unwrap_or(false),
                            command: entry
                                .get("command")
                                .map(|value| expect_string(value, &format!("{path}.command")))
                                .transpose()?,
                        })
                    })
                    .collect()
            })
            .map_err(ConfigLoadError::Invalid)?;
    }
    if let Some(value) = settings.get("environment") {
        config.environment = expect_list(value, "config.settings.environment")
            .and_then(|entries| {
                entries
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| {
                        let path = format!("config.settings.environment[{index}]");
                        let entry = expect_section(entry, &path)?;
                        ensure_allowed_fields(entry, &path, &["name", "value"])?;
                        Ok(EnvironmentVariableConfig::value(
                            expect_string(
                                required(entry, "name", &path)?,
                                &format!("{path}.name"),
                            )?,
                            expect_string(
                                required(entry, "value", &path)?,
                                &format!("{path}.value"),
                            )?,
                        ))
                    })
                    .collect()
            })
            .map_err(ConfigLoadError::Invalid)?;
    }
    parse_v1_settings(settings, &mut config).map_err(ConfigLoadError::Invalid)?;
    if let Some(value) = root.get("theme") {
        config.theme_name = expect_section(value, "config.theme")
            .map_err(ConfigLoadError::Invalid)?
            .get("name")
            .map(|name| expect_string(name, "config.theme.name"))
            .transpose()
            .map_err(ConfigLoadError::Invalid)?;
        config.theme = theme_from_shell_value(value).map_err(ConfigLoadError::Invalid)?;
    }
    config.validate().map_err(ConfigLoadError::Invalid)?;
    Ok(config)
}

fn parse_v1_settings(
    settings: &IndexMap<String, ConfigValue>,
    config: &mut SparshConfig,
) -> Result<(), String> {
    if let Some(value) = settings.get("keybindings") {
        config.keybindings = expect_list(value, "config.settings.keybindings")?
            .iter()
            .enumerate()
            .map(|(index, binding)| {
                let path = format!("config.settings.keybindings[{index}]");
                let binding = expect_section(binding, &path)?;
                ensure_allowed_fields(binding, &path, &["chord", "action"])?;
                let chord_path = format!("{path}.chord");
                let chord = expect_section(required(binding, "chord", &path)?, &chord_path)?;
                ensure_allowed_fields(
                    chord,
                    &chord_path,
                    &["key", "character", "ctrl", "alt", "shift"],
                )?;
                let key_name = expect_string(
                    required(chord, "key", &chord_path)?,
                    &format!("{chord_path}.key"),
                )?;
                let character = expect_string(
                    required(chord, "character", &chord_path)?,
                    &format!("{chord_path}.character"),
                )?;
                let key = match key_name.as_str() {
                    "Character" => {
                        let mut chars = character.chars();
                        match (chars.next(), chars.next()) {
                            (Some(c), None) if !c.is_control() => {
                                crate::keybinding::KeybindingKey::Char(c)
                            }
                            _ => {
                                return Err(format!(
                                    "{chord_path}.character must be one printable character"
                                ))
                            }
                        }
                    }
                    name => {
                        if !character.is_empty() {
                            return Err(format!(
                                "{chord_path}.character is only valid when key is Character"
                            ));
                        }
                        match name {
                            "Enter" => crate::keybinding::KeybindingKey::Enter,
                            "Tab" => crate::keybinding::KeybindingKey::Tab,
                            "Backspace" => crate::keybinding::KeybindingKey::Backspace,
                            "Escape" => crate::keybinding::KeybindingKey::Esc,
                            "Up" => crate::keybinding::KeybindingKey::Up,
                            "Down" => crate::keybinding::KeybindingKey::Down,
                            "Left" => crate::keybinding::KeybindingKey::Left,
                            "Right" => crate::keybinding::KeybindingKey::Right,
                            other => {
                                return Err(format!(
                                    "{chord_path}.key has unsupported value `{other}`"
                                ))
                            }
                        }
                    }
                };
                let control = expect_bool(
                    required(chord, "ctrl", &chord_path)?,
                    &format!("{chord_path}.ctrl"),
                )?;
                let alt = expect_bool(
                    required(chord, "alt", &chord_path)?,
                    &format!("{chord_path}.alt"),
                )?;
                let shift = expect_bool(
                    required(chord, "shift", &chord_path)?,
                    &format!("{chord_path}.shift"),
                )?;
                let key = if shift && key == crate::keybinding::KeybindingKey::Tab {
                    crate::keybinding::KeybindingKey::BackTab
                } else {
                    key
                };
                let chord = crate::KeyChord {
                    control,
                    alt,
                    shift,
                    key,
                };
                if (control
                    && !alt
                    && !shift
                    && matches!(key, crate::keybinding::KeybindingKey::Char('c' | 'd')))
                    || (!control
                        && !alt
                        && !shift
                        && key == crate::keybinding::KeybindingKey::Enter)
                {
                    return Err(format!(
                        "{path}.chord `{chord}` is reserved for an essential terminal control"
                    ));
                }
                let action_name = expect_string(
                    required(binding, "action", &path)?,
                    &format!("{path}.action"),
                )?;
                let action = match action_name.as_str() {
                    "AcceptLine" => crate::KeybindingAction::Submit,
                    "Complete" => crate::KeybindingAction::Completion,
                    "DeleteBackward" => crate::KeybindingAction::DeleteBackward,
                    "HistoryPrevious" => crate::KeybindingAction::PreviousHistory,
                    "HistoryNext" => crate::KeybindingAction::NextHistory,
                    "MoveLeft" => crate::KeybindingAction::Left,
                    "MoveRight" => crate::KeybindingAction::Right,
                    other => return Err(format!("{path}.action has unsupported value `{other}`")),
                };
                Ok(crate::KeybindingConfig { chord, action })
            })
            .collect::<Result<Vec<_>, String>>()?;
    }
    if let Some(value) = settings.get("editor") {
        let path = "config.settings.editor";
        let editor = expect_section(value, path)?;
        ensure_allowed_fields(editor, path, &["syntaxHighlighting"])?;
        config.shell.syntax_highlighting = expect_bool(
            required(editor, "syntaxHighlighting", path)?,
            "config.settings.editor.syntaxHighlighting",
        )?;
    }
    if let Some(value) = settings.get("history") {
        let path = "config.settings.history";
        let history = expect_section(value, path)?;
        ensure_allowed_fields(history, path, &["enabled", "maxEntries"])?;
        config.history.enabled = expect_bool(
            required(history, "enabled", path)?,
            "config.settings.history.enabled",
        )?;
        let entries = expect_int(
            required(history, "maxEntries", path)?,
            "config.settings.history.maxEntries",
        )?;
        config.history.max_entries = usize::try_from(entries)
            .ok()
            .filter(|value| *value > 0 && *value <= 1_000_000)
            .ok_or_else(|| {
                "config.settings.history.maxEntries must be between 1 and 1000000".to_string()
            })?;
    }
    if let Some(value) = settings.get("completion") {
        let path = "config.settings.completion";
        let completion = expect_section(value, path)?;
        ensure_allowed_fields(completion, path, &["enabled", "maxItems"])?;
        config.completion.enabled = expect_bool(
            required(completion, "enabled", path)?,
            "config.settings.completion.enabled",
        )?;
        let max_items = expect_int(
            required(completion, "maxItems", path)?,
            "config.settings.completion.maxItems",
        )?;
        config.completion.max_items = usize::try_from(max_items)
            .ok()
            .filter(|value| *value > 0 && *value <= 1000)
            .ok_or_else(|| {
                "config.settings.completion.maxItems must be between 1 and 1000".to_string()
            })?;
    }
    if let Some(value) = settings.get("navigation") {
        let path = "config.settings.navigation";
        let navigation = expect_section(value, path)?;
        ensure_allowed_fields(navigation, path, &["bookmarkCompletion"])?;
        config.bookmark_completion = Some(expect_bool(
            required(navigation, "bookmarkCompletion", path)?,
            "config.settings.navigation.bookmarkCompletion",
        )?);
    }
    if let Some(value) = settings.get("pastePolicy") {
        match expect_string(value, "config.settings.pastePolicy")?.as_str() {
            "ConfirmMultiline" => {
                config.shell.confirm_multiline_paste = true;
                config.shell.confirm_all_paste = false;
            }
            "AlwaysConfirm" => {
                config.shell.confirm_multiline_paste = true;
                config.shell.confirm_all_paste = true;
            }
            "NeverConfirm" => {
                config.shell.confirm_multiline_paste = false;
                config.shell.confirm_all_paste = false;
            }
            other => {
                return Err(format!(
                    "config.settings.pastePolicy has unsupported value `{other}`"
                ))
            }
        }
    }
    Ok(())
}

fn parse_v1_prompt(value: &ConfigValue) -> Result<V1PromptLayout, String> {
    let prompt = expect_section(value, "config.prompt")?;
    ensure_allowed_fields(
        prompt,
        "config.prompt",
        &[
            "layout",
            "transient",
            "showStatus",
            "showDuration",
            "durationThresholdMs",
        ],
    )?;
    if expect_bool(
        required(prompt, "transient", "config.prompt")?,
        "config.prompt.transient",
    )? {
        return Err("config.prompt.transient=true is not supported by this shell".into());
    }
    let layout = expect_section(
        required(prompt, "layout", "config.prompt")?,
        "config.prompt.layout",
    )?;
    ensure_allowed_fields(
        layout,
        "config.prompt.layout",
        &[
            "name",
            "rows",
            "promptSymbol",
            "continuationSymbol",
            "spacing",
            "pathFolding",
            "icons",
            "nerdFont",
            "glyphWidth",
        ],
    )?;
    let symbol = expect_string(
        required(layout, "promptSymbol", "config.prompt.layout")?,
        "config.prompt.layout.promptSymbol",
    )?;
    let continuation = expect_string(
        required(layout, "continuationSymbol", "config.prompt.layout")?,
        "config.prompt.layout.continuationSymbol",
    )?;
    safe_prompt_text(&symbol, "config.prompt.layout.promptSymbol")?;
    safe_prompt_text(&continuation, "config.prompt.layout.continuationSymbol")?;
    if symbol.is_empty() || symbol.chars().count() > 16 {
        return Err("config.prompt.layout.promptSymbol must have 1–16 characters".into());
    }
    if continuation.is_empty() || continuation.chars().count() > 16 {
        return Err("config.prompt.layout.continuationSymbol must have 1–16 characters".into());
    }
    let spacing = expect_int(
        required(layout, "spacing", "config.prompt.layout")?,
        "config.prompt.layout.spacing",
    )?;
    let spacing = usize::try_from(spacing)
        .ok()
        .filter(|value| *value <= 2)
        .ok_or_else(|| "config.prompt.layout.spacing must be between 0 and 2".to_string())?;
    let path_folding = match expect_string(
        required(layout, "pathFolding", "config.prompt.layout")?,
        "config.prompt.layout.pathFolding",
    )?
    .as_str()
    {
        "None" => V1PathFolding::None,
        "Home" => V1PathFolding::Home,
        "Middle" => V1PathFolding::Middle,
        other => return Err(format!("unsupported path folding `{other}`")),
    };
    let rows = expect_list(
        required(layout, "rows", "config.prompt.layout")?,
        "config.prompt.layout.rows",
    )?;
    if rows.is_empty() || rows.len() > 8 {
        return Err("config.prompt.layout.rows must contain 1–8 rows".into());
    }
    let rows = rows
        .iter()
        .enumerate()
        .map(|(row_index, row)| {
            let path = format!("config.prompt.layout.rows[{row_index}]");
            let row = expect_section(row, &path)?;
            ensure_allowed_fields(
                row,
                &path,
                &["segments", "rightSegments", "alignment", "separator"],
            )?;
            let separator = expect_string(
                required(row, "separator", &path)?,
                &format!("{path}.separator"),
            )?;
            safe_prompt_text(&separator, &format!("{path}.separator"))?;
            let alignment = match expect_string(
                required(row, "alignment", &path)?,
                &format!("{path}.alignment"),
            )?
            .as_str()
            {
                "Left" => V1Alignment::Left,
                "Right" => V1Alignment::Right,
                other => return Err(format!("{path}.alignment has unsupported value `{other}`")),
            };
            let parse_segments = |field: &str| -> Result<Vec<V1PromptSegment>, String> {
                if field == "rightSegments" && !row.contains_key(field) {
                    return Ok(Vec::new());
                }
                let values = expect_list(required(row, field, &path)?, &format!("{path}.{field}"))?;
                if values.len() > 32 || (field == "segments" && values.is_empty()) {
                    return Err(format!("{path}.{field} must contain 1–32 segments"));
                }
                values
                    .iter()
                    .enumerate()
                    .map(|(index, value)| {
                        let path = format!("{path}.{field}[{index}]");
                        let segment = expect_section(value, &path)?;
                        ensure_allowed_fields(
                            segment,
                            &path,
                            &["kind", "text", "role", "visible"],
                        )?;
                        let kind = match expect_string(
                            required(segment, "kind", &path)?,
                            &format!("{path}.kind"),
                        )?
                        .as_str()
                        {
                            "Path" => V1SegmentKind::Path,
                            "Git" => V1SegmentKind::Git,
                            "Project" => V1SegmentKind::Project,
                            "Runtime" => V1SegmentKind::Runtime,
                            "PackageVersion" => V1SegmentKind::PackageVersion,
                            "Clock" => V1SegmentKind::Clock,
                            "Status" => V1SegmentKind::Status,
                            "Duration" => V1SegmentKind::Duration,
                            "Literal" => V1SegmentKind::Literal,
                            other => {
                                return Err(format!("{path}.kind has unsupported value `{other}`"))
                            }
                        };
                        let role = match expect_string(
                            required(segment, "role", &path)?,
                            &format!("{path}.role"),
                        )?
                        .as_str()
                        {
                            "Foreground" => V1ColorRole::Foreground,
                            "Muted" => V1ColorRole::Muted,
                            "Accent" => V1ColorRole::Accent,
                            "Success" => V1ColorRole::Success,
                            "Warning" => V1ColorRole::Warning,
                            "Error" => V1ColorRole::Error,
                            other => {
                                return Err(format!("{path}.role has unsupported value `{other}`"))
                            }
                        };
                        let text = expect_string(
                            required(segment, "text", &path)?,
                            &format!("{path}.text"),
                        )?;
                        safe_prompt_text(&text, &format!("{path}.text"))?;
                        Ok(V1PromptSegment {
                            kind,
                            text,
                            role,
                            visible: expect_bool(
                                required(segment, "visible", &path)?,
                                &format!("{path}.visible"),
                            )?,
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()
            };
            let segments = parse_segments("segments")?;
            let right_segments = parse_segments("rightSegments")?;
            Ok(V1PromptRow {
                segments,
                right_segments,
                alignment,
                separator,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(V1PromptLayout {
        name: layout
            .get("name")
            .map(|value| expect_string(value, "config.prompt.layout.name"))
            .transpose()?
            .unwrap_or_else(|| "custom".to_string()),
        rows,
        prompt_symbol: symbol,
        continuation_symbol: continuation,
        spacing,
        path_folding,
        icons: layout
            .get("icons")
            .map(|value| expect_bool(value, "config.prompt.layout.icons"))
            .transpose()?
            .unwrap_or(false),
        nerd_font: layout
            .get("nerdFont")
            .map(|value| expect_bool(value, "config.prompt.layout.nerdFont"))
            .transpose()?
            .unwrap_or(true),
        glyph_width: match layout
            .get("glyphWidth")
            .map(|value| expect_int(value, "config.prompt.layout.glyphWidth"))
            .transpose()?
            .unwrap_or(1)
        {
            1 => 1,
            2 => 2,
            _ => return Err("config.prompt.layout.glyphWidth must be 1 or 2".into()),
        },
    })
}

fn parse_v1_detectors(value: &ConfigValue) -> Result<V1DetectorConfig, String> {
    let detectors = expect_section(value, "config.detectors")?;
    ensure_allowed_fields(detectors, "config.detectors", &["git", "project"])?;
    let policy = |name: &str| -> Result<V1DetectorPolicy, String> {
        let path = format!("config.detectors.{name}");
        let section = expect_section(required(detectors, name, "config.detectors")?, &path)?;
        ensure_allowed_fields(
            section,
            &path,
            &["enabled", "refresh", "timeoutMs", "cacheTtlMs"],
        )?;
        let refresh = match expect_string(
            required(section, "refresh", &path)?,
            &format!("{path}.refresh"),
        )?
        .as_str()
        {
            "OnDirectoryChange" => V1DetectorRefresh::OnDirectoryChange,
            "Periodic" => V1DetectorRefresh::Periodic,
            "Manual" => V1DetectorRefresh::Manual,
            other => return Err(format!("{path}.refresh has unsupported value `{other}`")),
        };
        let bounded = |field: &str, min: i64, max: i64| -> Result<u64, String> {
            let field_path = format!("{path}.{field}");
            let value = expect_int(required(section, field, &path)?, &field_path)?;
            if !(min..=max).contains(&value) {
                return Err(format!("{field_path} must be between {min} and {max}"));
            }
            Ok(value as u64)
        };
        Ok(V1DetectorPolicy {
            enabled: expect_bool(
                required(section, "enabled", &path)?,
                &format!("{path}.enabled"),
            )?,
            refresh,
            timeout_ms: bounded("timeoutMs", 1, 10_000)?,
            cache_ttl_ms: bounded("cacheTtlMs", 0, 60_000)?,
        })
    };
    Ok(V1DetectorConfig {
        git: policy("git")?,
        project: policy("project")?,
    })
}

fn safe_prompt_text(value: &str, path: &str) -> Result<(), String> {
    if value.chars().any(char::is_control) {
        return Err(format!("{path} must not contain control characters"));
    }
    if value.chars().count() > 256 {
        return Err(format!("{path} must be at most 256 characters"));
    }
    Ok(())
}

fn theme_from_shell_value(value: &ConfigValue) -> Result<crate::ThemeLayer, String> {
    use crate::{PaletteKey, ThemeColor, ThemeRole, ThemeStyleSpec};

    let theme = expect_section(value, "config.theme")?;
    ensure_allowed_fields(
        theme,
        "config.theme",
        &["name", "prompt", "shell", "syntax", "completion"],
    )?;
    let mut layer = crate::ThemeLayer::default();
    let prompt = expect_section(
        required(theme, "prompt", "config.theme")?,
        "config.theme.prompt",
    )?;
    ensure_allowed_fields(
        prompt,
        "config.theme.prompt",
        &[
            "foreground",
            "muted",
            "accent",
            "success",
            "warning",
            "error",
        ],
    )?;
    for (name, role) in [
        ("foreground", ThemeRole::Cwd),
        ("muted", ThemeRole::Secondary),
        ("accent", ThemeRole::GitBranch),
        ("success", ThemeRole::Success),
        ("warning", ThemeRole::Warning),
        ("error", ThemeRole::Failure),
    ] {
        layer.roles.insert(
            role,
            ThemeStyleSpec {
                foreground: Some(ThemeColor::Literal(shell_color(
                    required(prompt, name, "config.theme.prompt")?,
                    &format!("config.theme.prompt.{name}"),
                )?)),
                ..ThemeStyleSpec::default()
            },
        );
    }
    layer.roles.insert(
        ThemeRole::PromptMarker,
        ThemeStyleSpec {
            foreground: Some(ThemeColor::Literal(shell_color(
                required(prompt, "accent", "config.theme.prompt")?,
                "config.theme.prompt.accent",
            )?)),
            ..ThemeStyleSpec::default()
        },
    );
    let shell = expect_section(
        required(theme, "shell", "config.theme")?,
        "config.theme.shell",
    )?;
    ensure_allowed_fields(shell, "config.theme.shell", &["foreground", "accent"])?;
    layer.palette.insert(
        PaletteKey::Text,
        shell_color(
            required(shell, "foreground", "config.theme.shell")?,
            "config.theme.shell.foreground",
        )?,
    );
    layer.palette.insert(
        PaletteKey::Accent,
        shell_color(
            required(shell, "accent", "config.theme.shell")?,
            "config.theme.shell.accent",
        )?,
    );
    layer.palette.insert(
        PaletteKey::Muted,
        shell_color(
            required(prompt, "muted", "config.theme.prompt")?,
            "config.theme.prompt.muted",
        )?,
    );
    let syntax = expect_section(
        required(theme, "syntax", "config.theme")?,
        "config.theme.syntax",
    )?;
    ensure_allowed_fields(
        syntax,
        "config.theme.syntax",
        &["command", "stringLiteral", "error"],
    )?;
    for (name, role) in [
        ("command", ThemeRole::ExternalCommand),
        ("stringLiteral", ThemeRole::QuotedString),
        ("error", ThemeRole::Error),
    ] {
        layer.roles.insert(
            role,
            ThemeStyleSpec {
                foreground: Some(ThemeColor::Literal(shell_color(
                    required(syntax, name, "config.theme.syntax")?,
                    &format!("config.theme.syntax.{name}"),
                )?)),
                ..ThemeStyleSpec::default()
            },
        );
    }
    let completion = expect_section(
        required(theme, "completion", "config.theme")?,
        "config.theme.completion",
    )?;
    ensure_allowed_fields(
        completion,
        "config.theme.completion",
        &["selected", "matched", "description"],
    )?;
    for (name, role) in [
        ("selected", ThemeRole::MenuSelected),
        ("matched", ThemeRole::MenuMatch),
        ("description", ThemeRole::MenuDetail),
    ] {
        layer.roles.insert(
            role,
            ThemeStyleSpec {
                foreground: Some(ThemeColor::Literal(shell_color(
                    required(completion, name, "config.theme.completion")?,
                    &format!("config.theme.completion.{name}"),
                )?)),
                ..ThemeStyleSpec::default()
            },
        );
    }
    // ShellConfig() should leave the existing theme stack untouched.
    let default_roles = [
        (ThemeRole::Cwd, (225, 230, 235)),
        (ThemeRole::Secondary, (125, 135, 145)),
        (ThemeRole::GitBranch, (90, 180, 245)),
        (ThemeRole::PromptMarker, (90, 180, 245)),
        (ThemeRole::Success, (105, 200, 130)),
        (ThemeRole::Warning, (240, 195, 85)),
        (ThemeRole::Failure, (235, 105, 105)),
        (ThemeRole::ExternalCommand, (105, 200, 130)),
        (ThemeRole::QuotedString, (240, 195, 85)),
        (ThemeRole::Error, (235, 105, 105)),
        (ThemeRole::MenuSelected, (90, 180, 245)),
        (ThemeRole::MenuMatch, (240, 195, 85)),
        (ThemeRole::MenuDetail, (125, 135, 145)),
    ];
    let default_palette = [
        (PaletteKey::Text, (225, 230, 235)),
        (PaletteKey::Accent, (90, 180, 245)),
        (PaletteKey::Muted, (125, 135, 145)),
    ];
    let role_matches = |role, (red, green, blue)| {
        layer.roles.get(&role).and_then(|style| style.foreground)
            == Some(ThemeColor::Literal(crate::ColorSpec::Rgb(red, green, blue)))
    };
    let palette_matches = |key, (red, green, blue)| {
        layer.palette.get(&key) == Some(&crate::ColorSpec::Rgb(red, green, blue))
    };
    if layer.roles.len() == default_roles.len()
        && layer.palette.len() == default_palette.len()
        && default_roles
            .into_iter()
            .all(|(role, color)| role_matches(role, color))
        && default_palette
            .into_iter()
            .all(|(key, color)| palette_matches(key, color))
    {
        return Ok(crate::ThemeLayer::default());
    }
    for (key, field) in [
        (PaletteKey::Success, "success"),
        (PaletteKey::Warning, "warning"),
        (PaletteKey::Error, "error"),
    ] {
        layer.palette.insert(
            key,
            shell_color(
                required(prompt, field, "config.theme.prompt")?,
                &format!("config.theme.prompt.{field}"),
            )?,
        );
    }
    for role in ThemeRole::ALL {
        if layer.roles.contains_key(role) {
            continue;
        }
        let palette = match role {
            ThemeRole::GitClean
            | ThemeRole::GitStaged
            | ThemeRole::Builtin
            | ThemeRole::Function
            | ThemeRole::ProjectNode
            | ThemeRole::ProjectGo
            | ThemeRole::FileExecutable
            | ThemeRole::DataBool
            | ThemeRole::HelpExample
            | ThemeRole::CompletionCommand => PaletteKey::Success,
            ThemeRole::GitDirty
            | ThemeRole::GitModified
            | ThemeRole::GitUntracked
            | ThemeRole::GitAhead
            | ThemeRole::Option
            | ThemeRole::Operator
            | ThemeRole::DataNumber
            | ThemeRole::HelpOption
            | ThemeRole::FileSymlink
            | ThemeRole::PagerSearch => PaletteKey::Warning,
            ThemeRole::GitConflict
            | ThemeRole::UnknownCommand
            | ThemeRole::DataNull
            | ThemeRole::FileSpecial => PaletteKey::Error,
            ThemeRole::Secondary
            | ThemeRole::Comment
            | ThemeRole::DataPunct
            | ThemeRole::TableBorder
            | ThemeRole::MenuBorder
            | ThemeRole::MenuFooter
            | ThemeRole::MenuCount
            | ThemeRole::HintHistory
            | ThemeRole::HintSignature
            | ThemeRole::MenuDetail => PaletteKey::Muted,
            ThemeRole::Argument
            | ThemeRole::HelpBody
            | ThemeRole::MenuText
            | ThemeRole::EditorPosition => PaletteKey::Text,
            _ => PaletteKey::Accent,
        };
        layer.roles.insert(
            *role,
            ThemeStyleSpec {
                foreground: Some(ThemeColor::Palette(palette)),
                ..ThemeStyleSpec::default()
            },
        );
    }
    Ok(layer)
}

fn shell_color(value: &ConfigValue, path: &str) -> Result<crate::ColorSpec, String> {
    let color = expect_section(value, path)?;
    ensure_allowed_fields(color, path, &["red", "green", "blue"])?;
    let channel = |name| -> Result<u8, String> {
        let value = expect_int(required(color, name, path)?, &format!("{path}.{name}"))?;
        u8::try_from(value).map_err(|_| format!("{path}.{name} must be between 0 and 255"))
    };
    Ok(crate::ColorSpec::Rgb(
        channel("red")?,
        channel("green")?,
        channel("blue")?,
    ))
}

#[cfg(test)]
#[test]
fn shell_config_package_loads_defaults_and_typed_settings() {
    let root = crate::config_package::package_root().unwrap();
    let mut session = spar::Engine::default()
        .with_bundled_package_root("sparsh", root.clone())
        .unwrap()
        .session();
    let config = evaluate_source_in_session(
        &mut session,
        r##"
use pkg sparsh::{ ShellConfig, ShellSettings, Alias, Abbreviation, EnvironmentVariable, PastePolicy, Theme, Color };
fn configure() -> ShellConfig {
    return ShellConfig(theme: Theme().withAccent(accent: Color.fromHex(value: "#aabbcc").unwrap()), settings: ShellSettings(
        aliases: [Alias(name: "ll", command: "ls", args: ["-l"])],
        abbreviations: [Abbreviation(trigger: "gco", expansion: "git checkout", anywhere: true, command: some<string>(value: "git"))],
        environment: [EnvironmentVariable(name: "EDITOR", value: "vi")],
        pastePolicy: PastePolicy::NeverConfirm
    ));
};
"##,
    )
    .unwrap();
    assert_eq!(
        config.aliases,
        vec![("ll".into(), vec!["ls".into(), "-l".into()])]
    );
    assert_eq!(config.abbreviations[0].name, "gco");
    assert!(config.abbreviations[0].anywhere);
    assert_eq!(config.abbreviations[0].command.as_deref(), Some("git"));
    assert_eq!(config.environment[0].value.as_deref(), Some("vi"));
    assert!(!config.shell.confirm_multiline_paste);
    assert_eq!(
        config.theme.palette[&crate::PaletteKey::Accent],
        crate::ColorSpec::Rgb(0xaa, 0xbb, 0xcc)
    );
}

#[cfg(test)]
#[test]
fn built_in_v1_themes_cover_every_shell_ui_role() {
    let root = crate::config_package::package_root().unwrap();
    for name in ["graphite", "ocean", "ember", "daylight"] {
        let mut session = spar::Engine::default()
            .with_bundled_package_root("sparsh", root.clone())
            .unwrap()
            .session();
        let source = format!(
            "use pkg sparsh::{{ ShellConfig, PromptConfig, PromptLayout, Theme }}; \
             fn configure() -> ShellConfig {{ return ShellConfig.default()\
             .withPrompt(prompt: PromptConfig(layout: PromptLayout.jetpack()))\
             .withTheme(theme: Theme.{name}()); }};"
        );
        let config = evaluate_source_in_session(&mut session, &source).unwrap();
        assert_eq!(config.theme_name.as_deref(), Some(name));
        for role in crate::ThemeRole::ALL {
            assert!(
                config.theme.roles.contains_key(role),
                "{name} lacks {role:?}"
            );
        }
    }
}

#[cfg(test)]
#[test]
fn shell_config_layout_and_detector_policy_are_decoded_and_validated() {
    let root = crate::config_package::package_root().unwrap();
    let mut session = spar::Engine::default()
        .with_bundled_package_root("sparsh", root.clone())
        .unwrap()
        .session();
    let config = evaluate_source_in_session(&mut session, r#"
use pkg sparsh::{ ShellConfig, PromptConfig, PromptLayout, PathFolding, DetectorConfig, GitDetectorConfig, ProjectDetectorConfig, DetectorRefresh };
fn configure() -> ShellConfig {
    return ShellConfig(
        prompt: PromptConfig(layout: PromptLayout(promptSymbol: "❯", spacing: 0, pathFolding: PathFolding::Middle)),
        detectors: DetectorConfig(
            git: GitDetectorConfig(enabled: false),
            project: ProjectDetectorConfig(refresh: DetectorRefresh::Periodic, timeoutMs: 50, cacheTtlMs: 500)
        )
    );
};
"#).unwrap();
    assert_eq!(config.prompt.backend, PromptBackend::Builtin);
    assert_eq!(config.prompt.v1_layout.as_ref().unwrap().prompt_symbol, "❯");
    assert_eq!(
        config.prompt.v1_layout.as_ref().unwrap().path_folding,
        V1PathFolding::Middle
    );
    assert!(!config.prompt.git.enabled);
    let detectors = config.prompt.v1_detectors.unwrap();
    assert!(!detectors.git.enabled);
    assert_eq!(detectors.project.refresh, V1DetectorRefresh::Periodic);
    assert_eq!(detectors.project.timeout_ms, 50);
    assert_eq!(detectors.project.cache_ttl_ms, 500);

    let mut invalid_session = spar::Engine::default()
        .with_bundled_package_root("sparsh", root)
        .unwrap()
        .session();
    let error = evaluate_source_in_session(
        &mut invalid_session,
        r#"
use pkg sparsh::{ ShellConfig, PromptConfig, PromptLayout };
fn configure() -> ShellConfig {
    return ShellConfig(prompt: PromptConfig(layout: PromptLayout(promptSymbol: "")));
};
"#,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("promptSymbol"), "{error}");
}

#[cfg(test)]
#[test]
fn shell_config_package_applies_typed_editor_completion_navigation_and_keys() {
    let root = crate::config_package::package_root().unwrap();
    let mut session = spar::Engine::default()
        .with_bundled_package_root("sparsh", root)
        .unwrap()
        .session();
    let config = evaluate_source_in_session(
        &mut session,
        r#"
use pkg sparsh::{ ShellConfig, ShellSettings, EditorSettings, HistorySettings, CompletionSettings, NavigationSettings, KeyBinding, KeyChord, Key, EditorAction, PastePolicy };
fn configure() -> ShellConfig {
    return ShellConfig(settings: ShellSettings(
        editor: EditorSettings(syntaxHighlighting: false),
        history: HistorySettings(enabled: false, maxEntries: 77),
        completion: CompletionSettings(maxItems: 7),
        navigation: NavigationSettings(bookmarkCompletion: false),
        keybindings: [
            KeyBinding(chord: KeyChord(key: Key::Character, character: "x", alt: true), action: EditorAction::DeleteBackward),
            KeyBinding(chord: KeyChord(key: Key::Left, ctrl: true), action: EditorAction::MoveLeft)
        ],
        pastePolicy: PastePolicy::AlwaysConfirm
    ));
};
"#,
    )
    .unwrap();
    assert!(!config.shell.syntax_highlighting);
    assert!(config.shell.confirm_multiline_paste);
    assert!(config.shell.confirm_all_paste);
    assert_eq!(config.history.max_entries, 77);
    assert!(!config.history.enabled);
    assert_eq!(config.completion.max_items, 7);
    assert_eq!(config.bookmark_completion, Some(false));
    assert_eq!(config.keybindings.len(), 2);
    assert_eq!(
        config.keybindings[0].action,
        crate::KeybindingAction::DeleteBackward
    );
    assert_eq!(
        config.keybindings[1].chord.key,
        crate::keybinding::KeybindingKey::Left
    );
}

#[cfg(test)]
#[test]
fn shell_config_package_rejects_reserved_and_duplicate_keys() {
    let root = crate::config_package::package_root().unwrap();
    let engine = spar::Engine::default()
        .with_bundled_package_root("sparsh", root)
        .unwrap();
    for (bindings, expected) in [
        ("[KeyBinding(chord: KeyChord(key: Key::Character, character: \"c\", ctrl: true), action: EditorAction::Complete)]", "reserved"),
        ("[KeyBinding(chord: KeyChord(key: Key::Left), action: EditorAction::MoveLeft), KeyBinding(chord: KeyChord(key: Key::Left), action: EditorAction::MoveRight)]", "duplicate"),
    ] {
        let source = format!(r#"
use pkg sparsh::{{ ShellConfig, ShellSettings, KeyBinding, KeyChord, Key, EditorAction }};
fn configure() -> ShellConfig {{
    return ShellConfig(settings: ShellSettings(keybindings: {bindings}));
}};
"#);
        let error = evaluate_source_in_session(&mut engine.clone().session(), &source)
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{error}");
    }
}

#[cfg(test)]
#[test]
fn shell_config_package_diagnoses_invalid_settings() {
    let root = crate::config_package::package_root().unwrap();
    let engine = spar::Engine::default()
        .with_bundled_package_root("sparsh", root)
        .unwrap();
    for (field, expected) in [
        (
            "editor: EditorSettings(syntaxHighlighting: \"no\")",
            "syntaxHighlighting",
        ),
        (
            "history: HistorySettings(maxEntries: 0)",
            "history.maxEntries",
        ),
        (
            "completion: CompletionSettings(maxItems: 0)",
            "completion.maxItems",
        ),
    ] {
        let source = format!(
            r#"
use pkg sparsh::{{ ShellConfig, ShellSettings, EditorSettings, HistorySettings, CompletionSettings }};
fn configure() -> ShellConfig {{
    return ShellConfig(settings: ShellSettings({field}));
}};
"#
        );
        let error = evaluate_source_in_session(&mut engine.session(), &source)
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{error}");
    }
}

#[cfg(test)]
pub fn load_candidate(path: &Path) -> Result<SparshConfig, ConfigLoadError> {
    let source = read_source(path)?;
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut session = spar::Engine::default().with_base_dir(base_dir).session();
    evaluate_source_in_session(&mut session, &source)
}

fn config_from_value(value: &ConfigValue) -> Result<SparshConfig, String> {
    let value = normalize_optional_config(value.clone());
    let root = expect_section(&value, "config")?;
    if root.contains_key("startup") {
        return Err(
            "config.startup has been removed; define `function startup() -> ShellResult<int, string> { ... };` instead"
                .into(),
        );
    }
    ensure_allowed_fields(
        root,
        "config",
        &[
            "aliases",
            "abbreviations",
            "environment",
            "shell",
            "prompt",
            "history",
            "completion",
            "theme",
            "themes",
            "keybindings",
            "pagerKeybindings",
        ],
    )?;
    let mut config = SparshConfig::default();

    if let Some(value) = root.get("shell") {
        let shell = expect_section(value, "config.shell")?;
        ensure_allowed_fields(shell, "config.shell", &["confirmMultilinePaste"])?;
        if let Some(value) = shell.get("confirmMultilinePaste") {
            config.shell.confirm_multiline_paste =
                expect_bool(value, "config.shell.confirmMultilinePaste")?;
        }
    }

    if let Some(value) = root.get("aliases") {
        config.aliases = expect_list(value, "config.aliases")?
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let path = format!("config.aliases[{index}]");
                let alias = expect_section(value, &path)?;
                ensure_allowed_fields(alias, &path, &["name", "command"])?;
                let name = expect_string(required(alias, "name", &path)?, &format!("{path}.name"))?;
                let command = string_list(
                    required(alias, "command", &path)?,
                    &format!("{path}.command"),
                )?;
                Ok((name, command))
            })
            .collect::<Result<Vec<_>, String>>()?;
    }

    if let Some(value) = root.get("abbreviations") {
        config.abbreviations = expect_list(value, "config.abbreviations")?
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let path = format!("config.abbreviations[{index}]");
                let entry = expect_section(value, &path)?;
                ensure_allowed_fields(entry, &path, &["name", "expansion", "anywhere", "command"])?;
                Ok(crate::Abbreviation {
                    name: expect_string(required(entry, "name", &path)?, &format!("{path}.name"))?,
                    expansion: expect_string(
                        required(entry, "expansion", &path)?,
                        &format!("{path}.expansion"),
                    )?,
                    anywhere: entry
                        .get("anywhere")
                        .map(|value| expect_bool(value, &format!("{path}.anywhere")))
                        .transpose()?
                        .unwrap_or(false),
                    command: entry
                        .get("command")
                        .map(|value| expect_string(value, &format!("{path}.command")))
                        .transpose()?,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
    }

    if let Some(value) = root.get("environment") {
        config.environment = expect_list(value, "config.environment")?
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let path = format!("config.environment[{index}]");
                let entry = expect_section(value, &path)?;
                ensure_allowed_fields(entry, &path, &["name", "value", "prepend", "append"])?;
                let name = expect_string(required(entry, "name", &path)?, &format!("{path}.name"))?;
                let value = entry
                    .get("value")
                    .map(|value| expect_string(value, &format!("{path}.value")))
                    .transpose()?;
                let prepend = entry
                    .get("prepend")
                    .map(|value| string_list(value, &format!("{path}.prepend")))
                    .transpose()?
                    .unwrap_or_default();
                let append = entry
                    .get("append")
                    .map(|value| string_list(value, &format!("{path}.append")))
                    .transpose()?
                    .unwrap_or_default();
                Ok(EnvironmentVariableConfig {
                    name,
                    value,
                    prepend,
                    append,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
    }

    if let Some(value) = root.get("prompt") {
        // Prompt problems are soft: defaults are used for anything invalid and
        // the issues are reported, so a prompt typo never discards the rest of
        // the configuration.
        let settings = match value {
            ConfigValue::Object(fields) => fields.get("settings").unwrap_or(value),
            _ => value,
        };
        let (prompt, issues) = crate::prompt_config::parse_prompt(settings);
        config.prompt = prompt;
        config.prompt_issues = issues;
    }

    if let Some(value) = root.get("history") {
        let history = expect_section(value, "config.history")?;
        ensure_allowed_fields(
            history,
            "config.history",
            &["path", "maxEntries", "dedupeConsecutive"],
        )?;
        if let Some(value) = history.get("path") {
            config.history.path = Some(PathBuf::from(expect_string(value, "config.history.path")?));
        }
        if let Some(value) = history.get("maxEntries") {
            let entries = expect_int(value, "config.history.maxEntries")?;
            config.history.max_entries = usize::try_from(entries)
                .map_err(|_| "config.history.maxEntries must be greater than zero".to_string())?;
        }
        if let Some(value) = history.get("dedupeConsecutive") {
            config.history.dedupe_consecutive =
                expect_bool(value, "config.history.dedupeConsecutive")?;
        }
    }

    if let Some(value) = root.get("completion") {
        let completion = expect_section(value, "config.completion")?;
        ensure_allowed_fields(completion, "config.completion", &["enabled", "matchMode"])?;
        if let Some(value) = completion.get("matchMode") {
            let name = expect_string(value, "config.completion.matchMode")?;
            config.completion.match_mode = crate::MatchMode::parse(&name).ok_or_else(|| {
                format!("config.completion.matchMode must be Exact, Prefix, Fuzzy or Smart, got `{name}`")
            })?;
        }
        if let Some(value) = completion.get("enabled") {
            config.completion.enabled = expect_bool(value, "config.completion.enabled")?;
        }
    }

    if let Some(value) = root.get("themes") {
        config.themes = expect_list(value, "config.themes")?
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let path = format!("config.themes[{index}]");
                let entry = expect_section(value, &path)?;
                ensure_allowed_fields(entry, &path, &["name", "description", "theme", "source"])?;
                let name = expect_string(required(entry, "name", &path)?, &format!("{path}.name"))?;
                let description = entry
                    .get("description")
                    .map(|value| expect_string(value, &format!("{path}.description")))
                    .transpose()?;
                let layer = entry
                    .get("theme")
                    .map(|value| crate::ThemeLayer::parse(value, &format!("{path}.theme")))
                    .transpose()?
                    .unwrap_or_default();
                let source = entry
                    .get("source")
                    .map(|value| expect_string(value, &format!("{path}.source")))
                    .transpose()?;
                Ok(ThemeKindConfig {
                    name,
                    description,
                    layer,
                    source,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
    }

    if let Some(value) = root.get("theme") {
        config.theme = crate::ThemeLayer::parse(value, "config.theme")?;
    }

    if let Some(value) = root.get("keybindings") {
        config.keybindings = expect_list(value, "config.keybindings")?
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let path = format!("config.keybindings[{index}]");
                let binding = expect_section(value, &path)?;
                ensure_allowed_fields(binding, &path, &["key", "action"])?;
                let key = expect_string(required(binding, "key", &path)?, &format!("{path}.key"))?;
                let action = expect_string(
                    required(binding, "action", &path)?,
                    &format!("{path}.action"),
                )?;
                Ok(crate::KeybindingConfig {
                    chord: crate::KeyChord::parse(&key)?,
                    action: crate::KeybindingAction::parse(&action)?,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        crate::keybinding::validate_keybindings(&config.keybindings)?;
    }

    if let Some(value) = root.get("pagerKeybindings") {
        config.pager_keybindings = expect_list(value, "config.pagerKeybindings")?
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let path = format!("config.pagerKeybindings[{index}]");
                let binding = expect_section(value, &path)?;
                ensure_allowed_fields(binding, &path, &["key", "action"])?;
                let key = expect_string(required(binding, "key", &path)?, &format!("{path}.key"))?;
                let action = expect_string(
                    required(binding, "action", &path)?,
                    &format!("{path}.action"),
                )?;
                Ok(crate::PagerKeybindingConfig {
                    chord: crate::KeyChord::parse(&key)?,
                    action: crate::PagerAction::parse(&action)?,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        crate::keybinding::validate_pager_keybindings(&config.pager_keybindings)?;
    }

    Ok(config)
}

// Configuration readers use missing fields for defaults. Preserve that
// boundary while accepting canonical Option fields from typed Spar values.
fn normalize_optional_config(value: ConfigValue) -> ConfigValue {
    match value {
        ConfigValue::Option(Some(value)) => normalize_optional_config(*value),
        ConfigValue::Nominal(nominal)
            if matches!(nominal.kind, spar::evaluator::NominalKind::Struct)
                || matches!(
                    (&nominal.kind, &nominal.value),
                    (spar::evaluator::NominalKind::Enum(_), ConfigValue::Str(_))
                ) =>
        {
            normalize_optional_config(nominal.value)
        }
        ConfigValue::Object(fields) => ConfigValue::Object(
            fields
                .into_iter()
                .filter(|(_, value)| !matches!(value, ConfigValue::Option(None)))
                .map(|(name, value)| (name, normalize_optional_config(value)))
                .collect(),
        ),
        ConfigValue::List(values) => {
            ConfigValue::List(values.into_iter().map(normalize_optional_config).collect())
        }
        value => value,
    }
}

#[cfg(test)]
#[test]
fn option_fields_preserve_absent_environment_values_and_nested_prompt_settings() {
    let mut session = spar::Engine::default().session();
    let config = evaluate_source_in_session(&mut session, r#"
        struct Entry {
            name: string = "";
            value: Option<string> = none();
            prepend: Option<List<string>> = none();
        };
        struct Slot { text: string = ""; color: Option<string> = none(); };
        struct Right { slot1: Option<Slot> = none(); };
        struct Prompt { right: Option<Right> = none(); };
        struct Config {
            environment: List<Entry> = [
                Entry(name: "EDITOR", value: some(value: "nvim")),
                Entry(name: "PATH", prepend: some(value: ["/tools"]))
            ];
            prompt: Prompt = Prompt(right: some(value: Right(slot1: some(value: Slot(text: "{cpu}")))));
        };
    "#).unwrap();
    assert_eq!(config.environment[0].value.as_deref(), Some("nvim"));
    assert_eq!(config.environment[1].value, None);
    assert_eq!(config.environment[1].prepend, vec!["/tools"]);
    assert!(
        config.prompt_issues.is_empty(),
        "{:?}",
        config.prompt_issues
    );
    assert!(matches!(
        config.prompt.right.slots[0],
        Some(crate::prompt_config::SlotConfig::Ok(_))
    ));
}

fn ensure_allowed_fields(
    section: &IndexMap<String, ConfigValue>,
    path: &str,
    allowed: &[&str],
) -> Result<(), String> {
    for field in section.keys() {
        if !allowed.iter().any(|candidate| *candidate == field) {
            return Err(format!("unsupported Sparsh config field: {path}.{field}"));
        }
    }
    Ok(())
}

fn required<'a>(
    section: &'a IndexMap<String, ConfigValue>,
    field: &str,
    path: &str,
) -> Result<&'a ConfigValue, String> {
    section
        .get(field)
        .ok_or_else(|| format!("{path}.{field} is required"))
}

fn expect_section<'a>(
    value: &'a ConfigValue,
    path: &str,
) -> Result<&'a IndexMap<String, ConfigValue>, String> {
    match value {
        ConfigValue::Object(value) => Ok(value),
        other => Err(format!(
            "{path} must be a section, got {}",
            other.type_name()
        )),
    }
}

fn expect_list<'a>(value: &'a ConfigValue, path: &str) -> Result<&'a [ConfigValue], String> {
    match value {
        ConfigValue::List(value) => Ok(value),
        other => Err(format!("{path} must be a list, got {}", other.type_name())),
    }
}

fn expect_string(value: &ConfigValue, path: &str) -> Result<String, String> {
    match value {
        ConfigValue::Str(value) => Ok(value.clone()),
        other => Err(format!("{path} must be str, got {}", other.type_name())),
    }
}

fn expect_bool(value: &ConfigValue, path: &str) -> Result<bool, String> {
    match value {
        ConfigValue::Bool(value) => Ok(*value),
        other => Err(format!("{path} must be bool, got {}", other.type_name())),
    }
}

fn expect_int(value: &ConfigValue, path: &str) -> Result<i64, String> {
    match value {
        ConfigValue::Int(value) => Ok(*value),
        other => Err(format!("{path} must be int, got {}", other.type_name())),
    }
}

fn string_list(value: &ConfigValue, path: &str) -> Result<Vec<String>, String> {
    expect_list(value, path)?
        .iter()
        .enumerate()
        .map(|(index, value)| expect_string(value, &format!("{path}[{index}]")))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs;

    use tempfile::tempdir;

    use super::*;
    use crate::environment::EnvironmentService;

    fn wrapped_config(body: &str) -> String {
        format!(
            "{}\nstruct Config {{\n{body}\n}};\n",
            include_str!("../../../examples/sparsh_types.spar")
        )
    }

    fn example_typed_config(body: &str) -> String {
        wrapped_config(body)
    }

    #[test]
    fn themes_registry_loads_names_and_layers() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("config.spar");
        fs::write(
            &file,
            configuration_source(
                r##"    themes: [
        SparshThemeKind(name: "gruvbox", description: some(value: "warm"), theme: SparshTheme(palette: some(value: SparshThemePalette(accent: some(value: "#fabd2f"))))),
        SparshThemeKind(name: "plain", theme: SparshTheme()),
    ],"##,
            ),
        )
        .unwrap();
        let config = load_candidate(&file).unwrap();
        assert_eq!(config.themes.len(), 2);
        assert_eq!(config.themes[0].name, "gruvbox");
        assert_eq!(config.themes[0].description.as_deref(), Some("warm"));
        assert_eq!(
            config.themes[0].layer.palette[&crate::PaletteKey::Accent],
            crate::ColorSpec::Rgb(0xfa, 0xbd, 0x2f)
        );
        assert!(config.themes[1].layer.palette.is_empty());
    }

    #[test]
    fn themes_registry_rejects_bad_names() {
        for (names, needle) in [
            (
                r#"SparshThemeKind(name: "a", theme: SparshTheme()), SparshThemeKind(name: "a", theme: SparshTheme())"#,
                "duplicate",
            ),
            (
                r#"SparshThemeKind(name: "", theme: SparshTheme())"#,
                "config.themes[0].name",
            ),
            (
                r#"SparshThemeKind(name: "two words", theme: SparshTheme())"#,
                "config.themes[0].name",
            ),
            (
                r#"SparshThemeKind(name: "default", theme: SparshTheme())"#,
                "reserved",
            ),
        ] {
            let dir = tempdir().unwrap();
            let file = dir.path().join("config.spar");
            fs::write(
                &file,
                configuration_source(&format!("    themes: [{names}],")),
            )
            .unwrap();
            let error = load_candidate(&file).unwrap_err().to_string();
            assert!(error.contains(needle), "{needle}: {error}");
        }
    }

    fn configuration_source(body: &str) -> String {
        format!(
            "{}\nvar configuration: SparshConfig = SparshConfig(\n{body}\n);\n",
            include_str!("../../../examples/sparsh_types.spar")
        )
    }

    /// The typed `sparsh` API compiles to exactly what the shell's loaders accept: a config built
    /// with `Theme`, `ColorScheme`, `Rule`, `Layout` and friends loads through both the static
    /// config parser and the native prompt engine.
    #[test]
    fn compiled_typed_config_loads_through_the_shell_parsers() {
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/sparsh_library/src");
        let dir = tempdir().unwrap();
        let sources = dir.path().join("sparsh");
        fs::create_dir(&sources).unwrap();
        for entry in fs::read_dir(&library).unwrap() {
            let path = entry.unwrap().path();
            fs::copy(&path, sources.join(path.file_name().unwrap())).unwrap();
        }
        let file = dir.path().join("config.spar");
        fs::write(&file, r##"
use mod sparsh::color::{ Color, Ansi };
use mod sparsh::context::{ PromptContext };
use mod sparsh::scheme::{ ColorScheme };
use mod sparsh::role::{ Role };
use mod sparsh::layout::{ Layout };
use mod sparsh::rule::{ Rule };
use mod sparsh::outcome::{ DetectorOutcome, SkipReason, DetectorError, ErrorKind };
use mod sparsh::theme::{ Theme, PromptStyles };
use mod sparsh::module::{ Module, Profile, Segment, Detector, segment };
use mod sparsh::config::{ PromptConfig, ShellSettings, SparshConfig };
use mod sparsh::compile::{ compile };

fn detect(context: PromptContext) -> DetectorOutcome {
    return DetectorOutcome::Detected(data: { version: "1.2.3"; });
};

fn render(context: PromptContext, data: Record) -> [Segment] {
    return [segment(text: data.version.asStr(), role: some<Role>(value: Role::Language(name: "demo")))];
};

fn configure() -> SparshConfig {
    var gruvbox: Theme = Theme(name: "gruvbox",
        scheme: some<ColorScheme>(value: ColorScheme(
            accent: Color.hex(value: "#8ab4f8"), primary: Color.hex(value: "#fabd2f"),
            error: Color.ansi(color: Ansi::BrightRed))),
        prompt: some<PromptStyles>(value: PromptStyles(marker: some<string>(value: "» "))));
    return SparshConfig(
        shell: ShellSettings(confirmMultilinePaste: false),
        theme: gruvbox,
        themes: [gruvbox, Theme(name: "plain")],
        prompt: some<PromptConfig>(value: PromptConfig(
            modules: [Module(id: "demo",
                detector: Detector(rules: Rule::File(name: "Cargo.toml"),
                    run: some<fn(context: PromptContext) -> DetectorOutcome>(value: detect)),
                render: render, roles: [Role::Language(name: "demo")])],
            enabled: ["demo"],
            profiles: [Profile(name: "main", enabled: ["demo"],
                layout: some<Layout>(value: Layout::Row(children: [Layout::Module(id: "demo")])))],
            activeProfile: some<string>(value: "main"),
        )),
    );
};

fn sparshConfigWire(config: SparshConfig) -> Record {
    return compile(config: config);
};
"##).unwrap();
        // the evaluated value stays cacheable even though compile wraps module functions in closures
        let mut cache_session = spar::Engine::default().with_base_dir(dir.path()).session();
        evaluate_source_in_session(&mut cache_session, &fs::read_to_string(&file).unwrap())
            .unwrap();
        let program = cache_session.compile_committed().unwrap();
        assert!(program.function_entry("sparshConfigWire").is_some());
        let value = configuration_runtime_value(&program).unwrap();
        let bytes = value
            .to_cache_bytes()
            .unwrap_or_else(|error| panic!("config value is not cacheable: {error:?}"));
        spar::Value::from_cache_bytes(&bytes).unwrap();
        // static config parser
        let config = load_candidate(&file).unwrap_or_else(|error| panic!("{error}"));
        assert!(!config.shell.confirm_multiline_paste);
        assert_eq!(config.themes.len(), 2);
        // native prompt engine
        let mut session = spar::Engine::default().with_base_dir(dir.path()).session();
        evaluate_source_in_session(&mut session, &fs::read_to_string(&file).unwrap()).unwrap();
        let engine = crate::NativePromptEngine::load_from_configuration(&session)
            .unwrap_or_else(|error| panic!("{error}"))
            .expect("prompt section");
        assert!(engine.follows_shell_theme());
        let theme = engine.theme();
        assert_eq!(theme.name, "gruvbox");
        assert_eq!(engine.layout().marker, "» ");
        assert_eq!(
            theme.styles["git.branch"].foreground.as_deref(),
            Some("#fabd2f")
        );
        assert_eq!(
            theme.styles["status.error"].foreground.as_deref(),
            Some("lightred")
        );
        assert!(theme.styles.contains_key("language.demo"));
        // the wrapped detector and render closures run
        fs::write(dir.path().join("Cargo.toml"), "[package]").unwrap();
        let mut engine = engine;
        let output = engine.render(&crate::NativePromptContext {
            cwd: dir.path().to_path_buf(),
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
        });
        let texts: Vec<_> = output
            .segments
            .iter()
            .map(|segment| segment.text.as_str())
            .collect();
        assert_eq!(texts, ["1.2.3"], "{:?}", output.timings);
    }

    #[test]
    fn configuration_function_sets_static_fields_without_prompt_callbacks() {
        let mut session = spar::Engine::default().session();
        let config = evaluate_source_in_session(
            &mut session,
            r#"
fn configuration() -> Record {
    return { history: { maxEntries: 42; dedupeConsecutive: false; }; };
};
"#,
        )
        .unwrap();
        assert_eq!(config.history.max_entries, 42);
        assert!(!config.history.dedupe_consecutive);
    }

    #[test]
    fn configuration_function_accepts_typed_sparsh_config_only() {
        let mut session = spar::Engine::default().session();
        let config = evaluate_source_in_session(
            &mut session,
            r#"
struct SparshConfig { history: Record; };
fn configuration() -> SparshConfig {
    return SparshConfig(history: { maxEntries: 42; });
};
"#,
        )
        .unwrap();
        assert_eq!(config.history.max_entries, 42);

        let mut session = spar::Engine::default().session();
        let error = evaluate_source_in_session(
            &mut session,
            r#"
struct Other {};
fn configuration() -> Other { return Other(); };
"#,
        )
        .unwrap_err();
        assert!(error.to_string().contains("must return SparshConfig"));
    }

    #[test]
    fn configure_requires_a_nominal_shell_config_or_legacy_sparsh_config() {
        let mut session = spar::Engine::default().session();
        let error = evaluate_source_in_session(
            &mut session,
            "fn configure() -> Record { return { history: { maxEntries: 42; }; }; };",
        )
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("configure() must return ShellConfig"));

        let mut session = spar::Engine::default().session();
        let config = evaluate_source_in_session(
            &mut session,
            "struct SparshConfig { history: Record; }; fn configure() -> SparshConfig { return SparshConfig(history: { maxEntries: 42; }); };",
        )
        .unwrap();
        assert_eq!(config.history.max_entries, 42);
    }

    #[test]
    fn typed_configuration_function_keeps_nested_prompt_settings() {
        let mut session = spar::Engine::default().session();
        let config = evaluate_source_in_session(
            &mut session,
            r#"
struct PromptConfig { settings: Record; };
struct SparshConfig { prompt: Option<PromptConfig> = none(); };
fn configuration() -> SparshConfig {
    return SparshConfig(prompt: some<PromptConfig>(value: PromptConfig(settings: {
        showDuration: false;
    })));
};
"#,
        )
        .unwrap();
        assert!(!config.prompt.show_duration);
    }

    /// Compiled startup state for a catalog of `n` themes that are only listed
    /// by name and package locator, as the official theme package does.
    fn catalog_artifact(n: usize) -> (usize, std::time::Duration, usize) {
        let themes = (0..n)
            .map(|i| format!(r#"{{ name: "t{i}"; description: "Theme {i}"; source: "pkg/themes/t{i}#t{i}"; }}"#))
            .collect::<Vec<_>>().join(", ");
        let mut session = spar::Engine::default().session();
        evaluate_source_in_session(
            &mut session,
            &format!("fn configuration() -> Record {{ return {{ themes: [{themes}]; }}; }};"),
        )
        .unwrap();
        let program = session.compile_committed().unwrap();
        let value = configuration_runtime_value(&program).unwrap();
        let bytes = value.to_cache_bytes().unwrap();
        let started = std::time::Instant::now();
        let restored = spar::Value::from_cache_bytes(&bytes).unwrap();
        let decode = started.elapsed();
        (
            bytes.len(),
            decode,
            config_from_runtime_value(restored).unwrap().themes.len(),
        )
    }

    #[test]
    fn theme_catalog_scales_as_an_index_not_as_full_themes() {
        let (one, _, _) = catalog_artifact(1);
        let (many, decode, listed) = catalog_artifact(300);
        eprintln!("catalog bytes: 1 theme={one}, 300 themes={many}, decode(300)={decode:?}");
        assert_eq!(listed, 300);
        assert!(
            (many - one) / 299 < 160,
            "per-theme index entry must stay small: {} bytes",
            (many - one) / 299
        );
        assert!(decode < std::time::Duration::from_millis(50));
    }

    #[test]
    fn configuration_variable_is_the_entry_point() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("config.spar");
        fs::write(
            &file,
            configuration_source(
                r##"    history: SparshHistory(maxEntries: 77),
    theme: some(value: SparshTheme(palette: some(value: SparshThemePalette(accent: some(value: "#8ab4f8"))))),"##,
            ),
        )
        .unwrap();
        let config = load_candidate(&file).unwrap();
        assert_eq!(config.history.max_entries, 77);
        assert_eq!(
            config.theme.palette[&crate::PaletteKey::Accent],
            crate::ColorSpec::Rgb(138, 180, 248)
        );
    }

    #[test]
    fn configuration_wins_over_legacy_struct_config() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("config.spar");
        let mut source = configuration_source("    history: SparshHistory(maxEntries: 11),");
        source.push_str(
            "struct Config {\n    history: Option<SparshHistory> = some(value: SparshHistory(maxEntries: 22));\n};\n",
        );
        fs::write(&file, source).unwrap();
        assert_eq!(load_candidate(&file).unwrap().history.max_entries, 11);
    }

    #[test]
    fn neither_configuration_nor_config_yields_defaults() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("config.spar");
        fs::write(&file, include_str!("../../../examples/sparsh_types.spar")).unwrap();
        let config = load_candidate(&file).unwrap();
        assert_eq!(
            config.history.max_entries,
            HistoryConfig::default().max_entries
        );
    }

    #[test]
    fn invalid_prompt_settings_do_not_discard_the_rest_of_the_config() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("sparsh.spar");
        fs::write(
            &file,
            example_typed_config(r#"    aliases: Option<List<SparshAlias>> = some(value: [SparshAlias(name: "gs", command: ["git", "status"])]);
    prompt: Option<SparshPrompt> = some(value: SparshPrompt(settings: SparshPromptSettings(path: some(value: SparshPromptPath(parentLength: some(value: 0))), right: some(value: SparshPromptRight(slot2: some(value: SparshPromptSlot(text: "{cpuu}")))))));"#,
            ),
        )
        .unwrap();
        let config = load_candidate(&file).expect("prompt errors are soft");
        assert_eq!(
            config.aliases.len(),
            1,
            "aliases must survive a broken prompt"
        );
        assert_eq!(
            config.prompt.path.parent_length,
            PromptPathConfig::default().parent_length
        );
        assert!(matches!(
            config.prompt.right.slots[1],
            Some(crate::SlotConfig::Broken { .. })
        ));
        assert!(config.prompt_issues.iter().any(|i| i.slot == Some(2)));
        assert!(config
            .prompt_issues
            .iter()
            .any(|i| i.path == "config.prompt.path.parentLength"));
    }

    #[test]
    fn typed_theme_section_loads_from_a_temp_config() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("config.spar");
        fs::write(
            &file,
            example_typed_config(r##"    theme: Option<SparshTheme> = some(value: SparshTheme(
                palette: some(value: SparshThemePalette(accent: some(value: "#8ab4f8"))),
                completion: some(value: SparshThemeCompletion(menuSelected: some(value: SparshThemeStyle(
                    foreground: some(value: "$accent"),
                    background: some(value: "black")
                ))))
            ));"##),
        ).unwrap();
        let config = load_candidate(&file).unwrap();
        assert_eq!(
            config.theme.palette[&crate::PaletteKey::Accent],
            crate::ColorSpec::Rgb(138, 180, 248)
        );
        let selected = &config.theme.roles[&crate::ThemeRole::MenuSelected];
        assert_eq!(
            selected.foreground,
            Some(crate::ThemeColor::Palette(crate::PaletteKey::Accent))
        );
        assert_eq!(
            selected.background,
            Some(crate::ThemeColor::Literal(crate::ColorSpec::Indexed(0)))
        );
    }

    #[test]
    fn non_prompt_config_errors_are_still_hard_errors() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("sparsh.spar");
        fs::write(
            &file,
            example_typed_config(r#"    history: Option<SparshHistory> = some(value: SparshHistory(maxEntries: some(value: 0)));"#),
        )
        .unwrap();
        assert!(load_candidate(&file).is_err());
    }

    #[test]
    fn config_path_uses_xdg_config_home() {
        let environment = EnvironmentService::from_pairs([
            ("XDG_CONFIG_HOME", "/tmp/xdg"),
            ("HOME", "/home/test"),
        ]);
        assert_eq!(
            config_path(&environment),
            Some(PathBuf::from("/tmp/xdg/sparsh/config.spar"))
        );

        let empty = EnvironmentService::from_pairs(std::iter::empty::<(&str, &str)>());
        assert_eq!(config_path(&empty), None);
    }

    #[test]
    fn missing_config_uses_defaults() {
        let dir = tempdir().unwrap();
        let config = load_candidate(&dir.path().join("missing.spar")).unwrap();
        assert_eq!(config, SparshConfig::default());
    }

    #[test]
    fn local_typed_struct_config_loads_all_supported_sections() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("sparsh.spar");
        fs::write(
            &path,
            wrapped_config(r#"    aliases: List<SparshAlias> = [SparshAlias(name: "ll", command: ["ls", "-la"])];
    environment: List<SparshEnvironmentVariable> = [SparshEnvironmentVariable(name: "EDITOR", value: some(value: "nvim")), SparshEnvironmentVariable(name: "PATH", prepend: some(value: ["$HOME/.local/bin", "$HOME/.cargo/bin"]), append: some(value: ["$HOME/.pub-cache/bin"]))];
    prompt: SparshPrompt = SparshPrompt(settings: SparshPromptSettings(showDuration: some(value: false)));
    history: SparshHistory = SparshHistory(path: some(value: "/tmp/sparsh-history"), maxEntries: 5000, dedupeConsecutive: false);
    completion: SparshCompletion = SparshCompletion(enabled: false, matchMode: SparshMatchMode::Fuzzy);
    keybindings: List<SparshKeybinding> = [SparshKeybinding(key: "ctrl+r", action: "historySearch"), SparshKeybinding(key: "alt+e", action: "openEditor")];"#,
            ),
        )
        .unwrap();

        let config = load_candidate(&path).unwrap();

        assert_eq!(
            config.aliases,
            vec![("ll".into(), vec!["ls".into(), "-la".into()])]
        );
        assert_eq!(
            config.environment,
            vec![
                EnvironmentVariableConfig::value("EDITOR", "nvim"),
                EnvironmentVariableConfig {
                    name: "PATH".into(),
                    value: None,
                    prepend: vec!["$HOME/.local/bin".into(), "$HOME/.cargo/bin".into()],
                    append: vec!["$HOME/.pub-cache/bin".into()],
                },
            ]
        );
        assert!(!config.prompt.show_duration);
        assert_eq!(
            config.history.path,
            Some(PathBuf::from("/tmp/sparsh-history"))
        );
        assert_eq!(config.history.max_entries, 5000);
        assert!(!config.history.dedupe_consecutive);
        assert!(!config.completion.enabled);
        assert_eq!(config.completion.match_mode, crate::MatchMode::Fuzzy);
        assert_eq!(config.keybindings.len(), 2);
        assert_eq!(
            config.keybindings[0].action,
            crate::KeybindingAction::HistorySearch
        );
        assert_eq!(
            config.keybindings[1].action,
            crate::KeybindingAction::OpenEditor
        );
    }

    #[test]
    fn config_file_may_contain_only_spar_declarations() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("sparsh.spar");
        fs::write(
            &path,
            r#"function greet(name: string) -> string { return "Hello ${name}"; };"#,
        )
        .unwrap();

        let config = load_candidate(&path).unwrap();
        assert_eq!(config, SparshConfig::default());
    }

    #[test]
    fn prompt_status_duration_and_path_git_time_fields_load_from_local_types() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("sparsh.spar");
        fs::write(
            &path,
            wrapped_config(r#"    prompt: SparshPrompt = SparshPrompt(settings: SparshPromptSettings(showStatus: some(value: false), showDuration: some(value: true), durationThresholdMs: some(value: 125), path: some(value: SparshPromptPath(enabled: some(value: true), parentLength: some(value: 1), maxLastLength: some(value: 18), maxWidth: some(value: 40))), git: some(value: SparshPromptGit(enabled: some(value: true), showBranch: some(value: false), showAheadBehind: some(value: false), showStaged: some(value: false), showModified: some(value: false), showUntracked: some(value: false), showConflicts: some(value: false))), time: some(value: SparshPromptTime(enabled: some(value: true), format: some(value: "HH:mm")))));"#,
            ),
        )
        .unwrap();

        let config = load_candidate(&path).unwrap();

        assert!(!config.prompt.show_status);
        assert!(config.prompt.show_duration);
        assert_eq!(config.prompt.duration_threshold_ms, 125);
        assert_eq!(config.prompt.path.parent_length, 1);
        assert_eq!(config.prompt.path.max_last_length, 18);
        assert_eq!(config.prompt.path.max_width, 40);
        assert!(!config.prompt.git.show_branch);
        assert!(!config.prompt.git.show_ahead_behind);
        assert!(!config.prompt.git.show_staged);
        assert!(!config.prompt.git.show_modified);
        assert!(!config.prompt.git.show_untracked);
        assert!(!config.prompt.git.show_conflicts);
        assert_eq!(config.prompt.time.format, "HH:mm");
    }

    #[test]
    fn partial_config_fills_rust_defaults() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("sparsh.spar");
        fs::write(
            &path,
            wrapped_config(
                r#"    aliases: List<SparshAlias> = [SparshAlias(name: "g", command: ["git"])];"#,
            ),
        )
        .unwrap();

        let config = load_candidate(&path).unwrap();

        assert_eq!(config.aliases, vec![("g".into(), vec!["git".into()])]);
        assert_eq!(config.prompt, PromptConfig::default());
        assert_eq!(config.shell, ShellSettings::default());
        assert_eq!(config.history, HistoryConfig::default());
        assert_eq!(config.completion, CompletionConfig::default());
        assert!(config.keybindings.is_empty());
    }

    #[test]
    fn shell_settings_parse_and_reject_invalid_values() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.spar");
        fs::write(
            &path,
            "fn configuration() -> Record { return { shell: { confirmMultilinePaste: false; }; }; };",
        )
        .unwrap();
        assert!(!load_candidate(&path).unwrap().shell.confirm_multiline_paste);

        fs::write(
            &path,
            "fn configuration() -> Record { return { shell: { confirmMultilinePaste: \"off\"; }; }; };",
        )
        .unwrap();
        let error = load_candidate(&path).unwrap_err().to_string();
        assert!(
            error.contains("config.shell.confirmMultilinePaste must be bool"),
            "{error}"
        );
    }

    #[test]
    fn command_is_a_valid_config_field_name() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("sparsh.spar");
        fs::write(
            &path,
            wrapped_config(r#"    aliases: List<SparshAlias> = [SparshAlias(name: "ll", command: ["eza", "--icons"])];"#),
        )
        .unwrap();
        let config = load_candidate(&path).unwrap();
        assert_eq!(config.aliases[0].1, ["eza", "--icons"]);
    }

    #[test]
    fn config_rejects_empty_alias_command_and_zero_history_limit() {
        let empty_alias = SparshConfig {
            aliases: vec![("bad".into(), Vec::new())],
            ..SparshConfig::default()
        };
        assert!(empty_alias
            .validate()
            .unwrap_err()
            .contains("requires a command"));

        let zero_history = SparshConfig {
            history: HistoryConfig {
                max_entries: 0,
                ..HistoryConfig::default()
            },
            ..SparshConfig::default()
        };
        assert!(zero_history
            .validate()
            .unwrap_err()
            .contains("greater than zero"));
    }

    #[test]
    fn spa_config_accepts_typed_abbreviations() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.spar");
        fs::write(&path, "struct Config { abbreviations: List<Record> = [{ name: \"gs\"; expansion: \"git status\"; anywhere: true; }]; };").unwrap();
        let config = load_candidate(&path).unwrap();
        assert_eq!(config.abbreviations[0].name, "gs");
        assert!(config.abbreviations[0].anywhere);
    }

    #[test]
    fn syntax_diagnostic_line_is_relative_to_user_config() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("sparsh.spar");
        fs::write(
            &path,
            "struct Config {\n    prompt: section = { showDuration: bool = ; };\n};",
        )
        .unwrap();

        let error = load_candidate(&path).unwrap_err();
        let ConfigLoadError::Spar(errors) = error else {
            panic!("expected Spar diagnostic");
        };
        let text = errors.first().unwrap().to_string();
        assert!(text.contains("2:"), "unexpected diagnostic: {text}");
    }

    #[test]
    fn canonical_local_types_config_loads_without_bundled_package_types() {
        let dir = tempdir().unwrap();
        fs::write(
            dir.path().join("sparsh_types.spar"),
            r#"export struct SparshAlias {
    name: string;
    command: List<string>;
};
export struct SparshPromptPath {
    enabled: Option<bool> = none();
};
export struct SparshPrompt {
    showDuration: Option<bool> = none();
    path: Option<SparshPromptPath> = none();
};
export struct SparshConfig {
    aliases: Option<List<SparshAlias>> = none();
    prompt: Option<SparshPrompt> = none();
};
"#,
        )
        .unwrap();
        let path = dir.path().join("sparsh.spar");
        fs::write(
            &path,
            r#"use mod self::sparsh_types::{SparshAlias, SparshPromptPath, SparshPrompt, SparshConfig};
struct Config {
    aliases: Option<List<SparshAlias>> = some(value: [SparshAlias(name: "ll", command: ["eza", "--icons"])]);
    prompt: Option<SparshPrompt> = some(value: SparshPrompt(showDuration: some(value: false), path: some(value: SparshPromptPath(enabled: some(value: true)))));
};
"#,
        )
        .unwrap();

        let config = load_candidate(&path).unwrap();
        assert_eq!(
            config.aliases,
            vec![("ll".into(), vec!["eza".into(), "--icons".into()])]
        );
        assert!(!config.prompt.show_duration);
        assert!(config.prompt.path.enabled);
    }

    #[test]
    fn startup_config_field_is_rejected_in_favor_of_startup_function() {
        let value = ConfigValue::Object(IndexMap::from([(
            "startup".into(),
            ConfigValue::Object(IndexMap::from([(
                "commands".into(),
                ConfigValue::List(vec![ConfigValue::Str("nitch".into())]),
            )])),
        )]));

        let error = config_from_value(&value).unwrap_err();
        assert!(error.contains("config.startup has been removed"), "{error}");
        assert!(error.contains("function startup()"), "{error}");
    }

    #[test]
    fn environment_path_edits_require_path_and_cannot_mix_with_value() {
        let invalid_name = SparshConfig {
            environment: vec![EnvironmentVariableConfig {
                name: "EDITOR".into(),
                value: None,
                prepend: vec!["/tools".into()],
                append: Vec::new(),
            }],
            ..SparshConfig::default()
        };
        assert!(invalid_name
            .validate()
            .unwrap_err()
            .contains("supported only for PATH"));

        let mixed = SparshConfig {
            environment: vec![EnvironmentVariableConfig {
                name: "PATH".into(),
                value: Some("/bin".into()),
                prepend: vec!["/tools".into()],
                append: Vec::new(),
            }],
            ..SparshConfig::default()
        };
        assert!(mixed
            .validate()
            .unwrap_err()
            .contains("cannot combine value with prepend/append"));
    }

    #[test]
    fn config_rejects_fields_sparsh_does_not_implement() {
        let value = ConfigValue::Object(IndexMap::from([
            ("aliases".into(), ConfigValue::List(Vec::new())),
            (
                "futureField".into(),
                ConfigValue::Str("not-supported".into()),
            ),
        ]));

        let error = config_from_value(&value).unwrap_err();
        assert!(error.contains("futureField"), "{error}");
        assert!(error.contains("unsupported"), "{error}");
    }

    #[test]
    fn environment_names_are_validated_before_candidate_is_returned() {
        let config = SparshConfig {
            environment: vec![EnvironmentVariableConfig::value("BAD-NAME", "x")],
            ..SparshConfig::default()
        };
        assert!(config.validate().unwrap_err().contains("BAD-NAME"));

        let environment = EnvironmentService::from_pairs([("HOME", "/home/test")]);
        assert_eq!(environment.get("HOME"), Some(OsStr::new("/home/test")));
    }

    #[test]
    fn configuration_cannot_redirect_its_own_xdg_roots_on_reload() {
        for name in [
            "HOME",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "XDG_STATE_HOME",
            "XDG_DATA_HOME",
        ] {
            let config = SparshConfig {
                environment: vec![EnvironmentVariableConfig::value(name, "/elsewhere")],
                ..SparshConfig::default()
            };
            let error = config.validate().unwrap_err();
            assert!(
                error.contains(name) && error.contains("before starting Sparsh"),
                "{error}"
            );
        }
        let config = SparshConfig {
            environment: vec![EnvironmentVariableConfig::value("EDITOR", "nvim")],
            ..SparshConfig::default()
        };
        assert!(config.validate().is_ok());
    }
    #[test]
    fn pager_keybindings_load_and_reject_unknown_actions_and_duplicates() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("sparsh.spar");

        fs::write(
            &path,
            wrapped_config(r#"    keybindings: List<SparshKeybinding> = [SparshKeybinding(key: "alt+v", action: "pager")];
    pagerKeybindings: List<SparshKeybinding> = [SparshKeybinding(key: "ctrl+n", action: "lineDown"), SparshKeybinding(key: "j", action: "pageDown")];"#,
            ),
        )
        .unwrap();
        let config = load_candidate(&path).unwrap();
        assert_eq!(config.keybindings[0].action, crate::KeybindingAction::Pager);
        assert_eq!(config.pager_keybindings.len(), 2);
        assert_eq!(
            config.pager_keybindings[1].action,
            crate::PagerAction::PageDown
        );

        fs::write(
            &path,
            wrapped_config(r#"    pagerKeybindings: List<SparshKeybinding> = [SparshKeybinding(key: "x", action: "explode")];"#,
            ),
        )
        .unwrap();
        let error = load_candidate(&path).unwrap_err().to_string();
        assert!(error.contains("unknown pager action"), "{error}");

        fs::write(
            &path,
            wrapped_config(r#"    pagerKeybindings: List<SparshKeybinding> = [SparshKeybinding(key: "x", action: "quit"), SparshKeybinding(key: "x", action: "top")];"#,
            ),
        )
        .unwrap();
        let error = load_candidate(&path).unwrap_err().to_string();
        assert!(
            error.contains("duplicate pager keybinding chord"),
            "{error}"
        );
    }

    #[test]
    fn keybinding_config_rejects_unknown_actions_invalid_keys_and_duplicates() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("sparsh.spar");

        fs::write(
            &path,
            wrapped_config(r#"    keybindings: List<SparshKeybinding> = [SparshKeybinding(key: "ctrl+r", action: "runClosure")];"#,
            ),
        )
        .unwrap();
        let error = load_candidate(&path).unwrap_err().to_string();
        assert!(error.contains("unknown keybinding action"), "{error}");

        fs::write(
            &path,
            wrapped_config(r#"    keybindings: List<SparshKeybinding> = [SparshKeybinding(key: "meta+wat", action: "historySearch")];"#,
            ),
        )
        .unwrap();
        let error = load_candidate(&path).unwrap_err().to_string();
        assert!(
            error.contains("modifier") || error.contains("unsupported"),
            "{error}"
        );

        fs::write(
            &path,
            wrapped_config(r#"    keybindings: List<SparshKeybinding> = [SparshKeybinding(key: "ctrl+r", action: "historySearch"), SparshKeybinding(key: "control+r", action: "clearScreen")];"#,
            ),
        )
        .unwrap();
        let error = load_candidate(&path).unwrap_err().to_string();
        assert!(error.contains("duplicate keybinding chord"), "{error}");
    }
}
