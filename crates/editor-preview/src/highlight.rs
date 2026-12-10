//! Markdown syntax highlighter for `iced::widget::text_editor::TextEditor`.
//!
//! Real trait (iced 0.14, verified on docs.rs, `iced_core::text::highlighter`,
//! re-exported as `iced::advanced::text::highlighter` with the `advanced`
//! feature):
//!
//! ```text
//! pub trait Highlighter: 'static {
//!     type Settings: PartialEq + Clone;
//!     type Highlight;
//!     type Iterator<'a>: Iterator<Item = (Range<usize>, Self::Highlight)>
//!     where Self: 'a;
//!     fn new(settings: &Self::Settings) -> Self;
//!     fn update(&mut self, new_settings: &Self::Settings);
//!     fn change_line(&mut self, line: usize);
//!     fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_>;
//!     fn current_line(&self) -> usize;
//! }
//! pub struct Format<Font> {
//!     pub color: Option<Color>,
//!     pub font: Option<Font>,
//! }
//! ```
//!
//! `TextEditor::highlight_with` (iced_widget 0.14) signature:
//!
//! ```text
//! pub fn highlight_with<H: Highlighter>(
//!     self,
//!     settings: H::Settings,
//!     to_format: fn(&H::Highlight, &Theme) -> Format<Renderer::Font>,
//! ) -> TextEditor<'a, H, Message, Theme, Renderer>
//! ```
//!
//! There is no `iced::advanced::text::editor::Format` in 0.14 (that path is
//! stale); `Format` lives in `iced::advanced::text::highlighter`.
//!
//! Invariant: spans returned for a line partition it exactly — sorted,
//! non-overlapping, no gaps, first span starts at 0, last ends at
//! `line.len()` (byte ranges). An empty line yields one `0..0` span.

use std::collections::HashSet;
use std::ops::Range;

use iced::advanced::text::highlighter::{Format, Highlighter};
use iced::font::{Style, Weight};
use iced::{Font, Theme};

/// One markdown span kind produced by [`MarkdownHighlighter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MdHighlight {
    /// ATX heading; payload is the level (1..=6). Covers the whole heading
    /// line as the base kind (inline spans inside still override).
    Heading(u8),
    /// `**bold**` / `__bold__` (delimiters included in the span).
    Bold,
    /// `*italic*` / `_italic_` (delimiters included).
    Italic,
    /// Inline code (`` `code` ``) and every line of a fenced code block,
    /// fence delimiter lines included.
    Code,
    /// `[text](url)` (whole construct, delimiters included).
    Link,
    /// `#tag` / `#nested/tag` (preceded by start-of-line or whitespace).
    Tag,
    /// `[[Target]]` / `[[Target|Alias]]` (whole construct).
    Wikilink,
    /// A wikilink (or embed) whose target is in
    /// [`MarkdownSettings::unresolved`] — i.e. it points at a missing
    /// note (whole construct, leading `!` of an embed included).
    BrokenLink,
    /// Block-quote line (`> ...`); base kind for the whole line.
    Quote,
    /// List marker incl. following spaces: `- `, `* `, `+ `, `1. `, `1) `.
    ListMarker,
    /// Find-in-note search hit: overlaid on top of the markdown spans by
    /// [`MarkdownHighlighter`] when the settings carry a query. See
    /// [`MarkdownSettings::query`] for matching semantics.
    SearchMatch,
    /// Occurrence of the word under the editor cursor (VS Code-style
    /// occurrence highlight): whole-word, case-sensitive occurrences
    /// overlaid between the markdown spans and any search hits — search
    /// wins where they intersect. See [`MarkdownSettings::highlight_word`].
    WordHighlight,
    /// Everything else.
    Plain,
}

/// Settings for [`MarkdownHighlighter`].
///
/// `unresolved` holds raw wikilink targets that do not resolve to a note
/// in the vault, exactly as stored by the caller (the app passes
/// `markdown_index::Index::unresolved` results: `RawLink.target` strings,
/// i.e. alias/heading already stripped and trimmed). A wikilink or embed
/// whose extracted target (same stripping, see `wikilink_target`) is in
/// this set highlights as [`MdHighlight::BrokenLink`] instead of
/// [`MdHighlight::Wikilink`]. Scope: wikilinks and embeds only — markdown
/// links `[text](path)` are not checked (their targets are paths/URLs in
/// a different namespace; a follow-up could extend this).
/// `query` optionally carries a find-in-note search string; occurrences
/// are overlaid as [`MdHighlight::SearchMatch`] (see [`overlay_search`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MarkdownSettings {
    /// Optional find query; `None`/empty disables the search overlay.
    /// Matching is **ASCII-case-insensitive only**: both line and query
    /// are folded with `to_ascii_lowercase`, which maps only `A-Z` to
    /// `a-z` and therefore preserves every byte offset. Non-ASCII
    /// characters must match exactly (e.g. query `CAFÉ` matches `CAFÉ`
    /// but not `café`). This restriction is deliberate: full Unicode
    /// lowercasing can change byte lengths, which would complicate the
    /// byte-range mapping back to the original line and risk the
    /// span-partition invariant.
    pub query: Option<String>,
    pub unresolved: HashSet<String>,
    /// Optional word-at-cursor occurrence highlight; `None`/empty disables
    /// it. When set, whole-word, **case-sensitive** occurrences of this
    /// exact string (bounded by non-word chars or line edges) are
    /// overlaid as [`MdHighlight::WordHighlight`] — above the markdown
    /// spans, below search hits (search wins on intersection).
    pub highlight_word: Option<String>,
}

/// Alias matching the naming used by `iced_highlighter::Settings`.
pub type Settings = MarkdownSettings;

/// Line-based markdown highlighter for iced's `TextEditor`.
///
/// State kept between lines: only the fenced-code-block toggle, plus a
/// per-line record of the fence state *before* each line so that
/// `change_line(n)` can roll back correctly when the editor re-feeds lines
/// from `n` onwards (lines before `n` are not re-fed).
///
/// Implemented detection (best effort, per line):
/// ATX headings (`#` .. `######` + space/EOL, <= 3 leading spaces), fenced
/// code blocks (``` / ~~~ delimiters, whole block tinted [`MdHighlight::Code`]),
/// single-backtick-run code spans, `**`/`__` bold, `*`/`_` italic,
/// `[text](url)` links, `[[wikilinks]]`, `#tags`, `> ` quotes, list markers
/// (`-`, `*`, `+`, `1.`, `1)`).
///
/// Documented limits:
/// - No multi-line inline spans: bold/italic/code/link opened on one line and
///   closed on another stays plain.
/// - No nesting: `**bold *italic* text**` is one Bold span (inner markers
///   not separately styled); `***both***` is Bold + a plain trailing `*`
///   handling is best-effort, not CommonMark-correct.
/// - `_italic_`/`__bold__` require a word boundary before the opener and
///   after the closer, so `snake_case` is not italicised.
/// - Backslash escapes are honoured only to the extent that `\*`, `` \` ``
///   etc. do not open a span; full CommonMark entity/escape rules are not
///   implemented.
/// - Setext headings, reference links, images (the `[alt](src)` part is a
///   Link, the `!` stays plain), autolinks, tables, raw HTML and
///   strikethrough are not specially highlighted.
/// - Indented code blocks are not detected.
/// - If the editor first feeds a line > 0 without feeding earlier lines
///   (e.g. only the visible region of a huge file), fence state for unseen
///   lines is assumed "outside a fence".
/// - Optional find overlay ([`MarkdownSettings::query`]): ASCII-case-
///   insensitive occurrences become [`MdHighlight::SearchMatch`] over
///   whatever markdown spans they intersect (code spans and fenced lines
///   included); non-ASCII characters match exactly only.
#[derive(Debug, Clone)]
pub struct MarkdownHighlighter {
    /// Index of the next line to be fed to `highlight_line`.
    current: usize,
    /// Whether the next line starts inside a fenced code block.
    in_fence: bool,
    /// `fence_before[i]` = `in_fence` at the start of line `i` (for lines
    /// already fed). Lines never fed are recorded as `false`.
    fence_before: Vec<bool>,
    /// Broken-wikilink targets from the current settings (cloned on
    /// `new`/`update`); membership decides `BrokenLink` vs `Wikilink`.
    unresolved: HashSet<String>,
    /// ASCII-lowercased find query from the current settings, if any.
    /// Stored pre-folded so `highlight_line` folds only the line.
    query_lower: Option<String>,
    /// Word-at-cursor occurrence word from the current settings, if any
    /// (kept verbatim: matching is case-sensitive).
    word_highlight: Option<String>,
}

impl MarkdownHighlighter {
    fn reset_to(&mut self, line: usize) {
        if line < self.fence_before.len() {
            self.in_fence = self.fence_before[line];
            self.fence_before.truncate(line);
        } else if line > self.fence_before.len() {
            // Lines before `line` were never fed: fence state unknown,
            // assume outside a fence (documented above).
            self.fence_before.resize(line, false);
            self.in_fence = false;
        }
        // line == fence_before.len(): in_fence already is the state
        // before this line (set by the previous highlight_line call).
        self.current = line;
    }
}

impl Highlighter for MarkdownHighlighter {
    type Settings = MarkdownSettings;
    type Highlight = MdHighlight;
    type Iterator<'a> = std::vec::IntoIter<(Range<usize>, MdHighlight)>;

    fn new(settings: &Self::Settings) -> Self {
        Self {
            current: 0,
            in_fence: false,
            fence_before: Vec::new(),
            unresolved: settings.unresolved.clone(),
            query_lower: lower_query(settings.query.as_deref()),
            word_highlight: lower_word(settings.highlight_word.as_deref()),
        }
    }

    fn update(&mut self, new_settings: &Self::Settings) {
        // Adopt the new unresolved set and find query, and restart anyway
        // so the editor re-feeds every line (same pattern as
        // iced_highlighter). This is what makes a changed find query
        // take effect: the *stored* query is replaced here, then lines
        // re-feed from 0.
        self.unresolved = new_settings.unresolved.clone();
        self.query_lower = lower_query(new_settings.query.as_deref());
        self.word_highlight = lower_word(new_settings.highlight_word.as_deref());
        self.reset_to(0);
    }

    fn change_line(&mut self, line: usize) {
        self.reset_to(line);
    }

    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_> {
        if self.current < self.fence_before.len() {
            self.fence_before.truncate(self.current);
        } else if self.current > self.fence_before.len() {
            self.fence_before.resize(self.current, false);
        }
        self.fence_before.push(self.in_fence);

        let spans = highlight_line_spans_with(line, self.in_fence, &self.unresolved);
        // Overlay order (last wins per segment): markdown spans (broken
        // wikilinks already tinted by the producer), then word-at-cursor
        // occurrences, then find hits on top.
        let spans = match &self.word_highlight {
            Some(word) => overlay_word_highlight(spans, line, word),
            None => spans,
        };
        // Search overlay last (wins over markdown/broken/word spans at overlaps).
        let spans = match &self.query_lower {
            Some(needle) => overlay_search(spans, line, needle),
            None => spans,
        };
        if is_fence_delimiter(line) {
            self.in_fence = !self.in_fence;
        }
        self.current += 1;
        spans.into_iter()
    }

    fn current_line(&self) -> usize {
        self.current
    }
}

fn is_fence_delimiter(line: &str) -> bool {
    let t = line.trim_start_matches([' ', '\t']);
    t.starts_with("```") || t.starts_with("~~~")
}

fn push_span(
    spans: &mut Vec<(Range<usize>, MdHighlight)>,
    range: Range<usize>,
    kind: MdHighlight,
) {
    if let Some(last) = spans.last_mut() {
        if last.1 == kind && last.0.end == range.start {
            last.0.end = range.end;
            return;
        }
    }
    spans.push((range, kind));
}

/// Highlight a single line with no broken-wikilink knowledge (empty
/// unresolved set). Kept for existing callers/tests; see
/// [`highlight_line_spans_with`].
pub fn highlight_line_spans(
    line: &str,
    in_fence: bool,
) -> Vec<(Range<usize>, MdHighlight)> {
    highlight_line_spans_with(line, in_fence, &HashSet::new())
}

/// Highlight a single line, without any highlighter state except whether the
/// line starts inside a fenced code block and which wikilink targets are
/// unresolved. Pure and directly testable; the caller is responsible for
/// toggling the fence state on delimiter lines (see [`is_fence_delimiter`]
/// behaviour inside [`MarkdownHighlighter`], which does this for you).
///
/// The returned spans partition `0..line.len()` exactly (byte ranges).
/// For an empty line this is a single `0..0` span.
pub fn highlight_line_spans_with(
    line: &str,
    in_fence: bool,
    unresolved: &HashSet<String>,
) -> Vec<(Range<usize>, MdHighlight)> {
    let len = line.len();
    if in_fence || is_fence_delimiter(line) {
        return vec![(0..len, MdHighlight::Code)];
    }
    if line.is_empty() {
        return vec![(0..0, MdHighlight::Plain)];
    }

    let bytes = line.as_bytes();
    let mut spans: Vec<(Range<usize>, MdHighlight)> = Vec::new();
    let mut content_start = 0usize;
    let mut base = MdHighlight::Plain;

    // Leading indent (spaces/tabs), counted in bytes (both are 1 byte).
    let indent = bytes
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count();

    // --- ATX heading -------------------------------------------------------
    if indent <= 3 {
        let rest = &line[indent..];
        let hashes = rest.bytes().take_while(|&b| b == b'#').count();
        let boundary = hashes == rest.len()
            || matches!(rest.as_bytes().get(hashes), Some(b' ' | b'\t'));
        if (1..=6).contains(&hashes) && boundary {
            let mut end = indent + hashes;
            while end < len && matches!(bytes[end], b' ' | b'\t') {
                end += 1;
            }
            base = MdHighlight::Heading(hashes as u8);
            push_span(&mut spans, 0..end, base);
            content_start = end;
        }
    }

    // --- Block quote --------------------------------------------------------
    if content_start == 0 && indent <= 3 {
        if bytes.get(indent) == Some(&b'>') {
            let mut end = indent + 1;
            while end < len && matches!(bytes[end], b' ' | b'\t') {
                end += 1;
            }
            base = MdHighlight::Quote;
            push_span(&mut spans, 0..end, MdHighlight::Quote);
            content_start = end;
        }
    }

    // --- List marker ---------------------------------------------------------
    if content_start == 0 {
        if let Some(end) = list_marker_end(line, indent) {
            push_span(&mut spans, 0..end, MdHighlight::ListMarker);
            content_start = end;
            base = MdHighlight::Plain;
        }
    }

    parse_inline(line, content_start, base, unresolved, &mut spans);
    #[cfg(debug_assertions)]
    debug_assert_partition(line, &spans);
    spans
}

/// Normalise an optional settings query for overlay matching: empty
/// disables the overlay; otherwise ASCII-fold (see [`MarkdownSettings`]).
fn lower_query(query: Option<&str>) -> Option<String> {
    query
        .filter(|q| !q.is_empty())
        .map(|q| q.to_ascii_lowercase())
}

/// Normalise the settings word for overlay matching: empty disables the
/// overlay; otherwise kept verbatim (matching is case-sensitive).
fn lower_word(word: Option<&str>) -> Option<String> {
    word.filter(|w| !w.is_empty()).map(|w| w.to_string())
}

/// Overlay find matches on top of a line's markdown spans.
///
/// Searches `line` for `needle_lower` (already ASCII-lowercased by the
/// caller) in its ASCII-lowercased form — ASCII folding preserves every
/// byte offset, so match ranges found in the folded copy are valid byte
/// ranges in the original `line` (non-ASCII bytes pass through both
/// folds unchanged and must match exactly). Occurrences are
/// non-overlapping, left-to-right (`match_indices`).
///
/// Each input span is split at match boundaries; the intersected pieces
/// become [`MdHighlight::SearchMatch`] (adjacent pieces merge via
/// [`push_span`]), all other pieces keep their kind. A match spanning
/// several markdown spans (e.g. bold into plain, or inside code) works
/// by per-span intersection. With no matches (or an empty line/needle)
/// the input spans are returned unchanged. The output partitions
/// `0..line.len()` exactly whenever the input did.
fn overlay_search(
    spans: Vec<(Range<usize>, MdHighlight)>,
    line: &str,
    needle_lower: &str,
) -> Vec<(Range<usize>, MdHighlight)> {
    if needle_lower.is_empty() || line.is_empty() {
        return spans;
    }
    let lower = line.to_ascii_lowercase();
    let matches: Vec<Range<usize>> = lower
        .match_indices(needle_lower)
        .map(|(start, matched)| start..start + matched.len())
        .collect();
    if matches.is_empty() {
        return spans;
    }
    overlay_ranges(spans, &matches, MdHighlight::SearchMatch)
}

/// Split `spans` at `matches` boundaries, repainting intersected pieces
/// with `kind` (adjacent same-kind pieces merge via [`push_span`]). The
/// shared splitting core of the search and word overlays; with matching
/// in the same sorted, non-overlapping order the output partitions
/// `0..line.len()` whenever the input did.
fn overlay_ranges(
    spans: Vec<(Range<usize>, MdHighlight)>,
    matches: &[Range<usize>],
    kind: MdHighlight,
) -> Vec<(Range<usize>, MdHighlight)> {
    let mut out: Vec<(Range<usize>, MdHighlight)> = Vec::new();
    for (range, span_kind) in spans {
        let mut cur = range.start;
        for m in matches {
            if m.end <= range.start || m.start >= range.end {
                continue;
            }
            let s = m.start.max(range.start);
            let e = m.end.min(range.end);
            if cur < s {
                push_span(&mut out, cur..s, span_kind);
            }
            push_span(&mut out, s..e, kind);
            cur = e;
        }
        if cur < range.end {
            push_span(&mut out, cur..range.end, span_kind);
        }
    }
    out
}

/// Overlay whole-word occurrences of `word` on top of a line's spans.
///
/// Matching is **case-sensitive** and whole-word: a hit must not be
/// immediately preceded or followed by a word char (`char::is_alphanumeric`
/// or `_`, Unicode-aware on the original line), so `Rust` hits in
/// `Rust.` and `(Rust)` but not in `Rusty`, `xRust` or `_Rust`.
/// Non-overlapping, left-to-right. With an empty word/line or no hits the
/// input spans are returned unchanged.
fn overlay_word_highlight(
    spans: Vec<(Range<usize>, MdHighlight)>,
    line: &str,
    word: &str,
) -> Vec<(Range<usize>, MdHighlight)> {
    if word.is_empty() || line.is_empty() {
        return spans;
    }
    let matches = word_occurrences(line, word);
    if matches.is_empty() {
        return spans;
    }
    overlay_ranges(spans, &matches, MdHighlight::WordHighlight)
}

/// Byte ranges of whole-word occurrences of `word` in `line`
/// (case-sensitive; word chars are alphanumeric or `_`).
fn word_occurrences(line: &str, word: &str) -> Vec<Range<usize>> {
    fn is_word_char(c: char) -> bool {
        c.is_alphanumeric() || c == '_'
    }
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(rel) = line[from..].find(word) {
        let s = from + rel;
        let e = s + word.len();
        let before_ok = prev_char(line, s).is_none_or(|c| !is_word_char(c));
        let after_ok = line[e..].chars().next().is_none_or(|c| !is_word_char(c));
        if before_ok && after_ok {
            out.push(s..e);
        }
        from = e;
    }
    out
}

/// End byte index of a list marker starting at `indent`, markers include
/// trailing spaces/tabs. `- `, `* `, `+ `, `<digits>. `, `<digits>) `.
fn list_marker_end(line: &str, indent: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    let rest = &line[indent..];
    let mut marker_end = None;
    match bytes.get(indent) {
        Some(b'-' | b'*' | b'+') => {
            if matches!(bytes.get(indent + 1), Some(b' ' | b'\t')) {
                marker_end = Some(indent + 1);
            }
        }
        Some(b) if b.is_ascii_digit() => {
            let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
            let after = indent + digits;
            if digits <= 9
                && matches!(bytes.get(after), Some(b'.' | b')'))
                && matches!(bytes.get(after + 1), Some(b' ' | b'\t'))
            {
                marker_end = Some(after + 1);
            }
        }
        _ => {}
    }
    let mut end = marker_end?;
    while end < line.len() && matches!(bytes[end], b' ' | b'\t') {
        end += 1;
    }
    Some(end)
}

fn prev_char(line: &str, i: usize) -> Option<char> {
    line[..i].chars().next_back()
}

/// Extract the lookup target from wikilink `content` (the text between
/// `[[` and `]]`): strip the alias (`|…`) and heading (`#…`) parts and
/// trim — mirroring how `markdown_index` stores `RawLink.target`, which
/// is exactly what `MarkdownSettings::unresolved` contains. (preview.rs
/// `parse_wikilink_content` does the same minus the heading split; the
/// index semantics are the ones that must match set membership here.)
fn wikilink_target(content: &str) -> &str {
    let before_alias = match content.split_once('|') {
        Some((target, _alias)) => target,
        None => content,
    };
    let target = match before_alias.split_once('#') {
        Some((target, _heading)) => target,
        None => before_alias,
    };
    target.trim()
}

fn wikilink_highlight_kind(content: &str, unresolved: &HashSet<String>) -> MdHighlight {
    if unresolved.contains(wikilink_target(content)) {
        MdHighlight::BrokenLink
    } else {
        MdHighlight::Wikilink
    }
}

/// Inline parsing of `line[start..]`, appending to `spans`. Plain segments
/// get kind `base`; recognised inline constructs override it.
fn parse_inline(
    line: &str,
    start: usize,
    base: MdHighlight,
    unresolved: &HashSet<String>,
    spans: &mut Vec<(Range<usize>, MdHighlight)>,
) {
    let len = line.len();
    let mut i = start;
    let mut plain_start = start;
    while i < len {
        let c = line[i..].chars().next().unwrap();
        let ch_len = c.len_utf8();

        // Backslash escape: skip the escaped punctuation as plain text.
        if c == '\\'
            && line[i + ch_len..]
                .chars()
                .next()
                .is_some_and(|n| n.is_ascii_punctuation())
        {
            i += ch_len + line[i + ch_len..].chars().next().unwrap().len_utf8();
            continue;
        }

        // Code span: a run of backticks closed by a run of the same length.
        if c == '`' {
            let run = line[i..].bytes().take_while(|&b| b == b'`').count();
            if let Some(end) = find_code_close(line, i + run, run) {
                flush(spans, plain_start..i, base);
                push_span(spans, i..end, MdHighlight::Code);
                i = end;
                plain_start = i;
                continue;
            }
            i += run;
            continue;
        }

        // Embed ![[target]] (whole construct incl. leading `!`).
        if c == '!' && line[i..].starts_with("![[") {
            if let Some(rel) = line[i + 3..].find("]]") {
                let content = &line[i + 3..i + 3 + rel];
                if !content.is_empty() && !content.contains('[') {
                    let end = i + 3 + rel + 2;
                    flush(spans, plain_start..i, base);
                    push_span(spans, i..end, wikilink_highlight_kind(content, unresolved));
                    i = end;
                    plain_start = i;
                    continue;
                }
            }
            i += 1;
            continue;
        }

        if c == '[' {
            // Wikilink [[target]] / [[target|alias]]
            if line[i..].starts_with("[[") {
                if let Some(rel) = line[i + 2..].find("]]") {
                    let content = &line[i + 2..i + 2 + rel];
                    if !content.is_empty() && !content.contains('[') {
                        let end = i + 2 + rel + 2;
                        flush(spans, plain_start..i, base);
                        push_span(
                            spans,
                            i..end,
                            wikilink_highlight_kind(content, unresolved),
                        );
                        i = end;
                        plain_start = i;
                        continue;
                    }
                }
            }
            // Link [text](url)
            if let Some(rel) = line[i..].find("](") {
                let text_end = i + rel;
                if text_end > i + 1 {
                    if let Some(rel2) = line[text_end + 2..].find(')') {
                        let end = text_end + 2 + rel2 + 1;
                        flush(spans, plain_start..i, base);
                        push_span(spans, i..end, MdHighlight::Link);
                        i = end;
                        plain_start = i;
                        continue;
                    }
                }
            }
            i += 1;
            continue;
        }

        if c == '*' || c == '_' {
            let underscore = c == '_';
            let boundary_ok = !underscore
                || prev_char(line, i)
                    .is_none_or(|p| !p.is_alphanumeric() && p != '_');
            let double = line[i..].starts_with(if underscore { "__" } else { "**" });
            if double {
                if boundary_ok {
                    let delim = if underscore { "__" } else { "**" };
                    if let Some(j) = find_closing(line, i + 2, delim, underscore) {
                        if j > i + 2 {
                            flush(spans, plain_start..i, base);
                            push_span(
                                spans,
                                i..j + 2,
                                MdHighlight::Bold,
                            );
                            i = j + 2;
                            plain_start = i;
                            continue;
                        }
                    }
                }
                i += 2;
                continue;
            }
            // Single-character italic.
            if boundary_ok {
                let delim = if underscore { "_" } else { "*" };
                if let Some(j) = find_closing(line, i + 1, delim, underscore) {
                    if j > i + 1 {
                        flush(spans, plain_start..i, base);
                        push_span(spans, i..j + 1, MdHighlight::Italic);
                        i = j + 1;
                        plain_start = i;
                        continue;
                    }
                }
            }
            i += 1;
            continue;
        }

        if c == '#' {
            let boundary = prev_char(line, i).is_none_or(|p| p.is_whitespace());
            if boundary {
                let mut j = i + 1;
                let first_ok = line[j..]
                    .chars()
                    .next()
                    .is_some_and(|n| n.is_alphabetic() || n == '_');
                if first_ok {
                    while j < len {
                        let n = line[j..].chars().next().unwrap();
                        if n.is_alphanumeric() || matches!(n, '_' | '-' | '/') {
                            j += n.len_utf8();
                        } else {
                            break;
                        }
                    }
                    while j > i + 1 && line.as_bytes()[j - 1] == b'/' {
                        j -= 1;
                    }
                    if j > i + 1 {
                        flush(spans, plain_start..i, base);
                        push_span(spans, i..j, MdHighlight::Tag);
                        i = j;
                        plain_start = i;
                        continue;
                    }
                }
            }
            i += 1;
            continue;
        }

        i += ch_len;
    }
    flush(spans, plain_start..len, base);
}

fn flush(
    spans: &mut Vec<(Range<usize>, MdHighlight)>,
    range: Range<usize>,
    kind: MdHighlight,
) {
    if !range.is_empty() {
        push_span(spans, range, kind);
    }
}

/// Find the closing run of exactly `run` backticks at or after `from`.
fn find_code_close(line: &str, from: usize, run: usize) -> Option<usize> {
    let mut pos = from;
    while pos < line.len() {
        let rel = line[pos..].find('`')?;
        let start = pos + rel;
        let n = line[start..].bytes().take_while(|&b| b == b'`').count();
        if n == run {
            return Some(start + n);
        }
        pos = start + n;
    }
    None
}

/// Find `delim` at or after `from`. For `_`, a closing delimiter followed
/// by an alphanumeric/`_` does not count (keeps `snake_case` plain).
fn find_closing(
    line: &str,
    from: usize,
    delim: &str,
    underscore: bool,
) -> Option<usize> {
    let mut pos = from;
    while let Some(rel) = line[pos..].find(delim) {
        let j = pos + rel;
        if underscore {
            let after = line[j + delim.len()..].chars().next();
            if after.is_some_and(|a| a.is_alphanumeric() || a == '_') {
                pos = j + delim.len();
                continue;
            }
        }
        return Some(j);
    }
    None
}

#[cfg(debug_assertions)]
fn debug_assert_partition(line: &str, spans: &[(Range<usize>, MdHighlight)]) {
    let mut at = 0usize;
    for (range, _) in spans {
        debug_assert_eq!(range.start, at, "gap/overlap in {line:?}");
        debug_assert!(range.end <= line.len());
        at = range.end;
    }
    debug_assert_eq!(at, line.len(), "incomplete coverage of {line:?}");
}

/// Map a [`MdHighlight`] to an iced [`Format`] using the active theme.
///
/// This is the `to_format` argument for
/// `TextEditor::highlight_with::<MarkdownHighlighter>(MarkdownSettings::default(), to_format)`;
/// it must be a plain `fn` pointer, so it cannot capture state.
///
/// Mapping (theme = `theme.palette()`):
///
/// | kind          | colour          | font                              |
/// |---------------|-----------------|-----------------------------------|
/// | Plain         | `None`          | `None` (inherit editor defaults)  |
/// | Heading(n)    | primary         | Bold                              |
/// | Bold          | `None`          | Bold                              |
/// | Italic        | `None`          | Italic                            |
/// | Code          | success         | `Font::MONOSPACE`                 |
/// | Link          | primary         | `None`                            |
/// | Wikilink      | primary         | Bold                              |
/// | BrokenLink    | danger          | Italic                            |
/// | Tag           | warning         | `None`                            |
/// | Quote         | `None`          | Italic                            |
/// | ListMarker    | primary         | `None`                            |
/// | SearchMatch   | warning         | Bold                              |
/// | WordHighlight | primary @ 55%   | none (inherit)                    |
///
/// `Format` has only colour + font in iced 0.14, so Link/Wikilink get no
/// underline and search matches get no background fill — warning colour
/// + bold is the strongest signal available.
pub fn to_format(
    highlight: &MdHighlight,
    theme: &Theme,
) -> Format<Font> {
    let palette = theme.palette();
    let font = |weight: Weight, style: Style| Font {
        weight,
        style,
        ..Font::DEFAULT
    };
    match highlight {
        MdHighlight::Plain => Format::default(),
        MdHighlight::Heading(_) => Format {
            color: Some(palette.primary),
            font: Some(font(Weight::Bold, Style::Normal)),
        },
        MdHighlight::Bold => Format {
            color: None,
            font: Some(font(Weight::Bold, Style::Normal)),
        },
        MdHighlight::Italic => Format {
            color: None,
            font: Some(font(Weight::Normal, Style::Italic)),
        },
        MdHighlight::Code => Format {
            color: Some(palette.success),
            font: Some(Font::MONOSPACE),
        },
        MdHighlight::Link => Format {
            color: Some(palette.primary),
            font: None,
        },
        MdHighlight::Wikilink => Format {
            color: Some(palette.primary),
            font: Some(font(Weight::Bold, Style::Normal)),
        },
        // Danger red + italic: distinct from Wikilink (primary + bold)
        // by both hue family and slant, so it stays recognisable even
        // where the red/green-teal distinction is hard to see.
        MdHighlight::BrokenLink => Format {
            color: Some(palette.danger),
            font: Some(font(Weight::Normal, Style::Italic)),
        },
        MdHighlight::Tag => Format {
            color: Some(palette.warning),
            font: None,
        },
        MdHighlight::Quote => Format {
            color: None,
            font: Some(font(Weight::Normal, Style::Italic)),
        },
        MdHighlight::ListMarker => Format {
            color: Some(palette.primary),
            font: None,
        },
        MdHighlight::SearchMatch => Format {
            color: Some(palette.warning),
            font: Some(font(Weight::Bold, Style::Normal)),
        },
        MdHighlight::WordHighlight => Format {
            // Subtle by design: primary at reduced alpha, no weight change
            // — occurrence tint must stay visually distinct from (and
            // weaker than) warning+Bold search hits painted over it.
            color: Some(iced::Color::from_rgba(
                palette.primary.r,
                palette.primary.g,
                palette.primary.b,
                0.55,
            )),
            font: Some(Font::DEFAULT),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
# Title **bold**
plain *italic* and `code` plus #tag end
[link](https://example.com) and [[Wiki|Alias]] here
## Sub heading
> quoted **text**
- bullet item
1. numbered item
```rust
let x = **not bold**;
```
after fence **yes**
";

    fn feed_all(md: &str) -> Vec<Vec<(Range<usize>, MdHighlight)>> {
        let mut h = MarkdownHighlighter::new(&MarkdownSettings::default());
        md.lines()
            .map(|line| h.highlight_line(line).collect())
            .collect()
    }

    fn text_of<'a>(line: &'a str, spans: &[(Range<usize>, MdHighlight)], kind: MdHighlight) -> Vec<&'a str> {
        spans
            .iter()
            .filter(|(_, k)| *k == kind)
            .map(|(r, _)| &line[r.clone()])
            .collect()
    }

    #[test]
    fn spans_partition_every_sample_line() {
        let lines: Vec<&str> = SAMPLE.lines().collect();
        let per_line = feed_all(SAMPLE);
        assert_eq!(lines.len(), per_line.len());
        for (line, spans) in lines.iter().zip(&per_line) {
            // Partition: starts at 0, contiguous, ends at len.
            let mut at = 0;
            for (r, _) in spans {
                assert_eq!(r.start, at, "gap/overlap in {line:?}");
                at = r.end;
            }
            assert_eq!(at, line.len(), "incomplete coverage of {line:?}");
            // Reconstruction from byte ranges equals the original line.
            let rebuilt: String =
                spans.iter().map(|(r, _)| &line[r.clone()]).collect();
            assert_eq!(rebuilt, *line);
        }
    }

    #[test]
    fn partition_holds_for_edge_lines() {
        let mut h = MarkdownHighlighter::new(&MarkdownSettings::default());
        for line in [
            "",
            "#",
            "#hashtag-no-space",
            "**unclosed and `code and [[wiki",
            "café *naïve* **wörld**",
            "- ",
            ">",
            "###### deep",
            "####### not a heading (7 hashes)",
            "snake_case_words and _real italic_",
            "a\\*not italic\\* b",
            "``double ` tick`` code",
            "1) paren item",
            "text#notatag and #tag/with-dashes-1 ok",
        ] {
            let spans: Vec<_> = h.highlight_line(line).collect();
            let mut at = 0;
            for (r, _) in &spans {
                assert_eq!(r.start, at, "gap/overlap in {line:?}");
                at = r.end;
            }
            assert_eq!(at, line.len(), "incomplete coverage of {line:?}");
            let rebuilt: String =
                spans.iter().map(|(r, _)| &line[r.clone()]).collect();
            assert_eq!(rebuilt, line, "reconstruction mismatch for {line:?}");
        }
    }

    #[test]
    fn detects_expected_kinds() {
        let lines: Vec<&str> = SAMPLE.lines().collect();
        let per_line = feed_all(SAMPLE);

        // Heading line: Heading(1) base (marker + plain text merged) + Bold inside.
        assert!(text_of(lines[0], &per_line[0], MdHighlight::Heading(1)).contains(&"# Title "));
        assert!(text_of(lines[0], &per_line[0], MdHighlight::Bold).contains(&"**bold**"));

        // Inline mixing.
        assert!(text_of(lines[1], &per_line[1], MdHighlight::Italic).contains(&"*italic*"));
        assert!(text_of(lines[1], &per_line[1], MdHighlight::Code).contains(&"`code`"));
        assert!(text_of(lines[1], &per_line[1], MdHighlight::Tag).contains(&"#tag"));

        // Link + wikilink.
        assert!(text_of(lines[2], &per_line[2], MdHighlight::Link)
            .contains(&"[link](https://example.com)"));
        assert!(text_of(lines[2], &per_line[2], MdHighlight::Wikilink)
            .contains(&"[[Wiki|Alias]]"));

        // Quote prefix; list markers.
        assert!(text_of(lines[4], &per_line[4], MdHighlight::Quote).contains(&"> quoted "));
        assert!(text_of(lines[5], &per_line[5], MdHighlight::ListMarker).contains(&"- "));
        assert!(text_of(lines[6], &per_line[6], MdHighlight::ListMarker).contains(&"1. "));

        // Fence delimiters and body are entirely Code.
        for idx in [7usize, 8, 9] {
            assert_eq!(
                per_line[idx],
                vec![(0..lines[idx].len(), MdHighlight::Code)],
                "line {idx}: {:?}",
                lines[idx]
            );
        }
        // After the closing fence, highlighting resumes.
        assert!(text_of(lines[10], &per_line[10], MdHighlight::Bold).contains(&"**yes**"));
    }

    #[test]
    fn change_line_rolls_back_fence_state() {
        let mut h = MarkdownHighlighter::new(&MarkdownSettings::default());
        let _ = h.highlight_line("```").collect::<Vec<_>>();
        let _ = h.highlight_line("inside").collect::<Vec<_>>();
        assert_eq!(h.current_line(), 2);
        // Pretend line 0 changed (e.g. theme switch calls change_line(0)):
        // fence state must reset, so a heading is a heading again.
        h.change_line(0);
        assert_eq!(h.current_line(), 0);
        let spans: Vec<_> = h.highlight_line("# Hi").collect();
        assert_eq!(spans[0].1, MdHighlight::Heading(1));
    }

    #[test]
    fn change_line_mid_document_keeps_prior_fence_state() {
        let mut h = MarkdownHighlighter::new(&MarkdownSettings::default());
        for line in ["```", "code", "more"] {
            let _ = h.highlight_line(line).collect::<Vec<_>>();
        }
        // Line 1 changed; lines from 1 are re-fed. State before line 1 was
        // "inside fence", so the re-fed line is still Code.
        h.change_line(1);
        let spans: Vec<_> = h.highlight_line("edited code").collect();
        assert_eq!(spans, vec![(0..11, MdHighlight::Code)]);
    }

    #[test]
    fn to_format_mapping() {
        let theme = Theme::Light;
        let palette = theme.palette();

        let plain = to_format(&MdHighlight::Plain, &theme);
        assert_eq!(plain, Format::default());

        let heading = to_format(&MdHighlight::Heading(2), &theme);
        assert_eq!(heading.color, Some(palette.primary));
        assert_eq!(heading.font.unwrap().weight, Weight::Bold);

        let bold = to_format(&MdHighlight::Bold, &theme);
        assert_eq!(bold.color, None);
        assert_eq!(bold.font.unwrap().weight, Weight::Bold);

        let italic = to_format(&MdHighlight::Italic, &theme);
        assert_eq!(italic.font.unwrap().style, Style::Italic);

        let code = to_format(&MdHighlight::Code, &theme);
        assert_eq!(code.color, Some(palette.success));
        assert_eq!(code.font, Some(Font::MONOSPACE));

        assert_eq!(
            to_format(&MdHighlight::Link, &theme).color,
            Some(palette.primary)
        );
        assert_eq!(
            to_format(&MdHighlight::Tag, &theme).color,
            Some(palette.warning)
        );
        assert_eq!(
            to_format(&MdHighlight::Quote, &theme).font.unwrap().style,
            Style::Italic
        );

        let search = to_format(&MdHighlight::SearchMatch, &theme);
        assert_eq!(search.color, Some(palette.warning));
        assert_eq!(search.font.unwrap().weight, Weight::Bold);

        let word = to_format(&MdHighlight::WordHighlight, &theme);
        assert_eq!(
            word.color,
            Some(iced::Color::from_rgba(
                palette.primary.r,
                palette.primary.g,
                palette.primary.b,
                0.55,
            ))
        );
        assert_eq!(word.font, Some(Font::DEFAULT));
    }

    fn assert_partition(line: &str, spans: &[(Range<usize>, MdHighlight)]) {
        let mut at = 0;
        for (r, _) in spans {
            assert_eq!(r.start, at, "gap/overlap in {line:?}");
            at = r.end;
        }
        assert_eq!(at, line.len(), "incomplete coverage of {line:?}");
    }

    #[test]
    fn broken_wikilink_covers_whole_construct() {
        let unresolved = HashSet::from(["Missing Note".to_string()]);
        let line = "see [[Missing Note]] ok";
        let spans = highlight_line_spans_with(line, false, &unresolved);
        assert_partition(line, &spans);
        assert!(text_of(line, &spans, MdHighlight::BrokenLink).contains(&"[[Missing Note]]"));
        assert!(text_of(line, &spans, MdHighlight::Wikilink).is_empty());
    }

    #[test]
    fn resolved_wikilink_stays_wikilink() {
        let line = "see [[Missing Note]] ok";
        // Old entry point delegates with an empty unresolved set.
        let spans = highlight_line_spans(line, false);
        assert_partition(line, &spans);
        assert!(text_of(line, &spans, MdHighlight::Wikilink).contains(&"[[Missing Note]]"));
        assert!(text_of(line, &spans, MdHighlight::BrokenLink).is_empty());
    }

    #[test]
    fn broken_wikilink_alias_and_heading_forms() {
        let unresolved = HashSet::from(["Missing".to_string()]);
        let line = "[[Missing|Label]] and [[Missing#Head]]";
        let spans = highlight_line_spans_with(line, false, &unresolved);
        assert_partition(line, &spans);
        let broken = text_of(line, &spans, MdHighlight::BrokenLink);
        assert!(broken.contains(&"[[Missing|Label]]"), "{broken:?}");
        assert!(broken.contains(&"[[Missing#Head]]"), "{broken:?}");
    }

    #[test]
    fn broken_embed_is_broken_link_whole_construct() {
        // Embeds are in the unresolved set too (Index.unresolved
        // includes embeds); the span covers the leading `!` as well.
        let unresolved = HashSet::from(["Missing.png".to_string()]);
        let line = "pic ![[Missing.png]] end";
        let spans = highlight_line_spans_with(line, false, &unresolved);
        assert_partition(line, &spans);
        assert!(text_of(line, &spans, MdHighlight::BrokenLink).contains(&"![[Missing.png]]"));
    }

    #[test]
    fn broken_link_to_format_is_danger_italic() {
        let theme = Theme::Light;
        let format = to_format(&MdHighlight::BrokenLink, &theme);
        assert_eq!(format.color, Some(theme.palette().danger));
        assert_eq!(format.font.unwrap().style, Style::Italic);
    }

    #[test]
    fn highlighter_instance_uses_settings_unresolved() {
        let settings = MarkdownSettings {
            query: None,
            unresolved: HashSet::from(["Missing".to_string()]),
            highlight_word: None,
        };
        let mut h = MarkdownHighlighter::new(&settings);
        let spans: Vec<_> = h.highlight_line("[[Missing]]").collect();
        assert_eq!(spans, vec![(0..11, MdHighlight::BrokenLink)]);
        // update() swaps the set (and restarts at line 0).
        h.update(&MarkdownSettings::default());
        let spans: Vec<_> = h.highlight_line("[[Missing]]").collect();
        assert_eq!(spans, vec![(0..11, MdHighlight::Wikilink)]);
    }

    // -- find overlay (`overlay_search` / settings query) -------------------
    //
    // Semantics under test: ASCII-case-insensitive matching (non-ASCII
    // exact), non-overlapping left-to-right, spans split at match
    // boundaries, partition of 0..len preserved. The `Program`-level
    // wiring (iced feeding lines/settings) is compile + manual only.
    // (assert_partition above is shared with the broken-link tests.)

    fn overlay(line: &str, needle_lower: &str) -> Vec<(Range<usize>, MdHighlight)> {
        let spans = highlight_line_spans(line, false);
        let out = overlay_search(spans, line, needle_lower);
        assert_partition(line, &out);
        out
    }

    #[test]
    fn overlay_no_match_returns_spans_unchanged() {
        let line = "hello **world**";
        let base = highlight_line_spans(line, false);
        assert_eq!(overlay_search(base.clone(), line, "zzz"), base);
        // Empty query and query longer than the line: also unchanged.
        assert_eq!(overlay_search(base.clone(), line, ""), base);
        assert_eq!(
            overlay_search(base.clone(), line, "hello **world** and more text"),
            base
        );
        // Empty line keeps its single 0..0 span.
        assert_eq!(
            overlay_search(vec![(0..0, MdHighlight::Plain)], "", "x"),
            vec![(0..0, MdHighlight::Plain)]
        );
    }

    #[test]
    fn overlay_match_at_start_and_end() {
        let start = overlay("hello world", "hell");
        assert_eq!(start[0], (0..4, MdHighlight::SearchMatch));
        assert_eq!(start[1], (4..11, MdHighlight::Plain));
        let end = overlay("hello world", "orld");
        assert_eq!(end[0], (0..7, MdHighlight::Plain));
        assert_eq!(end[1], (7..11, MdHighlight::SearchMatch));
    }

    #[test]
    fn overlay_multiple_matches() {
        let spans = overlay("aa aa aa", "aa");
        assert_eq!(
            spans,
            vec![
                (0..2, MdHighlight::SearchMatch),
                (2..3, MdHighlight::Plain),
                (3..5, MdHighlight::SearchMatch),
                (5..6, MdHighlight::Plain),
                (6..8, MdHighlight::SearchMatch),
            ]
        );
    }

    #[test]
    fn overlay_splits_markdown_spans_and_spans_boundaries() {
        // Inside bold: "**bold**", needle "ld" at bytes 4..6.
        let bold = overlay("**bold**", "ld");
        assert_eq!(
            bold,
            vec![
                (0..4, MdHighlight::Bold),
                (4..6, MdHighlight::SearchMatch),
                (6..8, MdHighlight::Bold),
            ]
        );
        // Spanning a span boundary: "**ab**cd", needle "b**c" at 3..7
        // covers the bold tail, the closing markers and the plain head.
        let spanning = overlay("**ab**cd", "b**c");
        assert_eq!(
            spanning,
            vec![
                (0..3, MdHighlight::Bold),
                (3..7, MdHighlight::SearchMatch),
                (7..8, MdHighlight::Plain),
            ]
        );
        // Inside inline code: "`code`" — needle "cod" is at bytes 1..4.
        let code = overlay("`code`", "cod");
        assert_eq!(
            code,
            vec![
                (0..1, MdHighlight::Code),
                (1..4, MdHighlight::SearchMatch),
                (4..6, MdHighlight::Code),
            ]
        );
    }

    #[test]
    fn overlay_is_ascii_insensitive_but_non_ascii_exact() {
        // ASCII folding: case differs only in ASCII letters -> matches.
        let hits = overlay("Hello hello HELLO", "hello");
        assert_eq!(text_of("Hello hello HELLO", &hits, MdHighlight::SearchMatch),
                   vec!["Hello", "hello", "HELLO"]);
        // Non-ASCII must match exactly: query "CAFÉ" ASCII-folds to
        // "cafÉ" (É unchanged), so it hits only the É occurrence —
        // NOT the "café" occurrences (é is a different byte sequence).
        let line = "café CAFÉ café";
        let hits = overlay(line, &"CAFÉ".to_ascii_lowercase());
        assert_eq!(text_of(line, &hits, MdHighlight::SearchMatch), vec!["CAFÉ"]);
        // And query "café" hits only the two lowercase occurrences.
        let hits = overlay(line, "café");
        assert_eq!(text_of(line, &hits, MdHighlight::SearchMatch),
                   vec!["café", "café"]);
    }

    #[test]
    fn highlighter_applies_settings_query_and_update_replaces_it() {
        let settings = MarkdownSettings {
            query: Some("WoR".to_string()),
            unresolved: HashSet::new(),
            highlight_word: None,
        };
        let mut h = MarkdownHighlighter::new(&settings);
        let spans: Vec<_> = h.highlight_line("hello world").collect();
        assert_partition("hello world", &spans);
        assert_eq!(
            text_of("hello world", &spans, MdHighlight::SearchMatch),
            vec!["wor"]
        );
        // Clearing the query via update() removes the overlay.
        h.update(&MarkdownSettings::default());
        let spans: Vec<_> = h.highlight_line("hello world").collect();
        assert!(text_of("hello world", &spans, MdHighlight::SearchMatch).is_empty());
        // Empty-string query behaves like None.
        let mut h = MarkdownHighlighter::new(&MarkdownSettings {
            query: Some(String::new()),
            unresolved: HashSet::new(),
            highlight_word: None,
        });
        let spans: Vec<_> = h.highlight_line("hello world").collect();
        assert!(text_of("hello world", &spans, MdHighlight::SearchMatch).is_empty());
    }

    // -- word-at-cursor overlay (`overlay_word_highlight`) -------------------
    //
    // Semantics under test: case-sensitive, whole-word (word chars are
    // alphanumeric or `_`), split at markdown span boundaries, partition
    // preserved, search overlay wins on intersection.

    fn word_overlay(line: &str, word: &str) -> Vec<(Range<usize>, MdHighlight)> {
        let spans = highlight_line_spans(line, false);
        let out = overlay_word_highlight(spans, line, word);
        assert_partition(line, &out);
        out
    }

    #[test]
    fn word_overlay_whole_word_boundaries() {
        let line = "Rust rusty xRust Rustx _Rust Rust_ (Rust) Rust.";
        let hits = word_overlay(line, "Rust");
        assert_eq!(
            text_of(line, &hits, MdHighlight::WordHighlight),
            vec!["Rust", "Rust", "Rust"]
        );
        // Punctuation neighbours are boundaries.
        let line = "code,code;code";
        let hits = word_overlay(line, "code");
        assert_eq!(
            text_of(line, &hits, MdHighlight::WordHighlight),
            vec!["code", "code", "code"]
        );
    }

    #[test]
    fn word_overlay_is_case_sensitive() {
        let line = "Rust RUST rust";
        assert_eq!(
            text_of(line, &word_overlay(line, "Rust"), MdHighlight::WordHighlight),
            vec!["Rust"]
        );
        assert_eq!(
            text_of(line, &word_overlay(line, "rust"), MdHighlight::WordHighlight),
            vec!["rust"]
        );
    }

    #[test]
    fn word_overlay_splits_bold_and_code_spans() {
        assert_eq!(
            word_overlay("**Rust** plain Rust", "Rust"),
            vec![
                (0..2, MdHighlight::Bold),
                (2..6, MdHighlight::WordHighlight),
                (6..8, MdHighlight::Bold),
                (8..15, MdHighlight::Plain),
                (15..19, MdHighlight::WordHighlight),
            ]
        );
        assert_eq!(
            word_overlay("`Rust` Rust", "Rust"),
            vec![
                (0..1, MdHighlight::Code),
                (1..5, MdHighlight::WordHighlight),
                (5..6, MdHighlight::Code),
                (6..7, MdHighlight::Plain),
                (7..11, MdHighlight::WordHighlight),
            ]
        );
    }

    #[test]
    fn word_overlay_empty_and_no_match_noop() {
        let line = "hello **world**";
        let base = highlight_line_spans(line, false);
        assert_eq!(overlay_word_highlight(base.clone(), line, ""), base);
        assert_eq!(overlay_word_highlight(base.clone(), line, "zzz"), base);
        assert_eq!(
            overlay_word_highlight(vec![(0..0, MdHighlight::Plain)], "", "x"),
            vec![(0..0, MdHighlight::Plain)]
        );
    }

    #[test]
    fn highlighter_word_settings_update_and_search_precedence() {
        let settings = MarkdownSettings {
            query: None,
            unresolved: HashSet::new(),
            highlight_word: Some("Rust".to_string()),
        };
        let mut h = MarkdownHighlighter::new(&settings);
        let spans: Vec<_> = h.highlight_line("Rust rusty Rust").collect();
        assert_partition("Rust rusty Rust", &spans);
        assert_eq!(
            text_of("Rust rusty Rust", &spans, MdHighlight::WordHighlight),
            vec!["Rust", "Rust"]
        );
        // update() swaps the word (case-sensitive: only lowercase hits).
        h.update(&MarkdownSettings {
            query: None,
            unresolved: HashSet::new(),
            highlight_word: Some("rust".to_string()),
        });
        let spans: Vec<_> = h.highlight_line("Rust rust Rust").collect();
        assert_eq!(
            text_of("Rust rust Rust", &spans, MdHighlight::WordHighlight),
            vec!["rust"]
        );
        // Clearing via update() removes the overlay; empty string = none.
        h.update(&MarkdownSettings::default());
        let spans: Vec<_> = h.highlight_line("Rust rust Rust").collect();
        assert!(text_of("Rust rust Rust", &spans, MdHighlight::WordHighlight).is_empty());

        // Precedence: search hits repaint over word hits where they
        // intersect — with word == query, both occurrences are first
        // painted WordHighlight, then repainted SearchMatch on top.
        let settings = MarkdownSettings {
            query: Some("code".to_string()),
            unresolved: HashSet::new(),
            highlight_word: Some("code".to_string()),
        };
        let mut h = MarkdownHighlighter::new(&settings);
        let spans: Vec<_> = h.highlight_line("`code` code").collect();
        assert_partition("`code` code", &spans);
        assert!(text_of("`code` code", &spans, MdHighlight::WordHighlight).is_empty());
        assert_eq!(
            text_of("`code` code", &spans, MdHighlight::SearchMatch),
            vec!["code", "code"]
        );
    }
}
