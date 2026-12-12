# editor-preview — REPORT (coder subagent D, wave 1)

Standalone cargo project at `/tmp/opencode/wave1/editor-preview`.
One lib crate (`editor_preview`) + one demo bin (`demo-editor`).
No tokio, no config files. Direct deps only: `iced 0.14`, `pulldown-cmark 0.13`.

## Files

| file | lines | contents |
|---|---|---|
| `Cargo.toml` | 29 | package `editor-preview`, lib + `[[bin]] demo-editor`, deps, `[profile.dev] debug=false` (sandbox disk, see Blockers) |
| `src/lib.rs` | 16 | crate root, re-exports both deliverables |
| `src/highlight.rs` | 789 | Deliverable 1: `MarkdownHighlighter`, `MdHighlight`, `to_format`, `highlight_line_spans`, tests |
| `src/preview.rs` | 529 | Deliverable 2: `render_preview`, `PreviewBlock`, `Span`, `SpanKind`, wikilink preprocessing, tests |
| `src/bin/demo-editor.rs` | 101 | iced demo app: TextEditor + highlight toggle + live preview-block count |
| `Cargo.lock` | — | generated |
| `REPORT.md` | — | this file |

(`target/` was deleted after verification to return disk to the shared
sandbox tmpfs; rebuild with `cargo test` / `cargo check --all-targets`.)

## Verification results

Environment: rustc/cargo 1.100.1, Linux, shared `/tmp` tmpfs (3.9G total,
6 wave-1 agents building concurrently).

```
$ CARGO_INCREMENTAL=0 cargo test
running 15 tests
...
test result: ok. 15 passed; 0 failed; 0 ignored   (lib unittests)
running 0 tests / test result: ok. 0 passed       (demo-editor bin unittests)
Doc-tests: 0 passed

$ CARGO_INCREMENTAL=0 cargo check --all-targets
    Checking editor-preview v0.1.0
    Finished dev profile — no warnings, no errors

$ cargo build --bin demo-editor && timeout 6 ./target/debug/demo-editor
exit:124        # killed by timeout after 6s, no stderr output:
                  # window opened and ran without crashing (DISPLAY=:0 present)
```

Test inventory (15): highlight — partition invariant over a sample doc
(all features on separate lines), partition invariant over 14 edge lines
(empty, unicode, unclosed markers, `snake_case`, escapes, double-backtick
code, `#######`), expected-kind detection per construct, fence rollback on
`change_line(0)`, fence preservation on mid-doc `change_line(1)`, `to_format`
mapping; preview — heading with bold, paragraph code+link, wikilink with
alias, wikilink without alias, wikilink inside inline code untouched,
fenced code verbatim (incl. `[[…]]` inside not rewritten), ordered+unordered
list items, quote + rule, empty input + italic.

## iced 0.14 trait signatures used (copied from docs.rs source)

Source: `iced_core-0.14.0/src/text/highlighter.rs` (docs.rs src view),
re-exported as `iced::advanced::text::highlighter` (feature `advanced`).
**Correction to the brief:** there is no `iced::advanced::text::editor::Format`
in 0.14 — `Format` lives in `text::highlighter`. Also the trait is not at
`iced::advanced::Highlighter`; it is `iced_core::text::highlighter::Highlighter`
(re-exported to `iced::widget::text::Highlighter`).

```rust
pub trait Highlighter: 'static {
    /// The settings to configure the [`Highlighter`].
    type Settings: PartialEq + Clone;
    /// The output of the [`Highlighter`].
    type Highlight;
    /// The highlight iterator type.
    type Iterator<'a>: Iterator<Item = (Range<usize>, Self::Highlight)>
    where Self: 'a;
    /// Creates a new [`Highlighter`] from its [`Self::Settings`].
    fn new(settings: &Self::Settings) -> Self;
    /// Updates the [`Highlighter`] with some new [`Self::Settings`].
    fn update(&mut self, new_settings: &Self::Settings);
    /// Notifies the [`Highlighter`] that the line at the given index has changed.
    fn change_line(&mut self, line: usize);
    /// Highlights the given line.
    /// If a line changed prior to this, the first line provided here will be
    /// the line that changed.
    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_>;
    /// Returns the current line of the [`Highlighter`].
    /// If `change_line` has been called, this will normally be the least index that changed.
    fn current_line(&self) -> usize;
}

/// The format of some text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Format<Font> {
    /// The [`Color`] of the text.
    pub color: Option<Color>,
    /// The `Font` of the text.
    pub font: Option<Font>,
}
```

`TextEditor::highlight_with` (`iced_widget-0.14.2/src/text_editor.rs:280`):

```rust
pub fn highlight_with<H: text::Highlighter>(
    self,
    settings: H::Settings,
    to_format: fn(&H::Highlight, &Theme) -> highlighter::Format<Renderer::Font>,
) -> TextEditor<'a, H, Message, Theme, Renderer>
```

How the editor actually drives the trait (verified in
`iced_graphics-0.14.0/src/text/editor.rs:627,666-688` and
`iced_widget` text_editor `layout`/`draw`):

- `current_line()` = index of the **next** line the editor will feed.
  `highlight()` feeds `lines[current_line()..=last_visible_line]` sequentially
  (visible-region optimisation); it returns early if `current_line() > last_visible`.
- On edit, the editor calls `change_line(topmost_line_changed)`; lines before
  it are **not** re-fed. On theme-name change or format-fn change, the widget
  calls `change_line(0)`. On settings change it calls `update(&settings)`.
- Spans with `format.color.is_none() && format.font.is_none()` are skipped by
  the editor (so `Plain => Format::default()` is free/opaque).

Our implementation matches these semantics exactly: `current` is the next line
index, `change_line(n)` restores the fence state recorded *before* line `n`
(truncated history), `update` restarts at line 0.

## Deliverable 1 — public API (verbatim)

Path: `editor_preview::highlight::…` (all re-exported at crate root).

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MdHighlight {
    Heading(u8),     // ATX level 1..=6; base kind for the whole heading line
    Bold,            // **..** / __..__ incl. delimiters
    Italic,          // *..* / _.._ incl. delimiters
    Code,            // inline code; every fenced-block line incl. fences
    Link,            // [text](url) whole construct
    Tag,             // #tag / #nested/tag (at start or after whitespace)
    Wikilink,        // [[Target]] / [[Target|Alias]] whole construct
    BrokenLink,      // wikilink/embed whose target is in MarkdownSettings.unresolved
    Quote,           // > quote; base kind for the whole line
    ListMarker,      // "- ", "* ", "+ ", "1. ", "1) " incl. trailing spaces
    Plain,
}

/// Settings for MarkdownHighlighter. `unresolved` = raw wikilink targets
/// (alias/heading stripped) that do not resolve; matching wikilinks and
/// embeds highlight as BrokenLink. Markdown links are not checked.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MarkdownSettings {
    pub unresolved: std::collections::HashSet<String>,
}

pub type Settings = MarkdownSettings;   // alias, iced_highlighter naming

#[derive(Debug, Clone)]
pub struct MarkdownHighlighter { /* private: current, in_fence, fence_before */ }

impl iced::advanced::text::highlighter::Highlighter for MarkdownHighlighter {
    type Settings = MarkdownSettings;
    type Highlight = MdHighlight;
    type Iterator<'a> = std::vec::IntoIter<(Range<usize>, MdHighlight)>;
    fn new(settings: &Self::Settings) -> Self;
    fn update(&mut self, new_settings: &Self::Settings);      // restarts at line 0
    fn change_line(&mut self, line: usize);                    // fence rollback to line
    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_>;
    fn current_line(&self) -> usize;                           // next line index
}

/// Pure per-line core (also used directly by tests/tools). Caller owns
/// fence toggling between calls.
pub fn highlight_line_spans(
    line: &str,
    in_fence: bool,
) -> Vec<(std::ops::Range<usize>, MdHighlight)>;

/// The `to_format` fn for highlight_with (must be a plain fn pointer).
pub fn to_format(
    highlight: &MdHighlight,
    theme: &iced::Theme,
) -> iced::advanced::text::highlighter::Format<iced::Font>
```

Span invariant: returned ranges partition `0..line.len()` exactly (byte
ranges, sorted, contiguous, no gaps/overlaps, adjacent equal kinds merged).
Empty line → one `0..0` span. Tested on the sample doc and edge lines.

`to_format` mapping (`theme.palette()`):

| kind | colour | font |
|---|---|---|
| Plain | `None` | `None` |
| Heading(n) | primary | Bold |
| Bold | `None` | Bold |
| Italic | `None` | Italic |
| Code | success | `Font::MONOSPACE` |
| Link | primary | `None` |
| Wikilink | primary | Bold |
| Tag | warning | `None` |
| Quote | `None` | Italic |
| ListMarker | primary | `None` |

(iced `Format` has only colour+font — no underline available for Link.)

Detection (line-based, best effort): ATX headings (1–6 `#`, space/EOL after,
≤3 leading spaces; inline spans inside still recognised over heading base),
list markers, `>` quotes (≤3 leading spaces), fenced blocks (``` / ~~~,
delimiter lines Code, toggle), inline: backtick-run code spans (matching run
length), wikilinks, `[text](url)` links, `**`/`__` bold, `*`/`_` italic
(underscore forms need word boundaries), `#tags` (first char alpha/`_`,
chars alnum/`_`/`-`/`/`), backslash-escape skipping for the next char.

## Deliverable 2 — public API (verbatim)

Path: `editor_preview::preview::…` (re-exported at crate root).
Pure lib, no GUI/iced types.

```rust
#[derive(Debug, Clone, PartialEq)]
pub enum PreviewBlock {
    Heading { level: u8, spans: Vec<Span> },
    Paragraph { spans: Vec<Span> },
    ListItem { ordered: bool, spans: Vec<Span> },
    CodeBlock { text: String },
    Quote { spans: Vec<Span> },
    Rule,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub kind: SpanKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpanKind {
    Plain,
    Bold,
    Italic,
    Code,
    Link(String),   // destination; for wikilinks the *target* note name
}

pub fn render_preview(markdown: &str) -> Vec<PreviewBlock>
```

Semantics: pulldown-cmark 0.13.6, `TextMergeStream`, options =
`ENABLE_STRIKETHROUGH` only. Adjacent equal-kind spans are merged; no empty
spans. Inline precedence: `Code` (own event) > `Link` > `Bold` > `Italic` >
`Plain`. Fenced/indented code block text is verbatim incl. trailing `\n`s
per line. Soft/hard breaks become a `"\n"` span. `Event::Rule` → `Rule`.

Wikilinks — preprocessing approach (documented trade-off): before parsing,
`[[Target]]` / `[[Target|Alias]]` outside fenced code blocks and inline code
spans are rewritten to `[display](__wikilink_N__)` with targets kept in a
side table; the placeholder destination is mapped back in the walk to
`SpanKind::Link(target)`, display text = alias if non-empty else target.
Rejected (left literal): empty target, content containing `[` or `]`.
Embeds `![[file]]` → plain `!` + Link span (not special-cased). A literal
`__wikilink_0__` dest in source would collide (accepted risk).

## Integration notes for the app shell

```rust
use editor_preview::{MarkdownHighlighter, MarkdownSettings, to_format, render_preview};
use iced::widget::text_editor;

// In view():
text_editor(&content)
    .on_action(Message::Edit)
    .highlight_with::<MarkdownHighlighter>(MarkdownSettings::default(), to_format)
```

- **Turbofish is mandatory**: `highlight_with::<MarkdownHighlighter>(…)`.
  Without it the compiler cannot infer `H` from `H::Settings`
  (associated-type projection is not invertible) — verified by compiler error
  E0284 during development; same pattern as `iced_highlighter`'s own
  `highlight()`.
- `to_format` is renderer-generic in practice: it returns
  `Format<iced::Font>`, and both iced renderers (wgpu and tiny-skia) expose
  `Renderer::Font = iced::Font`, so it drops into a wgpu app unchanged.
- Theme switching/highlight toggling need no shell code: the widget calls
  `change_line(0)` when the theme name or format fn changes. Toggling
  highlighting off entirely = render the plain `text_editor(...)` (different
  `TextEditor` type parameter; map both branches into `Element`, as in
  `demo-editor.rs`). Note switching widget type recreates widget state.
- Cost: O(line) tokenisation per (re)fed line, O(1) amortised per line plus
  one bool per line of document for fence rollback. The editor only re-feeds
  from the changed line onward (and only up to the last visible line), so
  typing cost is proportional to visible lines after the edit point.
  Worst case: editing line 1 of a long visible file re-feeds all visible
  lines — still linear in what's on screen.
- `render_preview(&content.text())` is O(document) — call it on edit (debounced
  if desired) or per view for small notes; cache the `Vec<PreviewBlock>` in
  app state and hand spans to your preview widgets. Map `SpanKind` to
  fonts/colours in the shell (same palette logic as `to_format` is a fine
  starting point); `Link(target)` navigation (wikilink resolution) belongs
  to the shell.

## Limits / blockers (honest)

**Blocker encountered — wgpu build vs sandbox disk (worked around, not hidden):**
the first `cargo test` with iced's default features (wgpu) failed with
`No space left on device` writing `iced_wgpu` rmeta: `/tmp` is a 3.9G tmpfs
shared by all six wave-1 agents, and a wgpu target dir alone exceeded ~1.7G.
This crate therefore builds with iced `default-features = false, features =
["advanced", "tiny-skia", "x11", "wayland", "thread-pool"]` (see Cargo.toml
comment). This changes **nothing** in our public API or trait usage — the
identical code compiles against wgpu in the app shell, where iced's default
features (wgpu) are the shell's choice. If the orchestrator prefers, flip
this crate's iced dep to default features in an environment with >4G free
and re-run `cargo check`. No tokio anywhere (`thread-pool` executor).

**Highlighter limits** (best-effort line-based, by design):
- No multi-line inline spans (bold/code/link spanning lines stays plain).
- No nesting: `**bold *italic* text**` is one Bold span; `***x***` handling
  is approximate, not CommonMark-correct.
- No Setext headings, reference links, autolinks, tables, raw HTML,
  strikethrough, indented code blocks; images highlight only `[alt](src)`.
- `_` emphasis requires word boundaries (protects `snake_case`).
- Escapes honoured only as "don't open a span after `\` + punctuation".
- Fence state for lines the editor never fed (first feed starting mid-file)
  is assumed outside-fence.

**Preview limits:**
- Nested lists flatten (inner items emitted before enclosing item);
  headings/lists inside quotes flatten to their own block kinds; one
  `Quote` block per paragraph inside a quote.
- Tables/footnotes/def-lists/metadata: options not enabled → degrade to
  paragraphs of text. Raw HTML dropped. Strikethrough markers stripped,
  inner text `Plain`.
- Image alt text becomes a `Link(dest)` span (no image rendering here).
- Wikilink display/target containing `[`/`]` left literal; `![[…]]` embeds
  not special-cased; placeholder-destination collision risk noted above.

---

# WAVE 2B APPENDIX — preview widget (`preview_view`)

Stage A deliverable: `src/preview_widget.rs`, re-exported at the crate root.
Demo bin (`demo-editor`) untouched. Existing 15 lib tests untouched; 5 new
pure-helper tests added (20 total expected at CI). **No cargo was run locally
for this stage** (laptop constraint) — widget construction is compile-checked
by CI only, not unit-tested; the unit tests cover only the factored pure
helpers (`list_prefixes`, `heading_size`/`heading_top_padding`,
`font_for_kind`, colour helpers, `code_display_text`).

## Public API (verbatim, as built)

```rust
// editor_preview::preview_widget::preview_view
// (re-exported as editor_preview::preview_view)
pub fn preview_view<'a, Message>(blocks: &[PreviewBlock]) -> iced::Element<'a, Message>
where
    Message: 'a;
```

Update (wave4 docs): since `2a0eba0` the crate also exports
`preview_view_linked<'a, Message>(blocks: &[PreviewBlock], on_link: impl Fn(String) -> Message + Clone + 'a) -> Element<'a, Message>`
(`src/preview_widget.rs:57`, re-exported at the crate root in
`src/lib.rs:27`). It attaches each link destination as the
rich-text span's link payload and converts clicks with
`Rich::on_link_click`; `preview_view` above is unchanged (inert
links). App wiring landed in `3674d20` (`Message::OpenPreviewLink`).

Returns a `Column` (width `Fill`, spacing 12) with one element per block, in
order, no `scrollable` inside — the caller wraps it. Empty slice → empty
column. All text fragments are cloned into owned strings, so the element
lifetime `'a` is independent of the `blocks` borrow.

## iced 0.14 types used (verified on docs.rs, iced_widget 0.14.2 / iced_core 0.14.0)

```rust
// iced_widget::helpers — rich_text
pub fn rich_text<'a, Link, Message, Theme, Renderer>(
    spans: impl AsRef<[Span<'a, Link, Renderer::Font>]> + 'a,
) -> Rich<'a, Link, Message, Theme, Renderer>
where Link: Clone + 'static, Theme: Catalog + 'a, Renderer: Renderer,
      Renderer::Font: 'a

// iced_core::text::Span — re-exported as iced::widget::text::Span
pub struct Span<'a, Link = (), Font = Font> {
    pub text: Cow<'a, str>,
    pub size: Option<Pixels>,
    pub line_height: Option<LineHeight>,
    pub font: Option<Font>,
    pub color: Option<Color>,
    pub link: Option<Link>,
    pub highlight: Option<Highlight>,
    pub padding: Padding,
    pub underline: bool,        // <-- underline IS supported in 0.14
    pub strikethrough: bool,
}
// builders used: Span::new(text), .font(impl Into<Font>), .color(impl Into<Color>),
//                .underline(bool)   (.link(..) deliberately never called — see below)

// iced_widget::text::Rich — builders used
pub fn size(self, size: impl Into<Pixels>) -> Self
pub fn line_height(self, line_height: impl Into<LineHeight>) -> Self
pub fn font(self, font: impl Into<Renderer::Font>) -> Self
pub fn width(self, width: impl Into<Length>) -> Self
pub fn style(self, style: impl Fn(&Theme) -> text::Style + 'a) -> Self
//   where text::Style { pub color: Option<Color> }   (quote muted colour)

// iced_core::text::LineHeight
pub enum LineHeight { Relative(f32), Absolute(Pixels) }  // From<f32> also exists

// iced_widget::container::Style
pub struct Style {
    pub text_color: Option<Color>,
    pub background: Option<Background>,
    pub border: Border,
    pub shadow: Shadow,
    pub snap: bool,
}
// builders used: Style::default().background(impl Into<Background>).border(impl Into<Border>)
// Container: container(content).padding(impl Into<Padding>).width(..).height(..)
//            .style(impl Fn(&Theme) -> container::Style + 'a)

// iced_core::border::Border — NO per-side widths in 0.14 (verified):
pub struct Border { pub color: Color, pub width: f32, pub radius: Radius }
// builders used: Border::default().width(impl Into<Pixels>).rounded(impl Into<Radius>).color(..)
// (no `widths`/per-side API exists — see Quote deviation below)

// iced_core::padding::Padding
pub struct Padding { pub top: f32, pub right: f32, pub bottom: f32, pub left: f32 }

// iced::Theme::palette() -> Palette { background, text, primary, success, warning, danger }
// iced::widget::{Column, container, text, rich_text, text::{Span, LineHeight, Style}}
// iced::font::{Weight, Style as FontStyle}, iced::Font::{DEFAULT, MONOSPACE}
```

Span mapping (`iced::widget::text::Span<'a, (), iced::Font>`):

| `SpanKind` | font | colour / underline |
|---|---|---|
| `Plain` | inherited (`None`); italic inside quotes | inherited |
| `Bold` | `Weight::Bold` | inherited |
| `Italic` | `FontStyle::Italic` (bold weight too inside headings) | inherited |
| `Code` | `Font::MONOSPACE` | inherited |
| `Link(_)` | inherited | fixed accent `Color::from_rgb(0.36, 0.54, 0.95)` + `underline(true)` |

For `preview_view`, the `Link` type parameter is pinned to `()` and
`.link(..)` is never set: links are styled but inert (the generic
`Message` cannot be constructed from a click). Since `2a0eba0`,
`preview_view_linked` is the callback-taking variant: `Link` is the
destination `String`, spans carry it as payload, and clicks become
caller messages via `Rich::on_link_click` (`src/preview_widget.rs:57`).

## Styling choices per block

- **Heading**: rich text, sizes 1:26 2:22 3:19 4:17 5:16 6:15 (out-of-range
  → 15), default font bold, line height `Relative(1.25)`, wrapped in a
  container with top padding by level (24/20/16/12) for space-before.
- **Paragraph**: rich text size 16, `LineHeight::Relative(1.55)`, width Fill.
- **ListItem**: same rich text with a prefix span — `"•  "` unordered,
  `"N.  "` ordered; counter increments per consecutive ordered item and
  resets on any non-ordered block (unordered items included). Pure helper
  `list_prefixes(&[PreviewBlock]) -> Vec<Option<String>>` (parallel to
  blocks, `None` for non-list blocks) — unit-tested.
- **CodeBlock**: container, padding 12, width Fill; monospace text size 13
  (verbatim text, trailing newlines trimmed for display); style closure
  `|theme: &iced::Theme|` → raised background = palette background blended
  8% toward palette text (darker on light themes, lighter on dark), border
  radius 6, width 1, border colour blended 20%.
- **Quote**: container with padding `left 12, right 8, top/bottom 6`;
  rich text size 16 / line-height 1.55, plain spans forced italic, default
  text colour muted via `Rich::style` closure (palette text at 70% alpha).
- **Rule**: container height 1, width Fill, background = palette text at
  25% alpha.

## Deviations / limits

- **Quote left border**: iced 0.14 `Border` has **no per-side widths**
  (single uniform `width: f32`; verified on docs.rs) — so per the brief's
  fallback branch, the quote uses a full 1px `palette.primary` border
  around the padded container instead of a left-only 3px rule. A future
  stage could compose a 3px-wide bar container in a row if that look is
  wanted.
- **Link clicks**: none for `preview_view` (styled only, see above);
  `preview_view_linked` publishes the destination string instead.
  Wikilink/URL navigation belongs to the shell;
  `SpanKind::Link(dest)` data is preserved in `render_preview`
  output for that purpose, and the app now wires it via
  `Message::OpenPreviewLink` (`3674d20` — resolved note targets
  open, unresolved destinations report in the status line).
- **Link accent colour is a fixed constant**, not `theme.palette().primary`:
  span colours are static `Color`s fixed at construction and `preview_view`
  receives no `Theme` — theme-resolved colours are used everywhere a style
  closure exists (code surface/border, quote border + muted text, rule).
- **Tables**: not rendered as tables (or at all) — `render_preview` does not
  enable pulldown-cmark tables, so table markdown degrades to paragraphs
  before this widget ever sees it. Later stage: enable tables in
  `preview.rs` + a table block kind + grid widget here.
- **Code blocks wrap long lines** (default text wrapping, no horizontal
  scrolling inside the block).
- **List numbering is positional** in the rendered block list (starting at
  1 per run); the original list's start number is not preserved by
  `PreviewBlock::ListItem`. Double-digit prefixes (`"10.  "`) are wider and
  will wrap less tidily — accepted for stage A.
- Nested lists/quotes already flatten in `render_preview` (wave-1 limits);
  this widget renders the flattened blocks as given.
- The wave-1 integration note "map `SpanKind` to fonts/colours in the shell"
  is superseded for the preview pane by `preview_view` (and, for
  clickable links, `preview_view_linked` since `2a0eba0`); the shell
  wraps it in a scrollable and wires link navigation via
  `Message::OpenPreviewLink` since `3674d20`.
- Not locally compiled (per stage instructions): first CI build is the
  compile check for the widget code. All iced APIs above were verified
  against docs.rs 0.14.2/0.14.0 pages during implementation, and the two
  lifetime traps (owned span fragments; owned code-block text) were fixed
  by construction review.
