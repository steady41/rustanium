//! editor-preview: two independent markdown pieces for an iced notes app.
//!
//! 1. [`highlight`] — a line-based [`highlight::MarkdownHighlighter`]
//!    implementing iced 0.14's `Highlighter` trait for
//!    `text_editor::TextEditor`, plus [`highlight::to_format`].
//! 2. [`preview`] — a pure, GUI-independent [`preview::render_preview`]
//!    turning markdown into [`preview::PreviewBlock`] / [`preview::Span`]
//!    trees (Obsidian wikilinks included), for a read/preview pane.
//! 3. [`preview_widget`] — [`preview_widget::preview_view`] (inert links)
//!    and [`preview_widget::preview_view_linked`] (clickable links),
//!    rendering preview blocks as an iced column (caller wraps it in a
//!    scrollable).
//! 4. [`html`] — [`html::render_html`], rendering a note to a standalone
//!    HTML document string for export (wikilinks become relative links).

pub mod highlight;
pub mod html;
pub mod preview;
pub mod preview_widget;

pub use highlight::{
    highlight_line_spans, highlight_line_spans_with, to_format, MarkdownHighlighter,
    MarkdownSettings, MdHighlight,
};
pub use html::{render_html, render_html_with_assets, MAX_IMAGE_BYTES, MAX_TOTAL_ASSET_BYTES};
pub use preview::{render_preview, PreviewBlock, Span, SpanKind};
pub use preview_widget::{preview_view, preview_view_linked};
