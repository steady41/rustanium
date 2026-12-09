//! editor-preview: two independent markdown pieces for an iced notes app.
//!
//! 1. [`highlight`] — a line-based [`highlight::MarkdownHighlighter`]
//!    implementing iced 0.14's `Highlighter` trait for
//!    `text_editor::TextEditor`, plus [`highlight::to_format`].
//! 2. [`preview`] — a pure, GUI-independent [`preview::render_preview`]
//!    turning markdown into [`preview::PreviewBlock`] / [`preview::Span`]
//!    trees (Obsidian wikilinks included), for a read/preview pane.

pub mod highlight;
pub mod preview;

pub use highlight::{
    highlight_line_spans, to_format, MarkdownHighlighter, MarkdownSettings, MdHighlight,
};
pub use preview::{render_preview, PreviewBlock, Span, SpanKind};
