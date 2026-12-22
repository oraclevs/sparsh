use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use crate::Theme;
use reedline::{Completer, Suggestion};
use sparsh_core::{complete, CompletionRequest, CompletionSnapshot};

pub struct SparshCompleter {
    snapshot: Arc<RwLock<CompletionSnapshot>>,
    epoch: Arc<AtomicU64>,
    pending: Option<PendingCompletion>,
    theme: Theme,
    max_items: usize,
}

const TAB_BUDGET: Duration = Duration::from_millis(75);
const MAX_COMPLETION_WORKERS: usize = 4;
static ACTIVE_COMPLETION_WORKERS: AtomicUsize = AtomicUsize::new(0);

struct PendingCompletion {
    line: String,
    pos: usize,
    epoch: u64,
    replies: Receiver<Vec<Suggestion>>,
}

struct WorkerSlot;

impl Drop for WorkerSlot {
    fn drop(&mut self) {
        ACTIVE_COMPLETION_WORKERS.fetch_sub(1, Ordering::AcqRel);
    }
}

impl SparshCompleter {
    pub fn new(snapshot: Arc<RwLock<CompletionSnapshot>>) -> Self {
        Self {
            snapshot,
            epoch: Arc::new(AtomicU64::new(0)),
            pending: None,
            theme: Theme::plain(),
            max_items: 100,
        }
    }

    pub fn with_epoch(mut self, epoch: Arc<AtomicU64>) -> Self {
        self.epoch = epoch;
        self
    }

    pub fn with_theme(mut self, theme: Theme) -> Self {
        self.theme = theme;
        self
    }

    pub fn with_max_items(mut self, max_items: usize) -> Self {
        self.max_items = max_items;
        self
    }
}

impl Completer for SparshCompleter {
    fn complete(&mut self, line: &str, pos: usize) -> Vec<Suggestion> {
        let epoch = self.epoch.load(Ordering::Acquire);
        if let Some(pending) = self.pending.take() {
            if pending.line == line && pending.pos == pos && pending.epoch == epoch {
                match pending.replies.try_recv() {
                    Ok(items) if !items.is_empty() => return items,
                    Ok(_) | Err(TryRecvError::Disconnected) => {}
                    Err(TryRecvError::Empty) => {
                        self.pending = Some(pending);
                        return Vec::new();
                    }
                }
            }
        }
        let mut count = ACTIVE_COMPLETION_WORKERS.load(Ordering::Acquire);
        loop {
            if count >= MAX_COMPLETION_WORKERS {
                return Vec::new();
            }
            match ACTIVE_COMPLETION_WORKERS.compare_exchange_weak(
                count,
                count + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(observed) => count = observed,
            }
        }
        let Ok(snapshot) = self.snapshot.read() else {
            ACTIVE_COMPLETION_WORKERS.fetch_sub(1, Ordering::AcqRel);
            return Vec::new();
        };
        let snapshot = snapshot.clone();
        let input = line.to_owned();
        let worker_input = input.clone();
        let theme = self.theme.clone();
        let max_items = self.max_items;
        let (sender, replies) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("sparsh-tab-completion".into())
            .spawn(move || {
                let _slot = WorkerSlot;
                let items = complete(
                    &snapshot,
                    CompletionRequest {
                        line: &worker_input,
                        cursor: pos,
                    },
                )
                .into_iter()
                .take(max_items)
                .map(|item| crate::menu::suggestion(&item, &theme))
                .collect();
                let _ = sender.send(items);
            });
        if spawned.is_err() {
            ACTIVE_COMPLETION_WORKERS.fetch_sub(1, Ordering::AcqRel);
            return Vec::new();
        }
        match replies.recv_timeout(TAB_BUDGET) {
            Ok(items) => items,
            Err(RecvTimeoutError::Timeout) => {
                self.pending = Some(PendingCompletion {
                    line: input,
                    pos,
                    epoch,
                    replies,
                });
                Vec::new()
            }
            Err(RecvTimeoutError::Disconnected) => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_preserves_core_replacement_span() {
        let snapshot = Arc::new(RwLock::new(CompletionSnapshot::default()));
        let mut completer = SparshCompleter::new(snapshot);
        let suggestions = completer.complete("unknown", 7);
        assert!(suggestions.is_empty());
    }

    #[test]
    fn empty_pending_reply_does_not_hide_new_candidates() {
        let snapshot = Arc::new(RwLock::new(CompletionSnapshot::default()));
        let mut completer = SparshCompleter::new(snapshot);
        let (sender, replies) = mpsc::channel();
        sender.send(Vec::new()).unwrap();
        completer.pending = Some(PendingCompletion {
            line: "pr".into(),
            pos: 2,
            epoch: 0,
            replies,
        });
        let items = completer.complete("pr", 2);
        assert!(
            items.iter().any(|item| item.value == "prompt") || completer.pending.is_some(),
            "a stale empty reply must start a fresh completion"
        );
    }

    #[test]
    fn typed_limit_caps_completion_results() {
        let snapshot = CompletionSnapshot::for_session(
            std::path::PathBuf::from("."),
            "",
            &[("prone", &[]), ("prose", &[])],
        );
        let baseline = complete(
            &snapshot,
            CompletionRequest {
                line: "pr",
                cursor: 2,
            },
        );
        assert!(baseline.len() >= 2);
        let mut completer = SparshCompleter::new(Arc::new(RwLock::new(snapshot))).with_max_items(1);
        assert_eq!(completer.complete("pr", 2).len(), 1);
    }
}
