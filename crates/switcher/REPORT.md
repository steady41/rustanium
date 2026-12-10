# REPORT — switcher

(Original wave-1 report was not carried into this workspace; this file was
created for the Wave 2B append below. The original 9 tests/API are unchanged
in `src/lib.rs`.)

## Wave2b additions

Implemented in `src/lib.rs`; no cargo run locally per laptop constraint
(CI to verify). Existing `Candidate`/`ScoredCandidate`/`rank`/`PaletteState`
API and its 9 tests are untouched.

Verbatim signatures:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit { pub id: String, pub line_no: usize, pub snippet: String }
pub fn search_contents(query: &str, notes: &[(String, String)]) -> Vec<SearchHit>

#[derive(Debug, Clone, Default)]
pub struct RecentNotes { /* private Vec<String>, most-recent-first */ }
impl RecentNotes {
    pub fn new() -> Self;
    pub fn touch(&mut self, id: impl Into<String>); // dedupe: move to front; cap 20 entries (drop tail)
    pub fn list(&self) -> Vec<String>;              // most-recent first
    pub fn clear(&mut self);
}
```

Semantics choices:

- `search_contents`: empty/whitespace-only query → `vec![]`. Otherwise the
  **trimmed** query is lowercased (Unicode `to_lowercase`) and matched as a
  substring of each line (line also lowercased). All matching lines are
  returned, in input note order then 1-based `line_no` ascending. `snippet`
  is the matching line trimmed, truncated to at most 160 `char`s via
  `chars().take(160)` (char-boundary safe, never panics on multibyte).
  No decoration: no `"..."` prefix/suffix, just truncated text. Total hits
  capped at 200; collection stops as soon as the cap is reached.
- `RecentNotes::touch`: empty-string id is ignored (no entry, order
  unchanged). Otherwise the id is removed if present, inserted at the
  front, and the list truncated to 20 entries (oldest tail dropped).
  `list()` returns a clone, most-recent first. `clear()` empties it.

Tests added (11, inside the existing `#[cfg(test)]` module):

- `search_contents_case_insensitive_line_numbers_multi_notes`
- `search_contents_multiple_hits_same_note_ordered`
- `search_contents_empty_or_whitespace_query_returns_empty`
- `search_contents_no_match_returns_empty`
- `search_contents_snippet_truncation_char_boundary_safe` (Cyrillic+emoji line >160 chars; asserts snippet char count == 160, no decoration)
- `search_contents_cap_200` (250 generated matching lines → 200 hits, line_nos 1..=200)
- `recent_notes_touch_order_mru_first`
- `recent_notes_dedupe_moves_to_front`
- `recent_notes_cap_20_drops_oldest` (25 pushes → len 20, front `note-24`, tail `note-5`)
- `recent_notes_clear_empties_list`
- `recent_notes_empty_id_ignored`
