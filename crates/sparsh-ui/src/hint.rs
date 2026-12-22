//! The hint line: the signature of the Spar call the cursor is in, otherwise
//! the usual history hint.

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, RwLock};

use reedline::{DefaultHinter, Hinter, History};
use sparsh_core::{
    classify, inline_completion_tail, inline_path_candidates, inline_signature_hint_info,
    CompletionSnapshot, SignatureHint,
};

use crate::{SemanticRole, Theme};

pub struct SparshHinter {
    snapshot: Arc<RwLock<CompletionSnapshot>>,
    history: DefaultHinter,
    theme: Theme,
    /// True while the last hint was a signature, which must never be inserted
    /// into the buffer by the "accept hint" keys.
    showing_signature: bool,
    /// Completion remainder offered when history has nothing; accepted like a history hint.
    completion_tail: String,
    path_worker: Option<PathHintWorker>,
}

struct PathHintRequest {
    line: String,
    cwd: PathBuf,
    home: Option<PathBuf>,
}

struct PathHintResult {
    request: PathHintRequest,
    candidates: Vec<String>,
}

#[derive(Default)]
struct PathHintState {
    pending: Option<PathHintRequest>,
    result: Option<PathHintResult>,
    closed: bool,
}

struct PathHintWorker {
    shared: Arc<(Mutex<PathHintState>, Condvar)>,
}

impl PathHintWorker {
    fn new() -> Option<Self> {
        let shared = Arc::new((Mutex::new(PathHintState::default()), Condvar::new()));
        let worker = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("sparsh-path-hint".into())
            .spawn(move || loop {
                let (lock, wake) = &*worker;
                let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                while state.pending.is_none() && !state.closed {
                    state = wake.wait(state).unwrap_or_else(|e| e.into_inner());
                }
                if state.closed {
                    break;
                }
                let request = state.pending.take().expect("pending path request");
                drop(state);
                let candidates = inline_path_candidates(
                    &request.cwd,
                    request.home.as_deref(),
                    &request.line,
                    request.line.len(),
                );
                let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                if state.closed {
                    break;
                }
                state.result = Some(PathHintResult {
                    request,
                    candidates,
                });
            })
            .ok()?;
        Some(Self { shared })
    }

    fn hint(&self, snapshot: &CompletionSnapshot, line: &str, cursor: usize) -> Option<String> {
        if cursor != line.len() || line.len() > 512 || line.trim().is_empty() {
            return None;
        }
        let (context, span) = classify(line, cursor);
        if matches!(
            context,
            sparsh_core::CompletionContext::SparIdentifier
                | sparsh_core::CompletionContext::Import
                | sparsh_core::CompletionContext::Member
                | sparsh_core::CompletionContext::NoPaths
        ) {
            return None;
        }
        let token = &line[span.clone()];
        if token.is_empty() {
            return None;
        }
        let (cwd, home) = snapshot.path_roots();
        let (lock, wake) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(result) = &state.result {
            let (_, old_span) = classify(&result.request.line, result.request.line.len());
            let old_token = &result.request.line[old_span.clone()];
            if result.request.cwd == cwd
                && result.request.home.as_deref() == home
                && result.request.line[..old_span.start] == line[..span.start]
                && token.starts_with(old_token)
            {
                if let Some(tail) = result.candidates.iter().find_map(|candidate| {
                    candidate
                        .strip_prefix(token)
                        .filter(|tail| !tail.is_empty() && !tail.contains(char::is_whitespace))
                }) {
                    return Some(tail.to_owned());
                }
                if result.request.line == line {
                    return None;
                }
            }
        }
        state.pending = Some(PathHintRequest {
            line: line.into(),
            cwd: cwd.to_path_buf(),
            home: home.map(PathBuf::from),
        });
        wake.notify_one();
        None
    }
}

impl Drop for PathHintWorker {
    fn drop(&mut self) {
        let (lock, wake) = &*self.shared;
        lock.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        wake.notify_one();
    }
}

impl SparshHinter {
    pub fn new(snapshot: Arc<RwLock<CompletionSnapshot>>, theme: Theme) -> Self {
        // The history suggestion is dim gray (xterm 243): readable if you look, but
        // clearly not typed text, so a backspace visibly removes what was there.
        Self {
            snapshot,
            history: DefaultHinter::default().with_style(theme.style(SemanticRole::HintHistory)),
            theme,
            showing_signature: false,
            completion_tail: String::new(),
            path_worker: PathHintWorker::new(),
        }
    }
}

/// `  build(profile: string, release: bool = false)` with the active parameter in
/// bold when colors are on.
pub fn render_signature_hint(hint: &SignatureHint, theme: &Theme) -> String {
    if !theme.enabled() {
        return format!("  {}", hint.text);
    }
    let dim = theme.style(SemanticRole::HintSignature);
    let active = theme.style(SemanticRole::HintActive);
    let range = &hint.active_range;
    format!(
        "  {}{}{}",
        dim.paint(&hint.text[..range.start]),
        active.paint(&hint.text[range.clone()]),
        dim.paint(&hint.text[range.end..]),
    )
}

impl Hinter for SparshHinter {
    fn handle(
        &mut self,
        line: &str,
        pos: usize,
        history: &dyn History,
        use_ansi_coloring: bool,
        cwd: &str,
    ) -> String {
        let signature = self
            .snapshot
            .read()
            .ok()
            .and_then(|snapshot| inline_signature_hint_info(&snapshot, line, pos));
        self.showing_signature = signature.is_some();
        self.completion_tail.clear();
        match signature {
            Some(hint) => {
                let plain = Theme::plain();
                render_signature_hint(
                    &hint,
                    if use_ansi_coloring {
                        &self.theme
                    } else {
                        &plain
                    },
                )
            }
            None => {
                let from_history = self
                    .history
                    .handle(line, pos, history, use_ansi_coloring, cwd);
                if !from_history.is_empty() {
                    return from_history;
                }
                let tail = self.snapshot.read().ok().and_then(|snapshot| {
                    inline_completion_tail(&snapshot, line, pos).or_else(|| {
                        self.path_worker
                            .as_ref()
                            .and_then(|worker| worker.hint(&snapshot, line, pos))
                    })
                });
                match tail {
                    Some(tail) => {
                        let shown = if use_ansi_coloring {
                            self.theme
                                .style(SemanticRole::HintHistory)
                                .paint(&tail)
                                .to_string()
                        } else {
                            tail.clone()
                        };
                        self.completion_tail = tail;
                        shown
                    }
                    None => String::new(),
                }
            }
        }
    }

    fn complete_hint(&self) -> String {
        if self.showing_signature {
            String::new()
        } else if !self.completion_tail.is_empty() {
            self.completion_tail.clone()
        } else {
            self.history.complete_hint()
        }
    }

    fn next_hint_token(&self) -> String {
        if self.showing_signature {
            String::new()
        } else if !self.completion_tail.is_empty() {
            self.completion_tail
                .split_inclusive(['/', '-', '_', '.'])
                .next()
                .unwrap_or("")
                .to_owned()
        } else {
            self.history.next_hint_token()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reedline::FileBackedHistory;

    fn snapshot() -> Arc<RwLock<CompletionSnapshot>> {
        Arc::new(RwLock::new(CompletionSnapshot::for_session(
            std::env::temp_dir(),
            "fn build(profile: string, release: bool = false) -> int { return 0; };",
            &[("build", &["profile", "release"])],
        )))
    }

    #[test]
    fn the_signature_is_the_hint_inside_a_call_and_is_never_accepted() {
        let history = FileBackedHistory::new(10).unwrap();
        let mut hinter = SparshHinter::new(snapshot(), Theme::plain());
        let line = "build(profile: ";
        let hint = hinter.handle(line, line.len(), &history, false, ".");
        assert_eq!(hint, "  build(profile: string, release: bool = false)");
        assert_eq!(hinter.complete_hint(), "");
        assert_eq!(hinter.next_hint_token(), "");
        let receiver_call = "var x = object.build(";
        assert_eq!(
            hinter.handle(receiver_call, receiver_call.len(), &history, false, "."),
            ""
        );
    }

    #[test]
    fn path_hints_arrive_from_one_worker_and_reject_a_changed_cwd() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        std::fs::write(first.path().join("notes-old.txt"), "").unwrap();
        std::fs::write(second.path().join("notes-new.txt"), "").unwrap();
        let snapshot = Arc::new(RwLock::new(CompletionSnapshot::for_session(
            first.path().into(),
            "",
            &[],
        )));
        let history = FileBackedHistory::new(10).unwrap();
        let mut hinter = SparshHinter::new(Arc::clone(&snapshot), Theme::plain());
        let worker = Arc::as_ptr(&hinter.path_worker.as_ref().unwrap().shared);
        let line = "cat notes-";
        let await_hint = |hinter: &mut SparshHinter, expected: &str| {
            for _ in 0..200 {
                if hinter.handle(line, line.len(), &history, false, ".") == expected {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            panic!("path hint {expected:?} did not arrive");
        };
        await_hint(&mut hinter, "old.txt");
        assert_eq!(hinter.complete_hint(), "old.txt");
        let changed_line = "echo notes-";
        assert_eq!(
            hinter.handle(changed_line, changed_line.len(), &history, false, "."),
            "",
            "a result from another command line must not be offered"
        );
        *snapshot.write().unwrap() = CompletionSnapshot::for_session(second.path().into(), "", &[]);
        assert_eq!(
            hinter.handle(line, line.len(), &history, false, "."),
            "",
            "old-cwd result must not be offered"
        );
        await_hint(&mut hinter, "new.txt");
        assert_eq!(
            worker,
            Arc::as_ptr(&hinter.path_worker.as_ref().unwrap().shared)
        );
    }

    #[test]
    fn without_history_the_hint_continues_the_unique_completion_and_is_acceptable() {
        let snapshot = Arc::new(RwLock::new(CompletionSnapshot::for_session(
            std::env::temp_dir(),
            "",
            &[("git", &[])],
        )));
        let history = FileBackedHistory::new(10).unwrap();
        let mut hinter = SparshHinter::new(snapshot, Theme::plain());
        assert_eq!(hinter.handle("gi", 2, &history, false, "."), "t");
        assert_eq!(hinter.complete_hint(), "t");
        assert_eq!(hinter.handle("adb inst", 8, &history, false, "."), "all");
        assert_eq!(hinter.complete_hint(), "all");
        assert_eq!(
            hinter.handle("gi", 1, &history, false, "."),
            "",
            "only at the end of the line"
        );
        assert_eq!(hinter.handle("", 0, &history, false, "."), "");
    }

    #[test]
    fn outside_a_call_the_history_hint_is_used() {
        let history = FileBackedHistory::new(10).unwrap();
        let mut hinter = SparshHinter::new(snapshot(), Theme::plain());
        assert_eq!(hinter.handle("build", 5, &history, false, "."), "");
        assert!(!hinter.showing_signature);
    }

    #[test]
    fn the_active_parameter_is_bold_when_colors_are_on() {
        let hint = SignatureHint {
            text: "f(a: int, b: string)".into(),
            active: 1,
            active_range: 10..19,
        };
        let plain = render_signature_hint(&hint, &Theme::plain());
        assert_eq!(plain, "  f(a: int, b: string)");
        let colored = render_signature_hint(&hint, &Theme::colored());
        assert!(colored.contains("\u{1b}["), "{colored:?}");
        assert!(colored.contains("b: string"));
    }
}
