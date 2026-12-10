//! Preview widget: render [`PreviewBlock`]s (from [`crate::render_preview`])
//! as an iced `Element` column.
//!
//! The caller owns scrolling: [`preview_view`] returns a plain column with
//! no `scrollable` inside, ready to be wrapped by the app shell.
//!
//! Links are styled (accent colour + underline) but **not clickable**:
//! spans are built with `iced`'s `Span<'a, (), Font>` and `.link(..)` is
//! never set, because [`preview_view`] is generic over the caller's
//! `Message` and cannot construct a message for a link click. Wiring link
//! clicks (URL/wikilink navigation) is the app shell's job — it would mean
//! a variant of this API that takes an `Fn(String) -> Message`.

use iced::font::{Style as FontStyle, Weight};
// NOTE: `mod column` is private in iced_widget; Column is re-exported at
// the widget root (verified in iced_widget-0.14.2/src/lib.rs:61).
use iced::widget::Column;
use iced::widget::container;
use iced::widget::text::{LineHeight, Span as RichSpan};
use iced::widget::{rich_text, text};
use iced::{Border, Color, Element, Fill, Font, Padding, Theme};

use crate::preview::{PreviewBlock, Span, SpanKind};

/// Render preview blocks as a column of iced widgets, in order.
///
/// Empty `blocks` yields an empty column. Theme-dependent colours (code
/// block surface, quote border/muted text, rule) are resolved through the
/// active `iced::Theme` in style closures at draw time; the link accent
/// colour is a fixed constant (span colours are static `Color`s and no
/// `Theme` is available at construction time).
pub fn preview_view<'a, Message>(blocks: &[PreviewBlock]) -> Element<'a, Message>
where
    Message: 'a,
{
    let prefixes = list_prefixes(blocks);
    let mut col = Column::new().width(Fill).spacing(12);
    for (block, prefix) in blocks.iter().zip(prefixes.iter()) {
        col = col.push(block_element(block, prefix.as_deref()));
    }
    col.into()
}

fn block_element<'a, Message>(
    block: &PreviewBlock,
    list_prefix: Option<&str>,
) -> Element<'a, Message>
where
    Message: 'a,
{
    match block {
        PreviewBlock::Heading { level, spans } => {
            let size = f32::from(heading_size(*level));
            let rich = rich_text(rich_spans(spans, None, true, false))
                .size(size)
                .font(Font {
                    weight: Weight::Bold,
                    ..Font::DEFAULT
                })
                .line_height(LineHeight::Relative(1.25))
                .width(Fill);
            container(rich)
                .width(Fill)
                .padding(Padding {
                    top: heading_top_padding(*level),
                    right: 0.0,
                    bottom: 0.0,
                    left: 0.0,
                })
                .into()
        }
        PreviewBlock::Paragraph { spans } => {
            rich_text(rich_spans(spans, None, false, false))
                .size(16)
                .line_height(LineHeight::Relative(1.55))
                .width(Fill)
                .into()
        }
        PreviewBlock::ListItem { spans, .. } => {
            rich_text(rich_spans(spans, list_prefix, false, false))
                .size(16)
                .line_height(LineHeight::Relative(1.55))
                .width(Fill)
                .into()
        }
        PreviewBlock::CodeBlock { text: code } => container(
            // Owned String: the element lifetime 'a is independent of the
            // `blocks` borrow, so fragments must not borrow from `blocks`.
            text(code_display_text(code).to_owned())
                .size(13)
                .font(Font::MONOSPACE)
                .width(Fill),
        )
        .width(Fill)
        .padding(12)
        .style(|theme: &Theme| {
            container::Style::default()
                .background(raised_surface(theme))
                .border(
                    Border::default()
                        .rounded(6.0)
                        .width(1)
                        .color(border_color(theme)),
                )
        })
        .into(),
        PreviewBlock::Quote { spans } => container(
            rich_text(rich_spans(spans, None, false, true))
                .size(16)
                .line_height(LineHeight::Relative(1.55))
                .width(Fill)
                .style(|theme: &Theme| iced::widget::text::Style {
                    color: Some(muted_color(theme)),
                }),
        )
        .width(Fill)
        .padding(Padding {
            top: 6.0,
            right: 8.0,
            bottom: 6.0,
            left: 12.0,
        })
        // iced 0.14 Border has no per-side widths (uniform `width: f32`
        // only), so this is the documented fallback: a full 1px accent
        // border instead of a left-only 3px rule.
        .style(|theme: &Theme| {
            container::Style::default().border(
                Border::default()
                    .width(1)
                    .color(theme.palette().primary),
            )
        })
        .into(),
        PreviewBlock::Rule => container(text(""))
            .width(Fill)
            .height(1)
            .style(|theme: &Theme| {
                container::Style::default().background(rule_color(theme))
            })
            .into(),
    }
}

/// Map preview spans to iced rich spans. Text is cloned into owned
/// fragments, so the resulting spans outlive `spans` (any `'a` works).
fn rich_spans<'a>(
    spans: &[Span],
    prefix: Option<&str>,
    bold_base: bool,
    quote: bool,
) -> Vec<RichSpan<'a, (), Font>> {
    let mut out: Vec<RichSpan<'a, (), Font>> = Vec::with_capacity(spans.len() + 1);
    if let Some(prefix) = prefix {
        out.push(RichSpan::new(prefix.to_owned()));
    }
    for span in spans {
        out.push(to_rich_span(span, bold_base, quote));
    }
    out
}

fn to_rich_span<'a>(span: &Span, bold_base: bool, quote: bool) -> RichSpan<'a, (), Font> {
    let mut rich = RichSpan::new(span.text.clone());
    if let Some(font) = font_for_kind(&span.kind, bold_base, quote) {
        rich = rich.font(font);
    }
    if matches!(span.kind, SpanKind::Link(_)) {
        rich = rich.color(link_color()).underline(true);
    }
    rich
}

/// Pure span-kind → font mapping (no colour here; Link colour is applied
/// by the caller). `bold_base` = inside a heading, `quote` = inside a quote.
fn font_for_kind(kind: &SpanKind, bold_base: bool, quote: bool) -> Option<Font> {
    match kind {
        SpanKind::Plain => {
            if quote {
                Some(italic_font(bold_base))
            } else {
                None
            }
        }
        SpanKind::Bold => Some(Font {
            weight: Weight::Bold,
            ..Font::DEFAULT
        }),
        SpanKind::Italic => Some(italic_font(bold_base)),
        SpanKind::Code => Some(Font::MONOSPACE),
        SpanKind::Link(_) => None,
    }
}

fn italic_font(bold_base: bool) -> Font {
    Font {
        weight: if bold_base {
            Weight::Bold
        } else {
            Weight::Normal
        },
        style: FontStyle::Italic,
        ..Font::DEFAULT
    }
}

/// Fixed link accent (visible on light and dark themes). Span colours are
/// static `Color`s computed at construction, unlike container/text style
/// closures which receive the live theme.
fn link_color() -> Color {
    Color::from_rgb(0.36, 0.54, 0.95)
}

/// Per-block list prefixes, parallel to `blocks`: `Some("•  ")` for
/// unordered items, `Some("N.  ")` for ordered items (counter increments
/// per consecutive ordered item and resets on any non-ordered block,
/// unordered items included), `None` for non-list blocks.
fn list_prefixes(blocks: &[PreviewBlock]) -> Vec<Option<String>> {
    let mut counter = 0u32;
    blocks
        .iter()
        .map(|block| match block {
            PreviewBlock::ListItem { ordered: true, .. } => {
                counter += 1;
                Some(format!("{counter}.  "))
            }
            PreviewBlock::ListItem { ordered: false, .. } => {
                counter = 0;
                Some("\u{2022}  ".to_owned())
            }
            _ => {
                counter = 0;
                None
            }
        })
        .collect()
}

fn heading_size(level: u8) -> u16 {
    match level {
        1 => 26,
        2 => 22,
        3 => 19,
        4 => 17,
        5 => 16,
        6 => 15,
        _ => 15,
    }
}

fn heading_top_padding(level: u8) -> f32 {
    match level {
        1 => 24.0,
        2 => 20.0,
        3 => 16.0,
        _ => 12.0,
    }
}

/// Code block display text: verbatim except trailing newlines are dropped
/// (the container padding provides the bottom breathing room; a trailing
/// `\n` from the parser would otherwise add a blank line).
fn code_display_text(text: &str) -> &str {
    text.trim_end_matches('\n')
}

fn blend_color(a: Color, b: Color, t: f32) -> Color {
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

/// Slightly raised surface: theme background blended 8% toward theme text
/// (darker than the background on light themes, lighter on dark themes).
fn raised_surface(theme: &Theme) -> Color {
    let palette = theme.palette();
    blend_color(palette.background, palette.text, 0.08)
}

fn border_color(theme: &Theme) -> Color {
    let palette = theme.palette();
    blend_color(palette.background, palette.text, 0.20)
}

fn muted_color(theme: &Theme) -> Color {
    let mut color = theme.palette().text;
    color.a *= 0.7;
    color
}

fn rule_color(theme: &Theme) -> Color {
    let mut color = theme.palette().text;
    color.a *= 0.25;
    color
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(ordered: bool) -> PreviewBlock {
        PreviewBlock::ListItem {
            ordered,
            spans: vec![Span {
                text: "x".into(),
                kind: SpanKind::Plain,
            }],
        }
    }

    #[test]
    fn list_prefixes_counter_and_resets() {
        let blocks = vec![
            item(true),
            item(true),
            PreviewBlock::Paragraph { spans: vec![] },
            item(false),
            item(true),
            PreviewBlock::Heading {
                level: 1,
                spans: vec![],
            },
            item(true),
            item(true),
        ];
        assert_eq!(
            list_prefixes(&blocks),
            vec![
                Some("1.  ".to_owned()),
                Some("2.  ".to_owned()),
                None,
                Some("\u{2022}  ".to_owned()),
                Some("1.  ".to_owned()),
                None,
                Some("1.  ".to_owned()),
                Some("2.  ".to_owned()),
            ]
        );
        assert_eq!(list_prefixes(&[]), Vec::<Option<String>>::new());
    }

    #[test]
    fn heading_sizes_and_padding() {
        assert_eq!(heading_size(1), 26);
        assert_eq!(heading_size(2), 22);
        assert_eq!(heading_size(3), 19);
        assert_eq!(heading_size(4), 17);
        assert_eq!(heading_size(5), 16);
        assert_eq!(heading_size(6), 15);
        // Out-of-range levels fall back to the smallest heading size.
        assert_eq!(heading_size(0), 15);
        assert_eq!(heading_size(7), 15);
        assert!(heading_top_padding(1) > heading_top_padding(6));
        assert!(heading_top_padding(6) > 0.0);
    }

    #[test]
    fn font_for_kind_mapping() {
        assert_eq!(font_for_kind(&SpanKind::Plain, false, false), None);
        assert_eq!(font_for_kind(&SpanKind::Link("t".into()), false, false), None);

        let bold = font_for_kind(&SpanKind::Bold, false, false).unwrap();
        assert_eq!(bold.weight, Weight::Bold);
        assert_eq!(bold.style, FontStyle::Normal);

        let italic = font_for_kind(&SpanKind::Italic, false, false).unwrap();
        assert_eq!(italic.style, FontStyle::Italic);
        assert_eq!(italic.weight, Weight::Normal);

        // Inside a heading, italic keeps the heading's bold weight.
        let italic_bold = font_for_kind(&SpanKind::Italic, true, false).unwrap();
        assert_eq!(italic_bold.weight, Weight::Bold);

        assert_eq!(
            font_for_kind(&SpanKind::Code, false, false),
            Some(Font::MONOSPACE)
        );

        // Plain text in a quote is forced italic; elsewhere it inherits.
        let quote_plain = font_for_kind(&SpanKind::Plain, false, true).unwrap();
        assert_eq!(quote_plain.style, FontStyle::Italic);
    }

    #[test]
    fn raised_muted_and_rule_colors() {
        for theme in [Theme::Light, Theme::Dark] {
            let palette = theme.palette();
            let raised = raised_surface(&theme);
            assert_ne!(raised, palette.background);
            // Each channel lies between background and text.
            for (c, bg, tx) in [
                (raised.r, palette.background.r, palette.text.r),
                (raised.g, palette.background.g, palette.text.g),
                (raised.b, palette.background.b, palette.text.b),
            ] {
                assert!(c >= bg.min(tx) && c <= bg.max(tx), "channel {c} not between {bg} and {tx}");
            }
            let muted = muted_color(&theme);
            assert_eq!(muted.r, palette.text.r);
            assert!(muted.a < palette.text.a);
            assert!(rule_color(&theme).a < muted.a);
        }
    }

    #[test]
    fn code_display_text_trims_trailing_newlines() {
        assert_eq!(code_display_text("a\nb\n"), "a\nb");
        assert_eq!(code_display_text("a\n\n"), "a");
        assert_eq!(code_display_text("a"), "a");
        assert_eq!(code_display_text(""), "");
        assert_eq!(code_display_text("\n"), "");
    }
}
