//! The `prompt` command family. It answers with data, never with drawn text:
//! lists are tables, status and diagnostics are records, actions are one-line
//! messages and problems are typed diagnostics. The editor loop decides how
//! each is drawn, and `prompt profile list | where(...)` receives the table.
use std::path::{Path, PathBuf};

use spar::Value;
use sparsh_core::output::{number, record, table, text, Report};
use sparsh_core::{Diagnostic, NativePromptEngine, NativePromptTiming, PromptBackend};

const V1_LAYOUTS: [&str; 4] = ["powerline", "pure", "jetpack", "splitBar"];
const V1_THEMES: [&str; 4] = ["graphite", "ocean", "ember", "daylight"];

pub(crate) fn run_v1(
    source: &str,
    layout: Option<&sparsh_core::V1PromptLayout>,
    theme: Option<&str>,
) -> Option<PromptReply> {
    let layout = layout?;
    let words: Vec<_> = source.split_whitespace().collect();
    let theme = theme.unwrap_or("custom");
    let names = |choices: &[&str], active: &str| {
        table(
            choices
                .iter()
                .map(|name| {
                    vec![
                        ("name", text(*name)),
                        ("active", Value::Bool(*name == active)),
                    ]
                })
                .collect(),
            &["name", "active"],
        )
    };
    Some(match words.as_slice() {
        ["prompt", "list"] | ["prompt", "profile", "list"] => {
            value(names(&V1_LAYOUTS, &layout.name), source)
        }
        ["prompt", "current"]
        | ["prompt", "layout", "current"]
        | ["prompt", "profile", "current"] => PromptReply::Message(format!("{}\n", layout.name)),
        ["prompt", "theme", "list"] => value(names(&V1_THEMES, theme), source),
        ["prompt", "theme", "current"] => PromptReply::Message(format!("{theme}\n")),
        ["prompt", "status"] | ["prompt", "doctor"] => PromptReply::Value(record(vec![
            ("backend", text("builtin")),
            ("layout", text(&layout.name)),
            ("theme", text(theme)),
            ("source", text("config.spar")),
        ])),
        ["prompt", "set" | "use", _]
        | ["prompt", "layout" | "profile" | "theme", "set" | "use", _]
        | ["prompt", "theme", "reset"] => PromptReply::Error(
            Diagnostic::new(
                "prompt.config-owned",
                "edit config.spar and run `reload` to change the typed prompt or theme",
            )
            .command(source.trim()),
        ),
        _ => return None,
    })
}

pub(crate) enum PromptReply {
    /// An action's confirmation, printed as written.
    Message(String),
    /// A table or record.
    Value(Value),
    Error(Diagnostic),
}

pub(crate) struct PromptContext<'a> {
    pub backend: PromptBackend,
    pub active_backend: &'a str,
    pub cache_status: &'a str,
    pub timings: &'a [NativePromptTiming],
    pub last_error: Option<&'a str>,
    pub home: Option<&'a Path>,
}

fn fail(code: &str, message: impl Into<String>, source: &str) -> PromptReply {
    PromptReply::Error(Diagnostic::new(code, message).command(source.trim()))
}

fn no_engine(source: &str) -> PromptReply {
    PromptReply::Error(
        Diagnostic::new(
            "prompt.no-configuration",
            "no native prompt configuration is loaded",
        )
        .command(source.trim())
        .suggest("run `prompt doctor`, fix ~/.config/sparsh/config.spar and `reload`"),
    )
}

fn engine_error(code: &str, message: String, source: &str) -> PromptReply {
    PromptReply::Error(
        Diagnostic::new(code, message)
            .command(source.trim())
            .suggest("see the available names with the matching `list` command"),
    )
}

fn preference_path(home: &Path, name: &str) -> PathBuf {
    crate::editor::preference_path(home, name)
}

fn backend_name(backend: PromptBackend) -> &'static str {
    match backend {
        PromptBackend::Native => "native",
        PromptBackend::Builtin => "builtin",
    }
}

fn callback_modes(engine: &NativePromptEngine) -> String {
    let count = |mode: &str| {
        engine
            .modules()
            .iter()
            .filter(|module| module.enabled && module.execution == mode)
            .count()
    };
    format!(
        "{} trusted, {} isolated",
        count("trusted"),
        count("isolated")
    )
}

fn timings_table(timings: &[NativePromptTiming]) -> Result<Value, String> {
    let ms = |duration: std::time::Duration| Value::Float(duration.as_secs_f64() * 1_000.0);
    table(
        timings
            .iter()
            .map(|timing| {
                vec![
                    ("module", text(&timing.module)),
                    ("ms", ms(timing.elapsed)),
                    ("cached", Value::Bool(timing.cached)),
                    ("outcome", text(format!("{:?}", timing.outcome))),
                    (
                        "skipReason",
                        timing
                            .skip_reason
                            .map_or(Value::Void, |reason| text(format!("{reason:?}"))),
                    ),
                    ("retryMs", timing.backoff.map_or(Value::Void, ms)),
                    (
                        "errorKind",
                        timing
                            .diagnostic
                            .as_ref()
                            .map_or(Value::Void, |error| text(format!("{:?}", error.kind))),
                    ),
                    ("matched", Value::Bool(timing.matched)),
                    ("detectMs", ms(timing.detection)),
                    ("callbackMs", ms(timing.callback)),
                    ("renderMs", ms(timing.rendering)),
                    ("segments", number(timing.segments)),
                    ("error", timing.error.as_deref().map_or(Value::Void, text)),
                ]
            })
            .collect(),
        &[
            "module",
            "ms",
            "cached",
            "outcome",
            "skipReason",
            "retryMs",
            "errorKind",
            "matched",
            "detectMs",
            "callbackMs",
            "renderMs",
            "segments",
            "error",
        ],
    )
}

fn value(result: Result<Value, String>, source: &str) -> PromptReply {
    match result {
        Ok(value) => PromptReply::Value(value),
        Err(message) => fail("prompt.table", message, source),
    }
}

fn help(name: &str) -> PromptReply {
    PromptReply::Message(
        sparsh_core::help_page(name, &sparsh_core::BuiltinRegistry::new())
            .map(|page| sparsh_core::render_help_text(&page))
            .unwrap_or_else(|| format!("prompt: no help for {name}\n")),
    )
}

/// A prompt reply may enter a typed pipe, or an explicit encoder followed by byte commands.
pub(crate) fn value_pipeline(input: &str) -> Option<(&str, &str)> {
    use spar::ast::{Expr, Statement, TopLevelItem};

    let (left, stages) = input.split_once('|')?;
    let stages = stages.trim();
    let first_stage = stages.split('|').next()?.trim();
    let mut words = first_stage.split_whitespace();
    if words.next() == Some("to") && words.next().is_some() {
        return Some((left.trim(), stages));
    }
    let source = format!("fn probe() -> void {{ _ | {stages}; }};");
    let program = spar::Parser::new(spar::Lexer::new(&source).tokenize().ok()?)
        .parse()
        .ok()?;
    let [TopLevelItem::Function(function)] = program.items.as_slice() else {
        return None;
    };
    let [Statement::Expression(expr, _)] = function.body.stmts.as_slice() else {
        return None;
    };
    fn calls_only(expr: &Expr) -> bool {
        match expr {
            Expr::StructuredPipe { input, stage, .. } => {
                matches!(stage.as_ref(), Expr::Call { .. } | Expr::FnCall(_))
                    && (matches!(input.as_ref(), Expr::NamespaceRef(reference)
                        if reference.segments.as_slice() == ["_"])
                        || calls_only(input))
            }
            _ => false,
        }
    }
    calls_only(expr).then_some((left.trim(), stages))
}

fn whole_line(source: &str) -> Diagnostic {
    Diagnostic::new(
        "prompt.whole-line",
        "prompt data needs `| to FORMAT` before a shell command or redirection; typed stages use `| stage(...)`",
    )
    .command(source.trim())
    .suggest("use `prompt profile list | to json | cat`, or `prompt profile list | select(fields: [\"name\"])`")
    .status(2)
}

/// `prompt` outside an interactive shell (`sparsh -c`, ssh remote commands). Queries and
/// diagnostics answer with the same tables and records as at the prompt, drawn without colour (or
/// JSON lines for scripts), and may be followed by `| stages`. Things that only make sense in a
/// running terminal say so instead of doing nothing. `None` means the line is not a prompt command.
pub fn run_noninteractive(
    session: &mut sparsh_core::ShellSession,
    input: &str,
    out: &mut impl std::io::Write,
    err: &mut impl std::io::Write,
) -> Option<i32> {
    use crate::theme::Theme;
    let trimmed = input.trim();
    if trimmed != "prompt" && !trimmed.starts_with("prompt ") {
        return None;
    }
    let theme = Theme::plain();
    fn fail<W: std::io::Write>(
        err: &mut W,
        diagnostic: Diagnostic,
        command: &str,
        theme: &crate::theme::Theme,
    ) -> i32 {
        let status = diagnostic.status;
        let _ = crate::render_error(
            &sparsh_core::ShellError::from(diagnostic),
            Some(command),
            theme,
            err,
        );
        status
    }
    let pipeline = value_pipeline(trimmed);
    let (left, stages) = match pipeline {
        Some((left, stages)) => (left, Some(stages)),
        None => (trimmed, None),
    };
    if left.contains([';', '\n', '&', '|', '<', '>']) {
        return Some(fail(err, whole_line(trimmed), trimmed, &theme));
    }
    let words: Vec<&str> = left.split_whitespace().collect();
    let needs_terminal = |what: &str| {
        Diagnostic::new(
            "prompt.terminal-required",
            format!("`{what}` needs a running interactive shell"),
        )
        .command(trimmed)
        .suggest(
            "`prompt set NAME` changes and keeps the prompt without a terminal; preview needs one",
        )
        .status(2)
    };
    if words.contains(&"preview") {
        return Some(fail(err, needs_terminal("preview"), trimmed, &theme));
    }
    let home = session
        .environment_snapshot()
        .into_iter()
        .find(|(k, _)| k == "HOME")
        .map(|(_, v)| PathBuf::from(v));
    let mut engine = if session.config_bypass_reason().is_some()
        || session.prompt_config().backend != PromptBackend::Native
    {
        None
    } else {
        match session.load_native_prompt() {
            Ok(engine) => engine,
            Err(message) => {
                let _ = writeln!(err, "prompt: {message}");
                None
            }
        }
    };
    if let (Some(engine), Some(home)) = (engine.as_mut(), home.as_deref()) {
        let _ = crate::editor::apply_saved_state(engine, home);
    }
    let backend = session.prompt_config().backend;
    let cache_status = session.compiled_config_status();
    let context = PromptContext {
        backend,
        active_backend: if engine.is_some() {
            "native"
        } else {
            "builtin"
        },
        cache_status: &cache_status,
        timings: &[],
        last_error: None,
        home: home.as_deref(),
    };
    let reply = run_v1(
        left,
        session.prompt_config().v1_layout.as_ref(),
        session.config_theme_name(),
    )
    .or_else(|| run(left, &mut engine, &context))?;
    Some(match reply {
        PromptReply::Message(text) => {
            let _ = write!(out, "{text}");
            0
        }
        PromptReply::Error(diagnostic) => fail(err, diagnostic, trimmed, &theme),
        PromptReply::Value(value) => match stages {
            None => {
                let result = sparsh_core::ShellResult::Structured(spar::InteractiveRuntimeValue {
                    value,
                    stream_preview: false,
                    truncated: false,
                    presentation: spar::InteractivePresentation::Pipeline,
                });
                let _ = crate::render_result(&result, &theme, false, out);
                0
            }
            Some(stages) => {
                session.ensure_data_prelude();
                session.set_last_value(value);
                match session.submit_script(&format!("_ | {stages}")) {
                    Ok(result) => {
                        let _ = crate::render_result(&result, &theme, false, out);
                        session.last_status()
                    }
                    Err(error) => {
                        let status = error.status();
                        let _ = crate::render_error(&error, Some(trimmed), &theme, err);
                        status
                    }
                }
            }
        },
    })
}

fn save_choice(home: &std::path::Path, file: &str, name: &str) -> std::io::Result<()> {
    crate::editor::save_selection(&preference_path(home, file), name)
}

fn remove_choice(home: &std::path::Path, file: &str) -> std::io::Result<()> {
    match std::fs::remove_file(preference_path(home, file)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Adds or removes one module id in the list of modules kept disabled across shells.
fn keep_module_state(home: &std::path::Path, id: &str, enabled: bool) -> std::io::Result<()> {
    let path = crate::editor::disabled_modules_preference(home);
    let mut ids: Vec<String> = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && *line != id)
        .map(str::to_owned)
        .collect();
    if !enabled {
        ids.push(id.to_owned());
    }
    crate::editor::save_selection(&path, &ids.join("\n"))
}

/// Runs one `prompt ...` line. `None` means the line is not a prompt command.
pub(crate) fn run(
    source: &str,
    engine: &mut Option<NativePromptEngine>,
    context: &PromptContext<'_>,
) -> Option<PromptReply> {
    let mut words: Vec<_> = source.split_whitespace().collect();
    if words.first() != Some(&"prompt") {
        return None;
    }
    if source.contains([';', '|', '<', '>']) {
        return Some(PromptReply::Error(whole_line(source)));
    }
    let profile_hierarchy = words.get(1) == Some(&"profile");
    if words.get(1) == Some(&"profile") && words.len() > 2 && words[2] != "--help" {
        words.remove(1);
    }
    if words.get(1) == Some(&"module") && matches!(words.get(2), Some(&"list" | &"inspect")) {
        words.remove(1);
        if words[1] == "list" {
            words[1] = "modules";
        }
    }
    let home = context.home;
    let reply = match words.as_slice() {
        ["prompt", "--help"] | ["prompt", "help"] | ["prompt"] => help("prompt"),
        ["prompt", "profile"] | ["prompt", "profile", "--help"] => help("prompt profile"),
        ["prompt", "layout"] | ["prompt", "layout", "--help"] => help("prompt layout"),
        ["prompt", "theme"] | ["prompt", "theme", "--help"] => help("prompt theme"),
        ["prompt", "module"] | ["prompt", "module", "--help"] => help("prompt module"),
        ["prompt", "timings"] if context.timings.is_empty() => {
            PromptReply::Message("prompt: no native modules ran\n".into())
        }
        ["prompt", "timings"] => value(timings_table(context.timings), source),
        ["prompt", "list"] => match engine {
            Some(engine) => {
                let saved = home.and_then(|home| std::fs::read_to_string(preference_path(home, "prompt-profile")).ok());
                value(
                    table(
                        engine
                            .profiles()
                            .iter()
                            .map(|profile| {
                                vec![
                                    ("name", text(&profile.name)),
                                    ("source", text(&profile.source)),
                                    ("active", Value::Bool(engine.active_profile() == Some(profile.name.as_str()))),
                                    ("saved", Value::Bool(saved.as_deref().is_some_and(|name| name.trim() == profile.name))),
                                ]
                            })
                            .collect(),
                        &["name", "source", "active", "saved"],
                    ),
                    source,
                )
            }
            None => no_engine(source),
        },
        ["prompt", "current"] => match engine {
            Some(engine) if profile_hierarchy => {
                match engine.profiles().iter().find(|profile| Some(profile.name.as_str()) == engine.active_profile()) {
                    Some(profile) => PromptReply::Value(record(vec![
                        ("profile", text(&profile.name)),
                        ("source", text(&profile.source)),
                        ("theme", text(&engine.theme().name)),
                        (
                            "modules",
                            Value::List(
                                engine
                                    .modules()
                                    .iter()
                                    .filter(|module| module.enabled)
                                    .map(|module| text(&module.id))
                                    .collect::<Vec<_>>()
                                    .into(),
                            ),
                        ),
                    ])),
                    None => fail("prompt.no-profile", "no profile is active", source),
                }
            }
            Some(engine) => PromptReply::Message(format!("{}\n", engine.active_profile().unwrap_or("none"))),
            None => no_engine(source),
        },
        ["prompt", "set", name] | ["prompt", "use", name] => match engine {
            Some(engine) => {
                // a profile chooses modules and layout only: the theme chosen earlier stays
                match engine.select_profile(name) {
                    Ok(()) => match home {
                        Some(home) => match save_choice(home, "prompt-profile", name) {
                            Ok(()) => PromptReply::Message(format!("prompt: profile {name} is active and kept for new shells\n")),
                            Err(error) => PromptReply::Error(
                                Diagnostic::new("prompt.save", "the profile changed but could not be kept for new shells")
                                    .command(source.trim())
                                    .cause(error),
                            ),
                        },
                        None => PromptReply::Message(format!("prompt: profile {name} is active (HOME is unavailable, so it is not kept)\n")),
                    },
                    Err(error) => engine_error("prompt.unknown-profile", error, source),
                }
            }
            None => no_engine(source),
        },
        ["prompt", "save", ..] | ["prompt", "theme", "save", ..] => PromptReply::Error(
            Diagnostic::new("prompt.removed", "`save` no longer exists: `set` changes the prompt now and keeps it")
                .command(source.trim())
                .suggest("use `prompt set NAME` or `prompt theme set NAME`; `prompt preview NAME` only shows a sample"),
        ),
        ["prompt", "status"] => {
            let mut report = Report::new("prompt status");
            report.field("backend", backend_name(context.backend)).field("active backend", context.active_backend);
            match engine {
                Some(engine) => {
                    report
                        .field("theme", engine.theme().name.clone())
                        .field("enabled modules", engine.modules().iter().filter(|module| module.enabled).count().to_string())
                        .field("callback execution", callback_modes(engine));
                }
                None => {
                    report.field("native configuration", "unavailable");
                }
            }
            PromptReply::Value(report.to_value())
        }
        ["prompt", "layout", "current"] => match engine {
            Some(engine) => PromptReply::Message(format!("{}\n", if engine.layout().multiline { "twoLine" } else { "compact" })),
            None => no_engine(source),
        },
        ["prompt", "layout", "set", name] => match engine {
            Some(engine) => match engine.select_layout(name) {
                Ok(()) => match home {
                    Some(home) => match save_choice(home, "prompt-layout", name) {
                        Ok(()) => PromptReply::Message(format!("prompt: layout {name} is active and kept for new shells\n")),
                        Err(error) => PromptReply::Error(
                            Diagnostic::new("prompt.save", "the layout changed but could not be kept for new shells")
                                .command(source.trim())
                                .cause(error),
                        ),
                    },
                    None => PromptReply::Message(format!("prompt: layout {name} is active (HOME is unavailable, so it is not kept)\n")),
                },
                Err(error) => engine_error("prompt.unknown-layout", error, source),
            },
            None => no_engine(source),
        },
        ["prompt", "theme", "list"] => match engine {
            Some(engine) => value(
                table(
                    engine
                        .available_themes()
                        .iter()
                        .map(|theme| {
                            vec![("name", text(theme)), ("active", Value::Bool(*theme == engine.theme().name))]
                        })
                        .collect(),
                    &["name", "active"],
                ),
                source,
            ),
            None => no_engine(source),
        },
        ["prompt", "theme", "current"] => match engine {
            Some(engine) => PromptReply::Message(format!("{}\n", engine.theme().name)),
            None => no_engine(source),
        },
        ["prompt", "theme", "reset"] => match engine {
            Some(engine) => {
                // back to the theme the configuration (and `theme set`) chose for the shell
                engine.clear_theme_override();
                let reselected = match engine.active_profile().map(str::to_owned) {
                    Some(profile) => engine.select_profile(&profile),
                    None => Ok(()),
                };
                match reselected {
                    Ok(()) => {
                        if let Some(home) = home {
                            let _ = remove_choice(home, "prompt-theme");
                        }
                        PromptReply::Message("prompt: theme follows the shell theme again\n".into())
                    }
                    Err(error) => engine_error("prompt.unknown-profile", error, source),
                }
            }
            None => no_engine(source),
        },
        ["prompt", "theme", "set", name] | ["prompt", "theme", "use", name] => match engine {
            Some(engine) => match engine.select_theme(name) {
                Ok(()) => match home {
                    Some(home) => match save_choice(home, "prompt-theme", name) {
                        Ok(()) => PromptReply::Message(format!("prompt: theme {name} is active and kept for new shells\n")),
                        Err(error) => PromptReply::Error(
                            Diagnostic::new("prompt.save", "the theme changed but could not be kept for new shells")
                                .command(source.trim())
                                .cause(error),
                        ),
                    },
                    None => PromptReply::Message(format!("prompt: theme {name} is active (HOME is unavailable, so it is not kept)\n")),
                },
                Err(error) => engine_error("prompt.unknown-theme", error, source),
            },
            None => no_engine(source),
        },
        ["prompt", "module", "enable", id] | ["prompt", "module", "disable", id] => match engine {
            Some(engine) => {
                let enable = words[2] == "enable";
                match engine.set_module_enabled(id, enable) {
                    Ok(()) => {
                        let full = engine.resolve_module_id(id).map(str::to_owned).unwrap_or_else(|_| (*id).to_owned());
                        let kept = home.map(|home| keep_module_state(home, &full, enable));
                        PromptReply::Message(match kept {
                            Some(Ok(())) => format!("prompt: module {id} {} and kept for new shells\n", if enable { "enabled" } else { "disabled" }),
                            _ => format!("prompt: module {id} {} for this shell only\n", if enable { "enabled" } else { "disabled" }),
                        })
                    }
                    Err(error) => engine_error("prompt.unknown-module", error, source),
                }
            }
            None => no_engine(source),
        },
        ["prompt", "modules"] => match engine {
            Some(engine) if engine.modules().is_empty() => PromptReply::Message("prompt: no modules registered\n".into()),
            Some(engine) => value(
                table(
                    engine
                        .modules()
                        .iter()
                        .map(|module| {
                            vec![
                                ("id", text(&module.id)),
                                ("enabled", Value::Bool(module.enabled)),
                                ("execution", text(&module.execution)),
                                ("callback", Value::Bool(module.callback)),
                                ("cacheMs", number(module.cache_ms as usize)),
                            ]
                        })
                        .collect(),
                    &["id", "enabled", "execution", "callback", "cacheMs"],
                ),
                source,
            ),
            None => no_engine(source),
        },
        ["prompt", "inspect", ..] if words.len() >= 3 => {
            let id = source
                .trim()
                .strip_prefix("prompt inspect ")
                .or_else(|| source.trim().strip_prefix("prompt module inspect "))
                .map(str::trim)
                .unwrap_or_default();
            let found = engine.as_ref().and_then(|engine| {
                let id = engine.resolve_module_id(id).ok()?;
                engine.modules().iter().find(|module| module.id == id).map(|module| (engine, module))
            });
            match found {
                Some((engine, module)) => {
                    let mut report = Report::new(format!("prompt module {}", module.id));
                    report
                        .field("state", if module.enabled { "enabled" } else { "available" })
                        .field("files", module.files.join(", "))
                        .field("directories", module.directories.join(", "))
                        .field("rules", module.rules.to_string())
                        .field("callback", module.callback.to_string())
                        .field("cache", format!("{} ms", module.cache_ms))
                        .field("execution", if module.execution == "isolated" { "isolated worker" } else { "trusted in-process" });
                    if module.execution == "isolated" {
                        report
                            .field("deadline", format!("{} ms wall clock (worker killed and reaped)", module.deadline_ms))
                            .field("allowed environment", module.allowed_environment.join(", "))
                            .field("isolation", "host reads: allowed; host writes: blocked; network: blocked (Linux bubblewrap)");
                    } else {
                        report.field("deadline", "none (trusted callback is not interrupted)");
                    }
                    if let Some(age) = engine.cache_age(&module.id) {
                        report.field("cache age", format!("{:.3} ms", age.as_secs_f64() * 1_000.0));
                    }
                    if let Some(timing) = context.timings.iter().find(|timing| timing.module == module.id) {
                        report
                            .field(
                                "last execution",
                                format!("{:.3} ms{}", timing.elapsed.as_secs_f64() * 1_000.0, if timing.cached { " (cached)" } else { "" }),
                            )
                            .field("detector matched", timing.matched.to_string())
                            .field("segments", timing.segments.to_string())
                            .field("detection", format!("{:.3} ms", timing.detection.as_secs_f64() * 1_000.0))
                            .field("callback time", format!("{:.3} ms", timing.callback.as_secs_f64() * 1_000.0))
                            .field("render", format!("{:.3} ms", timing.rendering.as_secs_f64() * 1_000.0));
                        if let Some(error) = &timing.error {
                            report.field("last error", error.clone());
                        }
                    }
                    PromptReply::Value(report.to_value())
                }
                None => PromptReply::Error(
                    Diagnostic::new("prompt.unknown-module", format!("unknown module: {id}"))
                        .command(source.trim())
                        .suggest("see the names with `prompt module list`"),
                ),
            }
        }
        ["prompt", "doctor"] => {
            let mut report = Report::new("prompt doctor");
            report
                .field("backend", backend_name(context.backend))
                .field("active backend", context.active_backend)
                .field("native configuration", if engine.is_some() { "loaded" } else { "unavailable" });
            for line in context.cache_status.lines() {
                match line.split_once(": ") {
                    Some((label, value)) => report.field(label, value),
                    None => report.note(line),
                };
            }
            if let Some(engine) = engine.as_ref() {
                report
                    .field("active theme", engine.theme().name.clone())
                    .field("registered themes", engine.available_themes().len().to_string())
                    .field("callback execution", callback_modes(engine));
                for module in engine.modules().iter().filter(|module| !module.enabled) {
                    report.note(format!("inactive module: {}", module.id));
                }
            }
            if let Some(error) = context.last_error {
                report.field("last error", error);
            }
            for timing in context.timings.iter().filter(|timing| timing.error.is_some()) {
                let kind = timing.diagnostic.as_ref()
                    .map(|error| format!("{:?}", error.kind))
                    .unwrap_or_else(|| "Internal".into());
                report.note(format!("{}: {kind}", timing.module));
            }
            let mut value = report.to_value();
            if let (Ok(modules), Value::Object(fields)) = (timings_table(context.timings), &value) {
                let mut merged: indexmap::IndexMap<String, Value> =
                    fields.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
                merged.insert("modules".to_string(), modules);
                value = Value::Object(merged.into());
            }
            PromptReply::Value(value)
        }
        ["prompt", "cache", "clear"] => match engine {
            Some(engine) => {
                engine.clear_cache();
                PromptReply::Message("prompt: cache cleared\n".into())
            }
            None => no_engine(source),
        },
        ["prompt", "set" | "use" | "preview"] => PromptReply::Error(
            Diagnostic::new("prompt.usage", "expected a profile name").command(source.trim()).suggest("run `help prompt profile`"),
        ),
        ["prompt", "theme", "set" | "use" | "preview"] => PromptReply::Error(
            Diagnostic::new("prompt.usage", "expected a theme name").command(source.trim()).suggest("run `help prompt theme`"),
        ),
        ["prompt", "layout", "set"] => PromptReply::Error(
            Diagnostic::new("prompt.usage", "expected a layout name").command(source.trim()).suggest("run `help prompt layout`"),
        ),
        ["prompt", "module", "enable" | "disable" | "inspect"] | ["prompt", "inspect"] => PromptReply::Error(
            Diagnostic::new("prompt.usage", "expected a module ID").command(source.trim()).suggest("run `help prompt module`"),
        ),
        ["prompt", "profil", ..] => PromptReply::Error(
            Diagnostic::new("prompt.unknown-command", "unknown command `profil`")
                .command(source.trim())
                .span(7..12)
                .suggest("did you mean `profile`?"),
        ),
        _ => PromptReply::Error(
            Diagnostic::new("prompt.unknown-command", "unknown prompt command")
                .command(source.trim())
                .suggest("run `help prompt`"),
        ),
    };
    Some(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_value_pipeline_accepts_typed_calls_and_explicit_encoding() {
        assert_eq!(
            value_pipeline("prompt profile list | where(predicate: |p| p.active) | collect()"),
            Some((
                "prompt profile list",
                "where(predicate: |p| p.active) | collect()"
            ))
        );
        assert_eq!(
            value_pipeline("prompt profile list | to json | cat"),
            Some(("prompt profile list", "to json | cat"))
        );
        for command in [
            "prompt status | cat",
            "prompt status | collect() | cat",
            "prompt status | collect() > out.json",
            "prompt status; echo after",
        ] {
            assert!(value_pipeline(command).is_none(), "{command}");
        }
    }

    /// Two profiles and two themes for command routing tests.
    fn engine() -> Option<NativePromptEngine> {
        let mut session = spar::Engine::default().session();
        session.eval(r#"
            struct Segment { text: string; };
            struct Theme { name: string; separator: string; marker: string; continuation: string; };
            struct Module { id: string; apiVersion: int; render: fn(Record, Record) -> List<Segment>; };
            struct Profile { name: string; enabled: List<string>; theme: string; };
            struct Prompt { modules: List<Module>; enabled: List<string>; theme: Theme; themes: List<Theme>;
                profiles: List<Profile>; activeProfile: Option<string>; };
            fn one(context: Record, data: Record) -> List<Segment> { return [Segment(text: "one")]; };
            fn two(context: Record, data: Record) -> List<Segment> { return [Segment(text: "two")]; };
            fn promptConfig() -> Prompt {
                var dark: Theme = Theme(name: "dark", separator: " ", marker: "D> ", continuation: "..");
                var light: Theme = Theme(name: "light", separator: " ", marker: "L> ", continuation: "..");
                return Prompt(
                    modules: [Module(id: "one", apiVersion: 1, render: one), Module(id: "two", apiVersion: 1, render: two)],
                    enabled: ["one"], theme: dark, themes: [dark, light],
                    profiles: [Profile(name: "a", enabled: ["one"], theme: "dark"),
                               Profile(name: "b", enabled: ["two"], theme: "dark")],
                    activeProfile: some(value: "a"),
                );
            };
        "#).unwrap();
        NativePromptEngine::load(&session).unwrap()
    }

    fn context<'a>(home: &'a Path) -> PromptContext<'a> {
        PromptContext {
            backend: PromptBackend::Native,
            active_backend: "native",
            cache_status: "",
            timings: &[],
            last_error: None,
            home: Some(home),
        }
    }

    #[test]
    fn switching_profile_keeps_the_chosen_theme() {
        let home = tempfile::tempdir().unwrap();
        let mut engine = engine();
        let marker = engine.as_ref().unwrap().layout().marker.clone();
        run("prompt theme set light", &mut engine, &context(home.path())).unwrap();
        assert_eq!(engine.as_ref().unwrap().theme().name, "light");
        assert_eq!(engine.as_ref().unwrap().layout().marker, marker);
        run("prompt set b", &mut engine, &context(home.path())).unwrap();
        let engine_ref = engine.as_ref().unwrap();
        assert_eq!(engine_ref.active_profile(), Some("b"));
        assert_eq!(engine_ref.theme().name, "light");
        assert!(preference_path(home.path(), "prompt-theme").exists());
    }

    #[test]
    fn switching_theme_keeps_the_profile() {
        let home = tempfile::tempdir().unwrap();
        let mut engine = engine();
        run("prompt set b", &mut engine, &context(home.path())).unwrap();
        run("prompt theme set light", &mut engine, &context(home.path())).unwrap();
        assert_eq!(engine.as_ref().unwrap().active_profile(), Some("b"));
        assert!(!preference_path(home.path(), "prompt-profile")
            .to_string_lossy()
            .is_empty());
    }

    #[test]
    fn theme_reset_follows_the_configured_theme_again() {
        let home = tempfile::tempdir().unwrap();
        let mut engine = engine();
        run("prompt theme set light", &mut engine, &context(home.path())).unwrap();
        run("prompt theme reset", &mut engine, &context(home.path())).unwrap();
        assert_eq!(engine.as_ref().unwrap().theme().name, "dark");
        assert!(!preference_path(home.path(), "prompt-theme").exists());
    }

    #[test]
    fn unknown_theme_names_are_an_error() {
        let home = tempfile::tempdir().unwrap();
        let mut engine = engine();
        let reply = run("prompt theme set nope", &mut engine, &context(home.path())).unwrap();
        assert!(matches!(reply, PromptReply::Error(_)));
    }

    #[test]
    fn layout_changes_structure_without_replacing_theme_and_is_saved() {
        let home = tempfile::tempdir().unwrap();
        let mut engine = engine();
        run("prompt theme set light", &mut engine, &context(home.path())).unwrap();
        let theme = engine.as_ref().unwrap().theme().clone();
        let reply = run(
            "prompt layout set twoLine",
            &mut engine,
            &context(home.path()),
        )
        .unwrap();
        assert!(matches!(reply, PromptReply::Message(_)));
        assert!(engine.as_ref().unwrap().layout().multiline);
        assert_eq!(engine.as_ref().unwrap().theme(), &theme);
        assert_eq!(
            std::fs::read_to_string(preference_path(home.path(), "prompt-layout"))
                .unwrap()
                .trim(),
            "twoLine"
        );
        run(
            "prompt layout set compact",
            &mut engine,
            &context(home.path()),
        )
        .unwrap();
        assert!(!engine.as_ref().unwrap().layout().multiline);
        assert_eq!(engine.as_ref().unwrap().theme(), &theme);
        assert!(matches!(
            run(
                "prompt layout set missing",
                &mut engine,
                &context(home.path())
            ),
            Some(PromptReply::Error(_))
        ));
    }
}
