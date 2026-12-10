//! Pure fuzzy switcher / command-palette logic. GUI-independent.
//!
//! ```text
//! pub struct Candidate { pub id: String, pub title: String, pub path: String }
//! pub struct ScoredCandidate { pub item: Candidate, pub score: i64 }
//! pub fn rank(query: &str, items: &[Candidate]) -> Vec<ScoredCandidate>
//! pub struct PaletteState { /* query: String, selection: usize, result_count: usize */ }
//! PaletteState::new()
//! PaletteState::set_query(&mut self, q: String, result_count: usize)
//! PaletteState::move_up(&mut self, result_count: usize)
//! PaletteState::move_down(&mut self, result_count: usize)
//! PaletteState::selected(&self) -> usize
//! PaletteState::query(&self) -> &str
//! ```

use fuzzy_matcher::{skim::SkimMatcherV2, FuzzyMatcher};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub id: String,
    pub title: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoredCandidate {
    pub item: Candidate,
    pub score: i64,
}

const RESULT_CAP: usize = 50;

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn basename_core(path: &str) -> &str {
    let b = basename(path);
    // Strip a trailing ".md" (case-insensitive) so basename boosts
    // reward matching the note name, not the extension.
    if b.len() >= 3 && b[b.len() - 3..].eq_ignore_ascii_case(".md") {
        &b[..b.len() - 3]
    } else {
        b
    }
}

/// Rank `items` against `query`.
///
/// - Empty (or whitespace-only) query: items in input order, score 0 (capped at 50).
/// - Otherwise fuzzy-match (SkimMatcherV2) against `title` first, then `path`.
///   Only fuzzy matches are returned. Exact-substring, prefix, and basename
///   matches receive boosts so they outrank scattered fuzzy matches.
/// - Sort: score desc, then shorter title, then path asc. Capped at 50.
pub fn rank(query: &str, items: &[Candidate]) -> Vec<ScoredCandidate> {
    if query.trim().is_empty() {
        return items
            .iter()
            .take(RESULT_CAP)
            .map(|c| ScoredCandidate {
                item: c.clone(),
                score: 0,
            })
            .collect();
    }

    let matcher = SkimMatcherV2::default();
    let q_lower = query.to_lowercase();
    let mut scored: Vec<ScoredCandidate> = Vec::new();

    for item in items {
        let title_score = matcher.fuzzy_match(&item.title, query);
        let path_score = matcher.fuzzy_match(&item.path, query);

        // Title first, then path.
        let base = match title_score.or(path_score) {
            Some(s) => s,
            None => continue,
        };
        let mut score = base;

        let title_lower = item.title.to_lowercase();
        let core_lower = basename_core(&item.path).to_lowercase();
        let path_lower = item.path.to_lowercase();

        if title_lower.contains(&q_lower) {
            score += 500;
        }
        if title_lower.starts_with(&q_lower) {
            score += 200;
        }
        if core_lower.contains(&q_lower) {
            score += 300;
        } else if let Some(bs) = matcher.fuzzy_match(basename_core(&item.path), query) {
            // Weaker basename boost for a fuzzy (non-contiguous) basename hit.
            score += bs / 2;
        }
        if title_score.is_none() && path_lower.contains(&q_lower) {
            score += 100;
        }

        scored.push(ScoredCandidate {
            item: item.clone(),
            score,
        });
    }

    scored.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.item.title.len().cmp(&b.item.title.len()))
            .then_with(|| a.item.path.cmp(&b.item.path))
    });
    scored.truncate(RESULT_CAP);
    scored
}

/// Pure palette selection state machine. No GUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteState {
    query: String,
    selection: usize,
    result_count: usize,
}

impl Default for PaletteState {
    fn default() -> Self {
        Self::new()
    }
}

impl PaletteState {
    pub fn new() -> Self {
        Self {
            query: String::new(),
            selection: 0,
            result_count: 0,
        }
    }

    pub fn set_query(&mut self, q: String, result_count: usize) {
        self.query = q;
        self.result_count = result_count;
        self.selection = 0;
    }

    pub fn move_up(&mut self, result_count: usize) {
        self.result_count = result_count;
        if result_count == 0 {
            self.selection = 0;
            return;
        }
        let cur = self.selection % result_count;
        self.selection = (cur + result_count - 1) % result_count;
    }

    pub fn move_down(&mut self, result_count: usize) {
        self.result_count = result_count;
        if result_count == 0 {
            self.selection = 0;
            return;
        }
        let cur = self.selection % result_count;
        self.selection = (cur + 1) % result_count;
    }

    pub fn selected(&self) -> usize {
        self.selection
    }

    pub fn query(&self) -> &str {
        &self.query
    }
}

/// One matching line found by [`search_contents`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub id: String,
    pub line_no: usize,
    pub snippet: String,
}

/// Maximum snippet length, in `char`s (not bytes).
const SNIPPET_MAX_CHARS: usize = 160;
/// Maximum total number of hits returned by [`search_contents`].
const SEARCH_HIT_CAP: usize = 200;

/// Search note texts for a case-insensitive substring, line by line.
///
/// - `notes` are `(note_id, full_text)` pairs.
/// - Empty or whitespace-only `query` returns `vec![]`. Otherwise the
///   trimmed query is matched case-insensitively (both sides lowercased
///   with Unicode `to_lowercase`) as a substring of each line.
/// - Every matching line is returned (not just the first per note), in
///   input note order, then `line_no` ascending. `line_no` is 1-based.
/// - `snippet` is the matching line trimmed, then truncated to at most
///   160 `char`s on a char boundary. No decoration is added: no `"..."`
///   prefix/suffix, the snippet is just the (possibly truncated) text.
/// - At most 200 hits are returned; collection stops as soon as the cap
///   is reached.
pub fn search_contents(query: &str, notes: &[(String, String)]) -> Vec<SearchHit> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (id, text) in notes {
        for (idx, line) in text.lines().enumerate() {
            if line.to_lowercase().contains(&q) {
                let snippet: String = line.trim().chars().take(SNIPPET_MAX_CHARS).collect();
                hits.push(SearchHit {
                    id: id.clone(),
                    line_no: idx + 1,
                    snippet,
                });
                if hits.len() >= SEARCH_HIT_CAP {
                    return hits;
                }
            }
        }
    }
    hits
}

/// Most-recently-used note ids, most-recent first, capped at 20 entries.
#[derive(Debug, Clone, Default)]
pub struct RecentNotes {
    ids: Vec<String>,
}

/// Maximum number of entries kept by [`RecentNotes`].
const RECENT_CAP: usize = 20;

impl RecentNotes {
    pub fn new() -> Self {
        Self { ids: Vec::new() }
    }

    /// Record `id` as most recently used: any existing entry is moved to
    /// the front (dedupe), and the tail is dropped beyond 20 entries.
    /// An empty-string id is ignored.
    pub fn touch(&mut self, id: impl Into<String>) {
        let id = id.into();
        if id.is_empty() {
            return;
        }
        if let Some(pos) = self.ids.iter().position(|x| *x == id) {
            self.ids.remove(pos);
        }
        self.ids.insert(0, id);
        self.ids.truncate(RECENT_CAP);
    }

    /// Ids from most to least recently used.
    pub fn list(&self) -> Vec<String> {
        self.ids.clone()
    }

    pub fn clear(&mut self) {
        self.ids.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(id: &str, title: &str, path: &str) -> Candidate {
        Candidate {
            id: id.to_string(),
            title: title.to_string(),
            path: path.to_string(),
        }
    }

    #[test]
    fn exact_substring_ranks_above_scattered_fuzzy() {
        let items = vec![
            cand("b.md", "aXbXc scattered note", "scattered/b.md"),
            cand("a.md", "abc exact", "a.md"),
        ];
        let r = rank("abc", &items);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].item.id, "a.md");
        assert!(r[0].score > r[1].score, "{r:?}");
    }

    #[test]
    fn path_only_match_found() {
        let items = vec![
            cand("x.md", "Unrelated Title", "projects/zephyr-plan.md"),
            cand("y.md", "Something Else", "other/note.md"),
        ];
        // "zephyr" appears only in the path/basename, not the title.
        let r = rank("zephyr", &items);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].item.id, "x.md");
    }

    #[test]
    fn empty_query_preserves_order_score_zero() {
        let items = vec![
            cand("1.md", "Zebra", "z/1.md"),
            cand("2.md", "Apple", "a/2.md"),
            cand("3.md", "Mango", "m/3.md"),
        ];
        let r = rank("", &items);
        assert_eq!(r.len(), 3);
        assert_eq!(
            r.iter().map(|s| s.item.id.as_str()).collect::<Vec<_>>(),
            vec!["1.md", "2.md", "3.md"]
        );
        assert!(r.iter().all(|s| s.score == 0));
    }

    #[test]
    fn cap_50() {
        let items: Vec<Candidate> = (0..120)
            .map(|i| cand(&format!("n{i}.md"), &format!("note {i}"), &format!("n{i}.md")))
            .collect();
        let r = rank("note", &items);
        assert_eq!(r.len(), 50);
        let r_empty = rank("", &items);
        assert_eq!(r_empty.len(), 50);
    }

    #[test]
    fn selection_wraps_down_and_up() {
        let mut p = PaletteState::new();
        p.set_query("x".into(), 3);
        assert_eq!(p.selected(), 0);
        p.move_down(3);
        assert_eq!(p.selected(), 1);
        p.move_down(3);
        assert_eq!(p.selected(), 2);
        p.move_down(3);
        assert_eq!(p.selected(), 0, "down wraps past end");
        p.move_up(3);
        assert_eq!(p.selected(), 2, "up wraps past start");
        p.move_up(3);
        assert_eq!(p.selected(), 1);
    }

    #[test]
    fn selection_zero_results_no_panic() {
        let mut p = PaletteState::new();
        p.set_query("nothing".into(), 0);
        p.move_down(0);
        p.move_up(0);
        p.move_down(0);
        assert_eq!(p.selected(), 0);
    }

    #[test]
    fn query_change_resets_selection() {
        let mut p = PaletteState::new();
        p.set_query("a".into(), 5);
        p.move_down(5);
        p.move_down(5);
        assert_eq!(p.selected(), 2);
        p.set_query("ab".into(), 5);
        assert_eq!(p.selected(), 0);
        assert_eq!(p.query(), "ab");
    }

    #[test]
    fn no_match_returns_empty() {
        let items = vec![cand("a.md", "Apple", "a.md")];
        assert!(rank("zzzzqq", &items).is_empty());
    }

    #[test]
    fn sort_tie_break_shorter_title_then_path() {
        // Empty query is covered above; here equal fuzzy scores resolve by title len.
        let items = vec![
            cand("long.md", "note longtitle", "z/long.md"),
            cand("short.md", "note", "a/short.md"),
        ];
        let r = rank("note", &items);
        // "note" (exact+prefix+basename boosts) should be first regardless.
        assert_eq!(r[0].item.id, "short.md");
    }

    #[test]
    fn search_contents_case_insensitive_line_numbers_multi_notes() {
        let notes = vec![
            (
                "a.md".to_string(),
                "Hello world\nsecond line\nsay HELLO again".to_string(),
            ),
            (
                "b.md".to_string(),
                "nothing here\n  HeLlO there  \nbye".to_string(),
            ),
        ];
        let hits = search_contents("hello", &notes);
        assert_eq!(
            hits.iter().map(|h| (h.id.as_str(), h.line_no)).collect::<Vec<_>>(),
            vec![("a.md", 1), ("a.md", 3), ("b.md", 2)]
        );
        // Snippet is the trimmed matching line (no decoration).
        assert_eq!(hits[0].snippet, "Hello world");
        assert_eq!(hits[2].snippet, "HeLlO there");
    }

    #[test]
    fn search_contents_multiple_hits_same_note_ordered() {
        let notes = vec![(
            "n.md".to_string(),
            "intro\nfind me one\nmiddle\nnothing\nfind me two\n\nfind me three".to_string(),
        )];
        let hits = search_contents("FIND ME", &notes);
        assert_eq!(
            hits.iter().map(|h| h.line_no).collect::<Vec<_>>(),
            vec![2, 5, 7]
        );
        assert!(hits.iter().all(|h| h.id == "n.md"));
    }

    #[test]
    fn search_contents_empty_or_whitespace_query_returns_empty() {
        let notes = vec![("a.md".to_string(), "hello".to_string())];
        assert!(search_contents("", &notes).is_empty());
        assert!(search_contents("   \t  ", &notes).is_empty());
    }

    #[test]
    fn search_contents_no_match_returns_empty() {
        let notes = vec![("a.md".to_string(), "hello\nworld".to_string())];
        assert!(search_contents("zzzz", &notes).is_empty());
    }

    #[test]
    fn search_contents_snippet_truncation_char_boundary_safe() {
        // Cyrillic (2-byte) + emoji (4-byte) line well over 160 chars,
        // with the query at the end (matching happens before truncation).
        let long_line = format!("{} needle", "я😀".repeat(100));
        let notes = vec![("long.md".to_string(), long_line)];
        let hits = search_contents("NEEDLE", &notes);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line_no, 1);
        // No decoration: exactly the first 160 chars of the trimmed line.
        assert_eq!(hits[0].snippet.chars().count(), 160);
        assert!(hits[0].snippet.starts_with("я😀я😀"));
    }

    #[test]
    fn search_contents_cap_200() {
        let text = (1..=250)
            .map(|i| format!("match line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let notes = vec![("big.md".to_string(), text)];
        let hits = search_contents("match", &notes);
        assert_eq!(hits.len(), 200);
        assert_eq!(hits[0].line_no, 1);
        assert_eq!(hits[199].line_no, 200);
    }

    #[test]
    fn recent_notes_touch_order_mru_first() {
        let mut r = RecentNotes::new();
        r.touch("a.md");
        r.touch("b.md");
        r.touch("c.md");
        assert_eq!(r.list(), vec!["c.md", "b.md", "a.md"]);
    }

    #[test]
    fn recent_notes_dedupe_moves_to_front() {
        let mut r = RecentNotes::new();
        r.touch("a.md");
        r.touch("b.md");
        r.touch("c.md");
        r.touch("a.md");
        assert_eq!(r.list(), vec!["a.md", "c.md", "b.md"]);
    }

    #[test]
    fn recent_notes_cap_20_drops_oldest() {
        let mut r = RecentNotes::new();
        for i in 0..25 {
            r.touch(format!("note-{i}"));
        }
        let list = r.list();
        assert_eq!(list.len(), 20);
        assert_eq!(list[0], "note-24");
        assert_eq!(list[19], "note-5");
        assert!(!list.iter().any(|x| x == "note-4"));
    }

    #[test]
    fn recent_notes_clear_empties_list() {
        let mut r = RecentNotes::new();
        r.touch("a.md");
        r.touch("b.md");
        r.clear();
        assert!(r.list().is_empty());
    }

    #[test]
    fn recent_notes_empty_id_ignored() {
        let mut r = RecentNotes::new();
        r.touch("");
        assert!(r.list().is_empty());
        r.touch("a.md");
        r.touch(String::new());
        assert_eq!(r.list(), vec!["a.md"]);
    }
}
