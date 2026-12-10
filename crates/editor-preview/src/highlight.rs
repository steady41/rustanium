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
    /// Block-quote line (`> ...`); base kind for the whole line.
    Quote,
    /// List marker incl. following spaces: `- `, `* `, `+ `, `1. `, `1) `.
    ListMarker,
    /// Everything else.
    Plain,
}

/// Settings for [`MarkdownHighlighter`]. Empty: our tokenisation is fixed and
/// all colour/font choices are made in [`to_format`] from the live theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MarkdownSettings;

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
#[derive(Debug, Clone)]
pub struct MarkdownHighlighter {
    /// Index of the next line to be fed to `highlight_line`.
    current: usize,
    /// Whether the next line starts inside a fenced code block.
    in_fence: bool,
    /// `fence_before[i]` = `in_fence` at the start of line `i` (for lines
    /// already fed). Lines never fed are recorded as `false`.
    fence_before: Vec<bool>,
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

    fn new(_settings: &Self::Settings) -> Self {
        Self {
            current: 0,
            in_fence: false,
            fence_before: Vec::new(),
        }
    }

    fn update(&mut self, _new_settings: &Self::Settings) {
        // Settings are empty, but restart anyway so the editor re-feeds
        // every line (same pattern as iced_highlighter).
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

        let spans = highlight_line_spans(line, self.in_fence);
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

/// Highlight a single line, without any highlighter state except whether the
/// line starts inside a fenced code block. Pure and directly testable; the
/// caller is responsible for toggling the fence state on delimiter lines
/// (see [`is_fence_delimiter`] behaviour inside [`MarkdownHighlighter`],
/// which does this for you).
///
/// The returned spans partition `0..line.len()` exactly (byte ranges).
/// For an empty line this is a single `0..0` span.
pub fn highlight_line_spans(
    line: &str,
    in_fence: bool,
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

    parse_inline(line, content_start, base, &mut spans);
    #[cfg(debug_assertions)]
    debug_assert_partition(line, &spans);
    spans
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

/// Inline parsing of `line[start..]`, appending to `spans`. Plain segments
/// get kind `base`; recognised inline constructs override it.
fn parse_inline(
    line: &str,
    start: usize,
    base: MdHighlight,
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

        if c == '[' {
            // Wikilink [[target]] / [[target|alias]]
            if line[i..].starts_with("[[") {
                if let Some(rel) = line[i + 2..].find("]]") {
                    let content = &line[i + 2..i + 2 + rel];
                    if !content.is_empty() && !content.contains('[') {
                        let end = i + 2 + rel + 2;
                        flush(spans, plain_start..i, base);
                        push_span(spans, i..end, MdHighlight::Wikilink);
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
/// `TextEditor::highlight_with::<MarkdownHighlighter>(MarkdownSettings, to_format)`;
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
/// | Tag           | warning         | `None`                            |
/// | Quote         | `None`          | Italic                            |
/// | ListMarker    | primary         | `None`                            |
///
/// `Format` has only colour + font in iced 0.14, so Link/Wikilink get no
/// underline.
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
        let mut h = MarkdownHighlighter::new(&MarkdownSettings);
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
        let mut h = MarkdownHighlighter::new(&MarkdownSettings);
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
        let mut h = MarkdownHighlighter::new(&MarkdownSettings);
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
        let mut h = MarkdownHighlighter::new(&MarkdownSettings);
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
    }
}
