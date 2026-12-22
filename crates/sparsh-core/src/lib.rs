mod abbreviation;
mod alias;
pub mod builtin;
mod command_args;
pub mod compiled_config;
mod completion;
mod config;
mod config_home;
mod config_package;
pub mod config_worker;
mod diagnostic;
mod directory;
mod dispatch;
mod environment;
mod execute;
mod function_pipeline;
mod help_pages;
mod history;
mod job;
mod keybinding;
pub mod listing;
pub mod native_prompt;
pub mod output;
mod path;
mod prompt_config;
pub mod prompt_worker;
pub mod recovery;
mod resolver;
mod services;
mod session;
mod shell_input;
mod spa_source;
mod template;
mod theme_command;
mod theme_config;
mod theme_file;
pub mod value;
pub mod watchdog;
mod zdir;

pub use abbreviation::Abbreviation;
pub use builtin::{BuiltinError, BuiltinMetadata, BuiltinOutput, BuiltinRegistry};
pub use completion::{
    classify, clear_completion_cache, complete, completion_cache_entries, completion_debug,
    completion_doctor, inline_completion_tail, inline_path_candidates, inline_signature_hint_info,
    inspect_completion_spec, match_mode, prewarm_user_completions, serve_completion_specs,
    serve_completion_worker, set_match_mode, signature_hint, signature_hint_info,
    update_man_completions, CompletionContext, CompletionItem, CompletionRequest,
    CompletionSnapshot, ItemKind, MatchMode, SignatureHint,
};
pub use config::{
    CompletionConfig, ConfigLoadError, EnvironmentVariableConfig, HistoryConfig, PromptBackend,
    PromptConfig, PromptGitConfig, PromptPathConfig, PromptTimeConfig, ShellSettings, SparshConfig,
    ThemeKindConfig, V1Alignment, V1ColorRole, V1DetectorConfig, V1DetectorPolicy,
    V1DetectorRefresh, V1PathFolding, V1PromptLayout, V1PromptRow, V1PromptSegment, V1SegmentKind,
};
pub use diagnostic::Diagnostic;
pub use help_pages::{help_page, render_text as render_help_text, HelpPage};
pub use history::{HistoryAccess, HistoryRecord, HistorySettings};
pub use job::{JobId, JobState, ShellJob};
pub use keybinding::{
    default_pager_keybindings, merged_pager_keybindings, KeyChord, KeybindingAction,
    KeybindingConfig, KeybindingKey, PagerAction, PagerKeybindingConfig, KEYBINDING_ACTION_NAMES,
    PAGER_ACTION_NAMES,
};
pub use native_prompt::{
    NativePromptContext, NativePromptEngine, NativePromptLayout, NativePromptLayoutNode,
    NativePromptModuleInfo, NativePromptOutput, NativePromptSegment, NativePromptStyle,
    NativePromptTheme, NativePromptTiming,
};
pub use prompt_config::{
    legacy_time_format_to_strftime, parse_color, ColorSpec, NeededWidgets, PromptIssue,
    RightPromptConfig, SlotConfig, SlotSpec, TextStyle, Threshold, Thresholds,
};
pub use session::{
    CommandDiagnostic, CommandKind, EditorMode, PrivateReplCheckpoint, SessionMode, ShellError,
    ShellResult, ShellSession, ShellUiSnapshot, StartupMode, StartupReport, StatementOutcome,
    Supervision,
};
pub use spar::InputCompleteness;
pub use template::{suggest, Piece, Template, WidgetKind, WidgetRef};
pub use theme_config::{PaletteKey, ThemeColor, ThemeLayer, ThemeRole, ThemeStyleSpec};
pub use theme_file::{ThemeFileState, ThemeRefresh, ThemeSource};
pub use value::render_value;
pub use zdir::{rank as rank_directories, DirAlias, DirVisit};

pub const PRODUCT_NAME: &str = "sparsh";

pub fn input_completeness(source: &str) -> InputCompleteness {
    if shell_input::needs_more_input(source) {
        InputCompleteness::Incomplete
    } else {
        let result = spar::input_completeness(source);
        // A native command at the head can make Spar report a complete shell
        // expression before a later structured call has closed.
        let stages = function_pipeline::split_top_level_pipeline(source);
        let structured = stages.iter().skip(1).any(|stage| {
            stage
                .trim_start()
                .split_once('(')
                .is_some_and(|(name, _)| !name.is_empty() && !name.chars().any(char::is_whitespace))
        });
        if result == InputCompleteness::Complete
            && structured
            && stages
                .first()
                .filter(|first| first.len() < source.len())
                .is_some_and(|first| {
                    let tail = &source[first.len() + 1..];
                    spar::input_completeness(tail.trim()) == InputCompleteness::Incomplete
                        || has_unclosed_structured_stage(tail)
                })
        {
            InputCompleteness::Incomplete
        } else {
            result
        }
    }
}

// The parser may report an earlier syntax error before it reaches an open
// delimiter. Keep that stage in Reedline until the developer closes it.
fn has_unclosed_structured_stage(stage: &str) -> bool {
    let bytes = stage.as_bytes();
    let mut stack = Vec::new();
    let mut quote = None;
    let mut block_comment = 0usize;
    let mut line_comment = false;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        let next = bytes.get(index + 1).copied();
        if line_comment {
            if byte == b'\n' {
                line_comment = false;
            }
        } else if block_comment > 0 {
            if byte == b'/' && next == Some(b'*') {
                block_comment += 1;
                index += 1;
            } else if byte == b'*' && next == Some(b'/') {
                block_comment -= 1;
                index += 1;
            }
        } else if let Some(delimiter) = quote {
            if byte == b'\\' {
                index += 1;
            } else if byte == delimiter {
                quote = None;
            }
        } else if byte == b'/' && next == Some(b'/') {
            line_comment = true;
            index += 1;
        } else if byte == b'/' && next == Some(b'*') {
            block_comment = 1;
            index += 1;
        } else if matches!(byte, b'\'' | b'"') {
            quote = Some(byte);
        } else if matches!(byte, b'(' | b'[' | b'{') {
            stack.push(byte);
        } else if matches!(byte, b')' | b']' | b'}') {
            let expected = match byte {
                b')' => b'(',
                b']' => b'[',
                _ => b'{',
            };
            if stack.pop() != Some(expected) {
                return false;
            }
        }
        index += 1;
    }
    !stack.is_empty() || quote.is_some() || block_comment > 0
}

#[cfg(test)]
pub(crate) static PROCESS_STATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    #[test]
    fn identifies_the_core_product() {
        assert_eq!(super::PRODUCT_NAME, "sparsh");
    }

    #[test]
    fn native_head_waits_for_structured_pipeline_call() {
        use super::{input_completeness, InputCompleteness};
        assert_eq!(
            input_completeness("git log | from git-log | where("),
            InputCompleteness::Incomplete
        );
        assert_eq!(
            input_completeness("git log | from git-log | where(\n    predicate: |g| g.keys().contains(value: \"merge\"),"),
            InputCompleteness::Incomplete
        );
        assert_eq!(
            input_completeness("git log | from git-log | where(\n    predicate: |g| g.keys().contains(value: \"merge\"),\n);"),
            InputCompleteness::Complete
        );
        assert_eq!(
            input_completeness("echo foo | grep foo(bar)"),
            InputCompleteness::Complete
        );
        assert_eq!(
            input_completeness("git log | from git-log | where(\n    predicate: |g|,"),
            InputCompleteness::Incomplete
        );
        assert_eq!(
            input_completeness("git log | from git-log | where(\n    predicate: |g|,\n);"),
            InputCompleteness::Complete
        );
        assert_eq!(
            input_completeness("git log | from git-log | where(\n    /* ) | ignored */ predicate: |g| g.keys().contains(value: \"a|b\"),"),
            InputCompleteness::Incomplete
        );
        assert_eq!(
            input_completeness("git log | from git-log | where(\n    /* ) | ignored */ predicate: |g| g.keys().contains(value: \"a|b\"),\n);"),
            InputCompleteness::Complete
        );
        assert_eq!(
            input_completeness("git log | from git-log | where(\n    // ) | ignored\n    predicate: |g| g.keys().contains(value: \"a|b\"),"),
            InputCompleteness::Incomplete
        );
        assert_eq!(
            input_completeness("git log | from git-log | where(\n    // ) | ignored\n    predicate: |g| g.keys().contains(value: \"a|b\"),\n);"),
            InputCompleteness::Complete
        );
        assert_eq!(
            input_completeness("echo foo | cat"),
            InputCompleteness::Complete
        );
    }
}
