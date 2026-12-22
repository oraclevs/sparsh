//! Legacy directory visit data and ranking retained for existing state readers.

use std::path::{Path, PathBuf};

/// One remembered directory: how often it was entered and when last (unix secs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirVisit {
    pub path: PathBuf,
    pub count: u64,
    pub last: u64,
}

fn score(visit: &DirVisit, now: u64) -> f64 {
    let age = now.saturating_sub(visit.last);
    let weight = match age {
        0..=3_599 => 4.0,
        3_600..=86_399 => 2.0,
        86_400..=604_799 => 0.5,
        _ => 0.25,
    };
    visit.count as f64 * weight
}

/// Words must appear in order in the path, and the last word must sit inside
/// the final path component (`z doc` finds `/home/me/docs`, not `/docs/a/b`).
fn matches(path: &str, words: &[String]) -> bool {
    let lower = path.to_lowercase();
    let last_component = lower
        .trim_end_matches('/')
        .rfind('/')
        .map_or(0, |index| index + 1);
    let mut from = 0;
    for (index, word) in words.iter().enumerate() {
        let word = word.to_lowercase();
        let start = if index + 1 == words.len() {
            from.max(last_component)
        } else {
            from
        };
        match lower.get(start..).and_then(|rest| rest.find(&word)) {
            Some(offset) => from = start + offset + word.len(),
            None => return false,
        }
    }
    true
}

/// A user-chosen short name for a directory (`z --set name`).
pub type DirAlias = (String, PathBuf);

fn base_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Remembered directories matching `words`, best first. `skip` (the current
/// directory) is left out, since jumping there is pointless. A lone word that
/// is an alias wins outright; then directories named exactly that word; then
/// the rest by frecency.
pub fn rank(
    visits: &[DirVisit],
    words: &[String],
    now: u64,
    skip: Option<&Path>,
    aliases: &[DirAlias],
) -> Vec<PathBuf> {
    let mut found: Vec<(&DirVisit, f64)> = visits
        .iter()
        .filter(|visit| visit.path.to_str().is_some_and(|path| matches(path, words)))
        .map(|visit| (visit, score(visit, now)))
        .collect();
    found.sort_by(|left, right| {
        right
            .1
            .total_cmp(&left.1)
            .then_with(|| left.0.path.cmp(&right.0.path))
    });
    let mut ordered: Vec<PathBuf> = found
        .into_iter()
        .map(|(visit, _)| visit.path.clone())
        .collect();
    if let [word] = words {
        let word = word.to_lowercase();
        // `sort_by_key` is stable: frecency order survives inside each group.
        ordered.sort_by_key(|path| base_name(path) != word);
        let named = aliases
            .iter()
            .filter(|(name, _)| name.to_lowercase() == word)
            .map(|(_, path)| path.clone());
        let mut front: Vec<PathBuf> = named.collect();
        front.extend(ordered);
        ordered = front;
    }
    let mut seen = std::collections::HashSet::new();
    ordered.retain(|path| skip != Some(path.as_path()) && seen.insert(path.clone()));
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visit(path: &str, count: u64, last: u64) -> DirVisit {
        DirVisit {
            path: PathBuf::from(path),
            count,
            last,
        }
    }

    #[test]
    fn last_word_must_match_the_final_component() {
        let visits = [
            visit("/home/me/docs/a", 9, 100),
            visit("/home/me/docs", 1, 100),
        ];
        let words = ["docs".to_string()];
        assert_eq!(
            rank(&visits, &words, 100, None, &[]),
            vec![PathBuf::from("/home/me/docs")]
        );
    }

    #[test]
    fn words_match_in_order() {
        let visits = [visit("/work/spar/src", 1, 0), visit("/src/work/spar", 1, 0)];
        let words = ["work".to_string(), "src".to_string()];
        assert_eq!(
            rank(&visits, &words, 0, None, &[]),
            vec![PathBuf::from("/work/spar/src")]
        );
    }

    #[test]
    fn frequent_recent_directories_rank_first_and_cwd_is_skipped() {
        let now = 1_000_000;
        let visits = [
            visit("/p/old", 50, 0),
            visit("/p/new", 5, now - 10),
            visit("/p/here", 99, now),
        ];
        let ranked = rank(
            &visits,
            &["p".to_string()][..0],
            now,
            Some(Path::new("/p/here")),
            &[],
        );
        assert_eq!(
            ranked,
            vec![PathBuf::from("/p/new"), PathBuf::from("/p/old")]
        );
    }

    #[test]
    fn matching_is_case_insensitive_and_empty_query_lists_all() {
        let visits = [visit("/Home/Me/Projects", 1, 0)];
        assert_eq!(rank(&visits, &["proj".to_string()], 0, None, &[]).len(), 1);
        assert_eq!(rank(&visits, &[], 0, None, &[]).len(), 1);
    }

    #[test]
    fn exact_name_and_alias_beat_busier_partial_matches() {
        let visits = [visit("/a/yovo-api", 50, 0), visit("/a/yovo", 1, 0)];
        let words = ["yovo".to_string()];
        assert_eq!(
            rank(&visits, &words, 0, None, &[])[0],
            PathBuf::from("/a/yovo")
        );
        let aliases = [("yovo".to_string(), PathBuf::from("/elsewhere"))];
        assert_eq!(
            rank(&visits, &words, 0, None, &aliases)[0],
            PathBuf::from("/elsewhere")
        );
    }
}
