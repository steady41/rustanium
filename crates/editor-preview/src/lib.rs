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

pub mod highlight;
pub mod preview;
pub mod preview_widget;

pub use highlight::{
    highlight_line_spans, to_format, MarkdownHighlighter, MarkdownSettings, MdHighlight,
};
pub use preview::{render_preview, PreviewBlock, Span, SpanKind};
pub use preview_widget::{preview_view, preview_view_linked};
