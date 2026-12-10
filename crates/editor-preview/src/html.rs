//! Standalone HTML export: markdown in, one complete HTML document out.
//!
//! Built on pulldown-cmark 0.13 (`Parser::new_ext` +
//! [`pulldown_cmark::html::push_html`]) with `ENABLE_STRIKETHROUGH`,
//! `ENABLE_TABLES`, and `ENABLE_TASKLISTS` (GFM basics).
//! `ENABLE_FOOTNOTES` is deliberately NOT enabled: footnote support is
//! out of scope for this first export renderer, and un-enabled footnote
//! syntax degrades to ordinary text instead of half-rendered references.
//!
//! Wikilinks: pulldown-cmark does not parse Obsidian `[[Target|Alias]]`,
//! so — following the same approach as `preview::render_preview`'s
//! `__wikilink_N__` placeholder preprocessing — wikilinks outside fenced
//! code blocks and inline code spans are rewritten before parsing. For
//! HTML the replacement is emitted directly as an anchor/image tag
//! (with the display text HTML-escaped here), instead of a placeholder
//! markdown link mapped back afterwards:
//!
//! - `[[Target]]` / `[[Target|Alias]]` → `<a href="Target.md">Alias</a>`
//!   (`.md` is appended unless the target's last path segment already
//!   contains a `.`, e.g. `doc.pdf` or `Note.md` stay as written).
//! - `[[Target#Heading]]` → `href="Target.md#Heading"`; a same-note
//!   `[[#Heading]]` → `href="#Heading"`.
//! - Embeds `![[img.png]]` → `<img src="img.png" alt="">` for image
//!   extensions (png/jpg/jpeg/gif/svg/webp, case-insensitive), with the
//!   alias after `|` used as `alt` when present. Non-image embeds
//!   degrade to a plain link (no embed special-casing beyond images).
//!
//! Trade-offs inherited from the preview preprocessing: content
//! containing `[` or `]` is not rewritten, and empty targets are left
//! as-is. Heading fragments in hrefs are preserved, but pulldown-cmark
//! emits no `id`s for headings, so fragment links do not scroll anywhere
//! in the exported file yet (known limitation, see HTML_EXPORT.md).
//!
//! # Security note (raw HTML passthrough)
//!
//! Raw HTML in the source note is emitted through verbatim
//! (pulldown-cmark `Html`/`InlineHtml` events), including any
//! `<script>` the note contains. There is **no sanitization**, by
//! design: exporting is a local, user-initiated conversion of the
//! user's *own* notes to a file they control, so fidelity to the
//! source beats stripping. Do not use this renderer to publish
//! untrusted notes to the web expecting safe output — sanitize in a
//! separate step if that use case ever appears.

use std::cell::RefCell;

use pulldown_cmark::{Options, Parser};

/// Minimal built-in stylesheet: centered 720px column, system font
/// stack, dark-mode via `prefers-color-scheme`, code/table affordances,
/// task-list checkbox spacing, and a print block (`@page` margins +
/// forced-light colors + break controls) so browser printing does not
/// inherit the dark screen theme. No external assets.
const EXPORT_CSS: &str = "\
body{max-width:720px;margin:0 auto;padding:24px 16px 48px;\
font-family:-apple-system,BlinkMacSystemFont,\"Segoe UI\",system-ui,sans-serif;\
line-height:1.6}pre{background:#f6f8fa;padding:12px;overflow:auto;border-radius:6px}\
code{font-family:ui-monospace,SFMono-Regular,Menlo,monospace}\
table{border-collapse:collapse}th,td{border:1px solid #d0d7de;padding:6px 10px}\
img{max-width:100%}a{color:#0969da}input[type=\"checkbox\"]{margin-right:6px}\
@media (prefers-color-scheme: dark){body{background:#0d1117;color:#e6edf3}\
pre{background:#161b22}th,td{border-color:#30363d}a{color:#58a6ff}}\
@page{margin:20mm}\
@media print{html{color-scheme:light}body{background:#fff;color:#111;max-width:none;padding:0}\
pre{background:#f6f8fa;border:1px solid #d0d7de}th,td{border-color:#d0d7de}\
a{color:#0b3d91;text-decoration:underline}pre{break-inside:avoid}\
thead{display:table-header-group}tr{break-inside:avoid}\
h1,h2,h3,h4,h5,h6{break-after:avoid}img{max-width:100%}}";

const FALLBACK_TITLE: &str = "Rustanium note";

const IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "svg", "webp"];

/// Render `markdown` to a standalone HTML document (doctype, head with
/// charset/title/embedded CSS, body from pulldown-cmark).
///
/// Title: first ATX H1 found by a line scan that respects fenced code
/// blocks (``` / ~~~ delimiters, same rule as the preview
/// preprocessor), else `"Rustanium note"`. The scan is deliberately
/// simple: inline markdown inside the heading is kept verbatim, and
/// setext (`===`-underlined) headings are not detected.
pub fn render_html(markdown: &str) -> String {
    render_html_inner(markdown, None)
}

/// Per-image byte cap for [`render_html_with_assets`]: a single
/// image larger than this keeps its relative `src`.
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

/// Total inlined-asset byte cap for one
/// [`render_html_with_assets`] call: once the cumulative size of
/// inlined images would exceed this, further images keep their
/// relative `src`.
pub const MAX_TOTAL_ASSET_BYTES: usize = 25 * 1024 * 1024;

/// Like [`render_html`], but image `src`s are replaced with
/// `data:` URIs when `load_image(dest)` returns the file's encoded
/// bytes — producing a self-contained document that displays
/// offline. `dest` is the target as written in the note: for
/// `![[embed]]` images the raw (unencoded) target; for markdown
/// `![alt](dest)` images the destination as it appears in the
/// rendered `src` attribute (pulldown-cmark href-escaped). The
/// loader is responsible for percent-decoding / resolving it
/// against the vault, if it wants to.
///
/// Degradation (all documented, all keep the relative `src`):
/// loader returns `None`; the image exceeds [`MAX_IMAGE_BYTES`]
/// or would exceed [`MAX_TOTAL_ASSET_BYTES`] cumulative;
/// the dest has no recognized image extension; the `src` is
/// external (`scheme://`, protocol-relative `//`, or already a
/// `data:` URI). Only `<img>` `src` attributes are rewritten —
/// `<a href>` links (even to image files) and text content are
/// never touched. Raw `<img>` HTML written directly in the note
/// *is* inlined too (same tag scanner), subject to the same
/// gates.
pub fn render_html_with_assets(
    markdown: &str,
    load_image: impl Fn(&str) -> Option<Vec<u8>>,
) -> String {
    render_html_inner(markdown, Some(&load_image))
}

fn render_html_inner(
    markdown: &str,
    loader: Option<&dyn Fn(&str) -> Option<Vec<u8>>>,
) -> String {
    let title = extract_title(markdown);
    let asset_total = RefCell::new(0usize);
    let rewritten = rewrite_wikilinks_for_html(markdown, loader, &asset_total);

    let mut options = Options::empty();
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_TASKLISTS);
    // Options::ENABLE_FOOTNOTES deliberately not enabled (see module docs).

    let parser = Parser::new_ext(&rewritten, options);
    let mut body = String::new();
    pulldown_cmark::html::push_html(&mut body, parser);
    // Markdown-style images (and any raw <img> in the source) reach
    // the output through pulldown, not the embed preprocessing
    // above; inline those srcs here. Embeds already inlined during
    // preprocessing carry data: URIs, which the scanner skips.
    if let Some(load) = loader {
        body = inline_img_srcs(&body, load, &asset_total);
    }

    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <title>{}</title>\n<style>\n{}\n</style>\n</head>\n<body>\n{}"
        ,
        escape_html(&title),
        EXPORT_CSS,
        body.trim_end_matches('\n'),
    ) + "</body>\n</html>\n"
}

/// Escape text for HTML text/attribute contexts.
fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Minimal percent-encoding for href/src attribute values: keep
/// unreserved characters and `/`; percent-encode every other byte of
/// the UTF-8 encoding (space → `%20`, `#` → `%23`, `?` → `%3F`,
/// `%` → `%25`, non-ASCII → one `%XX` per UTF-8 byte, uppercase hex).
fn encode_href(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn is_fence_delimiter(line: &str) -> bool {
    let t = line.trim_start_matches([' ', '\t']);
    t.starts_with("```") || t.starts_with("~~~")
}

/// First ATX H1 (`# Title`, `#` at line start after optional indent,
/// followed by space/tab/EOL, trailing closing `#`s stripped), skipping
/// fenced code blocks. Falls back to [`FALLBACK_TITLE`].
fn extract_title(markdown: &str) -> String {
    let mut in_fence = false;
    for line in markdown.lines() {
        if is_fence_delimiter(line) {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let trimmed = line.trim_start_matches([' ', '\t']);
        let Some(rest) = trimmed.strip_prefix('#') else {
            continue;
        };
        // H1 only: a second `#` means a deeper heading; the char after
        // the leading `#` must be space/tab (or EOL for an empty heading).
        if rest.starts_with('#')
            || !(rest.is_empty() || rest.starts_with([' ', '\t']))
        {
            continue;
        }
        let mut heading = rest.trim_end();
        // Strip a closing ATX run (`# Title ##`) but keep a `#` that is
        // part of the text (`# C#`): only strip when the run is preceded
        // by whitespace (or is the whole heading).
        loop {
            let stripped = heading.trim_end_matches('#');
            if stripped.len() == heading.len() {
                break;
            }
            if stripped.is_empty() || stripped.ends_with([' ', '\t']) {
                heading = stripped.trim_end();
            } else {
                break;
            }
        }
        let heading = heading.trim();
        if !heading.is_empty() {
            return heading.to_owned();
        }
    }
    FALLBACK_TITLE.to_owned()
}

/// Parsed wikilink/embed content: `Target`, `Target|Alias`,
/// `Target#Heading` combinations, and same-note `[#Heading]` targets.
struct WikiParts {
    /// Note part before `#` (may be empty for `[[#Heading]]`).
    note: String,
    fragment: Option<String>,
    /// Alias after `|` when present and non-empty.
    alias: Option<String>,
    /// Display text: alias, else note, else fragment.
    display: String,
}

/// Mirrors `preview::parse_wikilink_content` (rejects empty targets and
/// content containing `[`/`]`), extended with the `#fragment` split.
fn parse_wiki_content(content: &str) -> Option<WikiParts> {
    if content.is_empty() || content.contains('[') || content.contains(']') {
        return None;
    }
    let (target, alias) = match content.split_once('|') {
        Some((t, a)) => (t.trim(), Some(a.trim())),
        None => (content.trim(), None),
    };
    let (note, fragment) = match target.split_once('#') {
        Some((n, f)) => (n.trim(), Some(f.trim().to_owned())),
        None => (target, None),
    };
    if note.is_empty() && fragment.as_deref().map_or(true, str::is_empty) {
        return None;
    }
    let alias = alias.filter(|a| !a.is_empty()).map(str::to_owned);
    let display = alias
        .clone()
        .unwrap_or_else(|| {
            if !note.is_empty() {
                note.to_owned()
            } else {
                fragment.clone().unwrap_or_default()
            }
        });
    Some(WikiParts {
        note: note.to_owned(),
        fragment: fragment.filter(|f| !f.is_empty()),
        alias,
        display,
    })
}

/// Relative href for a parsed wikilink target. Appends `.md` unless the
/// last path segment already contains a `.` (covers `Note.md` and
/// non-note targets like `doc.pdf` alike).
fn wikilink_href(parts: &WikiParts) -> String {
    if parts.note.is_empty() {
        // Same-note link: [[#Heading]]
        return match &parts.fragment {
            Some(f) => format!("#{}", encode_href(f)),
            None => String::new(),
        };
    }
    let last_segment = parts.note.rsplit('/').next().unwrap_or(&parts.note);
    let path = if last_segment.contains('.') {
        parts.note.clone()
    } else {
        format!("{}.md", parts.note)
    };
    let mut href = encode_href(&path);
    if let Some(fragment) = &parts.fragment {
        href.push('#');
        href.push_str(&encode_href(fragment));
    }
    href
}

fn has_image_extension(note: &str) -> bool {
    let lower = note.to_ascii_lowercase();
    let last_segment = lower.rsplit('/').next().unwrap_or(&lower);
    match last_segment.rsplit_once('.') {
        Some((_, ext)) => IMAGE_EXTENSIONS.contains(&ext),
        None => false,
    }
}

/// MIME type for an image dest (extension of the last path
/// segment, `#fragment`/`?query` stripped, case-insensitive), or
/// `None` for non-image dests.
fn image_mime(dest: &str) -> Option<&'static str> {
    let path = dest.split(['#', '?']).next().unwrap_or(dest);
    let file = path.rsplit('/').next().unwrap_or(path);
    let (_, ext) = file.rsplit_once('.')?;
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "svg" => Some("image/svg+xml"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// Standard-alphabet base64 with padding (no line breaks).
fn base64_encode(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len() / 3 * 4 + 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// `data:{mime};base64,…` for `dest` when the loader hits and both
/// caps hold; `None` otherwise (caller keeps the relative src).
/// On success the byte count is added to `total`.
fn try_data_uri(
    dest: &str,
    loader: &dyn Fn(&str) -> Option<Vec<u8>>,
    total: &RefCell<usize>,
) -> Option<String> {
    let mime = image_mime(dest)?;
    let bytes = loader(dest)?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return None;
    }
    {
        let mut total = total.borrow_mut();
        if bytes.len() > MAX_TOTAL_ASSET_BYTES.saturating_sub(*total) {
            return None;
        }
        *total += bytes.len();
    }
    Some(format!("data:{mime};base64,{}", base64_encode(&bytes)))
}

/// True for src values that must never be handed to the loader:
/// already-`data:`, any `scheme://`, or protocol-relative `//`.
fn is_external_src(src: &str) -> bool {
    src.starts_with("//")
        || src.to_ascii_lowercase().starts_with("data:")
        || src.contains("://")
}

/// Rewrite `<img src="…">` values in rendered HTML to data URIs
/// (see [`render_html_with_assets`] for the gates). Only real
/// `<img` tags are scanned (a following alphanumeric, as in the
/// SVG `<image>` element, disqualifies); attribute parsing
/// respects quotes, so `src=` inside a quoted alt/title value or
/// in escaped text content (`&lt;img`, `&quot;`) is left alone.
/// Unquoted src values in raw HTML are not rewritten. Everything
/// outside a rewritten src value is copied verbatim, in order.
fn inline_img_srcs(
    html: &str,
    loader: &dyn Fn(&str) -> Option<Vec<u8>>,
    total: &RefCell<usize>,
) -> String {
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && html[i..].len() >= 4
            && html[i + 1..i + 4].eq_ignore_ascii_case("img")
            && bytes
                .get(i + 4)
                .map_or(true, |b| !(b.is_ascii_alphanumeric()))
        {
            // Find the tag end, respecting quoted attribute values.
            let mut j = i + 4;
            let mut quote: Option<u8> = None;
            while j < bytes.len() {
                let b = bytes[j];
                match quote {
                    Some(q) if b == q => quote = None,
                    Some(_) => {}
                    None if b == b'"' || b == b'\'' => quote = Some(b),
                    None if b == b'>' => break,
                    None => {}
                }
                j += 1;
            }
            if j >= bytes.len() {
                break; // unterminated tag: copy the rest verbatim
            }
            let tag = &html[i..=j];
            match find_src_value(tag) {
                Some((start, end)) => {
                    let src = &tag[start..end];
                    let replacement = if is_external_src(src) {
                        None
                    } else {
                        try_data_uri(src, loader, total)
                    };
                    match replacement {
                        Some(uri) => {
                            out.push_str(&tag[..start]);
                            out.push_str(&uri);
                            out.push_str(&tag[end..]);
                        }
                        None => out.push_str(tag),
                    }
                }
                None => out.push_str(tag),
            }
            i = j + 1;
        } else {
            // Copy one UTF-8 char verbatim.
            let c = html[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
        }
    }
    out.push_str(&html[i..]);
    out
}

/// Byte range of the first `src` attribute value inside an `<img …>`
/// tag string (quotes excluded). Attribute names are tokenized at
/// the top level of the tag (quoted values are skipped whole), so
/// `src=` inside another attribute's quoted value does not match.
/// Returns `None` when there is no quoted src value.
fn find_src_value(tag: &str) -> Option<(usize, usize)> {
    let bytes = tag.as_bytes();
    let mut i = 4usize; // past "<img"
    while i < bytes.len() {
        // Skip whitespace and stray '/' (self-closing marker).
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' {
            return None;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let name = &tag[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                let value_start = i + 1;
                let mut j = value_start;
                while j < bytes.len() && bytes[j] != quote {
                    j += 1;
                }
                if name.eq_ignore_ascii_case("src") {
                    return Some((value_start, j));
                }
                i = j + 1;
            } else {
                // Unquoted value: skip it (never rewritten).
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && bytes[i] != b'>'
                {
                    i += 1;
                }
            }
        }
    }
    None
}

/// `<a href="…">display</a>` for a wikilink (or non-image embed).
fn wiki_link_html(parts: &WikiParts) -> String {
    format!(
        "<a href=\"{}\">{}</a>",
        wikilink_href(parts),
        escape_html(&parts.display)
    )
}

/// `<img src="…" alt="…">` for an image embed, else a plain link.
/// With a loader, the src becomes a data URI when available (the
/// loader receives the raw, unencoded target); otherwise the
/// percent-encoded relative src, exactly as before.
fn wiki_embed_html(
    parts: &WikiParts,
    loader: Option<&dyn Fn(&str) -> Option<Vec<u8>>>,
    total: &RefCell<usize>,
) -> String {
    if has_image_extension(&parts.note) {
        let alt = parts.alias.as_deref().unwrap_or("");
        let src = loader
            .and_then(|load| try_data_uri(&parts.note, load, total))
            .unwrap_or_else(|| encode_href(&parts.note));
        format!(
            "<img src=\"{src}\" alt=\"{}\">",
            escape_html(alt)
        )
    } else {
        wiki_link_html(parts)
    }
}

fn rewrite_wikilinks_for_html(
    markdown: &str,
    loader: Option<&dyn Fn(&str) -> Option<Vec<u8>>>,
    total: &RefCell<usize>,
) -> String {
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
        rewrite_wikilinks_in_line(chunk, &mut out, loader, total);
    }
    out
}

fn rewrite_wikilinks_in_line(
    line: &str,
    out: &mut String,
    loader: Option<&dyn Fn(&str) -> Option<Vec<u8>>>,
    total: &RefCell<usize>,
) {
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
        // Embeds first: `![[...]]` also contains a `[[` at offset 1.
        if line[i..].starts_with("![[") {
            if let Some(rel) = line[i + 3..].find("]]") {
                let content = &line[i + 3..i + 3 + rel];
                if let Some(parts) = parse_wiki_content(content) {
                    out.push_str(&wiki_embed_html(&parts, loader, total));
                    i += 3 + rel + 2;
                    continue;
                }
            }
            out.push('!');
            i += 1;
            continue;
        }
        if line[i..].starts_with("[[") {
            if let Some(rel) = line[i + 2..].find("]]") {
                let content = &line[i + 2..i + 2 + rel];
                if let Some(parts) = parse_wiki_content(content) {
                    out.push_str(&wiki_link_html(&parts));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_has_doctype_and_title_from_h1() {
        let html = render_html("# My Heading\n\nBody text.\n");
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains("<title>My Heading</title>"), "{html}");
        assert!(html.contains("<meta charset=\"utf-8\">"));
        assert!(html.contains("Body text."));
    }

    #[test]
    fn title_falls_back_and_skips_fenced_h1() {
        let html = render_html("No heading here.\n");
        assert!(html.contains("<title>Rustanium note</title>"));
        let fenced = render_html("```\n# Not A Title\n```\n\n# Real Title\n");
        assert!(fenced.contains("<title>Real Title</title>"), "{fenced}");
    }

    #[test]
    fn wikilink_href_and_alias() {
        let html = render_html("See [[Target|Alias]] ok\n");
        assert!(
            html.contains("<a href=\"Target.md\">Alias</a>"),
            "{html}"
        );
    }

    #[test]
    fn wikilink_heading_fragment_href() {
        let html = render_html("Go to [[T#Head]] now\n");
        assert!(html.contains("href=\"T.md#Head\""), "{html}");
        let spaced = render_html("[[T#Getting Started]]\n");
        assert!(
            spaced.contains("href=\"T.md#Getting%20Started\""),
            "{spaced}"
        );
    }

    #[test]
    fn embed_image_becomes_img_tag() {
        let html = render_html("Look ![[pic.png]]\n");
        assert!(html.contains("<img src=\"pic.png\" alt=\"\">"), "{html}");
    }

    #[test]
    fn table_renders_with_tables_option() {
        let md = "| A | B |\n|---|---|\n| 1 | 2 |\n";
        let html = render_html(md);
        assert!(html.contains("<table>"), "{html}");
        assert!(html.contains("<td>1</td>"));
    }

    #[test]
    fn task_list_renders_checkbox_input() {
        let html = render_html("- [ ] todo\n- [x] done\n");
        assert!(html.contains("type=\"checkbox\""), "{html}");
    }

    #[test]
    fn code_fence_content_is_escaped() {
        let html = render_html("```\n<b>x</b>\n```\n");
        assert!(html.contains("&lt;b&gt;"), "{html}");
        assert!(!html.contains("<b>x</b>"));
    }

    #[test]
    fn raw_inline_html_passes_through_documented() {
        // Documented behavior: no sanitization (local export).
        let html = render_html("Some <b>bold</b> text.\n");
        assert!(html.contains("<b>bold</b>"), "{html}");
    }

    #[test]
    fn href_percent_encodes_spaces_and_non_ascii() {
        let html = render_html("[[My Note]] and [[café]]\n");
        assert!(html.contains("href=\"My%20Note.md\""), "{html}");
        assert!(!html.contains("href=\"My Note.md\""));
        assert!(html.contains("href=\"caf%C3%A9.md\""), "{html}");
    }

    #[test]
    fn strikethrough_still_enabled() {
        let html = render_html("This is ~~gone~~.\n");
        assert!(html.contains("<del>gone</del>"), "{html}");
    }

    #[test]
    fn print_stylesheet_present() {
        let html = render_html("# Title\n\nbody\n");
        assert!(html.contains("@media print"), "{html}");
        assert!(html.contains("@page{margin:20mm}"), "{html}");
        assert!(html.contains("color-scheme:light"), "{html}");
        assert!(html.contains("background:#fff"), "{html}");
        assert!(html.contains("display:table-header-group"), "{html}");
        assert!(html.contains("break-inside:avoid"), "{html}");
        assert!(html.contains("break-after:avoid"), "{html}");
    }

    #[test]
    fn dark_screen_block_present_exactly_once() {
        let html = render_html("# Title\n");
        assert_eq!(
            html.matches("@media (prefers-color-scheme: dark)").count(),
            1,
            "{html}"
        );
    }

    #[test]
    fn base64_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(&[0xff, 0xee]), "/+4=");
    }

    #[test]
    fn base64_binary_range_length_and_padding() {
        let data: Vec<u8> = (0u16..=255).map(|b| b as u8).collect();
        let encoded = base64_encode(&data);
        // 256 bytes -> ceil(256/3)*4 = 344 chars, one leftover byte -> "==".
        assert_eq!(encoded.len(), ((data.len() + 2) / 3) * 4);
        assert!(encoded.ends_with("=="), "{encoded}");
        assert!(encoded
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '='));
    }

    #[test]
    fn with_assets_embed_hit_becomes_data_uri() {
        let html = render_html_with_assets("Look ![[pic.png]]\n", |dest| {
            assert_eq!(dest, "pic.png"); // raw target, unencoded
            Some(vec![1, 2, 3])
        });
        assert!(
            html.contains("<img src=\"data:image/png;base64,AQID\" alt=\"\">"),
            "{html}"
        );
    }

    #[test]
    fn with_assets_markdown_image_hit_becomes_data_uri() {
        let html = render_html_with_assets("![alt](pic.png)\n", |dest| {
            assert_eq!(dest, "pic.png");
            Some(vec![9])
        });
        // pulldown emits `<img src="…" alt="…" />`; assert the
        // rewritten src and preserved alt separately.
        assert!(html.contains("src=\"data:image/png;base64,CQ==\""), "{html}");
        assert!(html.contains("alt=\"alt\""), "{html}");
    }

    #[test]
    fn with_assets_svg_mime() {
        let html = render_html_with_assets("![[x.svg]]\n", |_| Some(b"<svg/>".to_vec()));
        assert!(
            html.contains("src=\"data:image/svg+xml;base64,PHN2Zy8+\">")
                || html.contains("data:image/svg+xml;base64,"),
            "{html}"
        );
    }

    #[test]
    fn with_assets_loader_miss_keeps_relative_src() {
        let embed = render_html_with_assets("![[pic.png]]\n", |_| None);
        assert!(embed.contains("<img src=\"pic.png\" alt=\"\">"), "{embed}");
        let md = render_html_with_assets("![alt](pic.png)\n", |_| None);
        assert!(md.contains("src=\"pic.png\""), "{md}");
        assert!(!md.contains("data:image"), "{md}");
    }

    #[test]
    fn with_assets_per_image_cap_keeps_relative_src() {
        let html = render_html_with_assets("![[big.png]]\n", |_| {
            Some(vec![0u8; MAX_IMAGE_BYTES + 1])
        });
        assert!(html.contains("src=\"big.png\""), "over-cap image kept relative");
        assert!(!html.contains("data:image/png"), "{html}");
    }

    #[test]
    fn with_assets_total_cap_falls_back_after_budget_spent() {
        // Six embeds of the same dest, each exactly at the
        // per-image cap: five fit the 25 MiB total budget
        // (5 x 5 MiB), the sixth keeps its relative src.
        let md = "![[a.png]]\n\n![[a.png]]\n\n![[a.png]]\n\n![[a.png]]\n\n![[a.png]]\n\n![[a.png]]\n";
        let html = render_html_with_assets(md, |_| Some(vec![7u8; MAX_IMAGE_BYTES]));
        assert_eq!(html.matches("data:image/png;base64,").count(), 5);
        assert_eq!(html.matches("src=\"a.png\"").count(), 1, "{html}");
    }

    #[test]
    fn with_assets_leaves_links_and_text_untouched() {
        let md = "A [link](pic.png), a [[doc.pdf]] link, and literal src=\"pic.png\" text.\n";
        let html = render_html_with_assets(md, |_| Some(vec![1, 2, 3]));
        assert!(html.contains("<a href=\"pic.png\">link</a>"), "{html}");
        assert!(html.contains("href=\"doc.pdf\""), "{html}");
        // pulldown-cmark escapes <>& in text but leaves quotes raw.
        assert!(html.contains("src=\"pic.png\""), "{html}");
        assert!(!html.contains("data:image"), "{html}");
    }

    #[test]
    fn with_assets_escaped_img_in_code_block_untouched() {
        let md = "```\n<img src=\"pic.png\">\n```\n";
        let html = render_html_with_assets(md, |_| Some(vec![1, 2, 3]));
        assert!(html.contains("&lt;img src=\"pic.png\"&gt;"), "{html}");
        assert!(!html.contains("data:image"), "{html}");
    }

    #[test]
    fn with_assets_external_and_alt_tricks_untouched() {
        use std::cell::RefCell;
        let calls = RefCell::new(0usize);
        let html = render_html_with_assets(
            "![a](https://example.com/x.png) ![src=\"evil.png\"](real.png)\n",
            |dest| {
                *calls.borrow_mut() += 1;
                assert_eq!(dest, "real.png", "loader only for the local image");
                Some(vec![9])
            },
        );
        assert_eq!(*calls.borrow(), 1);
        assert!(html.contains("src=\"https://example.com/x.png\""), "{html}");
        assert_eq!(html.matches("data:image/png;base64,CQ==").count(), 1, "{html}");
    }

    #[test]
    fn render_html_unaffected_without_assets() {
        // Existing behavior pinned: relative srcs, no data URIs.
        let html = render_html("![alt](pic.png) and ![[pic.png]]\n");
        assert!(!html.contains("data:image"), "{html}");
        assert!(html.contains("src=\"pic.png\""), "{html}");
    }
}
