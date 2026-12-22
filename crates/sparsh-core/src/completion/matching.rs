//! Candidate matching and ranking. Callers filter by argument validity first;
//! this module only decides which valid candidates match the typed text and in what order.

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MatchMode {
    /// The whole candidate equals the typed text.
    Exact,
    /// The candidate starts with the typed text.
    Prefix,
    /// The typed characters appear in order, anywhere.
    Fuzzy,
    /// Exact, prefix, word-start, substring, then fuzzy, ranked in that order.
    #[default]
    Smart,
}

impl MatchMode {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "exact" => Self::Exact,
            "prefix" => Self::Prefix,
            "fuzzy" => Self::Fuzzy,
            "smart" => Self::Smart,
            _ => return None,
        })
    }
}

static MODE: AtomicU8 = AtomicU8::new(3);

pub fn set_match_mode(mode: MatchMode) {
    MODE.store(mode as u8, Ordering::Relaxed);
}

pub fn match_mode() -> MatchMode {
    match MODE.load(Ordering::Relaxed) {
        0 => MatchMode::Exact,
        1 => MatchMode::Prefix,
        2 => MatchMode::Fuzzy,
        _ => MatchMode::Smart,
    }
}

/// True when `candidate` is acceptable for the typed `query` under the active mode.
pub(crate) fn matches(query: &str, candidate: &str) -> bool {
    score(query, candidate, match_mode()).is_some()
}

/// Higher is better; equal scores are left for the caller to order alphabetically. `None` means no match. An empty query matches everything equally.
pub fn score(query: &str, candidate: &str, mode: MatchMode) -> Option<u32> {
    if query.is_empty() {
        return Some(0);
    }
    match mode {
        MatchMode::Exact => (query == candidate).then_some(EXACT),
        MatchMode::Prefix => candidate.starts_with(query).then_some(PREFIX),
        MatchMode::Fuzzy => fuzzy(query, candidate),
        MatchMode::Smart => smart(query, candidate),
    }
}

const EXACT: u32 = 1_000_000;
const PREFIX: u32 = 900_000;
const FOLDED_PREFIX: u32 = 800_000;
const WORD_START: u32 = 700_000;
const SUBSTRING: u32 = 500_000;
const FUZZY_CAP: u32 = 400_000;

fn smart(query: &str, candidate: &str) -> Option<u32> {
    if query == candidate {
        return Some(EXACT);
    }
    if candidate.starts_with(query) {
        return Some(PREFIX);
    }
    // One or two characters are too ambiguous for anything but a prefix.
    if query.chars().count() < 2 {
        return None;
    }
    let (q, c) = (query.to_lowercase(), candidate.to_lowercase());
    if c.starts_with(&q) {
        return Some(FOLDED_PREFIX);
    }
    if let Some(at) = word_starts(candidate)
        .into_iter()
        .find(|&at| c.get(at..).is_some_and(|rest| rest.starts_with(&q)))
    {
        return Some(WORD_START - at as u32 * 8);
    }
    if let Some(at) = c.find(&q) {
        return Some(SUBSTRING - at as u32 * 8);
    }
    fuzzy(query, candidate)
}

/// Byte offsets where a word begins: after a separator, or at a lower-to-upper camel boundary.
fn word_starts(text: &str) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut previous: Option<char> = None;
    for (at, ch) in text.char_indices() {
        let boundary = previous.is_some_and(|p| {
            matches!(p, '-' | '_' | '.' | '/' | ' ' | ':')
                || (p.is_lowercase() && ch.is_uppercase())
        });
        if boundary {
            starts.push(at);
        }
        previous = Some(ch);
    }
    starts
}

/// Ordered-subsequence match; consecutive runs and word starts score higher, gaps cost.
fn fuzzy(query: &str, candidate: &str) -> Option<u32> {
    let mut wanted = query.chars().flat_map(char::to_lowercase).peekable();
    let (mut score, mut streak, mut gap) = (0u32, 0u32, 0u32);
    let mut previous: Option<char> = None;
    for ch in candidate.chars() {
        let Some(&next) = wanted.peek() else { break };
        let boundary = previous.is_none_or(|p| {
            matches!(p, '-' | '_' | '.' | '/' | ' ' | ':')
                || (p.is_lowercase() && ch.is_uppercase())
        });
        if ch.to_lowercase().eq(std::iter::once(next)) {
            streak += 1;
            score += 16 + streak * 8 + if boundary { 24 } else { 0 };
            wanted.next();
        } else {
            streak = 0;
            if score > 0 {
                gap += 1;
            }
        }
        previous = Some(ch);
    }
    wanted
        .peek()
        .is_none()
        .then(|| (score.saturating_sub(gap.min(score / 2))).min(FUZZY_CAP))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(query: &str, candidates: &[&str], mode: MatchMode) -> Vec<String> {
        let mut scored: Vec<_> = candidates
            .iter()
            .filter_map(|c| score(query, c, mode).map(|s| (s, *c)))
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
        scored.into_iter().map(|(_, c)| c.to_owned()).collect()
    }

    const CANDIDATES: &[&str] = &[
        "checkout",
        "cherry-pick",
        "commit",
        "clone",
        "git-checkout-index",
        "CheckList",
        "restore",
    ];

    #[test]
    fn exact_requires_the_whole_text() {
        assert_eq!(order("commit", CANDIDATES, MatchMode::Exact), ["commit"]);
        assert!(order("comm", CANDIDATES, MatchMode::Exact).is_empty());
    }

    #[test]
    fn prefix_is_case_sensitive() {
        assert_eq!(
            order("ch", CANDIDATES, MatchMode::Prefix),
            ["checkout", "cherry-pick"]
        );
    }

    #[test]
    fn fuzzy_matches_subsequences_anywhere() {
        let found = order("cko", CANDIDATES, MatchMode::Fuzzy);
        assert!(found.contains(&"checkout".to_string()) && !found.contains(&"clone".to_string()));
    }

    #[test]
    fn smart_ranks_prefix_then_word_start_then_substring_then_fuzzy() {
        let ranked = order(
            "check",
            &[
                "recheck",
                "git-checkout-index",
                "checkout",
                "CheckList",
                "c-h-e-c-k",
            ],
            MatchMode::Smart,
        );
        assert_eq!(
            ranked,
            [
                "checkout",
                "CheckList",
                "git-checkout-index",
                "recheck",
                "c-h-e-c-k"
            ]
        );
    }

    #[test]
    fn smart_uses_camel_case_boundaries_and_skips_single_character_fuzz() {
        assert_eq!(
            order("wo", &["two", "switchWorker"], MatchMode::Smart),
            ["switchWorker", "two"]
        );
        assert_eq!(score("x", "linux", MatchMode::Smart), None);
    }

    #[test]
    fn empty_query_keeps_everything() {
        assert_eq!(
            order("", CANDIDATES, MatchMode::Exact).len(),
            CANDIDATES.len()
        );
    }

    #[test]
    fn ranking_ten_thousand_candidates_is_fast() {
        let candidates: Vec<String> = (0..10_000)
            .map(|i| format!("package-{i}-component"))
            .collect();
        let started = std::time::Instant::now();
        let hits = candidates
            .iter()
            .filter_map(|c| score("pkc", c, MatchMode::Smart))
            .count();
        eprintln!(
            "ranked 10000 candidates in {:?} ({hits} hits)",
            started.elapsed()
        );
        assert!(started.elapsed() < std::time::Duration::from_millis(500));
    }
}
