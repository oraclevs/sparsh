use std::collections::HashMap;
use std::io::{self, Write};
use std::process::Command;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, RwLock,
};
use std::time::{Duration, Instant};

use reedline::{
    default_emacs_keybindings, EditCommand, EditMode, Emacs, KeyCode, KeyModifiers, Keybindings,
    MenuTextStyle, PromptEditMode, Reedline, ReedlineEvent, ReedlineMenu, ReedlineRawEvent, Signal,
};
use sparsh_core::{
    CompletionSnapshot, EditorMode, KeybindingAction, KeybindingConfig, KeybindingKey,
    PromptBackend, ShellResult, ShellSession, ShellUiSnapshot,
};

use crate::bordered_menu::BorderedMenu;
use crate::history::{interactive_history_menu, HistoryMenuState, SharedHistory, SparshHistory};
use crate::{
    active_python_environment, detect_projects, is_multiline_paste_candidate,
    multiline_submissions, render_command_diagnostic, render_error, render_prompt_issues,
    render_result, review_multiline_paste, ColorPolicy, GitProbe, LocalTime, PromptData,
    PromptState, SemanticRole, SparshCompleter, SparshHighlighter, SparshHinter, SparshValidator,
    SystemSampler, Theme,
};

const PRIVATE_EDITOR_BLOCKED: &str = "sparsh:private-editor-blocked";

struct PasteTrackingEmacs {
    inner: Emacs,
    multiline_paste_seen: Arc<AtomicBool>,
    history: SharedHistory,
    history_menu_state: HistoryMenuState,
}

impl PasteTrackingEmacs {
    fn new(
        keybindings: Keybindings,
        multiline_paste_seen: Arc<AtomicBool>,
        history: SharedHistory,
        history_menu_state: HistoryMenuState,
    ) -> Self {
        Self {
            inner: Emacs::new(keybindings),
            multiline_paste_seen,
            history,
            history_menu_state,
        }
    }
}

impl EditMode for PasteTrackingEmacs {
    fn parse_event(&mut self, raw: ReedlineRawEvent) -> ReedlineEvent {
        let event = self.inner.parse_event(raw);
        match &event {
            ReedlineEvent::Menu(name) if name == "history_menu" => {
                self.history_menu_state.arm();
                return ReedlineEvent::Multiple(vec![
                    ReedlineEvent::Edit(vec![EditCommand::SelectAll, EditCommand::Backspace]),
                    ReedlineEvent::Menu("history_menu".into()),
                ]);
            }
            ReedlineEvent::Esc => {
                if let Some(cancel) = self.history_menu_state.cancel_event() {
                    return cancel;
                }
            }
            ReedlineEvent::CtrlC | ReedlineEvent::Submit | ReedlineEvent::SubmitOrNewline => {
                self.history_menu_state.disarm();
            }
            _ => {}
        }
        if matches!(event, ReedlineEvent::OpenEditor)
            && sparsh_core::HistoryAccess::stealth_mode(&self.history).unwrap_or(true)
        {
            return ReedlineEvent::ExecuteHostCommand(PRIVATE_EDITOR_BLOCKED.into());
        }
        if event_contains_multiline_paste_insert(&event) {
            self.multiline_paste_seen.store(true, Ordering::Release);
        }
        // Reedline fuses adjacent Edit events. Keep Space separate so its
        // abbreviation hook sees InsertChar(' ') as the first command.
        if matches!(&event, ReedlineEvent::Edit(commands) if commands.as_slice() == [EditCommand::InsertChar(' ')])
        {
            return ReedlineEvent::Multiple(vec![event]);
        }
        event
    }

    fn edit_mode(&self) -> PromptEditMode {
        self.inner.edit_mode()
    }
}

fn event_contains_multiline_paste_insert(event: &ReedlineEvent) -> bool {
    matches!(
        event,
        ReedlineEvent::Edit(commands)
            if commands.iter().any(|command| matches!(
                command,
                EditCommand::InsertString(text)
                    if text.contains('\n') || text.contains('\r')
            ))
    )
}

fn should_review_multiline_submission(
    mode: EditorMode,
    source: &str,
    multiline_paste_seen: bool,
) -> bool {
    mode == EditorMode::Normal && multiline_paste_seen && is_multiline_paste_candidate(source)
}

const VIEW_COMMAND: &str = "view";
const REPO_COMMAND: &str = "repl";

/// Commands the run loop handles itself instead of the shell session. They
/// are valid commands, so the prompt must color them like builtins.
pub(crate) const HOST_COMMANDS: &[&str] = &[VIEW_COMMAND, REPO_COMMAND, "prompt"];

fn sparsh_emacs_keybindings(overrides: &[KeybindingConfig]) -> Keybindings {
    let mut keybindings = default_emacs_keybindings();
    keybindings.add_binding(
        KeyModifiers::ALT,
        KeyCode::Char('e'),
        ReedlineEvent::OpenEditor,
    );
    keybindings.add_binding(
        KeyModifiers::CONTROL,
        KeyCode::Char('r'),
        ReedlineEvent::Menu("history_menu".into()),
    );
    keybindings.add_binding(KeyModifiers::NONE, KeyCode::Tab, completion_event());
    keybindings.add_binding(
        KeyModifiers::CONTROL,
        KeyCode::Char(' '),
        ReedlineEvent::Edit(vec![EditCommand::InsertString(" ".into())]),
    );
    keybindings.add_binding(
        KeyModifiers::SHIFT,
        KeyCode::BackTab,
        ReedlineEvent::MenuPrevious,
    );
    keybindings.add_binding(KeyModifiers::ALT, KeyCode::Char('v'), pager_event());
    keybindings.add_binding(
        KeyModifiers::ALT | KeyModifiers::SHIFT,
        KeyCode::Enter,
        ReedlineEvent::Edit(vec![EditCommand::InsertNewline]),
    );

    for binding in overrides {
        let (modifiers, key) = reedline_chord(binding);
        keybindings.add_binding(modifiers, key, reedline_action(binding.action));
    }
    keybindings
}

/// Submits `view`, which the run loop turns into the pager.
fn pager_event() -> ReedlineEvent {
    ReedlineEvent::ExecuteHostCommand(VIEW_COMMAND.to_string())
}

fn completion_event() -> ReedlineEvent {
    ReedlineEvent::UntilFound(vec![
        ReedlineEvent::Menu("completion_menu".to_string()),
        ReedlineEvent::MenuNext,
    ])
}

fn reedline_chord(binding: &KeybindingConfig) -> (KeyModifiers, KeyCode) {
    let chord = &binding.chord;
    let mut modifiers = KeyModifiers::NONE;
    if chord.control {
        modifiers |= KeyModifiers::CONTROL;
    }
    if chord.alt {
        modifiers |= KeyModifiers::ALT;
    }
    if chord.shift {
        modifiers |= KeyModifiers::SHIFT;
    }

    let key = match chord.key {
        KeybindingKey::Char(character) => KeyCode::Char(character),
        KeybindingKey::Tab => KeyCode::Tab,
        KeybindingKey::BackTab => KeyCode::BackTab,
        KeybindingKey::Enter => KeyCode::Enter,
        KeybindingKey::Esc => KeyCode::Esc,
        KeybindingKey::Backspace => KeyCode::Backspace,
        KeybindingKey::Delete => KeyCode::Delete,
        KeybindingKey::Insert => KeyCode::Insert,
        KeybindingKey::Left => KeyCode::Left,
        KeybindingKey::Right => KeyCode::Right,
        KeybindingKey::Up => KeyCode::Up,
        KeybindingKey::Down => KeyCode::Down,
        KeybindingKey::Home => KeyCode::Home,
        KeybindingKey::End => KeyCode::End,
        KeybindingKey::PageUp => KeyCode::PageUp,
        KeybindingKey::PageDown => KeyCode::PageDown,
        KeybindingKey::Function(number) => KeyCode::F(number),
    };
    (modifiers, key)
}

fn reedline_action(action: KeybindingAction) -> ReedlineEvent {
    match action {
        KeybindingAction::Completion => completion_event(),
        KeybindingAction::HistoryMenu => ReedlineEvent::Menu("history_menu".to_string()),
        KeybindingAction::HistorySearch => ReedlineEvent::Menu("history_menu".into()),
        KeybindingAction::OpenEditor => ReedlineEvent::OpenEditor,
        KeybindingAction::ClearScreen => ReedlineEvent::ClearScreen,
        KeybindingAction::InsertNewline => ReedlineEvent::Edit(vec![EditCommand::InsertNewline]),
        KeybindingAction::Submit => ReedlineEvent::SubmitOrNewline,
        KeybindingAction::Cancel => ReedlineEvent::CtrlC,
        KeybindingAction::Eof => ReedlineEvent::CtrlD,
        KeybindingAction::PreviousHistory => ReedlineEvent::PreviousHistory,
        KeybindingAction::NextHistory => ReedlineEvent::NextHistory,
        KeybindingAction::Up => ReedlineEvent::Up,
        KeybindingAction::Down => ReedlineEvent::Down,
        KeybindingAction::Left => ReedlineEvent::Left,
        KeybindingAction::Right => ReedlineEvent::Right,
        KeybindingAction::ToStart => ReedlineEvent::ToStart,
        KeybindingAction::ToEnd => ReedlineEvent::ToEnd,
        KeybindingAction::Pager => pager_event(),
    }
}

fn completion_menu_text_style(theme: &Theme) -> MenuTextStyle {
    let selected = theme.style(SemanticRole::MenuSelected);
    MenuTextStyle {
        text_style: theme.style(SemanticRole::MenuText),
        selected_text_style: selected,
        description_style: theme.style(SemanticRole::MenuFooter),
        match_style: theme.style(SemanticRole::MenuMatch),
        selected_match_style: selected,
    }
}

fn completion_menu(theme: &Theme) -> BorderedMenu {
    BorderedMenu::new(
        "completion_menu",
        &crate::prompt::prompt_indicator(theme),
        completion_menu_text_style(theme),
        theme.clone(),
    )
}

fn secure_editor_buffer(path: &std::path::Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut options = std::fs::OpenOptions::new();
        options
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW);
        let file = options.open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("editor buffer path is not a regular file"));
        }
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
    }
    Ok(())
}

fn secure_history_file(path: &std::path::Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut options = std::fs::OpenOptions::new();
        options
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW);
        let file = options.open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("history path is not a regular file"));
        }
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("history path is not a regular file"));
        }
    }
    Ok(())
}

fn build_editor(
    session: &mut ShellSession,
    color: ColorPolicy,
    theme: &Theme,
    snapshot: Arc<RwLock<ShellUiSnapshot>>,
    completion_snapshot: Arc<RwLock<CompletionSnapshot>>,
    editor_mode: Arc<RwLock<EditorMode>>,
    multiline_paste_seen: Arc<AtomicBool>,
    buffer_file: &std::path::Path,
) -> io::Result<Reedline> {
    let history_settings = session.history_settings();
    let was_stealth = session.stealth_mode();
    if let Some(parent) = history_settings.path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    secure_history_file(&history_settings.path)?;
    let history = SharedHistory::new(SparshHistory::open(
        history_settings.path.clone(),
        history_settings.max_entries,
        history_settings.ignore_consecutive_duplicates,
    )?);
    sparsh_core::HistoryAccess::set_stealth_mode(&history, was_stealth)
        .map_err(io::Error::other)?;
    session.set_history_access(Arc::new(history.clone()));

    let history_menu_state = HistoryMenuState::default();
    let highlighter = SparshHighlighter::new(snapshot, theme.clone())
        .with_abbreviations(session.abbreviations().to_vec())
        .with_history_menu_state(history_menu_state.clone());
    let abbreviations: HashMap<String, String> = session
        .abbreviations()
        .iter()
        .map(|item| (item.name.clone(), item.expansion.clone()))
        .collect();
    let hinter = SparshHinter::new(Arc::clone(&completion_snapshot), theme.clone());
    let completer = SparshCompleter::new(completion_snapshot).with_theme(theme.clone());
    let mut buffer_editor = Command::new(std::env::current_exe()?);
    buffer_editor.arg("--edit-buffer");
    secure_editor_buffer(buffer_file)?;
    Ok(Reedline::create()
        .with_history(Box::new(history.clone()))
        .with_history_exclusion_prefix(Some(" ".into()))
        .with_abbreviations(abbreviations)
        .with_completer(Box::new(completer))
        .with_menu(ReedlineMenu::EngineCompleter(Box::new(completion_menu(
            theme,
        ))))
        .with_menu(ReedlineMenu::HistoryMenu(Box::new(
            interactive_history_menu(theme),
        )))
        .with_hinter(Box::new(hinter))
        .with_quick_completions(true)
        .with_partial_completions(true)
        .with_edit_mode(Box::new(PasteTrackingEmacs::new(
            sparsh_emacs_keybindings(session.keybindings()),
            multiline_paste_seen,
            history,
            history_menu_state,
        )))
        .with_buffer_editor(buffer_editor, buffer_file.to_path_buf())
        .use_bracketed_paste(true)
        .with_validator(Box::new(SparshValidator::new(editor_mode)))
        .with_ansi_colors(color == ColorPolicy::Auto)
        .with_highlighter(Box::new(highlighter)))
}

fn run_interactive_startup(session: &mut ShellSession, theme: &Theme) -> io::Result<Option<i32>> {
    let outcome = session.run_startup_hook();
    // Configuration and the startup hook are done: the start has finished.
    session.finish_startup();
    match outcome {
        Ok(result) => {
            let exit_status = match &result {
                ShellResult::Exit(status) => Some(*status),
                _ => None,
            };
            render_result(&result, theme, true, &mut io::stdout().lock())?;
            if let Some(status) = exit_status {
                return Ok(Some(status));
            }
        }
        Err(error) => {
            render_error(&error, Some("startup()"), theme, &mut io::stderr().lock())?;
        }
    }

    Ok(None)
}

/// `view`: the last structured result, unbounded, in the pager.
fn open_pager(
    last: Option<&spar::InteractiveRuntimeValue>,
    session: &ShellSession,
    theme: &Theme,
) -> io::Result<()> {
    let Some(value) = last else {
        return writeln!(
            io::stderr().lock(),
            "view: nothing to view yet; run a command that prints a table first"
        );
    };
    let text = crate::structured::render_structured_value(
        value,
        theme,
        &crate::data_view::RenderOptions::unbounded(),
    );
    let lines = text.lines().map(str::to_string).collect::<Vec<_>>();
    crate::pager::run(&lines, &session.pager_keybindings(), theme)
}

pub(crate) fn git_repository_root(cwd: &std::path::Path) -> Option<&std::path::Path> {
    cwd.ancestors().find(|path| {
        if path.join(".git").exists() {
            return true;
        }
        path.join("HEAD").is_file()
            && path.join("objects").is_dir()
            && path.join("refs").is_dir()
            && std::fs::read_to_string(path.join("config")).is_ok_and(|config| {
                config
                    .lines()
                    .any(|line| line.trim().replace(' ', "") == "bare=true")
            })
    })
}

pub(crate) fn terminal_width() -> usize {
    #[cfg(unix)]
    {
        for fd in [libc::STDERR_FILENO, libc::STDOUT_FILENO, libc::STDIN_FILENO] {
            let mut size: libc::winsize = unsafe { std::mem::zeroed() };
            if unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut size) } == 0 && size.ws_col > 0 {
                return usize::from(size.ws_col);
            }
        }
    }
    std::env::var("COLUMNS")
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|width| *width > 0)
        .unwrap_or(80)
}

fn prompt_help(name: &str) -> String {
    sparsh_core::help_page(name, &sparsh_core::BuiltinRegistry::new())
        .map(|page| sparsh_core::render_help_text(&page))
        .unwrap_or_else(|| format!("prompt: no help for {name}\n"))
}

fn profile_preference(home: &std::path::Path) -> std::path::PathBuf {
    preference_path(home, "prompt-profile")
}

fn theme_preference(home: &std::path::Path) -> std::path::PathBuf {
    preference_path(home, "prompt-theme")
}

fn preference_path(home: &std::path::Path, name: &str) -> std::path::PathBuf {
    let path = home.join(".sparsh/.compiled").join(name);
    let old = home.join(".sparsh/src/.generated").join(name);
    if !path.exists() && old.is_file() && !old.is_symlink() {
        if let Some(parent) = path.parent() {
            if std::fs::create_dir_all(parent).is_ok() && !parent.is_symlink() {
                let _ = std::fs::copy(old, &path);
            }
        }
    }
    path
}

fn save_selection(path: &std::path::Path, name: &str) -> io::Result<()> {
    std::fs::create_dir_all(path.parent().expect("profile parent"))?;
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&temporary, format!("{name}\n"))?;
    std::fs::rename(temporary, path)
}


fn callback_modes(engine: &sparsh_core::NativePromptEngine) -> String {
    let isolated = engine
        .modules()
        .iter()
        .filter(|module| module.enabled && module.execution == "isolated")
        .count();
    let trusted = engine
        .modules()
        .iter()
        .filter(|module| module.enabled && module.execution == "trusted")
        .count();
    format!("callback execution: {trusted} trusted, {isolated} isolated\n")
}

fn prompt_command(
    source: &str,
    backend: PromptBackend,
    active_backend: &str,
    cache_status: &str,
    engine: &mut Option<sparsh_core::NativePromptEngine>,
    timings: &[sparsh_core::NativePromptTiming],
    last_error: Option<&str>,
    home: Option<&std::path::Path>,
) -> Option<String> {
    let mut words: Vec<_> = source.trim().split_whitespace().collect();
    if words.first() != Some(&"prompt") {
        return None;
    }
    let profile_hierarchy = words.get(1) == Some(&"profile");
    if words.get(1) == Some(&"profile") && words.len() > 2 && words[2] != "--help" {
        words.remove(1);
    }
    if words.get(1) == Some(&"module") && matches!(words.get(2), Some(&"list" | &"inspect")) {
        words.remove(1);
        if words[1] == "list" { words[1] = "modules"; }
    }
    let output = match words.as_slice() {
        ["prompt", "--help"] | ["prompt", "help"] | ["prompt"] => prompt_help("prompt"),
        ["prompt", "profile"] | ["prompt", "profile", "--help"] => prompt_help("prompt profile"),
        ["prompt", "theme"] | ["prompt", "theme", "--help"] => prompt_help("prompt theme"),
        ["prompt", "module"] | ["prompt", "module", "--help"] => prompt_help("prompt module"),
        ["prompt", "timings"] => crate::native_prompt::format_timings(timings),
        ["prompt", "list"] => match engine {
            Some(engine) => {
                let saved = home.and_then(|home| std::fs::read_to_string(profile_preference(home)).ok());
                engine.profiles().iter().map(|profile| format!("{} [{}]{}{}\n", profile.name, profile.source,
                    if engine.active_profile() == Some(profile.name.as_str()) { " (active)" } else { "" },
                    if saved.as_deref().is_some_and(|name| name.trim() == profile.name) { " (saved)" } else { "" })).collect()
            }
            None => "prompt: no native configuration loaded\n".into(),
        },
        ["prompt", "current"] => match engine {
            Some(engine) if profile_hierarchy => {
                let profile = engine.profiles().iter().find(|profile| Some(profile.name.as_str()) == engine.active_profile());
                match profile {
                    Some(profile) => format!("profile: {}\nsource: {}\ntheme: {}\nmodules: {}\n", profile.name, profile.source, engine.theme().name,
                        engine.modules().iter().filter(|module| module.enabled).map(|module| module.id.as_str()).collect::<Vec<_>>().join(", ")),
                    None => "profile: none\n".into(),
                }
            }
            Some(engine) => format!("{}\n", engine.active_profile().unwrap_or("none")),
            None => "prompt: no native configuration loaded\n".into(),
        },
        ["prompt", "use", name] | ["prompt", "save", name] => match engine {
            Some(engine) => match engine.select_profile(name) {
                Ok(()) if words[1] == "save" => match home {
                    Some(home) => match save_selection(&profile_preference(home), name) {
                        Ok(()) => format!("prompt: profile {name} saved\n"),
                        Err(error) => format!("prompt: cannot save profile: {error}\n"),
                    },
                    None => "prompt: HOME is unavailable\n".into(),
                },
                Ok(()) => format!("prompt: profile {name} selected until reload\n"),
                Err(error) => format!("prompt: {error}\n"),
            },
            None => "prompt: no native configuration loaded\n".into(),
        },
        ["prompt", "status"] => {
            let backend = match backend {
                PromptBackend::Native => "native",
                PromptBackend::Builtin => "builtin",
            };
            match engine {
                Some(engine) => format!("backend: {backend}\nactive backend: {active_backend}\ntheme: {}\nenabled modules: {}\n{}", engine.theme().name, engine.modules().iter().filter(|module| module.enabled).count(), callback_modes(engine)),
                None => format!("backend: {backend}\nactive backend: {active_backend}\nnative configuration: unavailable\n"),
            }
        }
        ["prompt", "theme", "list"] => match engine {
            Some(engine) => engine
                .available_themes()
                .iter()
                .map(|theme| {
                    format!(
                        "{}{}\n",
                        theme,
                        if *theme == engine.theme().name {
                            " (active)"
                        } else {
                            ""
                        }
                    )
                })
                .collect(),
            None => "prompt: no native configuration loaded\n".into(),
        },
        ["prompt", "theme", "current"] => match engine {
            Some(engine) => format!("{}\n", engine.theme().name),
            None => "prompt: no native configuration loaded\n".into(),
        },
        ["prompt", "theme", "use", name] => match engine {
            Some(engine) => match engine.select_theme(name) {
                Ok(()) => format!(
                    "prompt: theme {} selected until reload\n",
                    engine.theme().name
                ),
                Err(error) => format!("prompt: {error}\n"),
            },
            None => "prompt: no native configuration loaded\n".into(),
        },
        ["prompt", "theme", "save", name] => match engine {
            Some(engine) => match engine.select_theme(name) {
                Ok(()) => match home {
                    Some(home) => match save_selection(&theme_preference(home), name) {
                        Ok(()) => format!("prompt: theme {name} saved\n"),
                        Err(error) => format!("prompt: cannot save theme: {error}\n"),
                    },
                    None => "prompt: HOME is unavailable\n".into(),
                },
                Err(error) => format!("prompt: {error}\n"),
            },
            None => "prompt: no native configuration loaded\n".into(),
        },
        ["prompt", "module", "enable", id] | ["prompt", "module", "disable", id] => match engine {
            Some(engine) => match engine.set_module_enabled(id, words[2] == "enable") {
                Ok(()) => format!("prompt: module {id} {} for this session\n", if words[2] == "enable" { "enabled" } else { "disabled" }),
                Err(error) => format!("prompt: {error}\n"),
            },
            None => "prompt: no native configuration loaded\n".into(),
        },
        ["prompt", "modules"] => match engine {
            Some(engine) => {
                let mut output = String::new();
                for module in engine.modules() {
                    output.push_str(&format!(
                        "{}: {}\n",
                        module.id,
                        if module.enabled {
                            "enabled"
                        } else {
                            "available"
                        }
                    ));
                }
                if output.is_empty() {
                    "prompt: no modules registered\n".into()
                } else {
                    output
                }
            }
            None => "prompt: no native configuration loaded\n".into(),
        },
        ["prompt", "inspect", ..] if words.len() >= 3 => match engine.as_ref().and_then(|engine| {
            let id = source.trim().strip_prefix("prompt inspect ").or_else(|| source.trim().strip_prefix("prompt module inspect "))?.trim();
            let id = engine.resolve_module_id(id).ok()?;
            engine.modules().iter().find(|module| module.id == id)
        }) {
            Some(module) => {
                let mut details =
                    format!(
                    "{}: {}\nfiles: {}\ndirectories: {}\nrules: {}\ncallback: {}\ncache: {} ms\n",
                    module.id,
                    if module.enabled { "enabled" } else { "available" },
                    module.files.join(", "),
                    module.directories.join(", "),
                    module.rules,
                    module.callback,
                    module.cache_ms,
                );
                details.push_str(&format!(
                    "execution: {}\n",
                    if module.execution == "isolated" {
                        "isolated worker"
                    } else {
                        "trusted in-process"
                    }
                ));
                if module.execution == "isolated" {
                    details.push_str(&format!("deadline: {} ms wall clock (worker killed and reaped)\nallowed environment: {}\nhost reads: allowed; host writes: blocked; network: blocked (Linux bubblewrap)\n", module.deadline_ms, module.allowed_environment.join(", ")));
                } else {
                    details.push_str("deadline: none (trusted callback is not interrupted)\n");
                }
                if let Some(age) = engine
                    .as_ref()
                    .and_then(|engine| engine.cache_age(&module.id))
                {
                    details.push_str(&format!(
                        "cache age: {:.3} ms\n",
                        age.as_secs_f64() * 1_000.0
                    ));
                }
                if let Some(timing) = timings.iter().find(|timing| timing.module == module.id) {
                    details.push_str(&format!(
                        "last execution: {:.3} ms{}\n",
                        timing.elapsed.as_secs_f64() * 1_000.0,
                        if timing.cached { " (cached)" } else { "" }
                    ));
                    details.push_str(&format!("detector matched: {}\nsegments: {}\ndetection: {:.3} ms\ncallback: {:.3} ms\nrender: {:.3} ms\n",
                        timing.matched, timing.segments, timing.detection.as_secs_f64() * 1_000.0,
                        timing.callback.as_secs_f64() * 1_000.0, timing.rendering.as_secs_f64() * 1_000.0));
                    if let Some(error) = &timing.error {
                        details.push_str(&format!("last error: {error}\n"));
                    }
                }
                details
            }
            None => format!("prompt: unknown module: {}\n", words[2..].join(" ")),
        },
        ["prompt", "doctor"] => {
            let backend = match backend {
                PromptBackend::Native => "native",
                PromptBackend::Builtin => "builtin",
            };
            let mut output = format!(
                "backend: {backend}\nactive backend: {active_backend}\nnative configuration: {}\n",
                if engine.is_some() {
                    "loaded"
                } else {
                    "unavailable"
                }
            );
            output.push_str(cache_status);
            if let Some(engine) = engine.as_ref() {
                output.push_str(&format!(
                    "active theme: {}\nregistered themes: {}\n{}",
                    engine.theme().name,
                    engine.available_themes().len(),
                    callback_modes(engine)
                ));
                for module in engine.modules().iter().filter(|module| !module.enabled) {
                    output.push_str(&format!("inactive module: {}\n", module.id));
                }
            }
            if let Some(error) = last_error {
                output.push_str(&format!("last error: {error}\n"));
            }
            for timing in timings.iter().filter(|timing| timing.error.is_some()) {
                output.push_str(&format!(
                    "{}: {}\n",
                    timing.module,
                    timing.error.as_deref().unwrap_or_default()
                ));
            }
            output
        }
        ["prompt", "cache", "clear"] => match engine {
            Some(engine) => {
                engine.clear_cache();
                "prompt: cache cleared\n".into()
            }
            None => "prompt: no native configuration loaded\n".into(),
        },
        ["prompt", "use" | "save" | "preview"] =>
            "prompt: expected a profile name; run `help prompt profile`\n".into(),
        ["prompt", "theme", "use" | "save" | "preview"] =>
            "prompt: expected a theme name; run `help prompt theme`\n".into(),
        ["prompt", "module", "enable" | "disable" | "inspect"] | ["prompt", "inspect"] =>
            "prompt: expected a module ID; run `help prompt module`\n".into(),
        ["prompt", "profil", ..] =>
            "prompt: unknown command `profil`; did you mean `profile`?\n".into(),
        _ => format!("prompt: unknown command; run `help prompt`\n"),
    };
    Some(output)
}

pub fn run_interactive(session: &mut ShellSession, color: ColorPolicy) -> io::Result<i32> {
    let initial_refresh = session.refresh_theme(false);
    if let Some(notice) = initial_refresh.notice {
        writeln!(io::stderr().lock(), "theme: {notice}")?;
    }
    let mut theme = Theme::from_layers(
        color == ColorPolicy::Auto,
        session.theme_file_layer(),
        session.config_theme_layer(),
    );
    let snapshot = Arc::new(RwLock::new(session.ui_snapshot()));
    let completion_snapshot = Arc::new(RwLock::new(session.completion_snapshot()));
    let editor_mode = Arc::new(RwLock::new(EditorMode::Normal));
    let multiline_paste_seen = Arc::new(AtomicBool::new(false));
    let private_buffer_dir = tempfile::tempdir()?;
    let buffer_file = private_buffer_dir.path().join("buffer.spar");
    let mut editor = build_editor(
        session,
        color,
        &theme,
        Arc::clone(&snapshot),
        Arc::clone(&completion_snapshot),
        Arc::clone(&editor_mode),
        Arc::clone(&multiline_paste_seen),
        &buffer_file,
    )?;
    let mut active_config_generation = session.config_generation();
    let mut active_theme_generation = session.theme_generation();
    let mut git = GitProbe::new();
    // Lives across prompts: `cpu` needs the previous sample to compute a delta.
    let mut sampler = SystemSampler::new();
    // Prompt config problems are announced once per loaded config (startup and
    // each `reload`); the red slot marker in the prompt is the persistent hint.
    let mut reported_generation = None::<u64>;
    let mut previous_duration: Option<Duration> = None;
    let mut last_native_error: Option<String> = None;
    let mut native_prompt: Option<sparsh_core::NativePromptEngine> = None;
    let mut native_prompt_generation = None::<u64>;
    let mut native_timings = Vec::<sparsh_core::NativePromptTiming>::new();
    // The last structured result, so `view` can page through all of it.
    let mut last_view: Option<spar::InteractiveRuntimeValue> = None;
    // Stealth state and declarations to restore when the private REPL ends.
    let mut srepl_saved: Option<(bool, String)> = None;

    // Initialize the interactive editor/terminal first, then invoke the single
    // canonical Spar startup() hook before the first prompt. Terminal-aware
    // commands returned from startup() therefore run against a ready TTY.
    if let Some(status) = run_interactive_startup(session, &theme)? {
        return Ok(status);
    }

    loop {
        let profile = std::env::var_os("SPARSH_PROMPT_PROFILE").is_some();
        let loop_started = Instant::now();
        let refresh = session.refresh_theme(false);
        if let Some(notice) = refresh.notice {
            writeln!(io::stderr().lock(), "theme: {notice}")?;
        }
        if active_config_generation != session.config_generation()
            || active_theme_generation != session.theme_generation()
        {
            theme = Theme::from_layers(
                color == ColorPolicy::Auto,
                session.theme_file_layer(),
                session.config_theme_layer(),
            );
            editor = build_editor(
                session,
                color,
                &theme,
                Arc::clone(&snapshot),
                Arc::clone(&completion_snapshot),
                Arc::clone(&editor_mode),
                Arc::clone(&multiline_paste_seen),
                &buffer_file,
            )?;
            active_config_generation = session.config_generation();
            active_theme_generation = session.theme_generation();
        }

        if reported_generation != Some(session.config_generation()) {
            let banner = render_prompt_issues(session.prompt_issues(), &theme);
            if !banner.is_empty() {
                let _ = io::stderr().lock().write_all(banner.as_bytes());
            }
            reported_generation = Some(session.config_generation());
        }

        if let Err(error) = session.refresh_jobs() {
            let stderr = io::stderr();
            render_error(&error, None, &theme, &mut stderr.lock())?;
        }
        let notifications = session.take_job_notifications();
        if !notifications.is_empty() {
            let stderr = io::stderr();
            let mut stderr = stderr.lock();
            for notification in notifications {
                writeln!(stderr, "{notification}")?;
            }
        }
        let current = session.ui_snapshot();
        let before_context = Instant::now();
        if let Ok(mut shared) = snapshot.write() {
            *shared = current.clone();
        }
        if let Ok(mut shared) = completion_snapshot.write() {
            *shared = session.completion_snapshot();
        }
        let prompt_config = session.prompt_config();
        let prompt_state =
            PromptState::new(Duration::from_millis(prompt_config.duration_threshold_ms));
        let mut prompt = None;
        let environment = session.environment_snapshot();
        let before_native = Instant::now();
        let mut active_backend = "builtin";
        let mut native_context = None;
        let bypass = session.config_bypass_reason().map(|reason| {
            if session.is_safe_mode() { "safe" } else if reason.starts_with("configuration disabled") { "disabled" } else { "no-config" }
        });
        if bypass.is_none() && prompt_config.backend == PromptBackend::Native {
            if native_prompt_generation != Some(session.config_generation()) {
                let loading = Instant::now();
                match session.load_native_prompt() {
                    Ok(Some(mut engine)) => {
                        if let Some(home) = current.home() {
                            if let Ok(saved) = std::fs::read_to_string(profile_preference(home)) {
                                let saved = saved.trim();
                                if let Err(error) = engine.select_profile(saved) {
                                    writeln!(io::stderr().lock(), "prompt: saved profile: {error}")?;
                                }
                            }
                        }
                        if let Some(home) = current.home() {
                            if let Ok(saved) = std::fs::read_to_string(theme_preference(home)) {
                                if let Err(error) = engine.select_theme(saved.trim()) {
                                    writeln!(io::stderr().lock(), "prompt: saved theme: {error}")?;
                                }
                            }
                        }
                        native_prompt = Some(engine);
                        last_native_error = None;
                    }
                    Ok(None) => { native_prompt = None; last_native_error = None; }
                    Err(message) if last_native_error.as_deref() != Some(&message) => {
                        writeln!(io::stderr().lock(), "prompt: {message}")?;
                        last_native_error = Some(message);
                    }
                    Err(_) => {}
                }
                native_prompt_generation = Some(session.config_generation());
                if profile {
                    eprintln!("PROFILE load={:?}", loading.elapsed());
                }
            }
            if let Some(engine) = &mut native_prompt {
                let context_started = Instant::now();
                let env_value = |name: &str| {
                    environment
                        .iter()
                        .find(|(key, _)| key == name)
                        .map(|(_, value)| value.to_string_lossy().into_owned())
                };
                let context = sparsh_core::NativePromptContext {
                    cwd: current.cwd().to_path_buf(),
                    previous_cwd: env_value("OLDPWD").map(Into::into),
                    status: session.last_status(),
                    duration_ms: previous_duration
                        .map(|duration| duration.as_millis() as u64)
                        .unwrap_or(0),
                    width: terminal_width(),
                    height: crossterm::terminal::size()
                        .map(|(_, height)| usize::from(height))
                        .unwrap_or(0),
                    jobs: session.jobs_snapshot().len(),
                    user: env_value("USER").or_else(|| env_value("USERNAME")),
                    hostname: env_value("HOSTNAME"),
                    editor_mode: match editor_mode
                        .read()
                        .map(|mode| *mode)
                        .unwrap_or(EditorMode::Normal)
                    {
                        EditorMode::Normal => "normal",
                        EditorMode::Repl => "repl",
                    }
                    .into(),
                    ssh: env_value("SSH_CONNECTION").is_some() || env_value("SSH_TTY").is_some(),
                    home: current.home().map(ToOwned::to_owned),
                    path: env_value("PATH"),
                    repository_root: git_repository_root(current.cwd()).map(ToOwned::to_owned),
                    project_root: crate::project::project_root(current.cwd())
                        .map(ToOwned::to_owned),
                    environment: environment
                        .iter()
                        .map(|(key, value)| {
                            (
                                key.to_string_lossy().into_owned(),
                                value.to_string_lossy().into_owned(),
                            )
                        })
                        .collect(),
                };
                native_context = Some(context.clone());
                let output = engine.render(&context);
                let engine_done = Instant::now();
                native_timings = output.timings.clone();
                for timing in &output.timings {
                    if let Some(message) = &timing.error {
                        let message = format!("{}: {message}", timing.module);
                        if last_native_error.as_deref() != Some(&message) {
                            writeln!(io::stderr().lock(), "prompt: {message}")?;
                            last_native_error = Some(message);
                        }
                    }
                }
                let ascii = environment.iter().any(|(key, value)| {
                    (key == "LC_ALL" || key == "LANG") && (value == "C" || value == "POSIX")
                });
                match crate::native_prompt::render_output(&output, &theme, terminal_width(), ascii)
                {
                    Ok((rendered, marker)) => {
                        prompt = Some(crate::SparshPrompt::native(rendered, marker));
                        active_backend = "native";
                    }
                    Err(message) if last_native_error.as_deref() != Some(&message) => {
                        writeln!(io::stderr().lock(), "prompt: {message}")?;
                        last_native_error = Some(message);
                    }
                    Err(_) => {}
                }
                if profile {
                    eprintln!(
                        "PROFILE before_context={:?} context_prep={:?} engine={:?} output={:?}",
                        before_context.duration_since(loop_started),
                        context_started.duration_since(before_native),
                        engine_done.duration_since(context_started),
                        Instant::now().duration_since(engine_done)
                    );
                }
            }
        }
        let prompt = prompt.or_else(|| bypass.map(|label| {
            crate::SparshPrompt::minimal(label, current.cwd(), current.home(), session.last_status())
        }));
        let prompt = prompt.unwrap_or_else(|| {
            prompt_state.prompt(
                &PromptData {
                    cwd: current.cwd().to_path_buf(),
                    home: current.home().map(ToOwned::to_owned),
                    git: prompt_config
                        .git
                        .enabled
                        .then(|| git.state(current.cwd()))
                        .flatten(),
                    projects: detect_projects(current.cwd()),
                    python_environment: active_python_environment(&current),
                    stealth: session.stealth_mode(),
                    previous_status: session.last_status(),
                    previous_duration,
                    terminal_width: terminal_width(),
                    now: LocalTime::now(),
                    jobs: session.jobs_snapshot().len(),
                    system: sampler.sample(&prompt_config.right.needed_widgets(), current.cwd()),
                },
                prompt_config,
                &theme,
            )
        });
        if profile {
            eprintln!(
                "PROFILE pre_read={:?} before_native={:?}",
                loop_started.elapsed(),
                before_native.duration_since(before_context)
            );
        }
        if let (Some(engine), Ok(mut shared)) = (native_prompt.as_ref(), completion_snapshot.write()) {
            shared.set_prompt_catalog(
                engine.profiles().iter().map(|profile| profile.name.clone()).collect(),
                engine.available_themes().to_vec(),
                engine.modules().iter().map(|module| module.id.clone()).collect(),
            );
        }
        let signal = editor.read_line(&prompt);
        let _ = std::fs::remove_file(&buffer_file);
        let signal = signal.map_err(|error| io::Error::other(error.to_string()))?;
        let saw_multiline_paste = multiline_paste_seen.swap(false, Ordering::AcqRel);
        match signal {
            Signal::Success(source) => {
                let mode = editor_mode
                    .read()
                    .map(|mode| *mode)
                    .unwrap_or(EditorMode::Normal);
                let reviewed_paste =
                    should_review_multiline_submission(mode, &source, saw_multiline_paste);
                let source = if reviewed_paste {
                    match review_multiline_paste(&source, &current, session)? {
                        Some(source) => source,
                        None => continue,
                    }
                } else {
                    source
                };
                let submissions = if reviewed_paste {
                    multiline_submissions(&source)
                } else {
                    vec![source]
                };

                if mode == EditorMode::Normal && submissions.len() == 1 {
                    let command = submissions[0].trim();
                    if command == "prompt reload" {
                        match session.reload_config() {
                            Ok(()) => {
                                writeln!(io::stdout().lock(), "prompt: configuration reloaded")?
                            }
                            Err(error) => writeln!(io::stdout().lock(), "prompt: {error}")?,
                        }
                        continue;
                    }
                    if let Some(args) = command.strip_prefix("prompt preview ").or_else(|| command.strip_prefix("prompt profile preview ")) {
                        let words = args.split_whitespace().collect::<Vec<_>>();
                        let result = match (words.as_slice(), native_prompt.as_mut(), native_context.as_ref()) {
                            ([name], Some(engine), Some(context)) => engine.preview_profile(name, None, context),
                            ([name, theme], Some(engine), Some(context)) => engine.preview_profile(name, Some(theme), context),
                            _ => Err("usage: prompt preview <name> [theme]".into()),
                        }.and_then(|output| {
                            let ascii = environment.iter().any(|(key, value)|
                                (key == "LC_ALL" || key == "LANG") && (value == "C" || value == "POSIX"));
                            crate::native_prompt::preview_live(&output, &theme, terminal_width(), ascii)
                        });
                        match result {
                            Ok(preview) => write!(io::stdout().lock(), "{preview}")?,
                            Err(error) => writeln!(io::stdout().lock(), "prompt: {error}")?,
                        }
                        continue;
                    }
                    if let Some(name) = command.strip_prefix("prompt theme preview ") {
                        let name = name.trim();
                        let result = native_prompt
                            .as_ref()
                            .ok_or_else(|| "no native configuration loaded".to_string())
                            .and_then(|engine| {
                                engine.resolve_named_theme(name)
                            })
                            .and_then(|selected| {
                                let ascii = environment.iter().any(|(key, value)| {
                                    (key == "LC_ALL" || key == "LANG")
                                        && (value == "C" || value == "POSIX")
                                });
                                crate::native_prompt::preview_theme(
                                    &selected,
                                    &theme,
                                    terminal_width(),
                                    ascii,
                                )
                            });
                        match result {
                            Ok(preview) => write!(io::stdout().lock(), "{preview}")?,
                            Err(error) => writeln!(io::stdout().lock(), "prompt: {error}")?,
                        }
                        continue;
                    }
                    if let Some(output) = prompt_command(
                        &submissions[0],
                        prompt_config.backend,
                        active_backend,
                        &session.compiled_config_status(),
                        &mut native_prompt,
                        &native_timings,
                        last_native_error.as_deref(),
                        current.home(),
                    ) {
                        write!(io::stdout().lock(), "{output}")?;
                        continue;
                    }
                }

                let started = Instant::now();
                let mut editor_mode_changed = false;
                for submission in submissions {
                    if mode == EditorMode::Normal {
                        let words: Vec<&str> = submission
                            .trim()
                            .trim_end_matches(';')
                            .split_whitespace()
                            .collect();
                        if words.first() == Some(&REPO_COMMAND)
                            && (words.len() == 1 || words[1..] == ["--editor"])
                        {
                            crate::repo_view::run_repo(session, &theme, words.len() == 2)?;
                            continue;
                        }
                    }
                    if mode == EditorMode::Normal && submission.trim() == VIEW_COMMAND {
                        open_pager(last_view.as_ref(), session, &theme)?;
                        continue;
                    }
                    let stealth_control = matches!(
                        submission.trim().trim_end_matches(';').trim(),
                        "stealth" | "stealth on" | "stealth off" | "stealth status"
                    );
                    let result = if mode == EditorMode::Repl && !stealth_control {
                        session.submit_spar(&submission)
                    } else {
                        let stdout = io::stdout();
                        let mut out = stdout.lock();
                        let mut err = io::stderr().lock();
                        let mut stream_failure = None;
                        let result = session.submit_streaming(&submission, &mut |outcome| {
                            if let Err(error) =
                                crate::render_outcome(outcome, &theme, true, &mut out, &mut err)
                            {
                                stream_failure.get_or_insert(error);
                            }
                        });
                        if let Some(error) = stream_failure {
                            return Err(error.into());
                        }
                        result
                    };
                    if profile {
                        eprintln!("PROFILE submit={:?}", started.elapsed());
                    }
                    match result {
                        Ok(result) => {
                            let exit_status = match result.leaf() {
                                Some(ShellResult::Exit(status)) => Some(*status),
                                _ => None,
                            };
                            if let Some(ShellResult::EditorMode(requested)) = result.leaf() {
                                if let Ok(mut mode) = editor_mode.write() {
                                    *mode = *requested;
                                }
                                if *requested == EditorMode::Repl {
                                    // Private: nothing typed here reaches history, and
                                    // every declaration is dropped when you leave.
                                    srepl_saved = Some((
                                        session.stealth_mode(),
                                        session.declarations_snapshot(),
                                    ));
                                    session.set_stealth_mode(true);
                                    writeln!(
                                        io::stderr().lock(),
                                        "Private Spar REPL: nothing is saved to history and everything declared here is discarded when you leave. Empty line submits a block; Ctrl-D leaves."
                                    )?;
                                }
                                editor_mode_changed = true;
                                break;
                            }
                            let stdout = io::stdout();
                            if let ShellResult::Sequence(_) = &result {
                                // Rendered per statement while it ran.
                            } else {
                                render_result(&result, &theme, true, &mut stdout.lock())?;
                            }
                            if let Some(ShellResult::Structured(value)) = result.leaf() {
                                last_view = Some(value.clone());
                            }
                            if let ShellResult::CommandStatus {
                                diagnostic: Some(diagnostic),
                                ..
                            } = &result
                            {
                                let stderr = io::stderr();
                                render_command_diagnostic(
                                    diagnostic,
                                    Some(&submission),
                                    &theme,
                                    &mut stderr.lock(),
                                )?;
                            }
                            if let Some(status) = exit_status {
                                return Ok(status);
                            }
                        }
                        Err(error) => {
                            let stderr = io::stderr();
                            render_error(&error, Some(&submission), &theme, &mut stderr.lock())?;
                        }
                    }
                }
                previous_duration = Some(started.elapsed());
                if editor_mode_changed {
                    continue;
                }
            }
            Signal::HostCommand(command) => {
                // Key bindings such as `alt+v` arrive here, not as a submission.
                if command == VIEW_COMMAND {
                    open_pager(last_view.as_ref(), session, &theme)?;
                } else if command == PRIVATE_EDITOR_BLOCKED {
                    writeln!(
                        io::stderr().lock(),
                        "Alt+E is unavailable while stealth is on"
                    )?;
                }
            }
            Signal::CtrlC | Signal::ExternalBreak(_) => {
                io::stderr().flush()?;
            }
            Signal::CtrlD => {
                let mode = editor_mode
                    .read()
                    .map(|mode| *mode)
                    .unwrap_or(EditorMode::Normal);
                if mode == EditorMode::Repl {
                    if let Ok(mut mode) = editor_mode.write() {
                        *mode = EditorMode::Normal;
                    }
                    if let Some((was_stealth, declarations)) = srepl_saved.take() {
                        let _ = session.apply_repo_source(&declarations);
                        session.set_stealth_mode(was_stealth);
                    }
                    writeln!(
                        io::stderr().lock(),
                        "left the private REPL: session and history are as they were"
                    )?;
                    continue;
                }
                return Ok(session.last_status());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        completion_menu_text_style, event_contains_multiline_paste_insert, secure_editor_buffer,
        secure_history_file, should_review_multiline_submission, sparsh_emacs_keybindings,
        PasteTrackingEmacs, PRIVATE_EDITOR_BLOCKED,
    };
    use crate::history::{SharedHistory, SparshHistory};
    use crossterm::event::{Event, KeyEvent};
    use nu_ansi_term::{Color, Style};
    use reedline::{EditCommand, EditMode, KeyCode, KeyModifiers, ReedlineEvent, ReedlineRawEvent};
    use sparsh_core::{EditorMode, KeyChord, KeybindingAction, KeybindingConfig};
    use std::sync::{atomic::AtomicBool, Arc};

    #[test]
    fn prompt_diagnostics_handle_exact_commands() {
        let mut engine = None;
        let call = |source: &str, engine: &mut Option<sparsh_core::NativePromptEngine>| {
            super::prompt_command(
                source,
                sparsh_core::PromptBackend::Native,
                "builtin",
                "cache: test\n",
                engine,
                &[],
                None,
                None,
            )
        };
        assert_eq!(
            call("prompt", &mut engine).as_deref(),
            Some(super::prompt_help("prompt").as_str())
        );
        for source in ["prompt --help", "prompt profile --help", "prompt theme --help", "prompt module --help"] {
            assert!(call(source, &mut engine).unwrap().contains("usage"), "{source}");
        }
        assert_eq!(
            call("prompt profile list", &mut engine).as_deref(),
            Some("prompt: no native configuration loaded\n")
        );
        assert!(call("prompt profil list", &mut engine).unwrap().contains("did you mean `profile`"));
        assert!(call("prompt profile use", &mut engine).unwrap().contains("expected a profile name"));
        assert!(call("prompt theme save", &mut engine).unwrap().contains("expected a theme name"));
        assert!(call("prompt module disable", &mut engine).unwrap().contains("expected a module ID"));
        assert_eq!(
            call("prompt cache clear", &mut engine).as_deref(),
            Some("prompt: no native configuration loaded\n")
        );
        assert!(call("prompt doctor", &mut engine)
            .unwrap()
            .contains("backend: native"));
        assert!(call("prompt status", &mut engine)
            .unwrap()
            .contains("active backend: builtin"));
        assert_eq!(
            call("prompt module disable rust", &mut engine).as_deref(),
            Some("prompt: no native configuration loaded\n")
        );
        assert_eq!(
            call("prompt theme list", &mut engine).as_deref(),
            Some("prompt: no native configuration loaded\n")
        );
        assert_eq!(
            call("prompt theme use missing", &mut engine).as_deref(),
            Some("prompt: no native configuration loaded\n")
        );
        assert_eq!(
            call("prompt inspect missing", &mut engine).as_deref(),
            Some("prompt: unknown module: missing\n")
        );
        assert!(call("echo prompt", &mut engine).is_none());
    }

    #[test]
    fn git_repository_root_accepts_worktrees_and_bare_repositories() {
        let temp = tempfile::tempdir().unwrap();
        let worktree = temp.path().join("worktree");
        std::fs::create_dir(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            "gitdir: ../main/.git/worktrees/worktree\n",
        )
        .unwrap();
        assert_eq!(
            super::git_repository_root(&worktree),
            Some(worktree.as_path())
        );

        let bare = temp.path().join("bare.git");
        std::fs::create_dir_all(bare.join("objects")).unwrap();
        std::fs::create_dir_all(bare.join("refs")).unwrap();
        std::fs::write(bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(bare.join("config"), "[core]\n bare = true\n").unwrap();
        assert_eq!(super::git_repository_root(&bare), Some(bare.as_path()));
    }

    #[cfg(unix)]
    #[test]
    fn history_file_is_private_and_symlinks_are_rejected() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("history");
        secure_history_file(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
        secure_history_file(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let link = temp.path().join("history-link");
        symlink(&path, &link).unwrap();
        assert!(secure_history_file(&link).is_err());
    }

    #[test]
    fn alt_e_opens_the_sparsh_owned_buffer_editor() {
        let keybindings = sparsh_emacs_keybindings(&[]);

        assert_eq!(
            keybindings.find_binding(KeyModifiers::ALT, KeyCode::Char('e')),
            Some(ReedlineEvent::OpenEditor)
        );
    }

    #[test]
    fn stealth_blocks_disk_backed_editor_without_changing_normal_binding() {
        let directory = tempfile::tempdir().unwrap();
        let history = SharedHistory::new(
            SparshHistory::open(directory.path().join("history"), 10, false).unwrap(),
        );
        let mut editor = PasteTrackingEmacs::new(
            sparsh_emacs_keybindings(&[]),
            Arc::new(AtomicBool::new(false)),
            history.clone(),
            crate::history::HistoryMenuState::default(),
        );
        let key = || {
            ReedlineRawEvent::try_from(Event::Key(KeyEvent::new(
                KeyCode::Char('e'),
                KeyModifiers::ALT,
            )))
            .unwrap()
        };
        assert!(matches!(
            editor.parse_event(key()),
            ReedlineEvent::OpenEditor
        ));
        sparsh_core::HistoryAccess::set_stealth_mode(&history, true).unwrap();
        assert!(matches!(editor.parse_event(key()),
            ReedlineEvent::ExecuteHostCommand(command) if command == PRIVATE_EDITOR_BLOCKED));
    }

    #[cfg(unix)]
    #[test]
    fn editor_buffer_is_private_and_truncated_before_use() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("buffer");
        std::fs::write(&path, b"old-secret").unwrap();
        secure_editor_buffer(&path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn shift_tab_moves_back_in_the_completion_menu() {
        let keybindings = sparsh_emacs_keybindings(&[]);
        assert_eq!(
            keybindings.find_binding(KeyModifiers::SHIFT, KeyCode::BackTab),
            Some(ReedlineEvent::MenuPrevious)
        );
    }

    #[test]
    fn tab_opens_and_advances_completion_menu() {
        let keybindings = sparsh_emacs_keybindings(&[]);

        assert_eq!(
            keybindings.find_binding(KeyModifiers::NONE, KeyCode::Tab),
            Some(ReedlineEvent::UntilFound(vec![
                ReedlineEvent::Menu("completion_menu".to_string()),
                ReedlineEvent::MenuNext,
            ]))
        );
    }

    #[test]
    fn normal_enter_keeps_the_default_submit_behavior() {
        let keybindings = sparsh_emacs_keybindings(&[]);

        assert_eq!(
            keybindings.find_binding(KeyModifiers::NONE, KeyCode::Enter),
            Some(ReedlineEvent::Enter)
        );
    }

    #[test]
    fn alt_shift_enter_inserts_a_literal_newline() {
        let keybindings = sparsh_emacs_keybindings(&[]);

        assert_eq!(
            keybindings.find_binding(KeyModifiers::ALT | KeyModifiers::SHIFT, KeyCode::Enter),
            Some(ReedlineEvent::Edit(vec![EditCommand::InsertNewline]))
        );
    }

    #[test]
    fn literal_newline_is_not_treated_as_a_bracketed_paste() {
        let event = ReedlineEvent::Edit(vec![EditCommand::InsertNewline]);

        assert!(!event_contains_multiline_paste_insert(&event));
        assert!(!should_review_multiline_submission(
            EditorMode::Normal,
            "printf x | from lines\n|> take(1)",
            false,
        ));
    }

    #[test]
    fn multiline_bracketed_paste_still_requests_review() {
        let event = ReedlineEvent::Edit(vec![EditCommand::InsertString(
            "printf x | from lines\n|> take(1)".to_string(),
        )]);

        assert!(event_contains_multiline_paste_insert(&event));
        assert!(should_review_multiline_submission(
            EditorMode::Normal,
            "printf x | from lines\n|> take(1)",
            true,
        ));
    }

    #[test]
    fn insert_newline_action_can_be_bound_to_a_portable_alternate_chord() {
        let overrides = vec![KeybindingConfig {
            chord: KeyChord::parse("alt+n").unwrap(),
            action: KeybindingAction::InsertNewline,
        }];
        let keybindings = sparsh_emacs_keybindings(&overrides);

        assert_eq!(
            keybindings.find_binding(KeyModifiers::ALT, KeyCode::Char('n')),
            Some(ReedlineEvent::Edit(vec![EditCommand::InsertNewline]))
        );
    }

    #[test]
    fn user_keybindings_override_defaults_without_discarding_other_defaults() {
        let overrides = vec![
            KeybindingConfig {
                chord: KeyChord::parse("alt+e").unwrap(),
                action: KeybindingAction::ClearScreen,
            },
            KeybindingConfig {
                chord: KeyChord::parse("ctrl+r").unwrap(),
                action: KeybindingAction::HistorySearch,
            },
        ];
        let keybindings = sparsh_emacs_keybindings(&overrides);

        assert_eq!(
            keybindings.find_binding(KeyModifiers::ALT, KeyCode::Char('e')),
            Some(ReedlineEvent::ClearScreen)
        );
        assert_eq!(
            keybindings.find_binding(KeyModifiers::CONTROL, KeyCode::Char('r')),
            Some(ReedlineEvent::Menu("history_menu".into()))
        );
        assert_eq!(
            keybindings.find_binding(KeyModifiers::NONE, KeyCode::Tab),
            Some(ReedlineEvent::UntilFound(vec![
                ReedlineEvent::Menu("completion_menu".to_string()),
                ReedlineEvent::MenuNext,
            ]))
        );
    }

    #[test]
    fn completion_menu_uses_high_contrast_option_styles() {
        let styles = completion_menu_text_style(&crate::Theme::colored());

        assert_eq!(styles.text_style, Style::new().fg(Color::White));
        assert_eq!(styles.description_style, Style::new().fg(Color::LightBlue));
        assert_eq!(
            styles.match_style,
            Style::new().fg(Color::LightYellow).bold()
        );
        assert_eq!(
            styles.selected_text_style,
            Style::new().fg(Color::Black).on(Color::LightCyan).bold()
        );
        assert_eq!(styles.selected_match_style, styles.selected_text_style);
    }
}
