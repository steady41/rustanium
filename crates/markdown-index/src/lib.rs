//! Parse one markdown note's text into links/tags/headings and maintain an
//! in-memory index over a vault. No file IO, no dependencies: the caller feeds
//! strings in and keeps the resulting [`ParsedNote`]s around if it wants them.
//!
//! # Parsing ([`parse_note`])
//!
//! Extracted, in order of appearance (tags/headings in document order):
//!
//! * Wikilinks `[[Target]]`, `[[Target|Alias]]`, `[[Target#Heading]]`,
//!   `[[Target#Heading|Alias]]` and embeds `![[target]]` (`embed = true`).
//! * Markdown links `[text](path.md)`: `target = path`, `alias = text`.
//!   External links (`http://`, `https://`, any `scheme://`, `mailto:`, ...),
//!   pure anchors (`#Heading`), and targets with a non-`.md` extension
//!   (`pic.png`, `page.html`) are skipped. Extensionless paths (`folder/note`,
//!   `note#Heading`) are treated as note paths and kept. A fragment in the
//!   target is split into [`RawLink::heading`].
//! * Tags `#tag`, `#nested/tag`: the `#` must be at line start or preceded by
//!   whitespace, the first tag char must be a letter (Unicode alphabetic,
//!   which includes CJK), `_`, and later chars may also be digits, `-`, `/`.
//!   Tags are kept as written but de-duplicated case-insensitively, keeping
//!   the first form seen in the note.
//! * ATX headings `# Title` .. `###### Title` (`#` followed by space/tab/EOL;
//!   trailing closing `#`s stripped). Empty headings are skipped. Titles land
//!   in `headings` (document order) and, in the same order, in
//!   `heading_infos` with their 1-based line number in the original text
//!   (frontmatter lines count) and ATX level (1..=6).
//! * Frontmatter: if the text starts with a `---` block closed by `---`/`...`,
//!   only simple `tags:`, `aliases:` and word-goal (`goal:` / `wordgoal:`)
//!   keys are read — inline (`tags: [a, b]`, also plain comma/space lists)
//!   and dash list items. Aliases additionally accept the singular
//!   `alias:` key, plain comma lists, and a plain scalar as a single alias
//!   (which may contain spaces, e.g. `aliases: Rustanium App`). The
//!   word-goal keys take their first whitespace-separated token as an
//!   integer word goal (see [`ParsedNote::word_goal`]). Other fields are
//!   ignored. The frontmatter block itself is not scanned for
//!   links/tags/headings.
//!
//! Ignored regions: fenced code blocks (a line whose trimmed start begins with
//! <code>```</code> or `~~~` toggles the fence) and inline code spans on the
//! same line (`` `...` ``, unmatched backtick run makes the rest of the line
//! code). An unclosed fence makes the rest of the note code.
//!
//! Limits (best effort, by design): no indented-code-block handling, no
//! multi-line inline code, no reference-style links `[t][r]`, no setext
//! headings, no HTML, no escape handling (`\[`, `\#`, ...), no URL-decoding.
//! Markdown-link targets may not contain `)` or nested brackets.
//!
//! [`rewrite_links`] applies a note rename to wikilink/markdown-link targets
//! in note text (see its docs for matching/style rules and the accepted
//! stem ambiguity).
//!
//! # Index ([`Index`])
//!
//! Internal representation: a `BTreeSet<NoteId>` of registered ids plus a
//! `HashMap<NoteId, ParsedNote>` of the last upserted parse per id. Other
//! queries are computed on demand from that map. `backlinks` additionally
//! builds the full resolved adjacency once and serves it from an interior
//! `RefCell` cache; `register`/`upsert`/`remove` invalidate the cache, so it
//! never serves stale links. That `RefCell` makes `Index` `!Sync`: keep one
//! `Index` on one thread (externally synchronise to share it).
//!
//! Resolution (`resolve`): the heading/fragment part (`#...`) is ignored.
//! A leading `./` or `/` is stripped and a trailing `.md` (any case) is
//! optional. Matching against registered ids (also stripped of `.md`) is
//! case-sensitive: first an exact full-path match, then the last path
//! segment (basename) if it matches exactly one note. Only if neither
//! step yields a unique id does resolution fall back to frontmatter
//! aliases ([`ParsedNote::aliases`]), matched case-insensitively (Unicode
//! lowercase) against the whole normalised target; an alias claimed by
//! two or more notes yields `None`, mirroring ambiguous basenames. An
//! empty note part (`[[#Heading]]`) resolves to the source note itself,
//! if registered. Alias lookups are computed on demand from the stored
//! parses (no separate alias map to keep in sync): the fallback scans
//! every parsed note's aliases, O(notes × aliases) per fallback lookup,
//! and is skipped entirely when path/basename already resolved.
//!
//! Tags in the index are grouped case-insensitively (matching
//! `notes_with_tag`), with the display form taken from the first note in
//! sorted-id order; `all_tags` is sorted by the lowercased tag.

use std::collections::{BTreeMap, BTreeSet, HashMap};

/// "folder/note.md" style relative path identifying a note in the vault.
pub type NoteId = String;

/// One outgoing link/embed found in a note, unresolved.
#[derive(Debug, Clone, PartialEq)]
pub struct RawLink {
    /// Note part as written (may still carry `.md` for markdown links,
    /// may be an asset name for embeds such as `image.png`, may be empty
    /// for a same-note `[[#Heading]]` link).
    pub target: String,
    /// `[[Target|Alias]]` alias, or the text of a markdown link.
    pub alias: Option<String>,
    /// Fragment after `#` in the target, if any.
    pub heading: Option<String>,
    /// `true` for `![[...]]` (and `![text](...)`) embeds.
    pub embed: bool,
}

/// One ATX heading found in a note, with its position for click-to-jump.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadingInfo {
    /// Heading title, closing `#`s stripped (same text as the matching
    /// entry in [`ParsedNote::headings`]).
    pub title: String,
    /// 1-based line number in the original note text (lines inside a
    /// frontmatter block count, so this matches editor line numbers).
    pub line_no: usize,
    /// ATX level: number of leading `#`s, 1..=6.
    pub level: u8,
}

/// Everything extracted from one note by [`parse_note`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedNote {
    pub links: Vec<RawLink>,
    pub tags: Vec<String>,
    pub headings: Vec<String>,
    /// Per-heading position/level, parallel to `headings`: same length,
    /// same order, and `heading_infos[i].title == headings[i]`.
    pub heading_infos: Vec<HeadingInfo>,
    /// Alternative names from frontmatter `aliases:` (or singular
    /// `alias:`), as written, de-duplicated case-insensitively.
    pub aliases: Vec<String>,
    /// Per-note word-count goal from frontmatter `goal:` (preferred) or
    /// `wordgoal:` (fallback): the first integer token of the value,
    /// quotes stripped. Keys are matched ASCII-case-insensitively; the
    /// first occurrence of each key wins. Invalid, non-numeric, negative
    /// or zero values yield `None` (a zero goal is documented as unset —
    /// there is no meaningful "reach 0 words" state). When both keys
    /// yield a valid value, `goal:` wins; an invalid `goal:` does not
    /// block a valid `wordgoal:`.
    pub word_goal: Option<u32>,
}

/// Parse one markdown note's text. See the crate docs for rules and limits.
pub fn parse_note(text: &str) -> ParsedNote {
    let (mut tags, aliases, word_goal, body, body_line_offset) = split_frontmatter(text);
    let mut links = Vec::new();
    let mut headings = Vec::new();
    let mut heading_infos = Vec::new();
    let mut in_fence = false;
    for (line_idx, line) in body.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some((title, level)) = parse_heading(line) {
            heading_infos.push(HeadingInfo {
                line_no: body_line_offset + line_idx + 1,
                title: title.clone(),
                level,
            });
            headings.push(title);
        }
        scan_line(line, &mut links, &mut tags);
    }
    ParsedNote {
        links,
        tags,
        headings,
        heading_infos,
        aliases,
        word_goal,
    }
}

// ---------------------------------------------------------------------------
// Rewriting links on rename
// ---------------------------------------------------------------------------

/// Precomputed `old`/`new` forms for [`rewrite_links`] matching.
struct RenameTarget<'a> {
    /// `old` without a trailing `.md`.
    old_path: &'a str,
    /// Last segment of `old_path`.
    old_stem: &'a str,
    /// `new` without a trailing `.md`.
    new_path: &'a str,
    /// Last segment of `new_path`.
    new_stem: &'a str,
}

impl<'a> RenameTarget<'a> {
    /// `Some(true)` = path-form match, `Some(false)` = stem-form match.
    /// Path form wins when both match (`old` at the vault root, where path
    /// and stem coincide).
    fn match_form(&self, target: &str) -> Option<bool> {
        if target.is_empty() {
            return None;
        }
        let stripped = strip_md_suffix(target);
        if stripped == self.old_path {
            Some(true)
        } else if stripped == self.old_stem {
            Some(false)
        } else {
            None
        }
    }

    fn core(&self, is_path: bool) -> &str {
        if is_path {
            self.new_path
        } else {
            self.new_stem
        }
    }
}

/// Rewrite links to `old` in `text` so they point at `new` instead — used by
/// the app on note rename to update links vault-wide. Purely textual: it
/// needs no [`Index`] and touches no files.
///
/// Matched forms: wikilinks `[[target]]`, `[[target|alias]]`,
/// `[[target#heading]]`, `[[target#heading|alias]]`, embeds `![[...]]`, and
/// markdown links `[text](target)` / `[text](target#heading)` (including the
/// `![text](target)` embed form). A target matches `old` when, after stripping
/// a trailing `.md` (case-insensitive) from both sides, it equals `old`
/// without `.md` (path form) or the basename/stem of `old` (stem form).
///
/// Replacement keeps the matched style: path form ⇒ `new` without `.md`,
/// stem form ⇒ `new`'s stem. For markdown links a `.md` suffix is kept
/// exactly as written when the original target had one (either form); for
/// wikilinks the rewritten target never carries `.md`. Alias, heading, the
/// `!` embed prefix, markdown link text, surrounding whitespace inside
/// `[[ ... ]]`, and any markdown-link title are preserved verbatim. Only the
/// matched target core is spliced; non-matching text is byte-identical.
///
/// Ambiguity (accepted MVP behaviour): matching is purely textual and
/// stem-form links carry no folder, so `[[old]]` is rewritten even if it was
/// meant for a *different* folder's same-stem note. There is no vault to
/// disambiguate against.
///
/// Skips the same best-effort regions as [`parse_note`]: fenced code blocks
/// and same-line inline code spans. A self-link `[[#Heading]]` (empty target)
/// is untouched. If `old` or `new` is empty after stripping `.md`, `text` is
/// returned unchanged. Frontmatter is not treated specially.
pub fn rewrite_links(text: &str, old: &NoteId, new: &NoteId) -> String {
    let old_path = strip_md_suffix(old.trim());
    let new_path = strip_md_suffix(new.trim());
    if old_path.is_empty() || new_path.is_empty() {
        return text.to_string();
    }
    let old_stem = basename_of(old_path).to_string();
    let new_stem = basename_of(new_path).to_string();
    let ctx = RenameTarget {
        old_path,
        old_stem: &old_stem,
        new_path,
        new_stem: &new_stem,
    };
    // Fast path (PERF.md finding (10) sub-step): a match requires the
    // target, stripped of any `.md` suffix, to equal `old_path` or
    // `old_stem` verbatim (`match_form`), and the stripped target is a
    // prefix subslice of a subslice of `text` — so any text that could
    // match must contain one of the two as a substring. Notes
    // mentioning neither skip the whole-vault-sized output buffer and
    // the per-line rewrite allocations (rename loads every note; most
    // mention no link to `old`). False positives (prose mentions, code
    // spans) fall through to the full rewrite unchanged, and an empty
    // `old_stem` makes `contains` trivially true, so that case falls
    // through too. Matching semantics are untouched.
    if !text.contains(old_path) && !text.contains(old_stem.as_str()) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut in_fence = false;
    // split_inclusive keeps each chunk's `\n`; peel `\r\n`/`\n` off so line
    // endings (and a missing final newline) survive byte-identically.
    for chunk in text.split_inclusive('\n') {
        let (line, ending) = match chunk.strip_suffix("\r\n") {
            Some(l) => (l, "\r\n"),
            None => match chunk.strip_suffix('\n') {
                Some(l) => (l, "\n"),
                None => (chunk, ""),
            },
        };
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            out.push_str(chunk);
            continue;
        }
        if in_fence {
            out.push_str(chunk);
            continue;
        }
        out.push_str(&rewrite_one_line(line, &ctx));
        out.push_str(ending);
    }
    out
}

fn rewrite_one_line(line: &str, ctx: &RenameTarget) -> String {
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < line.len() {
        let rest = &line[i..];
        let ch = rest.chars().next().unwrap();

        if ch == '`' {
            let run = rest.chars().take_while(|&c| c == '`').count();
            match find_code_close(&rest[run..], run) {
                Some(close) => {
                    let end = i + run + close + run;
                    out.push_str(&line[i..end]);
                    i = end;
                }
                None => {
                    out.push_str(&line[i..]); // rest of line is code
                    break;
                }
            }
            continue;
        }

        if let Some(inner) = rest.strip_prefix("![[") {
            if let Some(close) = inner.find("]]") {
                out.push_str("![[");
                out.push_str(&rewrite_wikilink(&inner[..close], ctx));
                out.push_str("]]");
                i += 3 + close + 2;
                continue;
            }
        } else if let Some(inner) = rest.strip_prefix("[[") {
            if let Some(close) = inner.find("]]") {
                out.push_str("[[");
                out.push_str(&rewrite_wikilink(&inner[..close], ctx));
                out.push_str("]]");
                i += 2 + close + 2;
                continue;
            }
        }

        let md_embed = ch == '!' && rest[1..].starts_with('[');
        if ch == '[' || md_embed {
            let bracket = if md_embed { i + 1 } else { i };
            if let Some((rewritten, end)) = rewrite_markdown_link(line, bracket, md_embed, ctx)
            {
                out.push_str(&rewritten);
                i = end;
                continue;
            }
        }

        out.push_str(&rest[..ch.len_utf8()]);
        i += ch.len_utf8();
    }
    out
}

/// Rewrite only the target core inside a wikilink body, preserving alias,
/// heading, and whitespace around the target verbatim.
fn rewrite_wikilink(inner: &str, ctx: &RenameTarget) -> String {
    let (left, alias_suffix) = match inner.split_once('|') {
        Some((l, _)) => (l, &inner[l.len()..]),
        None => (inner, ""),
    };
    let (target_region, heading_suffix) = match left.split_once('#') {
        Some((t, _)) => (t, &left[t.len()..]),
        None => (left, ""),
    };
    let Some(is_path) = ctx.match_form(target_region.trim()) else {
        return inner.to_string();
    };
    let lead = target_region.len() - target_region.trim_start().len();
    // trim_end() returns a prefix slice, so its len is the trailing-ws offset.
    let trail_start = target_region.trim_end().len();
    let mut out = String::with_capacity(inner.len());
    out.push_str(&target_region[..lead]);
    out.push_str(ctx.core(is_path));
    out.push_str(&target_region[trail_start..]);
    out.push_str(heading_suffix);
    out.push_str(alias_suffix);
    out
}

/// The `.md` suffix of `note_part` exactly as written (any case), or `""`.
fn md_suffix_of(note_part: &str) -> &str {
    if strip_md_suffix(note_part) != note_part {
        &note_part[note_part.len() - 3..]
    } else {
        ""
    }
}

/// Parses `[text](target...)` at `bracket` (index of `[`); on a structural
/// match returns the rewritten (or byte-identical) link and its end index.
/// Only the target token inside the parens is spliced: link text, a `#heading`
/// suffix, `<...>` brackets, and any `"title"` after the target are preserved.
fn rewrite_markdown_link(
    line: &str,
    bracket: usize,
    embed: bool,
    ctx: &RenameTarget,
) -> Option<(String, usize)> {
    let after = &line[bracket + 1..];
    let close_bracket = after.find(']')?;
    let text = &after[..close_bracket];
    let rest = &after[close_bracket + 1..];
    if !rest.starts_with('(') {
        return None;
    }
    let close_paren = rest.find(')')?;
    let end = bracket + 1 + close_bracket + 1 + close_paren + 1;
    let start = if embed { bracket - 1 } else { bracket };
    let raw = &rest[1..close_paren]; // inside the parens

    let lead = raw.len() - raw.trim_start().len();
    let after_lead = &raw[lead..];
    let mut angle = false;
    let (token, token_span) = if after_lead.starts_with('<') {
        match after_lead.find('>') {
            Some(gt) => {
                angle = true;
                (&after_lead[1..gt], gt + 1)
            }
            None => {
                let e = after_lead
                    .find(|c: char| c.is_whitespace())
                    .unwrap_or(after_lead.len());
                (&after_lead[..e], e)
            }
        }
    } else {
        let e = after_lead
            .find(|c: char| c.is_whitespace())
            .unwrap_or(after_lead.len());
        (&after_lead[..e], e)
    };
    let note_part = token.split('#').next().unwrap_or("");
    let Some(is_path) = ctx.match_form(note_part) else {
        return Some((line[start..end].to_string(), end));
    };

    let mut parens = String::with_capacity(raw.len());
    parens.push_str(&raw[..lead]);
    if angle {
        parens.push('<');
    }
    parens.push_str(ctx.core(is_path));
    parens.push_str(md_suffix_of(note_part)); // keep `.md` iff originally present
    parens.push_str(&token[note_part.len()..]); // `#heading` suffix, if any
    if angle {
        parens.push('>');
    }
    parens.push_str(&after_lead[token_span..]); // e.g. ` "title"`

    let mut link = String::with_capacity(end - start);
    if embed {
        link.push('!');
    }
    link.push('[');
    link.push_str(text);
    link.push_str("](");
    link.push_str(&parens);
    link.push(')');
    Some((link, end))
}

// ---------------------------------------------------------------------------
// Frontmatter
// ---------------------------------------------------------------------------

/// Returns (tags, aliases, word_goal, body, body_line_offset).
/// No/unterminated frontmatter -> ([], [], None, whole text, 0).
/// `body_line_offset` is the number of lines skipped before `body`
/// starts, so heading line numbers stay original-text based.
fn split_frontmatter(text: &str) -> (Vec<String>, Vec<String>, Option<u32>, &str, usize) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // Perf (PERF.md finding (b) step 3): gate on the first line only
    // before collecting every line, so the common no-frontmatter case
    // allocates no `Vec<&str>`. `lines().next()` is lazy (first line
    // only) and `trim()` covers the same trailing `\n`/`\r` the
    // `split_inclusive` first line carried; results below are
    // unchanged for BOM, unterminated and CRLF inputs.
    if text.lines().next().map(|l| l.trim()) != Some("---") {
        return (Vec::new(), Vec::new(), None, text, 0);
    }
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let Some(close) = lines[1..]
        .iter()
        .position(|l| matches!(l.trim(), "---" | "..."))
        .map(|p| p + 1)
    else {
        return (Vec::new(), Vec::new(), None, text, 0); // unterminated: treat as body
    };
    let mut tags = Vec::new();
    let mut aliases = Vec::new();
    // Word-goal keys: first occurrence of each key wins (valid or not);
    // a valid `goal:` value takes precedence over `wordgoal:` at return.
    let mut word_goal: Option<u32> = None;
    let mut word_goal_seen = false;
    let mut wordgoal_fallback: Option<u32> = None;
    let mut wordgoal_seen = false;
    let mut in_tags_list = false;
    let mut in_aliases_list = false;
    for raw in &lines[1..close] {
        let line = raw.trim_end_matches(['\n', '\r']);
        let trimmed = line.trim_start();
        if let Some((key, rest)) = word_goal_key_rest(trimmed) {
            // A word-goal key is a new top-level key: it ends either
            // dash list, exactly like the reset branch below.
            in_tags_list = false;
            in_aliases_list = false;
            if key == "goal" && !word_goal_seen {
                word_goal_seen = true;
                word_goal = parse_word_goal_value(rest);
            } else if key == "wordgoal" && !wordgoal_seen {
                wordgoal_seen = true;
                wordgoal_fallback = parse_word_goal_value(rest);
            }
        } else if has_tags_key(trimmed) {
            in_tags_list = true;
            in_aliases_list = false;
            let rest = trimmed[5..].trim();
            if !rest.is_empty() {
                parse_inline_tag_list(rest, &mut tags);
            }
        } else if let Some(rest) = alias_key_rest(trimmed) {
            in_aliases_list = true;
            in_tags_list = false;
            let rest = rest.trim();
            if !rest.is_empty() {
                parse_inline_alias_list(rest, &mut aliases);
            }
        } else if in_tags_list && is_dash_item(trimmed) {
            let item = trimmed[1..].trim();
            let item = item.split_whitespace().next().unwrap_or("");
            push_tag(&mut tags, clean_tag_token(item));
        } else if in_aliases_list && is_dash_item(trimmed) {
            // Unlike tags, a dash alias item is the whole rest of the line
            // (aliases may contain spaces).
            let item = trimmed[1..].trim();
            push_alias(&mut aliases, clean_alias_token(item));
        } else if !trimmed.is_empty()
            && !line.starts_with(|c: char| c.is_whitespace())
            && !trimmed.starts_with('-')
        {
            // A new top-level key ends either dash list.
            in_tags_list = false;
            in_aliases_list = false;
        }
    }
    let body_start: usize = lines[..=close].iter().map(|l| l.len()).sum();
    (
        tags,
        aliases,
        word_goal.or(wordgoal_fallback),
        &text[body_start..],
        close + 1,
    )
}

/// Rest after a `goal:` or `wordgoal:` key, tagged with which key it
/// was (`"goal"` / `"wordgoal"`), if this (trimmed) line has one. Keys
/// are matched ASCII-case-insensitively (byte-wise `eq_ignore_ascii_case`
/// on the pure-ASCII prefix, as in `has_tags_key`/`alias_key_rest`, so
/// slicing at 9 / 5 bytes is on char boundaries) — i.e. keys are compared
/// lowercased, so `GOAL:`/`WordGoal:` match. `wordgoal:` is checked
/// first (the longer prefix).
fn word_goal_key_rest(s: &str) -> Option<(&'static str, &str)> {
    let b = s.as_bytes();
    if b.get(..9).is_some_and(|p| p.eq_ignore_ascii_case(b"wordgoal:")) {
        Some(("wordgoal", &s[9..]))
    } else if b.get(..5).is_some_and(|p| p.eq_ignore_ascii_case(b"goal:")) {
        Some(("goal", &s[5..]))
    } else {
        None
    }
}

/// Parse a word-goal value: the first whitespace-separated token of
/// `rest`, with surrounding single/double quotes stripped, parsed as a
/// strictly positive `u32`. Non-numeric (incl. decimals), negative and
/// zero tokens yield `None`.
fn parse_word_goal_value(rest: &str) -> Option<u32> {
    let token = rest.split_whitespace().next()?;
    let token = token.trim_matches(|c| c == '"' || c == '\'');
    let value: i64 = token.parse().ok()?;
    u32::try_from(value).ok().filter(|v| *v > 0)
}

fn has_tags_key(s: &str) -> bool {
    // Byte-wise: slicing at 5 could panic on a multibyte char boundary.
    s.as_bytes()
        .get(..5)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"tags:"))
}

fn is_dash_item(s: &str) -> bool {
    s == "-" || s.starts_with("- ") || s.starts_with("-\t")
}

/// `[a, b]` or a plain comma/space list; surrounding quotes/`#` stripped.
fn parse_inline_tag_list(rest: &str, tags: &mut Vec<String>) {
    if let Some(inner) = rest
        .strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .or_else(|| {
            rest.strip_prefix('[')
                .and_then(|r| r.find(']').map(|i| &r[..i]))
        })
    {
        for part in inner.split(',') {
            push_tag(tags, clean_tag_token(part.trim()));
        }
    } else if rest.contains(',') {
        for part in rest.split(',') {
            push_tag(tags, clean_tag_token(part.trim()));
        }
    } else {
        for part in rest.split_whitespace() {
            push_tag(tags, clean_tag_token(part));
        }
    }
}

fn clean_tag_token(s: &str) -> &str {
    let s = s.trim().trim_start_matches('#');
    s.trim_matches(|c| c == '"' || c == '\'')
}

/// De-duplicate case-insensitively (Unicode lowercase), keep first form.
fn push_tag(tags: &mut Vec<String>, tag: &str) {
    let tag = tag.trim();
    if tag.is_empty() {
        return;
    }
    let lower = tag.to_lowercase();
    if !tags.iter().any(|t| t.to_lowercase() == lower) {
        tags.push(tag.to_string());
    }
}

/// Rest after an `aliases:` (or singular `alias:`) key, if this line has
/// one. Obsidian Properties uses `aliases:`; `alias:` is accepted as a
/// bonus (same code path, negligible cost). Case-insensitive like `tags:`.
fn alias_key_rest(s: &str) -> Option<&str> {
    // Byte-wise prefix checks (as in has_tags_key): a matched prefix is
    // pure ASCII, so slicing at 8 / 6 is on a char boundary.
    let b = s.as_bytes();
    if b.get(..8).is_some_and(|p| p.eq_ignore_ascii_case(b"aliases:")) {
        Some(&s[8..])
    } else if b.get(..6).is_some_and(|p| p.eq_ignore_ascii_case(b"alias:")) {
        Some(&s[6..])
    } else {
        None
    }
}

/// `[a, b]` or a plain comma list (split on commas); otherwise the whole
/// rest is a single alias, which may contain spaces (`aliases: My App`).
fn parse_inline_alias_list(rest: &str, aliases: &mut Vec<String>) {
    if let Some(inner) = bracket_inner(rest) {
        for part in inner.split(',') {
            push_alias(aliases, clean_alias_token(part));
        }
    } else if rest.contains(',') {
        for part in rest.split(',') {
            push_alias(aliases, clean_alias_token(part));
        }
    } else {
        push_alias(aliases, clean_alias_token(rest));
    }
}

/// Inside of a leading `[...]` oneline list, if present (same extraction
/// the tag list reader allows: suffix `]`, else up to the first `]`).
fn bracket_inner(rest: &str) -> Option<&str> {
    rest.strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .or_else(|| rest.strip_prefix('[').and_then(|r| r.find(']').map(|i| &r[..i])))
}

fn clean_alias_token(s: &str) -> &str {
    let s = s.trim();
    // Strip one surrounding quote pair (ASCII quotes are 1 byte, so
    // slicing inside them is on char boundaries).
    let bytes = s.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return s[1..s.len() - 1].trim();
        }
    }
    s
}

/// De-duplicate case-insensitively (Unicode lowercase), keep first form.
fn push_alias(aliases: &mut Vec<String>, alias: &str) {
    let alias = alias.trim();
    if alias.is_empty() {
        return;
    }
    let lower = alias.to_lowercase();
    if !aliases.iter().any(|a| a.to_lowercase() == lower) {
        aliases.push(alias.to_string());
    }
}

// ---------------------------------------------------------------------------
// Headings, inline scanning
// ---------------------------------------------------------------------------

/// Returns (title, ATX level) for an ATX heading line, using the existing
/// detection rules; `None` for non-headings and empty headings.
fn parse_heading(line: &str) -> Option<(String, u8)> {
    let s = line.trim_start();
    let hashes = s.chars().take_while(|&c| c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &s[hashes..];
    if rest.is_empty() {
        return None; // bare "#" - empty heading, skipped
    }
    if !rest.starts_with(|c: char| c.is_whitespace()) {
        return None; // "#tag" is a tag, not a heading
    }
    let mut title = rest.trim();
    // Strip an ATX closing sequence: "## Title ##" -> "Title".
    if title.ends_with('#') {
        let stripped = title.trim_end_matches('#');
        if stripped.is_empty() {
            return None;
        }
        if stripped.ends_with(|c: char| c.is_whitespace()) {
            title = stripped.trim_end();
        }
    }
    if title.is_empty() {
        None
    } else {
        Some((title.to_string(), hashes as u8))
    }
}

/// Byte offset of a closing backtick run of exactly `run_len`, if present.
fn find_code_close(s: &str, run_len: usize) -> Option<usize> {
    let mut i = 0;
    while i < s.len() {
        if s[i..].starts_with('`') {
            let run = s[i..].chars().take_while(|&c| c == '`').count();
            if run == run_len {
                return Some(i);
            }
            i += run;
        } else {
            i += s[i..].chars().next().unwrap().len_utf8();
        }
    }
    None
}

fn scan_line(line: &str, links: &mut Vec<RawLink>, tags: &mut Vec<String>) {
    let mut i = 0;
    while i < line.len() {
        let rest = &line[i..];
        let ch = rest.chars().next().unwrap();

        if ch == '`' {
            let run = rest.chars().take_while(|&c| c == '`').count();
            match find_code_close(&rest[run..], run) {
                Some(close) => i += run + close + run,
                None => break, // unmatched backtick: rest of line is code
            }
            continue;
        }

        if let Some(inner) = rest.strip_prefix("![[") {
            if let Some(close) = inner.find("]]") {
                links.push(parse_wikilink(&inner[..close], true));
                i += 3 + close + 2;
                continue;
            }
        } else if let Some(inner) = rest.strip_prefix("[[") {
            if let Some(close) = inner.find("]]") {
                links.push(parse_wikilink(&inner[..close], false));
                i += 2 + close + 2;
                continue;
            }
        }

        let md_embed = ch == '!' && rest[1..].starts_with('[');
        if ch == '[' || md_embed {
            let bracket = if md_embed { i + 1 } else { i };
            if let Some((link, end)) = try_markdown_link(line, bracket, md_embed) {
                if let Some(link) = link {
                    links.push(link);
                }
                i = end;
                continue;
            }
        }

        if ch == '#' {
            let prev_ok =
                i == 0 || line[..i].chars().last().is_some_and(|c| c.is_whitespace());
            if prev_ok {
                if let Some((tag, end)) = parse_tag_at(line, i) {
                    push_tag(tags, &tag);
                    i = end;
                    continue;
                }
            }
        }

        i += ch.len_utf8();
    }
}

fn parse_wikilink(inner: &str, embed: bool) -> RawLink {
    let (before_alias, alias) = match inner.split_once('|') {
        Some((target, alias)) => {
            let alias = alias.trim();
            (target, (!alias.is_empty()).then(|| alias.to_string()))
        }
        None => (inner, None),
    };
    let (target, heading) = match before_alias.split_once('#') {
        Some((target, heading)) => {
            let heading = heading.trim();
            (target, (!heading.is_empty()).then(|| heading.to_string()))
        }
        None => (before_alias, None),
    };
    RawLink {
        target: target.trim().to_string(),
        alias,
        heading,
        embed,
    }
}

/// Parses `[text](target)` at `bracket` (index of `[`).
/// Returns the link (or `None` if skipped as a non-note link) and end index.
fn try_markdown_link(
    line: &str,
    bracket: usize,
    embed: bool,
) -> Option<(Option<RawLink>, usize)> {
    let after = &line[bracket + 1..];
    let close_bracket = after.find(']')?;
    let text = &after[..close_bracket];
    let rest = &after[close_bracket + 1..];
    if !rest.starts_with('(') {
        return None;
    }
    let close_paren = rest.find(')')?;
    let end = bracket + 1 + close_bracket + 1 + close_paren + 1;
    let raw = rest[1..close_paren].trim();
    // `<target>` form, else first whitespace-delimited token (drops "title").
    let token: &str = if let Some(inner) = raw
        .strip_prefix('<')
        .and_then(|r| r.find('>').map(|i| &r[..i]))
    {
        inner
    } else {
        raw.split_whitespace().next().unwrap_or("")
    };

    let skip = token.is_empty()
        || token.starts_with('#')
        || token.starts_with("//")
        || token.contains("://")
        || token
            .split(':')
            .next()
            .is_some_and(|p| !p.is_empty())
            && looks_like_scheme(token);
    if skip {
        return Some((None, end));
    }
    let (note_part, heading) = match token.split_once('#') {
        Some((n, h)) => (n, (!h.is_empty()).then(|| h.to_string())),
        None => (token, None),
    };
    if note_part.is_empty() || !is_note_path(note_part) {
        return Some((None, end));
    }
    Some((
        Some(RawLink {
            target: note_part.to_string(),
            alias: (!text.is_empty()).then(|| text.to_string()),
            heading,
            embed,
        }),
        end,
    ))
}

fn looks_like_scheme(token: &str) -> bool {
    // `mailto:x`, `tel:x`, ... : scheme before ':' is letters/digits/+/-/. and
    // comes before any '/', but a bare `folder/note:x` is not a scheme.
    let Some((scheme, _)) = token.split_once(':') else {
        return false;
    };
    !scheme.is_empty()
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        && !token[..scheme.len()].contains('/')
}

/// Note-path test for markdown link targets: `.md`, or no extension at all.
fn is_note_path(note_part: &str) -> bool {
    if strip_md_suffix(note_part) != note_part {
        return true;
    }
    let last = note_part.rsplit('/').next().unwrap_or(note_part);
    !last.contains('.')
}

/// Parses a tag at `i` (index of `#`). Returns tag (without `#`) and end index.
fn parse_tag_at(line: &str, i: usize) -> Option<(String, usize)> {
    let rest = &line[i + 1..];
    let first = rest.chars().next()?;
    if !(first.is_alphabetic() || first == '_') {
        return None;
    }
    let mut end = first.len_utf8();
    for c in rest[first.len_utf8()..].chars() {
        if c.is_alphanumeric() || c == '_' || c == '-' || c == '/' {
            end += c.len_utf8();
        } else {
            break;
        }
    }
    let scanned = &rest[..end];
    let tag = scanned.trim_end_matches(['/', '-']);
    if tag.is_empty() {
        return None;
    }
    Some((tag.to_string(), i + 1 + end))
}

// ---------------------------------------------------------------------------
// Index
// ---------------------------------------------------------------------------

/// In-memory index over a vault. See the crate docs for the representation
/// (registered ids + last parsed note per id; `backlinks` serves a cached
/// resolved adjacency, invalidated on every mutation).
///
/// `Index` is `!Sync` because the cache lives in a `RefCell` (interior
/// mutability for `&self` queries); it stays `Send` by ownership like any
/// owned struct. Keep it on one thread, or externally synchronise sharing.
#[derive(Default)]
pub struct Index {
    ids: BTreeSet<NoteId>,
    parsed: HashMap<NoteId, ParsedNote>,
    backlinks_cache:
        std::cell::RefCell<Option<std::collections::HashMap<NoteId, Vec<NoteId>>>>,
    /// Per-generation `resolve` lookup maps (exact path / basename /
    /// alias), built lazily on first `resolve` after a mutation and
    /// invalidated together with `backlinks_cache` (PERF.md findings
    /// 2-3: `resolve` was two allocating O(N) scans per link).
    resolve_cache: std::cell::RefCell<Option<ResolveMaps>>,
    /// Per-generation `all_tags` result, same lifetime as above.
    tags_cache: std::cell::RefCell<Option<Vec<(String, Vec<NoteId>)>>>,
}

/// Lookup maps for [`Index::resolve`], one generation of the index.
/// Each map stores `Some(id)` for a unique claimant and `None` for an
/// ambiguous key (more than one claimant); a missing entry means no
/// claimant. This mirrors the scan semantics exactly: an ambiguous
/// exact key short-circuits to `None`, while an ambiguous basename
/// falls through to the alias step.
#[derive(Default)]
struct ResolveMaps {
    exact: HashMap<String, Option<NoteId>>,
    base: HashMap<String, Option<NoteId>>,
    alias: HashMap<String, Option<NoteId>>,
}

/// Insert `id` for `key`, demoting the entry to ambiguous (`None`)
/// when a second, distinct id claims the same key. Re-inserting the
/// same id (e.g. a note listing one alias twice) keeps it unique.
fn insert_unique(map: &mut HashMap<String, Option<NoteId>>, key: String, id: &NoteId) {
    // The demote check is its own statement so no `map.get` borrow
    // is held across the inserts below.
    let demote = matches!(map.get(&key), Some(Some(prev)) if prev != id);
    if demote {
        map.insert(key, None);
    } else if map.get(&key).is_none() {
        map.insert(key, Some(id.clone()));
    }
}

fn strip_md_suffix(s: &str) -> &str {
    // Byte-wise check first: if the last 3 bytes are ASCII ".md", slicing
    // at len-3 lands on the '.' boundary and is safe.
    let b = s.as_bytes();
    if b.len() >= 3 && b[b.len() - 3..].eq_ignore_ascii_case(b".md") {
        &s[..s.len() - 3]
    } else {
        s
    }
}

/// Normalise an id/target for matching: trim, drop leading `./` and `/`,
/// drop a trailing `.md`. Case is preserved (matching is case-sensitive).
fn normalize_for_match(s: &str) -> String {
    let mut t = s.trim();
    while let Some(stripped) = t.strip_prefix("./") {
        t = stripped;
    }
    strip_md_suffix(t.trim_start_matches('/')).to_string()
}

fn basename_of(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

fn normalize_tag_query(tag: &str) -> String {
    tag.trim().trim_start_matches('#').to_lowercase()
}

impl Index {
    /// Register an id with no parsed note (resolution target only).
    pub fn register(&mut self, id: &NoteId) {
        self.ids.insert(id.clone());
        *self.backlinks_cache.get_mut() = None;
        *self.resolve_cache.get_mut() = None;
        *self.tags_cache.get_mut() = None;
    }

    /// Insert or replace the parsed note for `id` (also registers `id`).
    pub fn upsert(&mut self, id: &NoteId, parsed: &ParsedNote) {
        self.upsert_owned(id.clone(), parsed.clone());
    }

    /// [`Index::upsert`] taking the parse by value, so a caller that
    /// owns a fresh parse (and needs no other copy) moves it into the
    /// index instead of paying `upsert`'s internal clone (PERF.md
    /// finding (b) step 4). `upsert` delegates here, so both share
    /// registration and cache invalidation.
    pub fn upsert_owned(&mut self, id: NoteId, parsed: ParsedNote) {
        self.ids.insert(id.clone());
        self.parsed.insert(id, parsed);
        *self.backlinks_cache.get_mut() = None;
        *self.resolve_cache.get_mut() = None;
        *self.tags_cache.get_mut() = None;
    }

    /// Drop `id` and its parsed note; all derived queries forget it.
    pub fn remove(&mut self, id: &NoteId) {
        self.ids.remove(id);
        self.parsed.remove(id);
        *self.backlinks_cache.get_mut() = None;
        *self.resolve_cache.get_mut() = None;
        *self.tags_cache.get_mut() = None;
    }

    pub fn contains(&self, id: &NoteId) -> bool {
        self.ids.contains(id)
    }

    /// All registered ids, sorted.
    pub fn note_ids(&self) -> Vec<NoteId> {
        self.ids.iter().cloned().collect()
    }

    /// Resolve a raw target (path, basename, or alias, `.md` optional,
    /// `#heading` and `|alias` ignored) used in `from` to a registered id.
    /// Precedence: exact path, then unique basename, then case-insensitive
    /// frontmatter alias (unique claimant only). Ambiguous basename or
    /// alias -> `None` from that step (later steps still try). An empty
    /// note part resolves to `from` itself if registered.
    pub fn resolve(&self, from: &NoteId, target: &str) -> Option<NoteId> {
        let note_part = target
            .trim()
            .split('|')
            .next()
            .unwrap_or("")
            .split('#')
            .next()
            .unwrap_or("");
        let wanted = normalize_for_match(note_part);
        if wanted.is_empty() {
            return self.contains(from).then(|| from.clone());
        }
        // Build the per-generation maps on first use after a mutation
        // (same lazy pattern as `backlinks`); building reads only
        // `ids`/`parsed`, never the cache cell it is about to fill.
        if self.resolve_cache.borrow().is_none() {
            let built = self.build_resolve_maps();
            *self.resolve_cache.borrow_mut() = Some(built);
        }
        let cache = self.resolve_cache.borrow();
        let maps = cache.as_ref().expect("resolve maps just built");
        // Exact path: unique -> hit, ambiguous (ids differing only by
        // ".md") -> None immediately, without trying later steps.
        match maps.exact.get(&wanted) {
            Some(Some(id)) => return Some(id.clone()),
            Some(None) => return None,
            None => {}
        }
        let base = basename_of(&wanted);
        if base.is_empty() {
            return None;
        }
        match maps.base.get(base) {
            Some(Some(id)) => return Some(id.clone()),
            _ => {} // ambiguous or unknown basename: try aliases
        }
        // Alias fallback. The key is normalised a second time to
        // mirror the old `resolve_by_alias` -> `notes_by_alias` chain
        // bit-for-bit (e.g. a "/./Alias" target), then lowercased,
        // exactly as `notes_by_alias` lowercases both sides.
        let alias_key = normalize_for_match(&wanted).to_lowercase();
        match maps.alias.get(&alias_key) {
            Some(Some(id)) => Some(id.clone()),
            _ => None,
        }
    }

    /// Build the exact/basename/alias maps for the current generation.
    /// Each id normalises once here instead of once per `resolve`
    /// call per link; alias keys are `normalize_for_match(alias)`
    /// lowercased, matching `notes_by_alias`. Empty alias keys are
    /// skipped: they can never match a non-empty lookup key, and
    /// `notes_by_alias` returns empty for an empty query anyway.
    fn build_resolve_maps(&self) -> ResolveMaps {
        let mut maps = ResolveMaps::default();
        for id in &self.ids {
            let normalized = normalize_for_match(id);
            insert_unique(&mut maps.exact, normalized.clone(), id);
            let base_key = basename_of(&normalized).to_string();
            insert_unique(&mut maps.base, base_key, id);
            if let Some(parsed) = self.parsed.get(id) {
                for alias in &parsed.aliases {
                    let key = normalize_for_match(alias).to_lowercase();
                    if key.is_empty() {
                        continue;
                    }
                    insert_unique(&mut maps.alias, key, id);
                }
            }
        }
        maps
    }

    /// Frontmatter aliases declared by `id`, as written (empty if the id
    /// is unknown or was only registered, never upserted).
    pub fn aliases_of(&self, id: &NoteId) -> Vec<String> {
        self.parsed.get(id).map(|p| p.aliases.clone()).unwrap_or_default()
    }

    /// Notes claiming `alias`, sorted and de-duplicated. Matching is
    /// case-insensitive (Unicode lowercase) after the same normalisation
    /// targets get in `resolve` (trim, leading `./`/`/` and trailing
    /// `.md` stripped) applied to both the query and each stored alias;
    /// the whole normalised string must match (aliases are logical
    /// names, not paths). Computed on demand from the stored parses —
    /// O(notes × aliases) per call — so `upsert`/`remove` need no extra
    /// alias bookkeeping and can never leave it stale. Registered notes
    /// without a parsed note never claim an alias.
    pub fn notes_by_alias(&self, alias: &str) -> Vec<NoteId> {
        let wanted = normalize_for_match(alias).to_lowercase();
        if wanted.is_empty() {
            return Vec::new();
        }
        let mut out = BTreeSet::new();
        for id in &self.ids {
            let Some(parsed) = self.parsed.get(id) else {
                continue;
            };
            if parsed
                .aliases
                .iter()
                .any(|a| normalize_for_match(a).to_lowercase() == wanted)
            {
                out.insert(id.clone());
            }
        }
        out.into_iter().collect()
    }

    /// Resolved ids linked from `id` (embeds included when they resolve to
    /// notes), sorted and de-duplicated. Unknown ids yield an empty vec.
    pub fn outgoing(&self, id: &NoteId) -> Vec<NoteId> {
        let Some(parsed) = self.parsed.get(id) else {
            return Vec::new();
        };
        let mut out = BTreeSet::new();
        for link in &parsed.links {
            if let Some(resolved) = self.resolve(id, &link.target) {
                out.insert(resolved);
            }
        }
        out.into_iter().collect()
    }

    /// Ids of notes linking to `id`, sorted and de-duplicated.
    ///
    /// The first call after a mutation builds the full resolved adjacency
    /// once (each parsed link resolves exactly once) and caches it in a
    /// `RefCell`; later calls serve from the cache. `register`/`upsert`/
    /// `remove` invalidate it, so results are never stale.
    pub fn backlinks(&self, id: &NoteId) -> Vec<NoteId> {
        {
            let cache = self.backlinks_cache.borrow();
            if let Some(map) = &*cache {
                return map.get(id).cloned().unwrap_or_default();
            }
        } // borrow released before building (resolve() must not see it held)
        let built = self.build_backlinks();
        let result = built.get(id).cloned().unwrap_or_default();
        let mut cache = self.backlinks_cache.borrow_mut();
        *cache = Some(built);
        result
    }

    /// Full resolved adjacency: target id -> sorted, de-duplicated sources.
    /// Registered notes without a parsed note contribute no outgoing links.
    fn build_backlinks(&self) -> HashMap<NoteId, Vec<NoteId>> {
        let mut acc: HashMap<NoteId, BTreeSet<NoteId>> = HashMap::new();
        for src in &self.ids {
            let Some(parsed) = self.parsed.get(src) else {
                continue;
            };
            for link in &parsed.links {
                if let Some(target) = self.resolve(src, &link.target) {
                    acc.entry(target).or_default().insert(src.clone());
                }
            }
        }
        acc.into_iter()
            .map(|(target, sources)| (target, sources.into_iter().collect()))
            .collect()
    }

    /// Raw targets of `id` that resolve to `None` (embeds included),
    /// de-duplicated, in first-appearance order.
    pub fn unresolved(&self, id: &NoteId) -> Vec<String> {
        let Some(parsed) = self.parsed.get(id) else {
            return Vec::new();
        };
        let mut out: Vec<String> = Vec::new();
        for link in &parsed.links {
            if self.resolve(id, &link.target).is_none() && !out.contains(&link.target) {
                out.push(link.target.clone());
            }
        }
        out
    }

    /// `(tag, notes)` pairs sorted by (lowercased) tag; grouping is
    /// case-insensitive, display form from the first note in sorted-id order.
    /// Each note list is sorted and de-duplicated.
    ///
    /// The result is cached per index generation (invalidated by
    /// `register`/`upsert`/`remove`, like the backlinks/resolve
    /// caches) and cloned on each call, so repeated per-frame calls
    /// skip the rescan/re-lowercasing of every tag in the vault.
    pub fn all_tags(&self) -> Vec<(String, Vec<NoteId>)> {
        {
            let cache = self.tags_cache.borrow();
            if let Some(tags) = &*cache {
                return tags.clone();
            }
        } // borrow released before building (no cache access below)
        let built = self.build_all_tags();
        let result = built.clone();
        *self.tags_cache.borrow_mut() = Some(built);
        result
    }

    /// Uncached `all_tags` computation; see [`Index::all_tags`].
    fn build_all_tags(&self) -> Vec<(String, Vec<NoteId>)> {
        let mut by_lower: BTreeMap<String, (String, BTreeSet<NoteId>)> = BTreeMap::new();
        for id in &self.ids {
            let Some(parsed) = self.parsed.get(id) else {
                continue;
            };
            for tag in &parsed.tags {
                let display = tag.trim().trim_start_matches('#');
                let key = display.to_lowercase();
                if key.is_empty() {
                    continue;
                }
                by_lower
                    .entry(key)
                    .or_insert_with(|| (display.to_string(), BTreeSet::new()))
                    .1
                    .insert(id.clone());
            }
        }
        by_lower
            .into_values()
            .map(|(display, ids)| (display, ids.into_iter().collect()))
            .collect()
    }

    /// Notes carrying `tag` (case-insensitive, leading `#` optional),
    /// sorted and de-duplicated.
    pub fn notes_with_tag(&self, tag: &str) -> Vec<NoteId> {
        let wanted = normalize_tag_query(tag);
        if wanted.is_empty() {
            return Vec::new();
        }
        let mut out = BTreeSet::new();
        for (id, parsed) in &self.parsed {
            if parsed
                .tags
                .iter()
                .any(|t| normalize_tag_query(t) == wanted)
            {
                out.insert(id.clone());
            }
        }
        out.into_iter().collect()
    }
    /// Aggregate statistics over the whole index for a dashboard/stats
    /// panel. Built from the existing resolved adjacency: costs
    /// O(total links × resolve) (each note's links resolve once via
    /// [`Index::outgoing`], plus one [`Index::unresolved`] pass and one
    /// [`Index::all_tags`] pass), so call it when a panel opens, not per
    /// frame.
    ///
    /// Semantics:
    /// - `total_links` counts de-duplicated resolved outgoing edges per
    ///   note (exactly `outgoing(id).len()` summed; a self-link resolves to
    ///   the note itself and therefore counts, once).
    /// - `unresolved_links` sums `unresolved(id).len()`, i.e. distinct
    ///   unresolved raw targets per note.
    /// - `orphan_notes` (sorted by id) are notes with **no resolved edges
    ///   in either direction**: no resolved outgoing (self-links count as
    ///   outgoing, so a self-linked note is not an orphan) and no resolved
    ///   incoming. A note whose links all fail to resolve therefore *is*
    ///   an orphan by this definition.
    /// - `most_linked` counts distinct linking notes per target (the
    ///   note's own self-link counts as one source), only notes with at
    ///   least one backlink appear, capped at 10.
    /// - `most_tagged` counts notes per tag (case-insensitive grouping,
    ///   display form as in [`Index::all_tags`]), capped at 10.
    /// - Ties in both rankings: count descending, then id/tag ascending.
    pub fn stats(&self) -> VaultStats {
        let mut total_links = 0usize;
        let mut unresolved_links = 0usize;
        let mut has_resolved_outgoing: BTreeSet<NoteId> = BTreeSet::new();
        let mut has_resolved_incoming: BTreeSet<NoteId> = BTreeSet::new();
        let mut backlink_counts: BTreeMap<NoteId, usize> = BTreeMap::new();
        for id in &self.ids {
            // outgoing() de-duplicates per source, so each (source, target)
            // edge is counted exactly once here.
            let outgoing = self.outgoing(id);
            total_links += outgoing.len();
            if !outgoing.is_empty() {
                has_resolved_outgoing.insert(id.clone());
            }
            for target in &outgoing {
                has_resolved_incoming.insert(target.clone());
                *backlink_counts.entry(target.clone()).or_insert(0) += 1;
            }
            unresolved_links += self.unresolved(id).len();
        }
        // `self.ids` is a BTreeSet, so orphans come out sorted by id.
        let orphan_notes = self
            .ids
            .iter()
            .filter(|id| {
                !has_resolved_outgoing.contains(*id) && !has_resolved_incoming.contains(*id)
            })
            .cloned()
            .collect();
        let all_tags = self.all_tags();
        VaultStats {
            notes: self.ids.len(),
            total_links,
            unresolved_links,
            distinct_tags: all_tags.len(),
            orphan_notes,
            most_linked: rank_top(backlink_counts.into_iter().collect(), 10),
            most_tagged: rank_top(
                all_tags
                    .into_iter()
                    .map(|(tag, notes)| (tag, notes.len()))
                    .collect(),
                10,
            ),
        }
    }

    /// Top `n` notes by backlink count (distinct linking notes; a
    /// self-link counts the note itself as a source), count descending
    /// then id ascending. Only notes with at least one backlink appear.
    /// `n == 0` yields an empty vec without scanning. Cost is one
    /// `outgoing()` pass over the vault — see [`Index::stats`].
    pub fn top_linked(&self, n: usize) -> Vec<(NoteId, usize)> {
        if n == 0 {
            return Vec::new();
        }
        let mut backlink_counts: BTreeMap<NoteId, usize> = BTreeMap::new();
        for id in &self.ids {
            for target in self.outgoing(id) {
                *backlink_counts.entry(target).or_insert(0) += 1;
            }
        }
        rank_top(backlink_counts.into_iter().collect(), n)
    }

    /// Top `n` tags by number of notes carrying them (case-insensitive
    /// grouping, display form as in [`Index::all_tags`]), count
    /// descending then tag ascending. `n == 0` yields an empty vec.
    pub fn top_tagged(&self, n: usize) -> Vec<(String, usize)> {
        if n == 0 {
            return Vec::new();
        }
        rank_top(
            self.all_tags()
                .into_iter()
                .map(|(tag, notes)| (tag, notes.len()))
                .collect(),
            n,
        )
    }

}

/// Aggregate statistics over an [`Index`]; see [`Index::stats`] for the
/// exact semantics of each field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VaultStats {
    /// Registered note ids (including `register`-only notes with no parse).
    pub notes: usize,
    /// Resolved outgoing edges, de-duplicated per source note.
    pub total_links: usize,
    /// Sum over notes of distinct unresolved raw link targets.
    pub unresolved_links: usize,
    /// Distinct tags under case-insensitive grouping.
    pub distinct_tags: usize,
    /// Sorted ids with no resolved edges in either direction (a note
    /// linking only to missing targets counts as an orphan).
    pub orphan_notes: Vec<NoteId>,
    /// Top notes by backlink count (desc, tie id asc), capped at 10 by
    /// [`Index::stats`]; zero-backlink notes are excluded.
    pub most_linked: Vec<(NoteId, usize)>,
    /// Top tags by note count (desc, tie tag asc), capped at 10 by
    /// [`Index::stats`].
    pub most_tagged: Vec<(String, usize)>,
}

/// Sort `(key, count)` pairs by count descending, then key ascending,
/// and truncate to `n`.
fn rank_top<T: Ord>(mut counts: Vec<(T, usize)>, n: usize) -> Vec<(T, usize)> {
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    counts.truncate(n);
    counts
}

// ---------------------------------------------------------------------------
// Unlinked mentions
// ---------------------------------------------------------------------------

/// Find notes that mention `target` by title/stem in plain text without
/// linking to it (Obsidian-style unlinked mentions, for a backlinks panel
/// second section). Pure helper: it adds no state to [`Index`] and keeps
/// no texts itself — the caller supplies the note texts it already holds
/// (e.g. retained at reindex time).
///
/// # Needles
///
/// Derived from `target` (a [`NoteId`] such as `"Projects/Rustanium.md"`):
///
/// * the **path needle**: `target` without a trailing `.md` (any case),
///   e.g. `"Projects/Rustanium"`;
/// * the **stem needle**: the basename of that path, e.g. `"Rustanium"`.
///   If the stem is empty (target `""`, `".md"`, `"folder/"`, …) the
///   result is `vec![]`.
///
/// Matching is case-insensitive (Unicode `to_lowercase` on both needles
/// and searched text; not full case folding, so e.g. `ß` does not fold
/// to `ss`).
///
/// # Boundaries (deliberate asymmetry)
///
/// * The **stem** needle requires word-ish boundaries: the character
///   immediately before and after the occurrence (if any) must not be
///   alphanumeric (Unicode `char::is_alphanumeric`) and must not be
///   `_`. So `"my Rustanium,"` matches but `"Rustaniumx"`, `"xRustanium"`
///   and `"_Rustanium"` do not — this guards against the many false
///   positives a bare stem substring would produce.
/// * The **path** needle (only considered when it differs from the stem,
///   i.e. the target is in a folder) matches as a plain substring with
///   **no** boundary rule. Rationale: a slash-containing path is far
///   more distinctive than a bare stem, and real mentions often abut
///   punctuation that is hard to enumerate. The accepted cost: embedded
///   occurrences such as `"xProjects/Rustanium"` and
///   `"Projects/Rustaniumx"` also count (pinned by tests). For a
///   root-level target the path equals the stem, so only the bounded
///   stem rule applies — otherwise the exemption would readmit exactly
///   the false positives the boundary rule exists to stop.
///
/// # Exclusions and searched regions
///
/// * The target note itself (exact `id == target` string equality) is
///   never reported.
/// * Notes already in `index.backlinks(target)` (resolved links, computed
///   once for the whole call) are excluded: they are linked, not
///   unlinked, even if they also mention the title in plain text.
///   Exclusion follows *resolved* backlinks only — wikilink syntax is
///   not parsed out of the searched text, so an *unresolved* attempted
///   link (`[[Rustanium]]` that the index cannot resolve, e.g. an
///   ambiguous stem) still counts as a mention via the plain-text rules.
/// * Search skips, mirroring [`parse_note`]'s regions: the frontmatter
///   block (via the same `split_frontmatter`; unterminated frontmatter is
///   searched as body, as there too), fenced code blocks (a
///   fence-delimiter line toggles; an unclosed fence excludes the rest),
///   and same-line inline code spans (backtick
///   runs closed by a run of the same length via `find_code_close`; an
///   unmatched run makes the rest of the line code). The fence tracking
///   is replicated minimally here because `parse_note`'s scanner is
///   line-based and collects links/tags rather than probing substrings.
/// * Mentions inside headings **count** (no heading exclusion — keep
///   simple, per design).
///
/// # Result and cost
///
/// Sorted by id, de-duplicated (including duplicate ids in the input).
/// Cost is `O(total searched text)` per call plus one (cached, after
/// first build) `Index::backlinks` — callers should invoke this on
/// selection change only, not per frame/keystroke.
///
/// # Extension point (aliases — not implemented)
///
/// When/if the index gains note aliases (`Index::aliases_of` /
/// `ParsedNote` alias data), extend the needle set with each alias of
/// `target`, applying the stem boundary rule to aliases. This function
/// deliberately does **not** reference any alias API, so it compiles
/// against an index without one; the signature need not change.
pub fn find_unlinked_mentions(
    target: &NoteId,
    notes: &[(NoteId, String)],
    index: &Index,
) -> Vec<NoteId> {
    let path = strip_md_suffix(target.trim());
    let stem = basename_of(path);
    if stem.is_empty() {
        return Vec::new();
    }
    let stem_lower = stem.to_lowercase();
    // Path needle only when it differs from the stem (folder target);
    // see the boundary asymmetry documented above.
    let path_lower: Option<String> = if path != stem {
        Some(path.to_lowercase())
    } else {
        None
    };
    let linked: BTreeSet<NoteId> = index.backlinks(target).into_iter().collect();
    let mut found: BTreeSet<NoteId> = BTreeSet::new();
    for (id, text) in notes {
        if id == target || linked.contains(id) {
            continue;
        }
        if text_mentions_target(text, path_lower.as_deref(), &stem_lower) {
            found.insert(id.clone());
        }
    }
    found.into_iter().collect()
}

/// Whether `text` mentions the target outside frontmatter, fenced code
/// and inline code (see [`find_unlinked_mentions`] for the full rules).
fn text_mentions_target(text: &str, path_lower: Option<&str>, stem_lower: &str) -> bool {
    let (_tags, _aliases, _word_goal, body, _offset) = split_frontmatter(text);
    let mut in_fence = false;
    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if line_mentions_target(line, path_lower, stem_lower) {
            return true;
        }
    }
    false
}

/// Search one line's plain (non-inline-code) segments for a mention.
fn line_mentions_target(line: &str, path_lower: Option<&str>, stem_lower: &str) -> bool {
    let mut plain_start = 0usize;
    let mut i = 0usize;
    while i < line.len() {
        let rest = &line[i..];
        let ch = rest.chars().next().unwrap();
        if ch == '`' {
            let run = rest.chars().take_while(|&c| c == '`').count();
            if segment_mentions_target(&line[plain_start..i], path_lower, stem_lower) {
                return true;
            }
            match find_code_close(&rest[run..], run) {
                Some(close) => {
                    i += run + close + run;
                    plain_start = i;
                }
                // Unmatched backtick run: rest of the line is code (and
                // the preceding plain segment already tested negative).
                None => return false,
            }
            continue;
        }
        i += ch.len_utf8();
    }
    segment_mentions_target(&line[plain_start..], path_lower, stem_lower)
}

/// Search one plain segment: path needle as substring, stem needle with
/// word-ish boundaries. Boundary checks run on the lowercased segment;
/// case folding does not move a char across the alphanumeric/`_`
/// classes for practical purposes.
fn segment_mentions_target(segment: &str, path_lower: Option<&str>, stem_lower: &str) -> bool {
    if segment.is_empty() {
        return false;
    }
    let lower = segment.to_lowercase();
    if let Some(path) = path_lower {
        if lower.contains(path) {
            return true;
        }
    }
    for (idx, _) in lower.match_indices(stem_lower) {
        let before_ok = lower[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_');
        let after_start = idx + stem_lower.len();
        let after_ok = lower[after_start..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_');
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod unlinked_mentions_tests {
    use super::*;

    fn run(target: &str, notes: &[(&str, &str)], index: &Index) -> Vec<NoteId> {
        let owned: Vec<(NoteId, String)> = notes
            .iter()
            .map(|(id, text)| (id.to_string(), text.to_string()))
            .collect();
        find_unlinked_mentions(&target.to_string(), &owned, index)
    }

    fn mentions(target: &str, notes: &[(&str, &str)]) -> Vec<NoteId> {
        run(target, notes, &Index::default())
    }

    #[test]
    fn stem_requires_word_boundaries() {
        let notes = [
            ("a.md", "Rustaniumx is longer"),
            ("b.md", "my Rustanium, ok"),
            ("c.md", "xRustanium"),
            ("d.md", "_Rustanium"),
            ("e.md", "Rustanium_"),
            ("f.md", "(Rustanium)"),
        ];
        assert_eq!(
            mentions("Rustanium.md", &notes),
            vec!["b.md".to_string(), "f.md".to_string()]
        );
    }

    #[test]
    fn matching_is_case_insensitive() {
        let notes = [
            ("a.md", "see rustanium here"),
            ("b.md", "RUSTANIUM"),
            ("c.md", "RuStAnIuM."),
        ];
        assert_eq!(
            mentions("Rustanium.md", &notes),
            vec![
                "a.md".to_string(),
                "b.md".to_string(),
                "c.md".to_string()
            ]
        );
    }

    #[test]
    fn path_needle_matches_without_boundary_rule() {
        // Documented asymmetry: the slash path is a plain substring.
        // "xProjects/Rustanium" and "Projects/Rustaniumx" count via the
        // path needle even though the stem there fails its boundaries.
        let notes = [
            ("a.md", "the Projects/Rustanium guide"),
            ("b.md", "xProjects/Rustanium"),
            ("c.md", "Projects/Rustaniumx"),
            ("d.md", "Projects/Other"),
        ];
        assert_eq!(
            mentions("Projects/Rustanium.md", &notes),
            vec![
                "a.md".to_string(),
                "b.md".to_string(),
                "c.md".to_string()
            ]
        );
    }

    #[test]
    fn fenced_code_is_excluded() {
        let notes = [
            ("a.md", "```\nRustanium\n```\n"),
            ("b.md", "~~~\nRustanium\n~~~\n"),
            ("c.md", "```\nRustanium\n```\nRustanium after the fence"),
            ("d.md", "```\nnever closed\nRustanium"),
        ];
        assert_eq!(mentions("Rustanium.md", &notes), vec!["c.md".to_string()]);
    }

    #[test]
    fn inline_code_is_excluded() {
        let notes = [
            ("a.md", "use `Rustanium` here"),
            ("b.md", "use `code` then Rustanium"),
            ("c.md", "an unmatched `Rustanium to end of line"),
        ];
        assert_eq!(mentions("Rustanium.md", &notes), vec!["b.md".to_string()]);
    }

    #[test]
    fn linked_notes_are_excluded() {
        let mut idx = Index::default();
        idx.register(&"Rustanium.md".to_string());
        idx.upsert(
            &"linked.md".to_string(),
            &parse_note("[[Rustanium]]"),
        );
        let notes = [
            ("linked.md", "[[Rustanium]] and Rustanium in plain text"),
            ("plain.md", "Rustanium in plain text"),
            ("none.md", "nothing relevant"),
        ];
        assert_eq!(
            run("Rustanium.md", &notes, &idx),
            vec!["plain.md".to_string()]
        );
    }

    #[test]
    fn self_is_excluded_and_headings_count() {
        let notes = [
            ("Rustanium.md", "# Rustanium\nself mention"),
            ("other.md", "# Rustanium\nheading mention counts"),
        ];
        assert_eq!(
            mentions("Rustanium.md", &notes),
            vec!["other.md".to_string()]
        );
    }

    #[test]
    fn frontmatter_is_excluded() {
        let notes = [
            ("a.md", "---\ntitle: Rustanium\n---\nplain body"),
            ("b.md", "---\ntitle: Other\n---\nbody mentions Rustanium"),
        ];
        assert_eq!(mentions("Rustanium.md", &notes), vec!["b.md".to_string()]);
    }

    #[test]
    fn result_is_sorted_and_deduped() {
        let notes = [
            ("z.md", "Rustanium"),
            ("a.md", "no mention"),
            ("z.md", "Rustanium again"),
            ("m.md", "rustanium"),
        ];
        assert_eq!(
            mentions("Rustanium.md", &notes),
            vec!["m.md".to_string(), "z.md".to_string()]
        );
    }

    #[test]
    fn empty_notes_and_empty_stem_yield_nothing() {
        assert!(mentions("Rustanium.md", &[]).is_empty());
        let notes = [("a.md", "Rustanium")];
        assert!(mentions(".md", &notes).is_empty());
        assert!(mentions("", &notes).is_empty());
        assert!(mentions("folder/", &notes).is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(target: &str) -> RawLink {
        RawLink {
            target: target.to_string(),
            alias: None,
            heading: None,
            embed: false,
        }
    }

    #[test]
    fn wikilink_alias_heading_embed() {
        let p = parse_note("[[Target]] [[Target|Alias]] [[Target#Head]] [[Target#Head|Alias]] ![[image.png]] ![[note]]");
        assert_eq!(
            p.links,
            vec![
                link("Target"),
                RawLink { target: "Target".into(), alias: Some("Alias".into()), heading: None, embed: false },
                RawLink { target: "Target".into(), alias: None, heading: Some("Head".into()), embed: false },
                RawLink { target: "Target".into(), alias: Some("Alias".into()), heading: Some("Head".into()), embed: false },
                RawLink { target: "image.png".into(), alias: None, heading: None, embed: true },
                RawLink { target: "note".into(), alias: None, heading: None, embed: true },
            ]
        );
    }

    #[test]
    fn markdown_links_note_only() {
        let p = parse_note("[Local](folder/note.md) [Noext](folder/other) [Frag](a.md#Sec) [Web](https://example.com/x.md) [Mail](mailto:a@b.c) [Img](pic.png) [Anchor](#Sec)");
        assert_eq!(
            p.links,
            vec![
                RawLink { target: "folder/note.md".into(), alias: Some("Local".into()), heading: None, embed: false },
                RawLink { target: "folder/other".into(), alias: Some("Noext".into()), heading: None, embed: false },
                RawLink { target: "a.md".into(), alias: Some("Frag".into()), heading: Some("Sec".into()), embed: false },
            ]
        );
    }

    #[test]
    fn code_fence_and_inline_code_excluded() {
        let text = "[[Kept]] `#notatag [[Nope]]`\n```\n# Not A Heading\n[[Fenced]] #fenced\n```\n# Real Heading\nAfter [[AlsoKept]] #real?\n";
        let p = parse_note(text);
        assert_eq!(p.headings, vec!["Real Heading".to_string()]);
        let targets: Vec<&str> = p.links.iter().map(|l| l.target.as_str()).collect();
        assert_eq!(targets, vec!["Kept", "AlsoKept"]);
        assert_eq!(p.tags, vec!["real"]);
    }

    #[test]
    fn tag_vs_heading_disambiguation() {
        let p = parse_note("#tagone\n# Heading One\n## Heading Two ##\n####### Not A Heading\ntext #nested/tag and #TagOne dup\n#123 numeric\n#_UNDER_score\n");
        assert_eq!(p.headings, vec!["Heading One", "Heading Two"]);
        // case-insensitive dedup keeps first form "tagone"
        assert_eq!(p.tags, vec!["tagone", "nested/tag", "_UNDER_score"]);
    }

    // -- heading_infos (Wave 3 prep) ----------------------------------------

    fn hi(title: &str, line_no: usize, level: u8) -> HeadingInfo {
        HeadingInfo {
            title: title.to_string(),
            line_no,
            level,
        }
    }

    fn assert_heading_invariant(p: &ParsedNote) {
        let titles: Vec<&str> = p.heading_infos.iter().map(|h| h.title.as_str()).collect();
        let headings: Vec<&str> = p.headings.iter().map(|h| h.as_str()).collect();
        assert_eq!(titles, headings, "heading_infos titles must equal headings in order");
    }

    #[test]
    fn heading_infos_order_titles_levels_and_lines() {
        let p = parse_note("# Title\nintro\n## Section One ##\ntext\n### Sub Section\n###### Deep\n");
        assert_eq!(p.headings, vec!["Title", "Section One", "Sub Section", "Deep"]);
        assert_eq!(
            p.heading_infos,
            vec![
                hi("Title", 1, 1),
                hi("Section One", 3, 2),
                hi("Sub Section", 5, 3),
                hi("Deep", 6, 6),
            ]
        );
        assert_heading_invariant(&p);
    }

    #[test]
    fn heading_infos_skip_fenced_heading_like_lines() {
        let p = parse_note("# Before\n```\n# Not A Heading\n## Also Not\n```\n## After\n");
        assert_eq!(p.headings, vec!["Before", "After"]);
        assert_eq!(p.heading_infos, vec![hi("Before", 1, 1), hi("After", 6, 2)]);
        assert_heading_invariant(&p);
    }

    #[test]
    fn heading_infos_skip_empty_headings() {
        let p = parse_note("# \n##\n## \n## Real\n#\n");
        assert_eq!(p.headings, vec!["Real"]);
        assert_eq!(p.heading_infos, vec![hi("Real", 4, 2)]);
        assert_heading_invariant(&p);
    }

    #[test]
    fn heading_infos_crlf_line_numbers() {
        let p = parse_note("# One\r\nbody\r\n## Two\r\n\r\n### Three\r\n");
        assert_eq!(p.headings, vec!["One", "Two", "Three"]);
        assert_eq!(
            p.heading_infos,
            vec![hi("One", 1, 1), hi("Two", 3, 2), hi("Three", 5, 3)]
        );
        assert_heading_invariant(&p);
    }

    #[test]
    fn heading_infos_unicode_titles_preserved() {
        let p = parse_note("# Über café — Título ✓\n## 中文标题 テスト\n");
        assert_eq!(p.headings, vec!["Über café — Título ✓", "中文标题 テスト"]);
        assert_eq!(
            p.heading_infos,
            vec![hi("Über café — Título ✓", 1, 1), hi("中文标题 テスト", 2, 2)]
        );
        assert_heading_invariant(&p);
    }

    #[test]
    fn heading_infos_line_numbers_count_frontmatter() {
        let p = parse_note("---\ntags: [x]\n# Not A Heading\n---\n# Body Heading\n");
        assert_eq!(p.headings, vec!["Body Heading"]);
        assert_eq!(p.heading_infos, vec![hi("Body Heading", 5, 1)]);
        assert_heading_invariant(&p);
    }

    #[test]
    fn cjk_tag() {
        let p = parse_note("正文 #中文标签 结束");
        assert_eq!(p.tags, vec!["中文标签"]);
    }

    #[test]
    fn frontmatter_inline_and_dash_tags() {
        let inline = parse_note("---\ntitle: Hi\ntags: [Rust, notes]\ndraft: true\n---\n# Body\n");
        assert_eq!(inline.tags, vec!["Rust", "notes"]);
        assert_eq!(inline.headings, vec!["Body"]);

        let dash = parse_note("---\ntags:\n  - alpha\n  - Beta\ncreated: 2026-01-01\n  - not-a-tag\n---\nBody #alpha #gamma\n");
        // frontmatter first, body tag #alpha deduped, "- not-a-tag" after a
        // new top-level key is not part of the list.
        assert_eq!(dash.tags, vec!["alpha", "Beta", "gamma"]);
    }

    #[test]
    fn split_frontmatter_first_line_gate_preserves_bodies() {
        // No frontmatter: whole text is the body, offset 0.
        let (tags, aliases, goal, body, offset) = split_frontmatter("# Hi\nbody\n");
        assert!(tags.is_empty() && aliases.is_empty() && goal.is_none());
        assert_eq!((body, offset), ("# Hi\nbody\n", 0));
        // BOM is stripped before the gate, with or without a block.
        let (_t, _a, _g, body, offset) = split_frontmatter("\u{feff}# Hi\n");
        assert_eq!((body, offset), ("# Hi\n", 0));
        let (tags, _a, _g, body, offset) = split_frontmatter("\u{feff}---\ntags: [x]\n---\nBody\n");
        assert_eq!(tags, vec!["x".to_string()]);
        assert_eq!((body, offset), ("Body\n", 3));
        // CRLF first line still opens a block.
        let (tags, _a, _g, body, offset) = split_frontmatter("---\r\ntags: [y]\r\n---\r\nBody\r\n");
        assert_eq!(tags, vec!["y".to_string()]);
        assert_eq!((body, offset), ("Body\r\n", 3));
        // Unterminated block and a longer dash line are body text.
        let (tags, _a, _g, body, offset) = split_frontmatter("---\ntags: [x]\nBody\n");
        assert!(tags.is_empty());
        assert_eq!((body, offset), ("---\ntags: [x]\nBody\n", 0));
        let (_t, _a, _g, body, offset) = split_frontmatter("----\ntags: [x]\n---\nBody\n");
        assert_eq!((body, offset), ("----\ntags: [x]\n---\nBody\n", 0));
        let (_t, _a, _g, body, offset) = split_frontmatter("");
        assert_eq!((body, offset), ("", 0));
    }

    fn three_note_index() -> Index {
        let mut idx = Index::default();
        idx.upsert(
            &"a.md".to_string(),
            &parse_note("[[b]] [[folder/c#Sec|Cee]] #Rust"),
        );
        idx.upsert(&"folder/b.md".to_string(), &parse_note("[[a]] #rust"));
        idx.upsert(
            &"folder/c.md".to_string(),
            &parse_note("[[b]] #notes"),
        );
        idx
    }

    #[test]
    fn index_outgoing_and_backlinks() {
        let idx = three_note_index();
        assert_eq!(idx.note_ids(), vec!["a.md", "folder/b.md", "folder/c.md"]);
        assert!(idx.contains(&"a.md".to_string()));
        assert_eq!(
            idx.outgoing(&"a.md".to_string()),
            vec!["folder/b.md", "folder/c.md"]
        );
        assert_eq!(
            idx.backlinks(&"folder/b.md".to_string()),
            vec!["a.md", "folder/c.md"]
        );
        assert_eq!(idx.backlinks(&"a.md".to_string()), vec!["folder/b.md"]);
        assert!(idx.outgoing(&"missing.md".to_string()).is_empty());
    }

    #[test]
    fn upsert_replaces_stale_links() {
        let mut idx = three_note_index();
        idx.upsert(&"a.md".to_string(), &parse_note("no links here"));
        assert!(idx.outgoing(&"a.md".to_string()).is_empty());
        assert_eq!(
            idx.backlinks(&"folder/b.md".to_string()),
            vec!["folder/c.md"],
            "stale backlink from a.md must be gone"
        );
    }

    #[test]
    fn remove_cleans_backlinks() {
        let mut idx = three_note_index();
        idx.remove(&"folder/c.md".to_string());
        assert!(!idx.contains(&"folder/c.md".to_string()));
        assert_eq!(idx.outgoing(&"a.md".to_string()), vec!["folder/b.md"]);
        assert_eq!(idx.backlinks(&"folder/b.md".to_string()), vec!["a.md"]);
        assert_eq!(idx.unresolved(&"a.md".to_string()), vec!["folder/c"]);
    }

    #[test]
    fn resolve_path_basename_suffix_ambiguous() {
        let mut idx = Index::default();
        for id in ["a/note.md", "b/note.md", "unique.md"] {
            idx.register(&id.to_string());
        }
        let from = "unique.md".to_string();
        // by exact path, .md optional, heading ignored
        assert_eq!(idx.resolve(&from, "a/note"), Some("a/note.md".to_string()));
        assert_eq!(idx.resolve(&from, "a/note.md"), Some("a/note.md".to_string()));
        assert_eq!(idx.resolve(&from, "b/note#Head"), Some("b/note.md".to_string()));
        // by unique basename, .md optional
        assert_eq!(idx.resolve(&from, "unique"), Some("unique.md".to_string()));
        assert_eq!(idx.resolve(&from, "unique.md"), Some("unique.md".to_string()));
        // ambiguous basename and unknown -> None
        assert_eq!(idx.resolve(&from, "note"), None);
        assert_eq!(idx.resolve(&from, "note.md"), None);
        assert_eq!(idx.resolve(&from, "ghost"), None);
    }

    #[test]
    fn resolve_exact_duplicate_modulo_md_is_ambiguous() {
        // "a" and "a.md" normalise to the same exact key: the old
        // scan returned None at the exact step without falling
        // through to basename or alias, and the maps must match.
        let mut idx = Index::default();
        idx.register(&"a".to_string());
        idx.register(&"a.md".to_string());
        idx.upsert(
            &"aliaser.md".to_string(),
            &parse_note("---\naliases: [a]\n---\nBody\n"),
        );
        let from = "aliaser.md".to_string();
        assert_eq!(idx.resolve(&from, "a"), None);
        assert_eq!(idx.resolve(&from, "a.md"), None);
    }

    #[test]
    fn resolve_maps_invalidate_on_register_and_remove() {
        // A cached unique basename must turn ambiguous when a second
        // claimant registers, and unique again when it is removed;
        // the "/./" alias form exercises the second normalisation.
        let mut idx = Index::default();
        idx.upsert(
            &"projects/app.md".to_string(),
            &parse_note("---\naliases: [Rusty]\n---\nBody\n"),
        );
        idx.register(&"a/note.md".to_string());
        let from = "projects/app.md".to_string();
        assert_eq!(idx.resolve(&from, "note"), Some("a/note.md".to_string()));
        assert_eq!(
            idx.resolve(&from, "/./rusty"),
            Some("projects/app.md".to_string())
        );
        idx.register(&"b/note.md".to_string());
        assert_eq!(idx.resolve(&from, "note"), None);
        idx.remove(&"b/note.md".to_string());
        assert_eq!(idx.resolve(&from, "note"), Some("a/note.md".to_string()));
    }

    #[test]
    fn all_tags_cache_invalidated_on_upsert_and_remove() {
        let mut idx = Index::default();
        idx.upsert(&"a.md".to_string(), &parse_note("#one"));
        assert_eq!(
            idx.all_tags(),
            vec![("one".to_string(), vec!["a.md".to_string()])]
        );
        // Second call serves the cached generation unchanged.
        assert_eq!(idx.all_tags().len(), 1);
        idx.upsert(&"b.md".to_string(), &parse_note("#two"));
        assert_eq!(
            idx.all_tags(),
            vec![
                ("one".to_string(), vec!["a.md".to_string()]),
                ("two".to_string(), vec!["b.md".to_string()]),
            ]
        );
        idx.remove(&"a.md".to_string());
        assert_eq!(
            idx.all_tags(),
            vec![("two".to_string(), vec!["b.md".to_string()])]
        );
    }

    #[test]
    fn upsert_owned_registers_and_replaces() {
        let mut idx = Index::default();
        idx.upsert_owned("a.md".to_string(), parse_note("[[b]] #x"));
        idx.register(&"b.md".to_string());
        assert!(idx.contains(&"a.md".to_string()));
        assert_eq!(idx.outgoing(&"a.md".to_string()), vec!["b.md".to_string()]);
        idx.upsert_owned("a.md".to_string(), parse_note("#y"));
        assert!(idx.outgoing(&"a.md".to_string()).is_empty());
        assert_eq!(
            idx.all_tags(),
            vec![("y".to_string(), vec!["a.md".to_string()])]
        );
    }

    #[test]
    fn unresolved_listing() {
        let mut idx = Index::default();
        idx.upsert(
            &"a.md".to_string(),
            &parse_note("[[b]] [[ghost]] [[ghost]] [[also/missing]]"),
        );
        idx.register(&"b.md".to_string());
        assert_eq!(idx.unresolved(&"a.md".to_string()), vec!["ghost", "also/missing"]);
        assert!(idx.unresolved(&"b.md".to_string()).is_empty());
        assert!(idx.unresolved(&"missing.md".to_string()).is_empty());
    }

    #[test]
    fn unicode_ids_and_frontmatter_keys_do_not_panic() {
        // Byte offsets 5 / len-3 land inside multibyte chars here.
        let p = parse_note("---\néééx: 1\ntags: [ok]\n---\nbody\n");
        assert_eq!(p.tags, vec!["ok"]);

        let mut idx = Index::default();
        idx.register(&"café/aéé.md".to_string());
        let from = "café/aéé.md".to_string();
        assert_eq!(
            idx.resolve(&from, "café/aéé|Alias"),
            Some("café/aéé.md".to_string())
        );
        assert_eq!(idx.resolve(&from, "aéé"), Some("café/aéé.md".to_string()));
    }

    #[test]
    fn tags_index_case_insensitive() {
        let idx = three_note_index();
        assert_eq!(
            idx.notes_with_tag("RUST"),
            vec!["a.md", "folder/b.md"]
        );
        assert_eq!(idx.notes_with_tag("#rust"), vec!["a.md", "folder/b.md"]);
        let all = idx.all_tags();
        assert_eq!(
            all,
            vec![
                ("notes".to_string(), vec!["folder/c.md".to_string()]),
                (
                    "Rust".to_string(),
                    vec!["a.md".to_string(), "folder/b.md".to_string()]
                ),
            ]
        );
    }

    // -- rewrite_links (Wave 2B) -------------------------------------------

    #[test]
    fn rewrite_path_wikilink() {
        let old_id = "folder/old.md".to_string();
        let new_id = "folder/new.md".to_string();
        assert_eq!(
            rewrite_links(
                "See [[folder/old]] and [[folder/old.md]] plus [[other]]",
                &old_id,
                &new_id
            ),
            "See [[folder/new]] and [[folder/new]] plus [[other]]"
        );
    }

    #[test]
    fn rewrite_stem_wikilink_alias_and_heading_preserved() {
        let old_id = "folder/old.md".to_string();
        let new_id = "folder/new.md".to_string();
        assert_eq!(
            rewrite_links(
                "[[old]] [[old|Alias]] [[old#Sec|Alias]] [[#Self]] [[ old | Spaced Alias ]]",
                &old_id,
                &new_id
            ),
            "[[new]] [[new|Alias]] [[new#Sec|Alias]] [[#Self]] [[ new | Spaced Alias ]]"
        );
    }

    #[test]
    fn rewrite_embed_preserved() {
        let old_id = "folder/old.md".to_string();
        let new_id = "folder/new.md".to_string();
        assert_eq!(
            rewrite_links("![[folder/old]] ![[old#H]]", &old_id, &new_id),
            "![[folder/new]] ![[new#H]]"
        );
    }

    #[test]
    fn rewrite_markdown_link_md_suffix_preserved() {
        let old_id = "folder/old.md".to_string();
        let new_id = "folder/new.md".to_string();
        assert_eq!(
            rewrite_links(
                "[Text](folder/old.md) [Text](folder/old.md#Sec) [Text](old.md) [Text](folder/old) [Web](https://example.com/folder/old.md)",
                &old_id,
                &new_id
            ),
            "[Text](folder/new.md) [Text](folder/new.md#Sec) [Text](new.md) [Text](folder/new) [Web](https://example.com/folder/old.md)"
        );
    }

    #[test]
    fn rewrite_nonmatching_untouched() {
        let old_id = "folder/old.md".to_string();
        let new_id = "folder/new.md".to_string();
        let text = "[[other]] [[folder/other]] [x](other.md) plain old [[oldish]] [[#H]]";
        assert_eq!(rewrite_links(text, &old_id, &new_id), text);
        // Substring-gate fast path: neither the old path nor its stem
        // appears anywhere, so the text returns byte-identical without
        // the per-line rewrite.
        let absent = "[[other]] [x](other.md) plain prose";
        assert_eq!(rewrite_links(absent, &old_id, &new_id), absent);
        // An uppercase `.MD` target still contains the old path prefix
        // (gate passes) and rewrites with the suffix casing preserved.
        assert_eq!(
            rewrite_links("[x](folder/old.MD)", &old_id, &new_id),
            "[x](folder/new.MD)"
        );
    }

    #[test]
    fn rewrite_skips_fence_and_inline_code() {
        let old_id = "folder/old.md".to_string();
        let new_id = "folder/new.md".to_string();
        let text = "[[folder/old]] `[[folder/old]]`\n```\n[[folder/old]] [x](folder/old.md)\n```\n[[folder/old]]";
        let expected = "[[folder/new]] `[[folder/old]]`\n```\n[[folder/old]] [x](folder/old.md)\n```\n[[folder/new]]";
        assert_eq!(rewrite_links(text, &old_id, &new_id), expected);
    }

    #[test]
    fn rewrite_rename_to_different_folder() {
        let old_id = "a/old.md".to_string();
        let new_id = "b/new.md".to_string();
        // Path form takes the new path; stem form takes only the new stem.
        assert_eq!(
            rewrite_links(
                "[[a/old]] [[old]] [t](a/old.md) [t](old.md) [t](a/old) [t](old)",
                &old_id,
                &new_id
            ),
            "[[b/new]] [[new]] [t](b/new.md) [t](new.md) [t](b/new) [t](new)"
        );
    }

    // -- backlinks cache (Wave 2B) ------------------------------------------

    #[test]
    fn backlinks_cache_invalidated_on_upsert() {
        let mut idx = Index::default();
        idx.upsert(&"a.md".to_string(), &parse_note("[[b]]"));
        idx.upsert(&"b.md".to_string(), &parse_note(""));
        idx.upsert(&"c.md".to_string(), &parse_note(""));
        assert_eq!(idx.backlinks(&"b.md".to_string()), vec!["a.md".to_string()]);
        // Second call is served from the cache built above.
        assert_eq!(idx.backlinks(&"b.md".to_string()), vec!["a.md".to_string()]);
        // Upsert must invalidate without any manual cache handling.
        idx.upsert(&"a.md".to_string(), &parse_note("[[c]]"));
        assert!(idx.backlinks(&"b.md".to_string()).is_empty());
        assert_eq!(idx.backlinks(&"c.md".to_string()), vec!["a.md".to_string()]);
    }

    #[test]
    fn backlinks_cache_invalidated_on_register() {
        let mut idx = Index::default();
        idx.upsert(&"a.md".to_string(), &parse_note("[[b]]"));
        // `b` is not registered yet, so the link does not resolve (cache built).
        assert!(idx.backlinks(&"b.md".to_string()).is_empty());
        idx.register(&"b.md".to_string());
        assert_eq!(idx.backlinks(&"b.md".to_string()), vec!["a.md".to_string()]);
    }

    // -- aliases -------------------------------------------------------------

    #[test]
    fn frontmatter_aliases_inline_dash_and_plain_forms() {
        // Inline bracket list (aliases may contain spaces); tags still parsed.
        let p = parse_note(
            "---\naliases: [Rustanium App, Rusty]\ntags: [project]\n---\n# Body #live\n",
        );
        assert_eq!(p.aliases, vec!["Rustanium App", "Rusty"]);
        assert_eq!(p.tags, vec!["project", "live"]);
        // Heading titles keep trailing "#tag" text (existing parse_heading
        // semantics; only a closing ATX hash sequence is stripped).
        assert_eq!(p.headings, vec!["Body #live"]);

        // Dash list: whole rest of line per item; next top-level key ends it.
        let d = parse_note(
            "---\ntags: [project]\naliases:\n  - Rusty\n  - The App\ncreated: 2026-01-01\n  - not-an-alias\n---\nBody\n",
        );
        assert_eq!(d.aliases, vec!["Rusty", "The App"]);
        assert_eq!(d.tags, vec!["project"]);

        // Plain comma list and plain scalar (single alias with spaces).
        let c = parse_note("---\naliases: Rusty, The App\n---\nBody\n");
        assert_eq!(c.aliases, vec!["Rusty", "The App"]);
        let s = parse_note("---\naliases: Rustanium App\n---\nBody\n");
        assert_eq!(s.aliases, vec!["Rustanium App"]);

        // Quoted aliases are unquoted; case-insensitive dedup keeps first.
        let q = parse_note("---\naliases: [\"Rusty\", 'rusty', Rusty]\n---\nBody\n");
        assert_eq!(q.aliases, vec!["Rusty"]);
    }

    #[test]
    fn frontmatter_singular_alias_key_supported() {
        let p = parse_note("---\nalias: [Rusty]\n---\nBody\n");
        assert_eq!(p.aliases, vec!["Rusty"]);
        let d = parse_note("---\nalias:\n  - Solo\n---\nBody\n");
        assert_eq!(d.aliases, vec!["Solo"]);
    }

    #[test]
    fn resolve_by_alias_and_backlinks() {
        let mut idx = Index::default();
        idx.upsert(
            &"projects/app.md".to_string(),
            &parse_note("---\naliases: [Rustanium App, Rusty]\n---\n# App\n"),
        );
        idx.upsert(
            &"home.md".to_string(),
            &parse_note("[[Rusty]] [[Rustanium App]] [[missing]]"),
        );
        let from = "home.md".to_string();
        assert_eq!(idx.resolve(&from, "Rusty"), Some("projects/app.md".to_string()));
        assert_eq!(
            idx.resolve(&from, "Rustanium App#Head"),
            Some("projects/app.md".to_string())
        );
        // Alias links participate in outgoing/backlinks like path links.
        assert_eq!(idx.outgoing(&from), vec!["projects/app.md"]);
        assert_eq!(
            idx.backlinks(&"projects/app.md".to_string()),
            vec!["home.md"]
        );
        assert_eq!(idx.unresolved(&from), vec!["missing"]);
    }

    #[test]
    fn alias_matching_is_case_insensitive() {
        let mut idx = Index::default();
        idx.upsert(
            &"projects/app.md".to_string(),
            &parse_note("---\naliases: [Rusty]\n---\nBody\n"),
        );
        let from = "projects/app.md".to_string();
        assert_eq!(idx.resolve(&from, "rusty"), Some("projects/app.md".to_string()));
        assert_eq!(idx.resolve(&from, "RUSTY"), Some("projects/app.md".to_string()));
        assert_eq!(idx.notes_by_alias("RuStY"), vec!["projects/app.md"]);
        // Path/basename matching stays case-sensitive (existing rule).
        assert_eq!(idx.resolve(&from, "APP"), None);
        assert_eq!(idx.resolve(&from, "app"), Some("projects/app.md".to_string()));
    }

    #[test]
    fn alias_ambiguous_resolves_none() {
        let mut idx = Index::default();
        idx.upsert(
            &"a/one.md".to_string(),
            &parse_note("---\naliases: [Shared]\n---\nOne\n"),
        );
        idx.upsert(
            &"b/two.md".to_string(),
            &parse_note("---\naliases: [shared]\n---\nTwo\n"),
        );
        let from = "a/one.md".to_string();
        // Both notes are still listed (sorted), but resolve() cannot pick.
        assert_eq!(
            idx.notes_by_alias("SHARED"),
            vec!["a/one.md", "b/two.md"]
        );
        assert_eq!(idx.resolve(&from, "Shared"), None);
    }

    #[test]
    fn alias_precedence_path_and_basename_win() {
        let mut idx = Index::default();
        // Basename collision: "Rusty" is app's alias AND a note title.
        idx.upsert(
            &"projects/app.md".to_string(),
            &parse_note("---\naliases: [Rusty]\n---\nApp\n"),
        );
        idx.upsert(&"Rusty.md".to_string(), &parse_note("Real Rusty note\n"));
        let from = "Rusty.md".to_string();
        assert_eq!(
            idx.resolve(&from, "Rusty"),
            Some("Rusty.md".to_string()),
            "unique basename must beat another note's alias"
        );
        // Path collision: "folder/target" is an exact path AND an alias.
        idx.upsert(
            &"folder/target.md".to_string(),
            &parse_note("Target\n"),
        );
        idx.upsert(
            &"other.md".to_string(),
            &parse_note("---\naliases: [folder/target]\n---\nOther\n"),
        );
        assert_eq!(
            idx.resolve(&from, "folder/target"),
            Some("folder/target.md".to_string()),
            "exact path must beat another note's alias"
        );
    }

    #[test]
    fn alias_fallback_after_ambiguous_basename() {
        // Basename "note" is ambiguous (a/ and b/); the unique alias wins
        // as the fallback step after the failed basename step.
        let mut idx = Index::default();
        idx.register(&"a/note.md".to_string());
        idx.register(&"b/note.md".to_string());
        idx.upsert(
            &"c/other.md".to_string(),
            &parse_note("---\naliases: [note]\n---\nOther\n"),
        );
        let from = "c/other.md".to_string();
        assert_eq!(idx.resolve(&from, "note"), Some("c/other.md".to_string()));
    }

    #[test]
    fn aliases_of_and_notes_by_alias() {
        let mut idx = Index::default();
        idx.upsert(
            &"b/app.md".to_string(),
            &parse_note("---\naliases: [Rusty]\n---\nBody\n"),
        );
        idx.upsert(
            &"a/app.md".to_string(),
            &parse_note("---\naliases: [Rusty, App]\n---\nBody\n"),
        );
        idx.register(&"bare.md".to_string());
        assert_eq!(idx.aliases_of(&"a/app.md".to_string()), vec!["Rusty", "App"]);
        assert!(idx.aliases_of(&"bare.md".to_string()).is_empty());
        assert!(idx.aliases_of(&"missing.md".to_string()).is_empty());
        // Sorted by id regardless of upsert order; registered-only and
        // unknown aliases claim nothing.
        assert_eq!(idx.notes_by_alias("rusty"), vec!["a/app.md", "b/app.md"]);
        assert_eq!(idx.notes_by_alias("app"), vec!["a/app.md"]);
        assert!(idx.notes_by_alias("").is_empty());
        assert!(idx.notes_by_alias("ghost").is_empty());
    }

    #[test]
    fn alias_upsert_and_remove_update_resolution() {
        let mut idx = Index::default();
        idx.upsert(&"src.md".to_string(), &parse_note("[[Rusty]]"));
        idx.upsert(&"app.md".to_string(), &parse_note("no aliases"));
        let from = "src.md".to_string();
        assert_eq!(idx.resolve(&from, "Rusty"), None);
        assert!(idx.backlinks(&"app.md".to_string()).is_empty());
        // Adding the alias via re-upsert must take effect (cache rebuild
        // resolves through the alias fallback).
        idx.upsert(
            &"app.md".to_string(),
            &parse_note("---\naliases: [Rusty]\n---\nBody\n"),
        );
        assert_eq!(idx.resolve(&from, "Rusty"), Some("app.md".to_string()));
        assert_eq!(idx.backlinks(&"app.md".to_string()), vec!["src.md"]);
        // Removing it again drops the alias with the note.
        idx.upsert(&"app.md".to_string(), &parse_note("renamed, no aliases"));
        assert_eq!(idx.resolve(&from, "Rusty"), None);
        idx.upsert(
            &"app.md".to_string(),
            &parse_note("---\naliases: [Rusty]\n---\nBody\n"),
        );
        idx.remove(&"app.md".to_string());
        assert_eq!(idx.resolve(&from, "Rusty"), None);
        assert!(idx.notes_by_alias("Rusty").is_empty());
    }

    #[test]
    fn rewrite_leaves_alias_links_untouched() {
        // Renaming the note file must not rewrite [[Alias]] links: the
        // alias is a logical name that survives the rename. Path/stem
        // links to the old file are still rewritten as before.
        let old_id = "projects/Rustanium App.md".to_string();
        let new_id = "projects/Rustanium.md".to_string();
        assert_eq!(
            rewrite_links(
                "[[Rusty]] [[projects/Rustanium App]] [[Rustanium App]] [x](Rusty.md)",
                &old_id,
                &new_id
            ),
            "[[Rusty]] [[projects/Rustanium]] [[Rustanium]] [x](Rusty.md)"
        );
    }

    // -- word goal frontmatter ----------------------------------------------

    #[test]
    fn word_goal_plain_quoted_and_first_token() {
        assert_eq!(
            parse_note("---\ngoal: 500\n---\nBody").word_goal,
            Some(500)
        );
        assert_eq!(
            parse_note("---\ngoal: \"750\"\n---\nBody").word_goal,
            Some(750)
        );
        assert_eq!(
            parse_note("---\ngoal: '300'\n---\nBody").word_goal,
            Some(300)
        );
        // First integer token wins; trailing words are ignored.
        assert_eq!(
            parse_note("---\ngoal: 500 words\n---\nBody").word_goal,
            Some(500)
        );
    }

    #[test]
    fn word_goal_wordgoal_key_and_case_insensitive_keys() {
        assert_eq!(
            parse_note("---\nwordgoal: 250\n---\nBody").word_goal,
            Some(250)
        );
        assert_eq!(
            parse_note("---\nGOAL: 500\n---\nBody").word_goal,
            Some(500)
        );
        assert_eq!(
            parse_note("---\nWordGoal: 250\n---\nBody").word_goal,
            Some(250)
        );
    }

    #[test]
    fn word_goal_invalid_and_zero_values_are_none() {
        for value in ["abc", "-5", "12.5", "", "0"] {
            let text = format!("---\ngoal: {value}\n---\nBody");
            assert_eq!(
                parse_note(&text).word_goal,
                None,
                "value {value:?} must not yield a goal"
            );
        }
    }

    #[test]
    fn word_goal_missing_frontmatter_is_none() {
        assert_eq!(parse_note("goal: 500\nBody").word_goal, None);
        assert_eq!(parse_note("# No frontmatter\nBody").word_goal, None);
    }

    #[test]
    fn word_goal_goal_key_wins_over_wordgoal() {
        // Both keys valid: goal wins, in either order.
        assert_eq!(
            parse_note("---\ngoal: 500\nwordgoal: 250\n---\nBody").word_goal,
            Some(500)
        );
        assert_eq!(
            parse_note("---\nwordgoal: 250\ngoal: 500\n---\nBody").word_goal,
            Some(500)
        );
        // An invalid goal does not block a valid wordgoal fallback.
        assert_eq!(
            parse_note("---\ngoal: nope\nwordgoal: 250\n---\nBody").word_goal,
            Some(250)
        );
    }

    #[test]
    fn word_goal_does_not_disturb_tags_parsing() {
        // goal: after a tags dash list ends the list (new top-level key);
        // tags before it are unaffected and the goal still parses.
        let p = parse_note("---\ntags:\n  - alpha\ngoal: 100\n---\nBody #beta");
        assert_eq!(p.tags, vec!["alpha".to_string(), "beta".to_string()]);
        assert_eq!(p.word_goal, Some(100));
        // And a goal before tags leaves tag parsing intact too.
        let p = parse_note("---\ngoal: 100\ntags: [project]\n---\nBody");
        assert_eq!(p.tags, vec!["project".to_string()]);
        assert_eq!(p.word_goal, Some(100));
    }
    // -- VaultStats / top_linked / top_tagged -------------------------------

    #[test]
    fn stats_empty_index_is_all_zero() {
        assert_eq!(Index::default().stats(), VaultStats::default());
    }

    #[test]
    fn stats_three_note_hub_leaf_orphan() {
        let mut idx = Index::default();
        // Duplicate [[leaf]] link must be de-duplicated by outgoing().
        idx.upsert(
            &"hub.md".to_string(),
            &parse_note("[[leaf]] [[leaf]] #shared #hubtag"),
        );
        idx.upsert(&"leaf.md".to_string(), &parse_note("[[hub]] [[ghost]] #shared"));
        idx.upsert(&"orphan.md".to_string(), &parse_note("#orphantag"));
        assert_eq!(
            idx.stats(),
            VaultStats {
                notes: 3,
                total_links: 2, // hub->leaf, leaf->hub
                unresolved_links: 1, // leaf's "ghost"
                distinct_tags: 3,    // shared, hubtag, orphantag
                orphan_notes: vec!["orphan.md".to_string()],
                // hub and leaf each have exactly 1 backlink; tie -> id asc.
                most_linked: vec![
                    ("hub.md".to_string(), 1),
                    ("leaf.md".to_string(), 1),
                ],
                // Tie at count 1 -> tag asc ("hubtag" < "orphantag").
                most_tagged: vec![
                    ("shared".to_string(), 2),
                    ("hubtag".to_string(), 1),
                    ("orphantag".to_string(), 1),
                ],
            }
        );
    }

    #[test]
    fn stats_self_link_counts_and_prevents_orphan() {
        let mut idx = Index::default();
        // [[self]] and [[#Heading]] both resolve to self.md itself.
        idx.upsert(&"self.md".to_string(), &parse_note("[[self]] [[#Heading]] #me"));
        idx.upsert(&"other.md".to_string(), &parse_note("[[self]]"));
        let stats = idx.stats();
        assert_eq!(stats.notes, 2);
        // One deduped self-edge from self.md + one edge from other.md.
        assert_eq!(stats.total_links, 2);
        assert_eq!(stats.unresolved_links, 0);
        assert_eq!(stats.distinct_tags, 1);
        assert!(stats.orphan_notes.is_empty());
        // Backlink sources of self.md: itself (self-link) and other.md.
        assert_eq!(stats.most_linked, vec![("self.md".to_string(), 2)]);
        assert_eq!(stats.most_tagged, vec![("me".to_string(), 1)]);
    }

    #[test]
    fn stats_note_with_only_unresolved_outgoing_is_orphan() {
        // Chosen semantics (pinned here): orphan = no RESOLVED edges in
        // either direction, so a note linking only to missing targets IS
        // an orphan. The repeated [[missing]] also pins unresolved()
        // de-duplication: 2 distinct targets, not 3 raw links.
        let mut idx = Index::default();
        idx.upsert(
            &"lonely.md".to_string(),
            &parse_note("[[missing]] [[missing]] [[also-missing]]"),
        );
        idx.register(&"plain.md".to_string()); // registered, never parsed
        let stats = idx.stats();
        assert_eq!(stats.notes, 2);
        assert_eq!(stats.total_links, 0);
        assert_eq!(stats.unresolved_links, 2);
        assert_eq!(
            stats.orphan_notes,
            vec!["lonely.md".to_string(), "plain.md".to_string()]
        );
        assert!(stats.most_linked.is_empty());
    }

    #[test]
    fn top_linked_tie_break_and_caps() {
        let mut idx = Index::default();
        idx.upsert(
            &"src.md".to_string(),
            &parse_note("[[zeta]] [[alpha]] [[mid]]"),
        );
        for id in ["alpha.md", "mid.md", "zeta.md"] {
            idx.upsert(&id.to_string(), &parse_note(""));
        }
        // All three targets have exactly 1 backlink; tie -> id ascending.
        assert_eq!(
            idx.top_linked(10),
            vec![
                ("alpha.md".to_string(), 1),
                ("mid.md".to_string(), 1),
                ("zeta.md".to_string(), 1),
            ]
        );
        assert_eq!(
            idx.top_linked(2),
            vec![("alpha.md".to_string(), 1), ("mid.md".to_string(), 1)]
        );
        assert!(idx.top_linked(0).is_empty());
    }

    #[test]
    fn top_tagged_tie_break_and_caps() {
        let mut idx = Index::default();
        idx.upsert(&"n1.md".to_string(), &parse_note("#beta #alpha"));
        idx.upsert(&"n2.md".to_string(), &parse_note("#beta #alpha"));
        idx.upsert(&"n3.md".to_string(), &parse_note("#gamma"));
        // alpha and beta tie at 2 notes; tie -> tag ascending.
        assert_eq!(
            idx.top_tagged(10),
            vec![
                ("alpha".to_string(), 2),
                ("beta".to_string(), 2),
                ("gamma".to_string(), 1),
            ]
        );
        assert_eq!(
            idx.top_tagged(2),
            vec![("alpha".to_string(), 2), ("beta".to_string(), 2)]
        );
        assert!(idx.top_tagged(0).is_empty());
        assert_eq!(idx.stats().distinct_tags, 3);
    }
}
