use std::path::PathBuf;

use crate::environment::EnvironmentService;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistorySettings {
    pub path: PathBuf,
    pub enabled: bool,
    pub max_entries: usize,
    pub ignore_consecutive_duplicates: bool,
}

impl HistorySettings {
    pub(crate) fn from_config(
        environment: &EnvironmentService,
        config: &crate::HistoryConfig,
    ) -> Self {
        Self {
            enabled: config.enabled,
            path: config
                .path
                .clone()
                .unwrap_or_else(|| default_history_path(environment)),
            max_entries: config.max_entries,
            ignore_consecutive_duplicates: config.dedupe_consecutive,
        }
    }
}

pub(crate) fn default_history_path(environment: &EnvironmentService) -> PathBuf {
    if let Some(state) = environment.get("XDG_STATE_HOME") {
        return PathBuf::from(state).join("sparsh/history");
    }
    if let Some(home) = environment.get("HOME") {
        return PathBuf::from(home).join(".local/state/sparsh/history");
    }
    PathBuf::from(".sparsh_history")
}

/// One remembered command with what was recorded about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryRecord {
    pub line: usize,
    /// Unix seconds; 0 when unknown (converted from the old plain-text history).
    pub time: u64,
    pub command: String,
    pub directory: String,
    pub kind: String,
}

pub trait HistoryAccess: Send + Sync {
    fn list(&self, limit: Option<usize>) -> Result<Vec<(usize, String)>, String>;
    /// Like `list`, with the time, directory and kind of each command.
    fn records(&self, limit: Option<usize>) -> Result<Vec<HistoryRecord>, String>;
    fn delete_line(&self, line: usize) -> Result<usize, String>;
    fn delete_matching(&self, text: &str, exact: bool) -> Result<usize, String>;
    fn clear(&self) -> Result<(), String>;
    /// Set the cwd recorded with later commands, without tracking directory visits.
    /// Nothing is recorded in stealth mode.
    fn record_dir(&self, path: &std::path::Path) -> Result<(), String>;
    /// Legacy directory visits retained for explicit migration.
    fn directories(&self) -> Result<Vec<crate::DirVisit>, String>;
    /// Short names set with `z --set`.
    fn dir_aliases(&self) -> Result<Vec<crate::DirAlias>, String>;
    fn set_dir_alias(&self, name: &str, path: &std::path::Path) -> Result<(), String>;
    fn remove_dir_alias(&self, name: &str) -> Result<bool, String>;
    /// Explicit `cd` bookmarks. Legacy `z` aliases remain separate migration sources.
    fn bookmarks(&self) -> Result<Vec<crate::DirAlias>, String>;
    fn save_bookmark(&self, name: &str, path: &std::path::Path) -> Result<(), String>;
    fn forget_bookmark(&self, name: &str) -> Result<bool, String>;
    fn stealth_mode(&self) -> Result<bool, String>;
    fn set_stealth_mode(&self, enabled: bool) -> Result<(), String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_state_home_wins_for_history_path() {
        let mut environment = EnvironmentService::from_pairs_for_validation();
        environment.set_os("HOME", "/home/tester");
        environment.set_os("XDG_STATE_HOME", "/state");
        assert_eq!(
            default_history_path(&environment),
            PathBuf::from("/state/sparsh/history")
        );
    }

    #[test]
    fn disabled_history_flag_reaches_runtime_settings() {
        let environment = EnvironmentService::from_pairs_for_validation();
        let config = crate::HistoryConfig {
            enabled: false,
            ..crate::HistoryConfig::default()
        };
        assert!(!HistorySettings::from_config(&environment, &config).enabled);
    }

    #[test]
    fn history_falls_back_to_home_local_state() {
        let mut environment = EnvironmentService::from_pairs_for_validation();
        environment.set_os("HOME", "/home/tester");
        assert_eq!(
            default_history_path(&environment),
            PathBuf::from("/home/tester/.local/state/sparsh/history")
        );
    }
}
