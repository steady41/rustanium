//! Pure preview renderer: markdown in, block/span tree out (no GUI types).
//!
//! Built on pulldown-cmark 0.13 (`Parser::new_ext` +
//! [`pulldown_cmark::TextMergeStream`], `Options::ENABLE_STRIKETHROUGH`).
//!
//! Wikilinks: pulldown-cmark does not parse Obsidian `[[Target|Alias]]`.
//! [`render_preview`] preprocesses the markdown text before parsing:
//! every wikilink outside fenced code blocks and inline code spans is
//! rewritten to `[display](__wikilink_N__)` where `N` is an index into a
//! side table of targets. pulldown-cmark then yields a normal link whose
//! destination is the placeholder, and we map it back to
//! `SpanKind::Link(target)` with the alias (or target) as display text.
//! Trade-offs: a literal destination `__wikilink_0__` in the source would
//! collide (vanishingly unlikely; documented), a display/target containing
//! `[` or `]` is not rewritten, and embeds `![[file]]` become a plain `!`
//! followed by a link span (no embed special-casing).

use pulldown_cmark::{
    Event, HeadingLevel, Options, Parser, Tag, TagEnd, TextMergeStream,
};

/// One block of rendered preview. Render these in order; spacing between
/// blocks is the caller's layout decision.
#[derive(Debug, Clone, PartialEq)]
pub enum PreviewBlock {
    /// ATX/Setext heading, `level` is 1..=6.
    Heading { level: u8, spans: Vec<Span> },
    /// A paragraph of inline content.
    Paragraph { spans: Vec<Span> },
    /// One list item (tight or loose). Nested lists are flattened: inner
    /// items appear as their own `ListItem` blocks, emitted before the
    /// enclosing item's block.
    ListItem { ordered: bool, spans: Vec<Span> },
    /// Fenced or indented code block, `text` verbatim (including the
    /// trailing newline pulldown-cmark attaches to each line).
    CodeBlock { text: String },
    /// Block quote. One `Quote` per paragraph inside the quote; a heading
    /// or list inside a quote is flattened to its own block kind.
    Quote { spans: Vec<Span> },
    /// Thematic break (`---`, `***`, `___`).
    Rule,
}

/// A run of inline text with one kind. Adjacent spans never share a kind
/// (they are merged), and no span is empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub kind: SpanKind,
}

/// Inline span kind. Precedence when several apply to the same text:
/// `Code` (its own event) > `Link` > `Bold` > `Italic` > `Plain`
/// (e.g. bold text inside a link is reported as `Link`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpanKind {
    Plain,
    Bold,
    Italic,
    /// Inline code (`` `...` ``); the backticks are stripped.
    Code,
    /// Link/image destination; for wikilinks this is the *target* note
    /// name (verbatim, e.g. `Note#Section`), and `Span::text` is the
    /// alias or target as displayed.
    Link(String),
}

/// Render markdown to preview blocks.
///
/// Unsupported/flattened by design: tables, definition lists, footnotes
/// and metadata blocks become plain paragraphs (their options are not
/// enabled); raw HTML events are dropped; strikethrough markers are
/// stripped and the inner text is `Plain`; soft/hard line breaks become
/// a span containing `"\n"`.
pub fn render_preview(markdown: &str) -> Vec<PreviewBlock> {
    let mut wikilink_targets: Vec<String> = Vec::new();
    let preprocessed = preprocess_wikilinks(markdown, &mut wikilink_targets);

    let mut options = Options::empty();
    options.insert(Options::ENABLE_STRIKETHROUGH);
    let parser = TextMergeStream::new(Parser::new_ext(&preprocessed, options));

    let mut blocks: Vec<PreviewBlock> = Vec::new();
    let mut stack: Vec<Frame> = Vec::new();
    let mut strong = 0usize;
    let mut emphasis = 0usize;
    let mut links: Vec<String> = Vec::new();

    for event in parser {
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    stack.push(Frame::Heading(heading_level(level), Vec::new()));
                }
                Tag::Paragraph => {
                    // Transparent inside an item/quote collector: their
                    // spans accumulate into the enclosing block instead.
                    if !has_collector(&stack) {
                        stack.push(Frame::Paragraph(Vec::new()));
                    }
                }
                Tag::BlockQuote(_) => stack.push(Frame::Quote(Vec::new())),
                Tag::CodeBlock(_) => stack.push(Frame::Code(String::new())),
                Tag::List(start) => {
                    stack.push(Frame::List { ordered: start.is_some() });
                }
                Tag::Item => {
                    let ordered = stack.iter().rev().find_map(|f| match f {
                        Frame::List { ordered } => Some(*ordered),
                        _ => None,
                    }).unwrap_or(false);
                    stack.push(Frame::Item { ordered, spans: Vec::new() });
                }
                Tag::Strong => strong += 1,
                Tag::Emphasis => emphasis += 1,
                Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                    links.push(resolve_dest(&dest_url, &wikilink_targets));
                }
                // Strikethrough and any other inline container: transparent.
                _ => {}
            },
            Event::End(end) => match end {
                TagEnd::Heading(_) => {
                    if let Some(Frame::Heading(level, spans)) = pop_if(&mut stack, |f| matches!(f, Frame::Heading(..))) {
                        blocks.push(PreviewBlock::Heading { level, spans });
                    }
                    reset_inline(&mut strong, &mut emphasis, &mut links);
                }
                TagEnd::Paragraph => {
                    if let Some(Frame::Paragraph(spans)) = pop_if(&mut stack, |f| matches!(f, Frame::Paragraph(_))) {
                        if !spans.is_empty() {
                            blocks.push(PreviewBlock::Paragraph { spans });
                        }
                        reset_inline(&mut strong, &mut emphasis, &mut links);
                    }
                    // else: transparent paragraph inside Item/Quote.
                }
                TagEnd::BlockQuote(_) => {
                    if let Some(Frame::Quote(spans)) = pop_if(&mut stack, |f| matches!(f, Frame::Quote(_))) {
                        if !spans.is_empty() {
                            blocks.push(PreviewBlock::Quote { spans });
                        }
                    }
                    reset_inline(&mut strong, &mut emphasis, &mut links);
                }
                TagEnd::CodeBlock => {
                    if let Some(Frame::Code(text)) = pop_if(&mut stack, |f| matches!(f, Frame::Code(_))) {
                        blocks.push(PreviewBlock::CodeBlock { text });
                    }
                }
                TagEnd::List(_) => {
                    let _ = pop_if(&mut stack, |f| matches!(f, Frame::List { .. }));
                }
                TagEnd::Item => {
                    if let Some(Frame::Item { ordered, spans }) =
                        pop_if(&mut stack, |f| matches!(f, Frame::Item { .. }))
                    {
                        blocks.push(PreviewBlock::ListItem { ordered, spans });
                    }
                    reset_inline(&mut strong, &mut emphasis, &mut links);
                }
                TagEnd::Strong => strong = strong.saturating_sub(1),
                TagEnd::Emphasis => emphasis = emphasis.saturating_sub(1),
                TagEnd::Link | TagEnd::Image => {
                    links.pop();
                }
                _ => {}
            },
            Event::Text(text) => {
                let kind = current_kind(&links, strong, emphasis);
                append_text(&mut stack, &text, kind);
            }
            Event::Code(text) => {
                append_text(&mut stack, &text, SpanKind::Code);
            }
            Event::SoftBreak | Event::HardBreak => {
                let kind = current_kind(&links, strong, emphasis);
                append_text(&mut stack, "\n", kind);
            }
            Event::Rule => blocks.push(PreviewBlock::Rule),
            // Html / InlineHtml / FootnoteReference / TaskListMarker: dropped.
            _ => {}
        }
    }
    blocks
}

fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

#[derive(Debug)]
enum Frame {
    Heading(u8, Vec<Span>),
    Paragraph(Vec<Span>),
    Quote(Vec<Span>),
    Item { ordered: bool, spans: Vec<Span> },
    Code(String),
    List { ordered: bool },
}

fn has_collector(stack: &[Frame]) -> bool {
    stack.iter().any(|f| {
        matches!(
            f,
            Frame::Heading(..)
                | Frame::Paragraph(_)
                | Frame::Quote(_)
                | Frame::Item { .. }
                | Frame::Code(_)
        )
    })
}

/// Pop the topmost frame matching `pred`, but only if it is the stack top
/// (proper nesting: inline tags never push frames).
fn pop_if<F: Fn(&Frame) -> bool>(stack: &mut Vec<Frame>, pred: F) -> Option<Frame> {
    match stack.last() {
        Some(top) if pred(top) => stack.pop(),
        _ => None,
    }
}

fn reset_inline(strong: &mut usize, emphasis: &mut usize, links: &mut Vec<String>) {
    *strong = 0;
    *emphasis = 0;
    links.clear();
}

fn current_kind(links: &[String], strong: usize, emphasis: usize) -> SpanKind {
    if let Some(dest) = links.last() {
        SpanKind::Link(dest.clone())
    } else if strong > 0 {
        SpanKind::Bold
    } else if emphasis > 0 {
        SpanKind::Italic
    } else {
        SpanKind::Plain
    }
}

fn push_span(spans: &mut Vec<Span>, text: &str, kind: SpanKind) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.kind == kind {
            last.text.push_str(text);
            return;
        }
    }
    spans.push(Span { text: text.to_owned(), kind });
}

fn append_text(stack: &mut [Frame], text: &str, kind: SpanKind) {
    for frame in stack.iter_mut().rev() {
        match frame {
            Frame::Code(s) => {
                s.push_str(text);
                return;
            }
            Frame::Heading(_, spans)
            | Frame::Paragraph(spans)
            | Frame::Quote(spans) => {
                push_span(spans, text, kind);
                return;
            }
            Frame::Item { spans, .. } => {
                push_span(spans, text, kind);
                return;
            }
            Frame::List { .. } => continue,
        }
    }
}

fn resolve_dest(dest: &str, wikilink_targets: &[String]) -> String {
    if let Some(rest) = dest.strip_prefix("__wikilink_") {
        if let Some(num) = rest.strip_suffix("__") {
            if let Ok(idx) = num.parse::<usize>() {
                if let Some(target) = wikilink_targets.get(idx) {
                    return target.clone();
                }
            }
        }
    }
    dest.to_owned()
}

// --- Wikilink preprocessing -------------------------------------------------

fn is_fence_delimiter(line: &str) -> bool {
    let t = line.trim_start_matches([' ', '\t']);
    t.starts_with("```") || t.starts_with("~~~")
}

/// Rewrite wikilinks outside fenced code blocks / inline code spans to
/// placeholder markdown links, recording targets in order.
fn preprocess_wikilinks(markdown: &str, targets: &mut Vec<String>) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut in_fence = false;
    for chunk in markdown.split_inclusive('\n') {
        let body = chunk.trim_end_matches(['\n', '\r']);
        let delim = is_fence_delimiter(body);
        if in_fence || delim {
            out.push_str(chunk);
            if delim {
                in_fence = !in_fence;
            }
            continue;
        }
        rewrite_wikilinks_in_line(chunk, targets, &mut out);
    }
    out
}

fn rewrite_wikilinks_in_line(line: &str, targets: &mut Vec<String>, out: &mut String) {
    let mut i = 0;
    let bytes = line.as_bytes();
    while i < line.len() {
        if bytes[i] == b'`' {
            // Copy the whole code span (or rest of line) verbatim.
            let run = line[i..].bytes().take_while(|&b| b == b'`').count();
            let content_start = i + run;
            let mut end = line.len();
            let mut pos = content_start;
            while pos < line.len() {
                match line[pos..].find('`') {
                    Some(rel) => {
                        let start = pos + rel;
                        let n = line[start..].bytes().take_while(|&b| b == b'`').count();
                        if n == run {
                            end = start + n;
                            break;
                        }
                        pos = start + n;
                    }
                    None => break,
                }
            }
            out.push_str(&line[i..end]);
            i = end;
            continue;
        }
        if line[i..].starts_with("[[") {
            if let Some(rel) = line[i + 2..].find("]]") {
                let content = &line[i + 2..i + 2 + rel];
                if let Some((target, display)) = parse_wikilink_content(content) {
                    let idx = targets.len();
                    targets.push(target);
                    out.push_str(&format!("[{display}](__wikilink_{idx}__)"));
                    i += 2 + rel + 2;
                    continue;
                }
            }
            out.push_str("[[");
            i += 2;
            continue;
        }
        let c = line[i..].chars().next().unwrap();
        out.push_str(&line[i..i + c.len_utf8()]);
        i += c.len_utf8();
    }
}

/// `Target` or `Target|Alias` -> (target, display). Rejects empty targets
/// and content containing `[`/`]` (they would break the rewritten link).
fn parse_wikilink_content(content: &str) -> Option<(String, String)> {
    if content.is_empty() || content.contains('[') || content.contains(']') {
        return None;
    }
    let (target, alias) = match content.split_once('|') {
        Some((t, a)) => (t.trim(), Some(a.trim())),
        None => (content.trim(), None),
    };
    if target.is_empty() {
        return None;
    }
    let display = alias.filter(|a| !a.is_empty()).unwrap_or(target);
    Some((target.to_owned(), display.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(text: &str, kind: SpanKind) -> Span {
        Span { text: text.to_owned(), kind }
    }
    fn plain(text: &str) -> Span {
        span(text, SpanKind::Plain)
    }

    #[test]
    fn heading_with_bold_inside() {
        let blocks = render_preview("# Hello **world**\n");
        assert_eq!(
            blocks,
            vec![PreviewBlock::Heading {
                level: 1,
                spans: vec![
                    plain("Hello "),
                    span("world", SpanKind::Bold),
                ],
            }]
        );
    }

    #[test]
    fn paragraph_mixing_code_and_link() {
        let blocks = render_preview(
            "Use `code` and [docs](https://example.com) now.\n",
        );
        assert_eq!(
            blocks,
            vec![PreviewBlock::Paragraph {
                spans: vec![
                    plain("Use "),
                    span("code", SpanKind::Code),
                    plain(" and "),
                    span("docs", SpanKind::Link("https://example.com".into())),
                    plain(" now."),
                ],
            }]
        );
    }

    #[test]
    fn wikilink_with_alias() {
        let blocks = render_preview("See [[My Note|the note]] ok\n");
        assert_eq!(
            blocks,
            vec![PreviewBlock::Paragraph {
                spans: vec![
                    plain("See "),
                    span("the note", SpanKind::Link("My Note".into())),
                    plain(" ok"),
                ],
            }]
        );
    }

    #[test]
    fn wikilink_without_alias_shows_target() {
        let blocks = render_preview("[[Solo]]\n");
        assert_eq!(
            blocks,
            vec![PreviewBlock::Paragraph {
                spans: vec![span("Solo", SpanKind::Link("Solo".into()))],
            }]
        );
    }

    #[test]
    fn wikilink_in_inline_code_is_not_rewritten() {
        let blocks = render_preview("`[[x]]`\n");
        assert_eq!(
            blocks,
            vec![PreviewBlock::Paragraph {
                spans: vec![span("[[x]]", SpanKind::Code)],
            }]
        );
    }

    #[test]
    fn fenced_code_block_preserved_verbatim() {
        let md = "```rust\nlet x = [[not a link]];\n**raw**\n```\n";
        assert_eq!(
            render_preview(md),
            vec![PreviewBlock::CodeBlock {
                text: "let x = [[not a link]];\n**raw**\n".into(),
            }]
        );
    }

    #[test]
    fn list_items_ordered_and_unordered() {
        let blocks = render_preview("- one\n- two\n\n1. first\n2. second\n");
        assert_eq!(
            blocks,
            vec![
                PreviewBlock::ListItem { ordered: false, spans: vec![plain("one")] },
                PreviewBlock::ListItem { ordered: false, spans: vec![plain("two")] },
                PreviewBlock::ListItem { ordered: true, spans: vec![plain("first")] },
                PreviewBlock::ListItem { ordered: true, spans: vec![plain("second")] },
            ]
        );
    }

    #[test]
    fn quote_and_rule() {
        assert_eq!(
            render_preview("> quoted **b**\n"),
            vec![PreviewBlock::Quote {
                spans: vec![plain("quoted "), span("b", SpanKind::Bold)],
            }]
        );
        assert_eq!(
            render_preview("a\n\n---\n\nb\n"),
            vec![
                PreviewBlock::Paragraph { spans: vec![plain("a")] },
                PreviewBlock::Rule,
                PreviewBlock::Paragraph { spans: vec![plain("b")] },
            ]
        );
    }

    #[test]
    fn empty_and_italic() {
        assert_eq!(render_preview(""), Vec::<PreviewBlock>::new());
        assert_eq!(
            render_preview("a *b* c\n"),
            vec![PreviewBlock::Paragraph {
                spans: vec![
                    plain("a "),
                    span("b", SpanKind::Italic),
                    plain(" c"),
                ],
            }]
        );
    }
}
