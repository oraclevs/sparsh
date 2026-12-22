use reedline::{
    EditCommand, FileBackedHistory, History, HistoryItem, HistoryItemId, HistorySessionId,
    MenuTextStyle, ReedlineEvent, Result as ReedlineResult, SearchDirection, SearchQuery,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::bordered_menu::BorderedMenu;
use crate::{SemanticRole, Theme};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

#[derive(Clone, Default)]
pub(crate) struct HistoryMenuState(Arc<Mutex<HistoryMenuSnapshot>>);

#[derive(Default)]
struct HistoryMenuSnapshot {
    armed: bool,
    original: Option<(String, usize)>,
    last_rendered: Option<(String, usize)>,
}

impl HistoryMenuState {
    /// Called when Ctrl+R opens the menu, before Reedline's first repaint.
    pub(crate) fn arm(&self) {
        if let Ok(mut state) = self.0.lock() {
            state.armed = true;
            state.original = state.last_rendered.clone();
        }
    }

    /// Called from the highlighter during the first repaint after activation.
    /// Keeping the first snapshot prevents each typed query character from
    /// overwriting the original edit buffer.
    pub(crate) fn capture(&self, line: &str, cursor: usize) {
        if let Ok(mut state) = self.0.lock() {
            if line.is_char_boundary(cursor) {
                let current = (line.to_string(), cursor);
                if state.armed && state.original.is_none() {
                    state.original = Some(current.clone());
                }
                state.last_rendered = Some(current);
            }
        }
    }

    /// Called when a menu selection is accepted, or the search ends otherwise.
    pub(crate) fn disarm(&self) {
        if let Ok(mut state) = self.0.lock() {
            state.armed = false;
            state.original = None;
        }
    }

    /// Restore the buffer and byte-position cursor on Escape. The caller
    /// returns this event instead of the bare Escape event.
    pub(crate) fn cancel_event(&self) -> Option<ReedlineEvent> {
        let mut state = self.0.lock().ok()?;
        if !state.armed {
            return None;
        }
        state.armed = false;
        let (buffer, position) = state.original.take()?;
        Some(ReedlineEvent::Multiple(vec![
            ReedlineEvent::Edit(vec![
                EditCommand::SelectAll,
                EditCommand::InsertString(buffer),
                EditCommand::MoveToPosition {
                    position,
                    select: false,
                },
            ]),
            ReedlineEvent::Esc,
        ]))
    }
}

/// Reedline's history completer already searches backward by substring and
/// deduplicates command text; this menu uses that provider and the existing
/// Stow-aware history database with Sparsh's bordered shell menu.
pub(crate) fn interactive_history_menu(theme: &Theme) -> BorderedMenu {
    let selected = theme.style(SemanticRole::MenuSelected);
    let styles = MenuTextStyle {
        text_style: theme.style(SemanticRole::MenuText),
        selected_text_style: selected,
        description_style: theme.style(SemanticRole::MenuFooter),
        match_style: theme.style(SemanticRole::MenuMatch),
        selected_match_style: selected,
    };
    BorderedMenu::history("history> ", styles, theme.clone())
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// What a submitted line is, so later features can sort history by intent.
fn command_kind(command: &str) -> &'static str {
    let first = command.split_whitespace().next().unwrap_or("");
    match first {
        "cd" | "z" | "pushd" | "popd" => "dir",
        "fn" | "function" | "var" | "const" | "struct" | "enum" | "type" | "import" | "if"
        | "for" | "while" | "loop" | "return" => "spar",
        _ => "command",
    }
}

#[derive(Clone, Debug)]
struct CommandRecord {
    ts: u64,
    command: String,
    cwd: String,
    kind: String,
}

impl CommandRecord {
    fn to_line(&self) -> String {
        json!({"t": "cmd", "ts": self.ts, "cmd": self.command, "cwd": self.cwd, "kind": self.kind})
            .to_string()
    }
}

/// The structured history file: JSON Lines, one record per line.
/// `{"t":"cmd","ts":..,"cmd":..,"cwd":..,"kind":..}` is a submitted command and
/// Legacy `{"t":"dir",...}` visits are read for explicit migration only.
/// A line that is not JSON is a command from the old plain-text format.
struct Store {
    path: PathBuf,
    capacity: usize,
    commands: VecDeque<CommandRecord>,
    /// path -> (visit count, last visit)
    directories: BTreeMap<PathBuf, (u64, u64)>,
    /// `z --set` short names
    aliases: BTreeMap<String, PathBuf>,
    /// Bookmark journal entries from the previous development format, read once for migration.
    legacy_bookmarks: BTreeMap<String, PathBuf>,
    read_legacy_bookmarks: bool,
    cwd: String,
}

impl Store {
    fn load(path: PathBuf, capacity: usize) -> std::io::Result<Self> {
        let store = Self::load_raw(path, capacity)?;
        store.bookmark_map()?;
        Ok(store)
    }

    fn load_raw(path: PathBuf, capacity: usize) -> std::io::Result<Self> {
        let mut store = Self::empty(path, capacity, true);
        let file = match OpenOptions::new().read(true).open(&store.path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(store),
            Err(error) => return Err(error),
        };
        for line in BufReader::new(file).lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Value>(&line) {
                Ok(value) if value.is_object() => store.apply(&value),
                _ => {
                    let command = line.replace("<\\n>", "\n");
                    store.push_command(CommandRecord {
                        ts: 0,
                        kind: command_kind(&command).into(),
                        command,
                        cwd: String::new(),
                    });
                }
            }
        }
        // Legacy history stays byte-for-byte intact until the user edits history.
        Ok(store)
    }

    fn empty(path: PathBuf, capacity: usize, read_legacy_bookmarks: bool) -> Self {
        Self {
            path,
            capacity,
            commands: VecDeque::new(),
            directories: BTreeMap::new(),
            aliases: BTreeMap::new(),
            legacy_bookmarks: BTreeMap::new(),
            read_legacy_bookmarks,
            cwd: String::new(),
        }
    }

    fn apply(&mut self, value: &Value) {
        let ts = value["ts"].as_u64().unwrap_or(0);
        match value["t"].as_str() {
            Some("cmd") => {
                if let Some(command) = value["cmd"].as_str() {
                    self.push_command(CommandRecord {
                        ts,
                        command: command.to_string(),
                        cwd: value["cwd"].as_str().unwrap_or("").to_string(),
                        kind: value["kind"].as_str().unwrap_or("command").to_string(),
                    });
                }
            }
            Some("dir") => {
                if let Some(path) = value["path"].as_str() {
                    let entry = self
                        .directories
                        .entry(PathBuf::from(path))
                        .or_insert((0, 0));
                    entry.0 += value["n"].as_u64().unwrap_or(1);
                    entry.1 = entry.1.max(ts);
                    self.cwd = path.to_string();
                }
            }
            Some("alias") => {
                if let (Some(name), Some(path)) = (value["name"].as_str(), value["path"].as_str()) {
                    self.aliases.insert(name.to_string(), PathBuf::from(path));
                }
            }
            Some("unalias") => {
                if let Some(name) = value["name"].as_str() {
                    self.aliases.remove(name);
                }
            }
            Some("bookmark") => {
                if let (Some(name), Some(path)) = (value["name"].as_str(), value["path"].as_str()) {
                    self.legacy_bookmarks
                        .insert(name.to_string(), PathBuf::from(path));
                }
            }
            Some("unbookmark") => {
                if let Some(name) = value["name"].as_str() {
                    self.legacy_bookmarks.remove(name);
                }
            }
            _ => {}
        }
    }

    fn push_command(&mut self, record: CommandRecord) {
        if self.capacity > 0 && self.commands.len() == self.capacity {
            self.commands.pop_front();
        }
        self.commands.push_back(record);
    }

    fn open_lock(&self) -> std::io::Result<std::fs::File> {
        Self::open_lock_for(&self.path)
    }

    fn open_lock_for(path: &Path) -> std::io::Result<std::fs::File> {
        let mut name = path.as_os_str().to_os_string();
        name.push(".lock");
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true);
        #[cfg(unix)]
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        options.open(PathBuf::from(name))
    }

    fn bookmark_path(&self) -> PathBuf {
        let mut name = self.path.as_os_str().to_os_string();
        name.push(".bookmarks");
        PathBuf::from(name)
    }

    fn read_bookmark_map(path: &Path) -> std::io::Result<Option<BTreeMap<String, PathBuf>>> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        options.custom_flags(libc::O_NOFOLLOW);
        let file = match options.open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if !file.metadata()?.is_file() {
            return Err(std::io::Error::other("bookmark path is not a regular file"));
        }
        serde_json::from_reader(file)
            .map(Some)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
    }

    fn bookmark_map_locked(&self, path: &Path) -> std::io::Result<BTreeMap<String, PathBuf>> {
        if let Some(bookmarks) = Self::read_bookmark_map(path)? {
            return Ok(bookmarks);
        }
        if !self.read_legacy_bookmarks {
            return Ok(BTreeMap::new());
        }
        // Import old bookmark journal records once; never rewrite the history file.
        let bookmarks = Self::load_raw(self.path.clone(), self.capacity)?.legacy_bookmarks;
        Self::write_atomic(path, &serde_json::to_vec(&bookmarks)?)?;
        Ok(bookmarks)
    }

    fn bookmark_map(&self) -> std::io::Result<BTreeMap<String, PathBuf>> {
        let path = self.bookmark_path();
        let mut lock = fd_lock::RwLock::new(Self::open_lock_for(&path)?);
        let _guard = lock.write()?;
        self.bookmark_map_locked(&path)
    }

    fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let parent = path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut replacement = tempfile::NamedTempFile::new_in(parent)?;
        replacement.write_all(bytes)?;
        replacement.as_file().sync_all()?;
        if let Ok(metadata) = std::fs::symlink_metadata(path) {
            if !metadata.file_type().is_file() {
                return Err(std::io::Error::other("state path is not a regular file"));
            }
        }
        replacement.persist(path).map_err(|error| error.error)?;
        #[cfg(unix)]
        std::fs::File::open(parent)?.sync_all()?;
        Ok(())
    }

    fn open_history(&self) -> std::io::Result<std::fs::File> {
        let mut options = OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        let file = options.open(&self.path)?;
        if !file.metadata()?.is_file() {
            return Err(std::io::Error::other("history path is not a regular file"));
        }
        Ok(file)
    }

    fn append(&self, line: &str) -> std::io::Result<()> {
        let mut lock = fd_lock::RwLock::new(self.open_lock()?);
        let _guard = lock.write()?;
        self.open_history()?
            .write_all(format!("{line}\n").as_bytes())
    }

    fn rewrite_unlocked(&self) -> std::io::Result<()> {
        let mut text = String::new();
        for record in &self.commands {
            text.push_str(&record.to_line());
            text.push('\n');
        }
        for (path, (count, last)) in &self.directories {
            if let Some(path) = path.to_str() {
                text.push_str(
                    &json!({"t": "dir", "ts": last, "path": path, "n": count}).to_string(),
                );
                text.push('\n');
            }
        }
        for (name, path) in &self.aliases {
            if let Some(path) = path.to_str() {
                text.push_str(&json!({"t": "alias", "name": name, "path": path}).to_string());
                text.push('\n');
            }
        }
        Self::write_atomic(&self.path, text.as_bytes())
    }
}

/// Reedline history wrapper that suppresses immediately repeated commands
/// within one running Sparsh session when configured to do so. Reedline's own
/// in-memory list serves navigation and search; `Store` keeps it on disk.
pub(crate) struct SparshHistory {
    inner: FileBackedHistory,
    dedupe_consecutive: bool,
    last_saved: Option<HistoryItem>,
    stealth_mode: bool,
    enabled: bool,
    store: Store,
}

impl SparshHistory {
    pub(crate) fn open(
        path: PathBuf,
        capacity: usize,
        dedupe_consecutive: bool,
    ) -> std::io::Result<Self> {
        let store = Store::load(path, capacity)?;
        let mut inner = FileBackedHistory::new(capacity)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        for record in &store.commands {
            let _ = inner.save(HistoryItem::from_command_line(record.command.clone()));
        }
        Ok(Self {
            inner,
            dedupe_consecutive,
            last_saved: None,
            stealth_mode: false,
            enabled: true,
            store,
        })
    }

    pub(crate) fn open_disabled(path: PathBuf, capacity: usize) -> std::io::Result<Self> {
        Ok(Self {
            inner: FileBackedHistory::new(capacity)
                .map_err(|error| std::io::Error::other(error.to_string()))?,
            dedupe_consecutive: false,
            last_saved: None,
            stealth_mode: false,
            enabled: false,
            store: Store::empty(path, capacity, false),
        })
    }

    fn remove_where(
        &mut self,
        mut remove: impl FnMut(usize, &str) -> bool,
    ) -> Result<usize, String> {
        if !self.enabled {
            return Ok(0);
        }
        let mut lock =
            fd_lock::RwLock::new(self.store.open_lock().map_err(|error| error.to_string())?);
        let _guard = lock.write().map_err(|error| error.to_string())?;
        let mut latest = Store::load_raw(self.store.path.clone(), self.store.capacity)
            .map_err(|error| error.to_string())?;
        latest.cwd = self.store.cwd.clone();
        let before = latest.commands.len();
        let mut index = 0;
        latest.commands.retain(|record| {
            index += 1;
            !remove(index, &record.command)
        });
        let removed = before - latest.commands.len();
        if removed > 0 {
            latest
                .rewrite_unlocked()
                .map_err(|error| error.to_string())?;
            self.store = latest;
            let mut inner =
                FileBackedHistory::new(self.store.capacity).map_err(|error| error.to_string())?;
            for record in &self.store.commands {
                let _ = inner.save(HistoryItem::from_command_line(record.command.clone()));
            }
            self.inner = inner;
            self.last_saved = None;
        }
        Ok(removed)
    }

    fn record_dir(&mut self, path: &Path) -> Result<(), String> {
        if self.stealth_mode || !self.enabled {
            return Ok(());
        }
        let Some(text) = path.to_str() else {
            return Ok(());
        };
        // Keep command-history cwd accurate without extending legacy z visit data.
        self.store.cwd = text.to_string();
        Ok(())
    }

    fn dir_aliases(&self) -> Vec<sparsh_core::DirAlias> {
        self.store
            .aliases
            .iter()
            .map(|(name, path)| (name.clone(), path.clone()))
            .collect()
    }

    fn set_dir_alias(&mut self, name: &str, path: &Path) -> Result<(), String> {
        if !self.enabled {
            return Err("directory aliases require history to be enabled".into());
        }
        let Some(text) = path.to_str() else {
            return Err("path is not valid UTF-8".into());
        };
        self.store
            .aliases
            .insert(name.to_string(), path.to_path_buf());
        self.store
            .append(&json!({"t": "alias", "name": name, "path": text}).to_string())
            .map_err(|error| error.to_string())
    }

    fn remove_dir_alias(&mut self, name: &str) -> Result<bool, String> {
        if !self.enabled {
            return Err("directory aliases require history to be enabled".into());
        }
        if self.store.aliases.remove(name).is_none() {
            return Ok(false);
        }
        self.store
            .append(&json!({"t": "unalias", "name": name}).to_string())
            .map_err(|error| error.to_string())?;
        Ok(true)
    }

    fn directories(&self) -> Vec<sparsh_core::DirVisit> {
        self.store
            .directories
            .iter()
            .map(|(path, (count, last))| sparsh_core::DirVisit {
                path: path.clone(),
                count: *count,
                last: *last,
            })
            .collect()
    }

    fn bookmarks(&self) -> Result<Vec<sparsh_core::DirAlias>, String> {
        self.store
            .bookmark_map()
            .map(|bookmarks| bookmarks.into_iter().collect())
            .map_err(|error| error.to_string())
    }

    fn save_bookmark(&mut self, name: &str, path: &Path) -> Result<(), String> {
        path.to_str().ok_or("path is not valid UTF-8")?;
        let bookmark_path = self.store.bookmark_path();
        let mut lock = fd_lock::RwLock::new(
            Store::open_lock_for(&bookmark_path).map_err(|error| error.to_string())?,
        );
        let _guard = lock.write().map_err(|error| error.to_string())?;
        let mut latest = self
            .store
            .bookmark_map_locked(&bookmark_path)
            .map_err(|error| error.to_string())?;
        if let Some(existing) = latest.get(name) {
            if existing != path {
                return Err(format!(
                    "bookmark `{name}` already points to {}; run `cd --forget {name}` before saving it again",
                    existing.display()
                ));
            }
            return Ok(());
        }
        latest.insert(name.to_string(), path.to_path_buf());
        Store::write_atomic(
            &bookmark_path,
            &serde_json::to_vec(&latest).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())
    }

    fn forget_bookmark(&mut self, name: &str) -> Result<bool, String> {
        let bookmark_path = self.store.bookmark_path();
        let mut lock = fd_lock::RwLock::new(
            Store::open_lock_for(&bookmark_path).map_err(|error| error.to_string())?,
        );
        let _guard = lock.write().map_err(|error| error.to_string())?;
        let mut latest = self
            .store
            .bookmark_map_locked(&bookmark_path)
            .map_err(|error| error.to_string())?;
        if latest.remove(name).is_none() {
            return Ok(false);
        }
        Store::write_atomic(
            &bookmark_path,
            &serde_json::to_vec(&latest).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        Ok(true)
    }
}

#[derive(Clone)]
pub(crate) struct SharedHistory {
    inner: Arc<Mutex<SparshHistory>>,
}

impl SharedHistory {
    pub(crate) fn new(history: SparshHistory) -> Self {
        Self {
            inner: Arc::new(Mutex::new(history)),
        }
    }
}

impl sparsh_core::HistoryAccess for SharedHistory {
    fn stealth_mode(&self) -> Result<bool, String> {
        Ok(self
            .inner
            .lock()
            .map_err(|_| "history lock poisoned")?
            .stealth_mode)
    }

    fn set_stealth_mode(&self, enabled: bool) -> Result<(), String> {
        self.inner
            .lock()
            .map_err(|_| "history lock poisoned")?
            .stealth_mode = enabled;
        Ok(())
    }

    fn list(&self, limit: Option<usize>) -> Result<Vec<(usize, String)>, String> {
        let history = self.inner.lock().map_err(|_| "history lock poisoned")?;
        let mut items = history
            .search(SearchQuery::everything(SearchDirection::Forward, None))
            .map_err(|error| error.to_string())?;
        if let Some(limit) = limit {
            if items.len() > limit {
                items.drain(..items.len() - limit);
            }
        }
        Ok(items
            .into_iter()
            .filter_map(|item| item.id.map(|id| (id.0 as usize + 1, item.command_line)))
            .collect())
    }

    fn records(&self, limit: Option<usize>) -> Result<Vec<sparsh_core::HistoryRecord>, String> {
        let history = self.inner.lock().map_err(|_| "history lock poisoned")?;
        let mut records: Vec<_> = history
            .store
            .commands
            .iter()
            .enumerate()
            .map(|(index, record)| sparsh_core::HistoryRecord {
                line: index + 1,
                time: record.ts,
                command: record.command.clone(),
                directory: record.cwd.clone(),
                kind: record.kind.clone(),
            })
            .collect();
        if let Some(limit) = limit {
            if records.len() > limit {
                records.drain(..records.len() - limit);
            }
        }
        Ok(records)
    }

    fn delete_line(&self, line: usize) -> Result<usize, String> {
        self.inner
            .lock()
            .map_err(|_| "history lock poisoned")?
            .remove_where(|number, _| number == line)
    }

    fn delete_matching(&self, text: &str, exact: bool) -> Result<usize, String> {
        self.inner
            .lock()
            .map_err(|_| "history lock poisoned")?
            .remove_where(|_, command| {
                if exact {
                    command == text
                } else {
                    command.contains(text)
                }
            })
    }

    fn clear(&self) -> Result<(), String> {
        self.inner
            .lock()
            .map_err(|_| "history lock poisoned")?
            .remove_where(|_, _| true)
            .map(|_| ())
    }

    fn record_dir(&self, path: &std::path::Path) -> Result<(), String> {
        self.inner
            .lock()
            .map_err(|_| "history lock poisoned")?
            .record_dir(path)
    }

    fn dir_aliases(&self) -> Result<Vec<sparsh_core::DirAlias>, String> {
        Ok(self
            .inner
            .lock()
            .map_err(|_| "history lock poisoned")?
            .dir_aliases())
    }

    fn set_dir_alias(&self, name: &str, path: &std::path::Path) -> Result<(), String> {
        self.inner
            .lock()
            .map_err(|_| "history lock poisoned")?
            .set_dir_alias(name, path)
    }

    fn remove_dir_alias(&self, name: &str) -> Result<bool, String> {
        self.inner
            .lock()
            .map_err(|_| "history lock poisoned")?
            .remove_dir_alias(name)
    }

    fn bookmarks(&self) -> Result<Vec<sparsh_core::DirAlias>, String> {
        self.inner
            .lock()
            .map_err(|_| "history lock poisoned".to_string())?
            .bookmarks()
    }

    fn save_bookmark(&self, name: &str, path: &std::path::Path) -> Result<(), String> {
        self.inner
            .lock()
            .map_err(|_| "history lock poisoned")?
            .save_bookmark(name, path)
    }

    fn forget_bookmark(&self, name: &str) -> Result<bool, String> {
        self.inner
            .lock()
            .map_err(|_| "history lock poisoned")?
            .forget_bookmark(name)
    }

    fn directories(&self) -> Result<Vec<sparsh_core::DirVisit>, String> {
        Ok(self
            .inner
            .lock()
            .map_err(|_| "history lock poisoned")?
            .directories())
    }
}

impl History for SharedHistory {
    fn save(&mut self, item: HistoryItem) -> ReedlineResult<HistoryItem> {
        self.inner.lock().unwrap().save(item)
    }
    fn load(&self, id: HistoryItemId) -> ReedlineResult<HistoryItem> {
        self.inner.lock().unwrap().load(id)
    }
    fn count(&self, query: SearchQuery) -> ReedlineResult<i64> {
        self.inner.lock().unwrap().count(query)
    }
    fn search(&self, query: SearchQuery) -> ReedlineResult<Vec<HistoryItem>> {
        self.inner.lock().unwrap().search(query)
    }
    fn update(
        &mut self,
        id: HistoryItemId,
        updater: &dyn Fn(HistoryItem) -> HistoryItem,
    ) -> ReedlineResult<()> {
        self.inner.lock().unwrap().update(id, updater)
    }
    fn clear(&mut self) -> ReedlineResult<()> {
        self.inner
            .lock()
            .unwrap()
            .remove_where(|_, _| true)
            .map(|_| ())
            .map_err(|error| std::io::Error::other(error).into())
    }
    fn delete(&mut self, id: HistoryItemId) -> ReedlineResult<()> {
        self.inner
            .lock()
            .unwrap()
            .remove_where(|number, _| number == id.0 as usize + 1)
            .map(|_| ())
            .map_err(|error| std::io::Error::other(error).into())
    }
    fn sync(&mut self) -> std::io::Result<()> {
        self.inner.lock().unwrap().sync()
    }
    fn session(&self) -> Option<HistorySessionId> {
        self.inner.lock().unwrap().session()
    }
}

impl History for SparshHistory {
    fn save(&mut self, item: HistoryItem) -> ReedlineResult<HistoryItem> {
        // Reedline saves before returning the submitted line to the shell.
        // A paste is one history item even when the shell runs it line by line.
        let mode_command = item.command_line.lines().any(|line| {
            let command = line.trim().trim_end_matches(';').trim();
            command.split_whitespace().next() == Some("history")
                || matches!(
                    command,
                    "stealth" | "stealth on" | "stealth off" | "stealth status"
                )
        });
        if self.stealth_mode || !self.enabled || mode_command {
            return Ok(item);
        }
        if self.dedupe_consecutive
            && item.id.is_none()
            && self
                .last_saved
                .as_ref()
                .is_some_and(|previous| previous.command_line == item.command_line)
        {
            return Ok(self.last_saved.as_ref().expect("checked above").clone());
        }

        let command = item.command_line.clone();
        let saved = self.inner.save(item)?;
        // Reedline returns no id for an empty or repeated line; those are not recorded.
        if saved.id.is_some() {
            let record = CommandRecord {
                ts: unix_now(),
                kind: command_kind(&command).to_string(),
                cwd: self.store.cwd.clone(),
                command,
            };
            let line = record.to_line();
            self.store.push_command(record);
            self.store
                .append(&line)
                .map_err(reedline::ReedlineError::from)?;
        }
        self.last_saved = Some(saved.clone());
        Ok(saved)
    }

    fn load(&self, id: HistoryItemId) -> ReedlineResult<HistoryItem> {
        self.inner.load(id)
    }

    fn count(&self, query: SearchQuery) -> ReedlineResult<i64> {
        self.inner.count(query)
    }

    fn search(&self, query: SearchQuery) -> ReedlineResult<Vec<HistoryItem>> {
        self.inner.search(query)
    }

    fn update(
        &mut self,
        id: HistoryItemId,
        updater: &dyn Fn(HistoryItem) -> HistoryItem,
    ) -> ReedlineResult<()> {
        self.last_saved = None;
        self.inner.update(id, updater)
    }

    fn clear(&mut self) -> ReedlineResult<()> {
        self.remove_where(|_, _| true)
            .map(|_| ())
            .map_err(|error| std::io::Error::other(error).into())
    }

    fn delete(&mut self, id: HistoryItemId) -> ReedlineResult<()> {
        self.remove_where(|number, _| number == id.0 as usize + 1)
            .map(|_| ())
            .map_err(|error| std::io::Error::other(error).into())
    }

    fn sync(&mut self) -> std::io::Result<()> {
        self.inner.sync()
    }

    fn session(&self) -> Option<HistorySessionId> {
        self.inner.session()
    }
}

#[cfg(test)]
mod tests {
    use reedline::{History, HistoryItem};
    use tempfile::TempDir;

    use super::{interactive_history_menu, HistoryMenuState, SharedHistory, SparshHistory};
    use reedline::{EditCommand, Menu, ReedlineEvent};
    use sparsh_core::HistoryAccess;

    #[test]
    fn disabled_history_never_reads_or_writes_command_history_but_keeps_bookmarks() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let original = b"{\"t\":\"cmd\",\"cmd\":\"old secret\"}\n\xff";
        std::fs::write(&path, original).unwrap();
        let mut history =
            SharedHistory::new(SparshHistory::open_disabled(path.clone(), 10).unwrap());
        assert!(HistoryAccess::records(&history, None).unwrap().is_empty());
        assert!(
            History::save(&mut history, HistoryItem::from_command_line("new secret"))
                .unwrap()
                .id
                .is_none()
        );
        assert!(HistoryAccess::records(&history, None).unwrap().is_empty());
        History::clear(&mut history).unwrap();
        HistoryAccess::save_bookmark(&history, "work", temp.path()).unwrap();
        assert_eq!(HistoryAccess::bookmarks(&history).unwrap().len(), 1);
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }

    #[test]
    fn history_menu_is_named_and_uses_a_visible_search_marker() {
        let menu = interactive_history_menu(&crate::Theme::plain());
        assert_eq!(menu.name(), "history_menu");
        assert_eq!(menu.indicator(), "history> ");
    }

    #[test]
    fn history_menu_cancel_restores_original_unicode_buffer_and_cursor() {
        let state = HistoryMenuState::default();
        assert!(state.cancel_event().is_none());
        state.arm();
        state.capture("echo 🌍 ready", "echo 🌍".len());
        state.capture("echo 🌍 ready query", "echo 🌍 ready query".len());
        assert_eq!(
            state.cancel_event(),
            Some(ReedlineEvent::Multiple(vec![
                ReedlineEvent::Edit(vec![
                    EditCommand::SelectAll,
                    EditCommand::InsertString("echo 🌍 ready".into()),
                    EditCommand::MoveToPosition {
                        position: "echo 🌍".len(),
                        select: false
                    },
                ]),
                ReedlineEvent::Esc,
            ]))
        );
        assert!(state.cancel_event().is_none());
    }

    #[test]
    fn history_menu_acceptance_discards_original_buffer() {
        let state = HistoryMenuState::default();
        state.arm();
        state.capture("draft", 2);
        state.disarm();
        assert!(state.cancel_event().is_none());
    }

    #[test]
    fn reverse_substring_search_uses_persistent_history_without_private_entries() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let mut history = SparshHistory::open(path.clone(), 100, false).unwrap();
        for command in ["echo café", "printf other", "echo café", "echo 🌍"] {
            history
                .save(HistoryItem::from_command_line(command))
                .unwrap();
        }
        history.stealth_mode = true;
        history
            .save(HistoryItem::from_command_line("echo private 🌍"))
            .unwrap();
        history.sync().unwrap();
        let reopened = SparshHistory::open(path, 100, false).unwrap();
        let matches = reopened
            .search(reedline::SearchQuery::all_that_contain_rev("echo".into()))
            .unwrap();
        let commands: Vec<_> = matches.into_iter().map(|item| item.command_line).collect();
        assert_eq!(commands, ["echo 🌍", "echo café", "echo café"]);
    }

    #[test]
    fn stealth_excludes_every_private_line_and_both_mode_switches() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let mut history = SparshHistory::open(path.clone(), 100, false).unwrap();
        for command in [
            "echo public-before",
            "stealth on",
            "echo secret-token",
            "var password: string = \"secret-token\";",
            "stealth status",
            "stealth off",
            "echo public-after",
        ] {
            history
                .save(HistoryItem::from_command_line(command))
                .unwrap();
            if command == "stealth on" {
                history.stealth_mode = true;
            } else if command == "stealth off" {
                history.stealth_mode = false;
            }
        }
        history.sync().unwrap();
        let contents = std::fs::read_to_string(path).unwrap();
        assert!(contents.contains("public-before"));
        assert!(contents.contains("public-after"));
        assert!(!contents.contains("secret-token"));
        assert!(!contents.contains("stealth"));
        assert_eq!(history.count_all().unwrap(), 2);
    }

    #[test]
    fn paste_entering_stealth_is_never_written_to_history() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let mut history = SparshHistory::open(path.clone(), 100, false).unwrap();
        history
            .save(HistoryItem::from_command_line(
                "stealth on\nvar secret: string = \"sensitive\";",
            ))
            .unwrap();
        history.stealth_mode = true;
        history
            .save(HistoryItem::from_command_line("echo also-sensitive"))
            .unwrap();
        history
            .save(HistoryItem::from_command_line("stealth off"))
            .unwrap();
        history.stealth_mode = false;
        history
            .save(HistoryItem::from_command_line("echo visible"))
            .unwrap();
        history.sync().unwrap();
        let contents = std::fs::read_to_string(path).unwrap();
        assert!(contents.contains("echo visible"));
        assert!(!contents.contains("sensitive"));
        assert!(!contents.contains("stealth"));
        assert_eq!(history.count_all().unwrap(), 1);
    }

    #[test]
    fn quoted_stealth_off_cannot_disable_private_history() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let mut history = SparshHistory::open(path.clone(), 100, false).unwrap();
        history.stealth_mode = true;
        history
            .save(HistoryItem::from_command_line(
                "var message: string = \"hello\nstealth off\nworld\";",
            ))
            .unwrap();
        assert!(history.stealth_mode);
        history
            .save(HistoryItem::from_command_line("echo secret-after"))
            .unwrap();
        history.sync().unwrap();
        assert!(!std::fs::read_to_string(path)
            .unwrap_or_default()
            .contains("secret-after"));
    }

    #[test]
    fn targeted_deletion_persists_and_history_queries_are_not_recorded() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let mut history = SparshHistory::open(path.clone(), 100, false).unwrap();
        for command in [
            "echo public-one",
            "echo api-key-secret",
            "history --search api-key-secret",
            "echo public-two",
            "echo api-key-secret",
        ] {
            history
                .save(HistoryItem::from_command_line(command))
                .unwrap();
        }
        history.sync().unwrap();
        let shared = SharedHistory::new(history);
        assert_eq!(shared.list(Some(2)).unwrap()[0].0, 3);
        assert_eq!(shared.delete_line(2).unwrap(), 1);
        assert_eq!(shared.delete_matching("api-key-secret", false).unwrap(), 1);
        assert_eq!(shared.delete_matching("missing", false).unwrap(), 0);
        assert_eq!(shared.list(None).unwrap().len(), 2);
        assert!(!std::fs::read_to_string(&path)
            .unwrap()
            .contains("api-key-secret"));
        drop(shared);
        let reopened = SparshHistory::open(path.clone(), 100, false).unwrap();
        let commands: Vec<_> = reopened
            .search(reedline::SearchQuery::everything(
                reedline::SearchDirection::Forward,
                None,
            ))
            .unwrap()
            .into_iter()
            .map(|item| item.command_line)
            .collect();
        assert_eq!(commands, ["echo public-one", "echo public-two"]);
    }

    #[test]
    fn consecutive_duplicates_are_not_inserted_twice_when_enabled() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let mut history = SparshHistory::open(path.clone(), 100, true).unwrap();

        history
            .save(HistoryItem::from_command_line("echo one"))
            .unwrap();
        history
            .save(HistoryItem::from_command_line("echo one"))
            .unwrap();
        history.sync().unwrap();

        assert_eq!(history.count_all().unwrap(), 1);
    }

    #[test]
    fn multiline_submission_is_persisted_as_one_history_item() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let mut history = SparshHistory::open(path.clone(), 100, true).unwrap();
        let submission = "users |\n    take(2) |\n    inspect()";

        history
            .save(HistoryItem::from_command_line(submission))
            .unwrap();
        history.sync().unwrap();

        assert_eq!(history.count_all().unwrap(), 1);
        let items = history
            .search(reedline::SearchQuery::everything(
                reedline::SearchDirection::Forward,
                None,
            ))
            .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].command_line, submission);
    }

    #[test]
    fn duplicate_filter_can_be_disabled() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let mut history = SparshHistory::open(path.clone(), 100, false).unwrap();

        // reedline's file backend always drops an entry identical to the
        // previous one, so exercise the wrapper's own filter with repeats that
        // are not adjacent.
        for command in ["echo one", "echo two", "echo one"] {
            history
                .save(HistoryItem::from_command_line(command))
                .unwrap();
        }
        history.sync().unwrap();

        assert_eq!(history.count_all().unwrap(), 3);
    }

    #[test]
    fn history_is_json_lines_with_kind_and_current_directory() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let mut history = SparshHistory::open(path.clone(), 100, false).unwrap();
        history.record_dir(temp.path()).unwrap();
        history
            .save(HistoryItem::from_command_line("cd /tmp"))
            .unwrap();
        history
            .save(HistoryItem::from_command_line("echo \"a\nb\""))
            .unwrap();
        for line in std::fs::read_to_string(&path).unwrap().lines() {
            serde_json::from_str::<serde_json::Value>(line).unwrap();
        }
        let reopened = SparshHistory::open(path, 100, false).unwrap();
        assert_eq!(reopened.count_all().unwrap(), 2);
        assert_eq!(reopened.store.commands[0].kind, "dir");
        assert_eq!(
            reopened.store.commands[0].cwd,
            temp.path().to_str().unwrap()
        );
        assert_eq!(reopened.store.commands[1].command, "echo \"a\nb\"");
        assert!(reopened.directories().is_empty());
    }

    #[test]
    fn plain_text_history_is_read_without_rewriting_legacy_bytes() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let original = "ls\ncd src\necho a<\\n>b\n";
        std::fs::write(&path, original).unwrap();
        let history = SparshHistory::open(path.clone(), 100, false).unwrap();
        let commands: Vec<_> = history
            .store
            .commands
            .iter()
            .map(|r| r.command.clone())
            .collect();
        assert_eq!(commands, ["ls", "cd src", "echo a\nb"]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn directory_visits_are_not_saved_automatically() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let mut history = SparshHistory::open(path.clone(), 100, false).unwrap();
        history.stealth_mode = true;
        history.record_dir(temp.path()).unwrap();
        assert!(history.directories().is_empty());
        history.stealth_mode = false;
        history.record_dir(temp.path()).unwrap();
        assert!(history.directories().is_empty());
        history
            .save(HistoryItem::from_command_line("echo x"))
            .unwrap();
        history.remove_where(|_, _| true).unwrap();
        assert!(history.directories().is_empty());
        assert!(std::fs::read_to_string(path).unwrap().trim().is_empty());
    }

    #[test]
    fn bookmarks_persist_and_survive_clearing_history_without_importing_old_aliases() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let mut history = SparshHistory::open(path.clone(), 100, false).unwrap();
        history.set_dir_alias("work", temp.path()).unwrap();
        history.set_dir_alias("tmp", temp.path()).unwrap();
        assert!(history.remove_dir_alias("tmp").unwrap());
        assert!(!history.remove_dir_alias("tmp").unwrap());
        assert!(history.bookmarks().unwrap().is_empty());
        history.save_bookmark("saved", temp.path()).unwrap();
        history
            .save(HistoryItem::from_command_line("echo x"))
            .unwrap();
        history.remove_where(|_, _| true).unwrap();
        let mut reopened = SparshHistory::open(path.clone(), 100, false).unwrap();
        assert_eq!(
            reopened.dir_aliases(),
            vec![("work".to_string(), temp.path().to_path_buf())]
        );
        assert_eq!(
            reopened.bookmarks().unwrap(),
            vec![("saved".to_string(), temp.path().to_path_buf())]
        );
        assert!(reopened.forget_bookmark("saved").unwrap());
        assert!(!reopened.forget_bookmark("saved").unwrap());
        let reopened = SparshHistory::open(path, 100, false).unwrap();
        assert!(reopened.bookmarks().unwrap().is_empty());
        assert_eq!(reopened.dir_aliases().len(), 1);
    }

    #[test]
    fn failed_bookmark_write_keeps_in_memory_state() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let mut history = SparshHistory::open(path.clone(), 100, false).unwrap();
        let bookmark_path = history.store.bookmark_path();
        std::fs::remove_file(&bookmark_path).unwrap();
        std::fs::create_dir(&bookmark_path).unwrap();
        assert!(history.save_bookmark("work", temp.path()).is_err());
        assert!(history.bookmarks().is_err());
    }

    #[test]
    fn history_deletion_keeps_bookmarks_and_legacy_aliases_saved_by_another_session() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        std::fs::write(
            &path,
            format!(
                "{}\n",
                serde_json::json!({"t": "dir", "ts": 1, "path": temp.path().to_str().unwrap(), "n": 3})
            ),
        )
        .unwrap();
        let mut first = SparshHistory::open(path.clone(), 100, false).unwrap();
        first
            .save(HistoryItem::from_command_line("echo remove"))
            .unwrap();
        let mut second = SparshHistory::open(path.clone(), 100, false).unwrap();
        first.save_bookmark("work", temp.path()).unwrap();
        first.set_dir_alias("old", temp.path()).unwrap();
        assert_eq!(second.remove_where(|_, _| true).unwrap(), 1);
        let reopened = SparshHistory::open(path, 100, false).unwrap();
        assert_eq!(
            reopened.bookmarks().unwrap(),
            vec![("work".into(), temp.path().into())]
        );
        assert_eq!(
            reopened.dir_aliases(),
            vec![("old".into(), temp.path().into())]
        );
        assert_eq!(reopened.directories()[0].count, 3);
    }

    #[test]
    fn stale_session_cannot_replace_a_bookmark_saved_by_another_session() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let first_dir = temp.path().join("first");
        let second_dir = temp.path().join("second");
        std::fs::create_dir(&first_dir).unwrap();
        std::fs::create_dir(&second_dir).unwrap();
        let mut first = SparshHistory::open(path.clone(), 100, false).unwrap();
        let mut stale = SparshHistory::open(path.clone(), 100, false).unwrap();
        first.save_bookmark("work", &first_dir).unwrap();
        assert!(stale.save_bookmark("work", &second_dir).is_err());
        let reopened = SparshHistory::open(path, 100, false).unwrap();
        assert_eq!(
            reopened.bookmarks().unwrap(),
            vec![("work".into(), first_dir)]
        );
    }

    #[test]
    fn bookmark_reads_refresh_across_sessions() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let mut first = SparshHistory::open(path.clone(), 100, false).unwrap();
        let mut second = SparshHistory::open(path, 100, false).unwrap();
        first.save_bookmark("work", temp.path()).unwrap();
        assert_eq!(second.bookmarks().unwrap().len(), 1);
        assert!(second.forget_bookmark("work").unwrap());
        assert!(first.bookmarks().unwrap().is_empty());
    }

    #[test]
    fn journal_bookmarks_migrate_without_touching_history_or_legacy_visits() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("history");
        let original = format!(
            "{}\n{}\n{}\n",
            serde_json::json!({"t": "dir", "ts": 10, "path": temp.path().to_str().unwrap(), "n": 7}),
            serde_json::json!({"t": "alias", "name": "old", "path": temp.path().to_str().unwrap()}),
            serde_json::json!({"t": "bookmark", "name": "work", "path": temp.path().to_str().unwrap()})
        );
        std::fs::write(&path, &original).unwrap();
        let mut history = SparshHistory::open(path.clone(), 100, false).unwrap();
        assert_eq!(history.bookmarks().unwrap().len(), 1);
        assert_eq!(history.directories()[0].count, 7);
        assert_eq!(history.dir_aliases().len(), 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert!(history.store.bookmark_path().exists());
        history.save_bookmark("new", temp.path()).unwrap();
        history.forget_bookmark("new").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        // An old shell may compact its history and drop the development bookmark records.
        std::fs::write(
            &path,
            original.lines().take(2).collect::<Vec<_>>().join("\n") + "\n",
        )
        .unwrap();
        let reopened = SparshHistory::open(path, 100, false).unwrap();
        assert_eq!(reopened.bookmarks().unwrap().len(), 1);
        assert_eq!(reopened.directories()[0].count, 7);
    }
}
