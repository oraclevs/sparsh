use std::collections::HashMap;
use std::io::{self, Write};
use std::process::Command;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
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
use crate::git::RefreshPolicy;
use crate::history::{interactive_history_menu, HistoryMenuState, SharedHistory, SparshHistory};
use crate::project::ProjectProbe;
use crate::{
    active_python_environment, is_multiline_paste_candidate, multiline_submissions,
    render_command_diagnostic, render_error, render_prompt_issues, render_result,
    review_multiline_paste, ColorPolicy, GitProbe, LocalTime, PromptData, PromptState,
    SemanticRole, SparshCompleter, SparshHighlighter, SparshHinter, SparshValidator, SystemSampler,
    Theme,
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
        let raw_event: crossterm::event::Event = raw.into();
        let is_bracketed_paste = matches!(&raw_event, crossterm::event::Event::Paste(_));
        let event = self
            .inner
            .parse_event(ReedlineRawEvent::try_from(raw_event).expect("normalized Reedline event"));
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
        if is_bracketed_paste {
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

#[cfg(test)]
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

fn should_confirm_paste(
    mode: EditorMode,
    source: &str,
    saw_paste: bool,
    settings: &sparsh_core::ShellSettings,
) -> bool {
    (should_review_multiline_submission(mode, source, saw_paste)
        && settings.confirm_multiline_paste)
        || (mode == EditorMode::Normal && saw_paste && settings.confirm_all_paste)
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
        KeybindingAction::DeleteBackward => ReedlineEvent::Edit(vec![EditCommand::Backspace]),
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

fn open_session_history(session: &ShellSession) -> io::Result<SharedHistory> {
    let history_settings = session.history_settings();
    if let Some(parent) = history_settings.path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let history = if history_settings.enabled {
        secure_history_file(&history_settings.path)?;
        SparshHistory::open(
            history_settings.path,
            history_settings.max_entries,
            history_settings.ignore_consecutive_duplicates,
        )?
    } else {
        SparshHistory::open_disabled(history_settings.path, history_settings.max_entries)?
    };
    let history = SharedHistory::new(history);
    sparsh_core::HistoryAccess::set_stealth_mode(&history, session.stealth_mode())
        .map_err(io::Error::other)?;
    Ok(history)
}

pub fn attach_noninteractive_history(session: &mut ShellSession) -> io::Result<()> {
    session.set_history_access(Arc::new(open_session_history(session)?));
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "editor construction receives independent session inputs"
)]
fn build_editor(
    session: &mut ShellSession,
    color: ColorPolicy,
    theme: &Theme,
    snapshot: Arc<RwLock<ShellUiSnapshot>>,
    completion_snapshot: Arc<RwLock<CompletionSnapshot>>,
    completion_epoch: Arc<AtomicU64>,
    editor_mode: Arc<RwLock<EditorMode>>,
    multiline_paste_seen: Arc<AtomicBool>,
    buffer_file: &std::path::Path,
) -> io::Result<Reedline> {
    let history = open_session_history(session)?;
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
    let completer = SparshCompleter::new(completion_snapshot)
        .with_epoch(completion_epoch)
        .with_theme(theme.clone())
        .with_max_items(session.completion_config().max_items);
    let mut buffer_editor = Command::new(std::env::current_exe()?);
    buffer_editor.arg("--edit-buffer");
    secure_editor_buffer(buffer_file)?;
    let mut editor = Reedline::create()
        .with_history(Box::new(history.clone()))
        .with_history_exclusion_prefix(Some(" ".into()))
        .with_abbreviations(abbreviations)
        .with_menu(ReedlineMenu::EngineCompleter(Box::new(completion_menu(
            theme,
        ))))
        .with_menu(ReedlineMenu::HistoryMenu(Box::new(
            interactive_history_menu(theme),
        )))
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
        .with_ansi_colors(color == ColorPolicy::Auto);
    if session.completion_config().enabled {
        editor = editor
            .with_completer(Box::new(completer))
            .with_hinter(Box::new(hinter));
    }
    if session.shell_settings().syntax_highlighting {
        editor = editor.with_highlighter(Box::new(highlighter));
    }
    Ok(editor)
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

fn prewarm_completions(session: &ShellSession) {
    if session.config_bypass_reason().is_some() || !session.completion_config().enabled {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("sparsh-completion-warmup".into())
        .spawn(sparsh_core::prewarm_user_completions);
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

/// Treats "unknown prompt profile/theme" as success: a saved choice can outlive the profile it named.
trait StaleName {
    fn filter_stale_name(self) -> Self;
}

impl StaleName for Result<(), String> {
    fn filter_stale_name(self) -> Self {
        match self {
            Err(error)
                if error.starts_with("unknown prompt profile")
                    || error.starts_with("unknown prompt theme")
                    || error.starts_with("unknown prompt layout") =>
            {
                Ok(())
            }
            other => other,
        }
    }
}

/// Applies saved profile, theme, layout and module choices. Names that no longer exist are skipped.
pub(crate) fn apply_saved_state(
    engine: &mut sparsh_core::NativePromptEngine,
    home: &std::path::Path,
) -> Vec<String> {
    let mut problems = Vec::new();
    if let Ok(saved) = std::fs::read_to_string(profile_preference(home)) {
        if let Err(error) = engine.select_profile(saved.trim()).filter_stale_name() {
            problems.push(format!("saved profile: {error}"));
        }
    }
    if let Ok(saved) = std::fs::read_to_string(theme_preference(home)) {
        if let Err(error) = engine.select_theme(saved.trim()).filter_stale_name() {
            problems.push(format!("saved theme: {error}"));
        }
    }
    if let Ok(saved) = std::fs::read_to_string(preference_path(home, "prompt-layout")) {
        if let Err(error) = engine.select_layout(saved.trim()).filter_stale_name() {
            problems.push(format!("saved layout: {error}"));
        }
    }
    if let Ok(saved) = std::fs::read_to_string(disabled_modules_preference(home)) {
        for id in saved.lines().map(str::trim).filter(|id| !id.is_empty()) {
            // a module the active profile does not use is simply not part of this prompt
            let _ = engine.set_module_enabled(id, false);
        }
    }
    problems
}

pub(crate) fn disabled_modules_preference(home: &std::path::Path) -> std::path::PathBuf {
    preference_path(home, "prompt-modules-disabled")
}

fn profile_preference(home: &std::path::Path) -> std::path::PathBuf {
    preference_path(home, "prompt-profile")
}

fn theme_preference(home: &std::path::Path) -> std::path::PathBuf {
    preference_path(home, "prompt-theme")
}

pub(crate) fn preference_path(home: &std::path::Path, name: &str) -> std::path::PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .filter(|path| std::path::Path::new(path).is_absolute())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.join(".local/state"))
        .join("sparsh")
        .join(name)
}

pub(crate) fn save_selection(path: &std::path::Path, name: &str) -> io::Result<()> {
    std::fs::create_dir_all(path.parent().expect("profile parent"))?;
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&temporary, format!("{name}\n"))?;
    std::fs::rename(temporary, path)
}

/// Draws a `prompt` reply at the terminal: messages as written, tables and
/// records through the shared renderer (and remembered as `_` and for `view`),
/// problems as typed diagnostics.
fn show_prompt_reply(
    reply: crate::prompt_cmd::PromptReply,
    command: &str,
    session: &mut ShellSession,
    theme: &Theme,
    last_view: &mut Option<spar::InteractiveRuntimeValue>,
) -> io::Result<()> {
    use crate::prompt_cmd::PromptReply;
    match reply {
        PromptReply::Message(text) => write!(io::stdout().lock(), "{text}"),
        PromptReply::Value(value) => {
            session.set_last_value(value.clone());
            let structured = spar::InteractiveRuntimeValue {
                value,
                stream_preview: false,
                truncated: false,
                presentation: spar::InteractivePresentation::Pipeline,
            };
            render_result(
                &ShellResult::Structured(structured.clone()),
                theme,
                true,
                &mut io::stdout().lock(),
            )?;
            *last_view = Some(structured);
            Ok(())
        }
        PromptReply::Error(diagnostic) => {
            session.set_last_status(diagnostic.status);
            render_error(
                &sparsh_core::ShellError::from(diagnostic),
                Some(command),
                theme,
                &mut io::stderr().lock(),
            )
        }
    }
}

fn apply_active_prompt_theme(
    session: &ShellSession,
    engine: &sparsh_core::NativePromptEngine,
    output: &mut sparsh_core::NativePromptOutput,
) {
    if !engine.follows_shell_theme() {
        return;
    }
    if let Some(source) = session.theme_source() {
        let named = (source.kind == "registered")
            .then_some(source.name.as_deref())
            .flatten()
            .and_then(|name| engine.resolve_named_theme(name).ok());
        if let Some(named) = named {
            output.theme = named;
        } else {
            crate::native_prompt::apply_generated_theme(
                output,
                session.theme_file_layer(),
                session.config_theme_layer(),
            );
        }
    }
}

fn configure_detector_probes(
    git: &mut GitProbe,
    project: &mut ProjectProbe,
    prompt: &sparsh_core::PromptConfig,
) {
    if let Some(detectors) = prompt.v1_detectors {
        let refresh = |policy: sparsh_core::V1DetectorRefresh| match policy {
            sparsh_core::V1DetectorRefresh::OnDirectoryChange => RefreshPolicy::OnDirectoryChange,
            sparsh_core::V1DetectorRefresh::Periodic => RefreshPolicy::Periodic,
            sparsh_core::V1DetectorRefresh::Manual => RefreshPolicy::Manual,
        };
        git.configure(
            Duration::from_millis(detectors.git.timeout_ms),
            Duration::from_millis(detectors.git.cache_ttl_ms),
            refresh(detectors.git.refresh),
        );
        project.configure(
            Duration::from_millis(detectors.project.timeout_ms),
            Duration::from_millis(detectors.project.cache_ttl_ms),
            refresh(detectors.project.refresh),
        );
        if detectors.git.refresh == sparsh_core::V1DetectorRefresh::Manual {
            git.refresh();
        }
        if detectors.project.refresh == sparsh_core::V1DetectorRefresh::Manual {
            project.refresh();
        }
    } else {
        git.configure(
            Duration::from_millis(100),
            Duration::from_secs(1),
            RefreshPolicy::OnDirectoryChange,
        );
        project.configure(
            Duration::from_millis(100),
            Duration::from_secs(1),
            RefreshPolicy::OnDirectoryChange,
        );
    }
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
    let completion_epoch = Arc::new(AtomicU64::new(0));
    let editor_mode = Arc::new(RwLock::new(EditorMode::Normal));
    let multiline_paste_seen = Arc::new(AtomicBool::new(false));
    prewarm_completions(session);
    let mut git = GitProbe::new();
    let mut project = ProjectProbe::new();
    configure_detector_probes(&mut git, &mut project, session.prompt_config());
    let initial_cwd = session.ui_snapshot().cwd().to_path_buf();
    if session.prompt_config().git.enabled {
        let _ = git.state_background(&initial_cwd);
    }
    let _ = project.state_background(&initial_cwd);
    let private_buffer_dir = tempfile::tempdir()?;
    let buffer_file = private_buffer_dir.path().join("buffer.spar");
    let mut editor = build_editor(
        session,
        color,
        &theme,
        Arc::clone(&snapshot),
        Arc::clone(&completion_snapshot),
        Arc::clone(&completion_epoch),
        Arc::clone(&editor_mode),
        Arc::clone(&multiline_paste_seen),
        &buffer_file,
    )?;
    let mut active_config_generation = session.config_generation();
    let mut active_theme_generation = session.theme_generation();
    let mut detector_generation = Some(session.config_generation());
    // Lives across prompts: `cpu` needs the previous sample to compute a delta.
    let mut sampler = SystemSampler::new();
    // Prompt config problems are announced once per loaded config (startup and
    // each `reload`); the red slot marker in the prompt is the persistent hint.
    let mut reported_generation = None::<u64>;
    let mut last_completed: Option<(i32, Duration, Option<i32>)> = None;
    let mut last_native_error: Option<String> = None;
    let mut native_prompt: Option<sparsh_core::NativePromptEngine> = None;
    let mut native_prompt_generation = None::<u64>;
    let mut native_timings = Vec::<sparsh_core::NativePromptTiming>::new();
    // The last structured result, so `view` can page through all of it.
    let mut last_view: Option<spar::InteractiveRuntimeValue> = None;
    // Keep the original live session and pager value without replaying source.
    let mut srepl_saved: Option<(
        bool,
        sparsh_core::PrivateReplCheckpoint,
        Option<spar::InteractiveRuntimeValue>,
    )> = None;

    // Initialize the interactive editor/terminal first, then invoke the single
    // canonical Spar startup() hook before the first prompt. Terminal-aware
    // commands returned from startup() therefore run against a ready TTY.
    if let Some(status) = run_interactive_startup(session, &theme)? {
        return Ok(status);
    }

    loop {
        let profile = std::env::var_os("SPARSH_PROMPT_PROFILE").is_some();
        let loop_started = Instant::now();
        let current = session.ui_snapshot();
        if session.prompt_config().git.enabled {
            let _ = git.state_background(current.cwd());
        }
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
                Arc::clone(&completion_epoch),
                Arc::clone(&editor_mode),
                Arc::clone(&multiline_paste_seen),
                &buffer_file,
            )?;
            active_config_generation = session.config_generation();
            active_theme_generation = session.theme_generation();
            prewarm_completions(session);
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
        let before_context = Instant::now();
        if let Ok(mut shared) = snapshot.write() {
            *shared = current.clone();
        }
        if let Ok(mut shared) = completion_snapshot.write() {
            *shared = session.completion_snapshot();
            completion_epoch.fetch_add(1, Ordering::Release);
        }
        let prompt_config = session.prompt_config();
        let v1_detectors = prompt_config.v1_detectors;
        if detector_generation != Some(session.config_generation()) {
            configure_detector_probes(&mut git, &mut project, prompt_config);
            detector_generation = Some(session.config_generation());
        }
        let wants_project = prompt_config
            .v1_detectors
            .as_ref()
            .is_none_or(|detectors| detectors.project.enabled)
            && prompt_config.v1_layout.as_ref().is_none_or(|layout| {
                layout.rows.iter().any(|row| {
                    row.segments
                        .iter()
                        .chain(&row.right_segments)
                        .any(|segment| {
                            segment.visible
                                && matches!(
                                    segment.kind,
                                    sparsh_core::V1SegmentKind::Project
                                        | sparsh_core::V1SegmentKind::Runtime
                                        | sparsh_core::V1SegmentKind::PackageVersion
                                )
                        })
                })
            });
        let mut project_snapshot = wants_project
            .then(|| project.state_background(current.cwd()))
            .flatten();
        let backend_kind = prompt_config.backend;
        let mut git_snapshot = prompt_config
            .git
            .enabled
            .then(|| git.state_for_prompt(current.cwd()))
            .flatten();
        // A short wait at the command boundary lets local probes finish before
        // the next prompt. Reedline 0.49 has no background repaint signal.
        if backend_kind == PromptBackend::Builtin {
            let deadline = Instant::now() + Duration::from_millis(15);
            while Instant::now() < deadline
                && (git.pending_for(current.cwd())
                    || (wants_project && project.pending_for(current.cwd())))
            {
                std::thread::sleep(Duration::from_millis(1));
                if prompt_config.git.enabled {
                    git_snapshot = git.state_for_prompt(current.cwd());
                }
                if wants_project {
                    project_snapshot = project.state_background(current.cwd());
                }
            }
        }
        let prompt_state =
            PromptState::new(Duration::from_millis(prompt_config.duration_threshold_ms));
        let mut prompt = None;
        let environment = session.environment_snapshot();
        let before_native = Instant::now();
        let mut active_backend = "builtin";
        let mut native_context = None;
        let bypass = session.config_bypass_reason().map(|reason| {
            if session.is_safe_mode() {
                "safe"
            } else if reason.starts_with("configuration disabled") {
                "disabled"
            } else {
                "no-config"
            }
        });
        if bypass.is_none() && prompt_config.backend == PromptBackend::Native {
            if native_prompt_generation != Some(session.config_generation()) {
                let loading = Instant::now();
                match session.load_native_prompt() {
                    Ok(Some(mut engine)) => {
                        if let Some(home) = current.home() {
                            for problem in apply_saved_state(&mut engine, home) {
                                writeln!(io::stderr().lock(), "prompt: {problem}")?;
                            }
                        }
                        native_prompt = Some(engine);
                        last_native_error = None;
                    }
                    Ok(None) => {
                        native_prompt = None;
                        last_native_error = None;
                    }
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
                    status: last_completed.map_or(0, |(status, _, _)| status),
                    duration_ms: last_completed
                        .map(|(_, duration, _)| duration)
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
                    repository_root: project_snapshot
                        .as_ref()
                        .and_then(|snapshot| snapshot.repository_root.clone()),
                    project_root: project_snapshot
                        .as_ref()
                        .and_then(|snapshot| snapshot.root.clone()),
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
                let mut output = engine.render(&context);
                apply_active_prompt_theme(session, engine, &mut output);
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
                let width = terminal_width();
                match crate::native_prompt::render_output_with(&output, &theme, width, ascii) {
                    Ok((rendered, markers)) => {
                        prompt = Some(crate::SparshPrompt::native(
                            rendered.for_editor(width),
                            markers,
                            last_completed.map_or(0, |(status, _, _)| status),
                        ));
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
        let prompt = prompt.or_else(|| {
            bypass.map(|label| {
                crate::SparshPrompt::minimal(
                    label,
                    current.cwd(),
                    current.home(),
                    last_completed.map_or(0, |(status, _, _)| status),
                )
            })
        });
        let prompt = prompt.unwrap_or_else(|| {
            prompt_state.prompt(
                &PromptData {
                    cwd: current.cwd().to_path_buf(),
                    home: current.home().map(ToOwned::to_owned),
                    git: git_snapshot,
                    projects: project_snapshot
                        .as_ref()
                        .map(|snapshot| snapshot.kinds.clone())
                        .unwrap_or_default(),
                    project_name: project_snapshot
                        .as_ref()
                        .and_then(|snapshot| snapshot.root.as_ref())
                        .and_then(|root| root.file_name())
                        .map(|name| name.to_string_lossy().into_owned()),
                    runtime_version: project_snapshot
                        .as_ref()
                        .and_then(|snapshot| snapshot.runtime_version.clone()),
                    package_version: project_snapshot
                        .as_ref()
                        .and_then(|snapshot| snapshot.package_version.clone()),
                    python_environment: active_python_environment(&current),
                    stealth: session.stealth_mode(),
                    previous_status: last_completed.map_or(0, |(status, _, _)| status),
                    previous_signal: last_completed.and_then(|(_, _, signal)| signal),
                    previous_duration: last_completed.map(|(_, duration, _)| duration),
                    terminal_width: terminal_width(),
                    now: LocalTime::now(),
                    clock: None,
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
        if let (Some(engine), Ok(mut shared)) =
            (native_prompt.as_ref(), completion_snapshot.write())
        {
            shared.set_prompt_catalog(
                engine
                    .profiles()
                    .iter()
                    .map(|profile| profile.name.clone())
                    .collect(),
                engine.available_themes().to_vec(),
                engine
                    .modules()
                    .iter()
                    .map(|module| module.id.clone())
                    .collect(),
            );
        }
        let signal = editor.read_line(&prompt);
        let _ = std::fs::remove_file(&buffer_file);
        let signal = signal.map_err(|error| io::Error::other(error.to_string()))?;
        let saw_paste = multiline_paste_seen.swap(false, Ordering::AcqRel);
        match signal {
            Signal::Success(source) => {
                let mode = editor_mode
                    .read()
                    .map(|mode| *mode)
                    .unwrap_or(EditorMode::Normal);
                let pasted_multiline = should_review_multiline_submission(mode, &source, saw_paste);
                let reviewed_paste =
                    should_confirm_paste(mode, &source, saw_paste, session.shell_settings());
                let source = if reviewed_paste {
                    match review_multiline_paste(&source, &current, session)? {
                        Some(source) => source,
                        None => continue,
                    }
                } else {
                    source
                };
                let mut submissions = if pasted_multiline {
                    multiline_submissions(&source)
                } else {
                    vec![source]
                };

                if mode == EditorMode::Normal && submissions.len() == 1 {
                    let command = submissions[0].trim();
                    if command == "prompt cache clear" && v1_detectors.is_some() {
                        git.refresh();
                        project.refresh();
                        writeln!(io::stdout().lock(), "prompt: detector cache cleared")?;
                        continue;
                    }
                    if command == "prompt reload" {
                        match session.reload_config() {
                            Ok(()) => {
                                writeln!(io::stdout().lock(), "prompt: configuration reloaded")?
                            }
                            Err(error) => writeln!(io::stdout().lock(), "prompt: {error}")?,
                        }
                        continue;
                    }
                    if let Some(args) = command
                        .strip_prefix("prompt preview ")
                        .or_else(|| command.strip_prefix("prompt profile preview "))
                    {
                        let words = args.split_whitespace().collect::<Vec<_>>();
                        let result = match (
                            words.as_slice(),
                            native_prompt.as_mut(),
                            native_context.as_ref(),
                        ) {
                            ([name], Some(engine), Some(context)) => {
                                engine.preview_profile(name, None, context)
                            }
                            ([name, theme], Some(engine), Some(context)) => {
                                engine.preview_profile(name, Some(theme), context)
                            }
                            _ => Err("usage: prompt preview <name> [theme]".into()),
                        }
                        .and_then(|mut output| {
                            if words.len() == 1 {
                                if let Some(engine) = native_prompt.as_ref() {
                                    apply_active_prompt_theme(session, engine, &mut output);
                                }
                            }
                            let ascii = environment.iter().any(|(key, value)| {
                                (key == "LC_ALL" || key == "LANG")
                                    && (value == "C" || value == "POSIX")
                            });
                            crate::native_prompt::preview_live(
                                &output,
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
                    if let Some(name) = command.strip_prefix("prompt theme preview ") {
                        let name = name.trim();
                        let result = native_prompt
                            .as_ref()
                            .ok_or_else(|| "no native configuration loaded".to_string())
                            .and_then(|engine| {
                                let selected = engine.resolve_named_theme(name)?;
                                let ascii = environment.iter().any(|(key, value)| {
                                    (key == "LC_ALL" || key == "LANG")
                                        && (value == "C" || value == "POSIX")
                                });
                                crate::native_prompt::preview_theme(
                                    &selected,
                                    engine.layout(),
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
                    // `prompt profile list | where(...)`: the left side is data, the rest is an ordinary pipeline.
                    if let Some((left, stages)) = crate::prompt_cmd::value_pipeline(command) {
                        if left.starts_with("prompt ") {
                            let context = crate::prompt_cmd::PromptContext {
                                backend: backend_kind,
                                active_backend,
                                cache_status: &session.compiled_config_status(),
                                timings: &native_timings,
                                last_error: last_native_error.as_deref(),
                                home: current.home(),
                            };
                            match crate::prompt_cmd::run_v1(
                                left,
                                session.prompt_config().v1_layout.as_ref(),
                                session.config_theme_name(),
                            )
                            .or_else(|| crate::prompt_cmd::run(left, &mut native_prompt, &context))
                            {
                                Some(crate::prompt_cmd::PromptReply::Value(value)) => {
                                    session.set_last_value(value);
                                    submissions = vec![format!("_ | {stages}")];
                                }
                                Some(reply) => {
                                    show_prompt_reply(
                                        reply,
                                        left,
                                        session,
                                        &theme,
                                        &mut last_view,
                                    )?;
                                    continue;
                                }
                                None => {}
                            }
                        }
                    }
                    let context = crate::prompt_cmd::PromptContext {
                        backend: backend_kind,
                        active_backend,
                        cache_status: &session.compiled_config_status(),
                        timings: &native_timings,
                        last_error: last_native_error.as_deref(),
                        home: current.home(),
                    };
                    if let Some(reply) = crate::prompt_cmd::run_v1(
                        &submissions[0],
                        session.prompt_config().v1_layout.as_ref(),
                        session.config_theme_name(),
                    )
                    .or_else(|| {
                        crate::prompt_cmd::run(&submissions[0], &mut native_prompt, &context)
                    }) {
                        show_prompt_reply(reply, &submissions[0], session, &theme, &mut last_view)?;
                        continue;
                    }
                }

                let started = Instant::now();
                let mut editor_mode_changed = false;
                let mut completed_signal = None;
                let foreground_command = submissions.iter().any(|command| {
                    let command = command.trim();
                    command != "reload"
                        && !command.starts_with("theme ")
                        && !command.starts_with("prompt ")
                });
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
                    if mode == EditorMode::Repl
                        && submission.trim().trim_end_matches(';').trim() == "stealth off"
                    {
                        writeln!(
                            io::stderr().lock(),
                            "private REPL keeps history disabled until Ctrl-D"
                        )?;
                        continue;
                    }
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
                            return Err(error);
                        }
                        result
                    };
                    completed_signal =
                        result.as_ref().ok().and_then(|result| match result.leaf() {
                            Some(ShellResult::Process(outcome)) => outcome.signal,
                            _ => None,
                        });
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
                                if *requested == EditorMode::Repl {
                                    match session.begin_private_repl() {
                                        Ok(checkpoint) => {
                                            let was_stealth = session.stealth_mode();
                                            session.set_stealth_mode(true);
                                            if session.stealth_mode() {
                                                if let Ok(mut mode) = editor_mode.write() {
                                                    *mode = EditorMode::Repl;
                                                    srepl_saved = Some((
                                                        was_stealth,
                                                        checkpoint,
                                                        last_view.take(),
                                                    ));
                                                    writeln!(
                                                        io::stderr().lock(),
                                                        "Private Spar REPL: declarations and history entered here are discarded on Ctrl-D. External effects from commands are not undone. Empty line submits a block."
                                                    )?;
                                                } else {
                                                    session.restore_private_repl(checkpoint);
                                                    session.set_stealth_mode(was_stealth);
                                                    writeln!(
                                                        io::stderr().lock(),
                                                        "private REPL could not change editor mode"
                                                    )?;
                                                }
                                            } else {
                                                session.restore_private_repl(checkpoint);
                                                writeln!(
                                                    io::stderr().lock(),
                                                    "private REPL could not disable history"
                                                )?;
                                            }
                                        }
                                        Err(error) => {
                                            render_error(
                                                &error,
                                                Some(&submission),
                                                &theme,
                                                &mut io::stderr().lock(),
                                            )?;
                                        }
                                    }
                                } else if let Ok(mut mode) = editor_mode.write() {
                                    *mode = *requested;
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
                if v1_detectors.as_ref().is_none_or(|detectors| {
                    detectors.git.refresh != sparsh_core::V1DetectorRefresh::Manual
                }) {
                    git.invalidate();
                }
                if v1_detectors.as_ref().is_none_or(|detectors| {
                    detectors.project.refresh != sparsh_core::V1DetectorRefresh::Manual
                }) {
                    project.invalidate();
                }
                if foreground_command {
                    last_completed =
                        Some((session.last_status(), started.elapsed(), completed_signal));
                }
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
                    let Some((was_stealth, checkpoint, saved_view)) = srepl_saved.take() else {
                        writeln!(
                            io::stderr().lock(),
                            "private REPL has no checkpoint to restore; remaining in private mode"
                        )?;
                        continue;
                    };
                    session.restore_private_repl(checkpoint);
                    session.set_stealth_mode(was_stealth);
                    last_view = saved_view;
                    if let Ok(mut mode) = editor_mode.write() {
                        *mode = EditorMode::Normal;
                    }
                    writeln!(
                        io::stderr().lock(),
                        "left the private REPL: earlier declarations restored; private input stayed out of history; external effects are not undone"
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
        secure_history_file, should_confirm_paste, should_review_multiline_submission,
        sparsh_emacs_keybindings, PasteTrackingEmacs, PRIVATE_EDITOR_BLOCKED,
    };
    use crate::history::{SharedHistory, SparshHistory};
    use crossterm::event::{Event, KeyEvent};
    use nu_ansi_term::{Color, Style};
    use reedline::{EditCommand, EditMode, KeyCode, KeyModifiers, ReedlineEvent, ReedlineRawEvent};
    use sparsh_core::{EditorMode, KeyChord, KeybindingAction, KeybindingConfig, ShellSettings};
    use std::sync::{atomic::AtomicBool, Arc};

    #[test]
    fn prompt_commands_answer_with_typed_replies() {
        use crate::prompt_cmd::{run, PromptContext, PromptReply};
        let mut engine = None;
        let call = |source: &str, engine: &mut Option<sparsh_core::NativePromptEngine>| {
            let context = PromptContext {
                backend: sparsh_core::PromptBackend::Native,
                active_backend: "builtin",
                cache_status: "cache: test\n",
                timings: &[],
                last_error: None,
                home: None,
            };
            run(source, engine, &context).expect("a prompt command")
        };
        let code = |reply: PromptReply| match reply {
            PromptReply::Error(diagnostic) => diagnostic.code,
            PromptReply::Message(_) => "message".into(),
            PromptReply::Value(_) => "value".into(),
        };
        let message = |reply: PromptReply| match reply {
            PromptReply::Message(text) => text,
            _ => panic!("expected a message"),
        };
        assert!(message(call("prompt", &mut engine)).contains("usage"));
        for source in [
            "prompt --help",
            "prompt profile --help",
            "prompt layout --help",
            "prompt theme --help",
            "prompt module --help",
        ] {
            assert!(
                message(call(source, &mut engine)).contains("usage"),
                "{source}"
            );
        }
        // Everything that needs the native engine reports one typed problem when none is loaded.
        for source in [
            "prompt profile list",
            "prompt cache clear",
            "prompt module disable rust",
            "prompt theme list",
            "prompt theme set missing",
            "prompt layout set compact",
        ] {
            assert_eq!(
                code(call(source, &mut engine)),
                "prompt.no-configuration",
                "{source}"
            );
        }
        let unknown = match call("prompt profil list", &mut engine) {
            PromptReply::Error(diagnostic) => diagnostic,
            _ => panic!("expected a diagnostic"),
        };
        assert_eq!(unknown.code, "prompt.unknown-command");
        assert_eq!(
            unknown.suggestion.as_deref(),
            Some("did you mean `profile`?")
        );
        assert_eq!(
            code(call("prompt profile set", &mut engine)),
            "prompt.usage"
        );
        assert_eq!(code(call("prompt theme set", &mut engine)), "prompt.usage");
        assert_eq!(code(call("prompt layout set", &mut engine)), "prompt.usage");
        assert_eq!(
            code(call("prompt theme save x", &mut engine)),
            "prompt.removed"
        );
        assert_eq!(
            code(call("prompt module disable", &mut engine)),
            "prompt.usage"
        );
        assert_eq!(
            code(call("prompt inspect missing", &mut engine)),
            "prompt.unknown-module"
        );
        // Status and doctor are records, so they can be queried instead of parsed.
        for (source, field) in [
            ("prompt status", "active backend"),
            ("prompt doctor", "native configuration"),
        ] {
            match call(source, &mut engine) {
                PromptReply::Value(spar::Value::Object(fields)) => {
                    assert!(fields.get(field).is_some(), "{source}: {fields:?}");
                    assert_eq!(
                        fields.get("backend"),
                        Some(&spar::Value::String("native".into())),
                        "{source}"
                    );
                }
                _ => panic!("{source} should be a record"),
            }
        }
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
            crate::project::git_repository_root(&worktree),
            Some(worktree.as_path())
        );

        let bare = temp.path().join("bare.git");
        std::fs::create_dir_all(bare.join("objects")).unwrap();
        std::fs::create_dir_all(bare.join("refs")).unwrap();
        std::fs::write(bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(bare.join("config"), "[core]\n bare = true\n").unwrap();
        assert_eq!(
            crate::project::git_repository_root(&bare),
            Some(bare.as_path())
        );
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
            "printf x | from lines\n| take(1)",
            false,
        ));
    }

    #[test]
    fn multiline_bracketed_paste_still_requests_review() {
        let event = ReedlineEvent::Edit(vec![EditCommand::InsertString(
            "printf x | from lines\n| take(1)".to_string(),
        )]);

        assert!(event_contains_multiline_paste_insert(&event));
        assert!(should_review_multiline_submission(
            EditorMode::Normal,
            "printf x | from lines\n| take(1)",
            true,
        ));
    }

    #[test]
    fn bracketed_single_line_paste_is_tracked_separately_from_typed_input() {
        let directory = tempfile::tempdir().unwrap();
        let history = SharedHistory::new(
            SparshHistory::open(directory.path().join("history"), 10, false).unwrap(),
        );
        let seen = Arc::new(AtomicBool::new(false));
        let mut editor = PasteTrackingEmacs::new(
            sparsh_emacs_keybindings(&[]),
            Arc::clone(&seen),
            history,
            crate::history::HistoryMenuState::default(),
        );
        editor.parse_event(
            ReedlineRawEvent::try_from(Event::Key(KeyEvent::new(
                KeyCode::Char('x'),
                KeyModifiers::NONE,
            )))
            .unwrap(),
        );
        assert!(!seen.load(std::sync::atomic::Ordering::Acquire));
        editor.parse_event(ReedlineRawEvent::try_from(Event::Paste("echo x".into())).unwrap());
        assert!(seen.load(std::sync::atomic::Ordering::Acquire));
    }

    #[test]
    fn always_confirm_reviews_single_line_paste_without_reviewing_typed_text() {
        let mut settings = ShellSettings::default();
        assert!(!should_confirm_paste(
            EditorMode::Normal,
            "echo x",
            true,
            &settings
        ));
        settings.confirm_all_paste = true;
        assert!(should_confirm_paste(
            EditorMode::Normal,
            "echo x",
            true,
            &settings
        ));
        assert!(!should_confirm_paste(
            EditorMode::Normal,
            "echo x",
            false,
            &settings
        ));
        assert!(!should_confirm_paste(
            EditorMode::Repl,
            "echo x",
            true,
            &settings
        ));
    }

    #[test]
    fn typed_delete_backward_keybinding_uses_editor_backspace() {
        let overrides = vec![KeybindingConfig {
            chord: KeyChord::parse("alt+x").unwrap(),
            action: KeybindingAction::DeleteBackward,
        }];
        let keybindings = sparsh_emacs_keybindings(&overrides);
        assert_eq!(
            keybindings.find_binding(KeyModifiers::ALT, KeyCode::Char('x')),
            Some(ReedlineEvent::Edit(vec![EditCommand::Backspace]))
        );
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
