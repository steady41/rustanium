//! Preview widget: render [`PreviewBlock`]s (from [`crate::render_preview`])
//! as an iced `Element` column.
//!
//! The caller owns scrolling: [`preview_view`] returns a plain column with
//! no `scrollable` inside, ready to be wrapped by the app shell.
//!
//! Links are styled (accent colour + underline) in both variants.
//! [`preview_view`] leaves them inert: spans carry no link payload, so
//! the rich-text widget never treats them as clickable. [`preview_view_linked`]
//! instead attaches each link destination `String` as the span's link
//! payload and converts clicks to caller messages with
//! `Rich::on_link_click` (iced 0.14: `Span<'a, Link, Font>` is generic over
//! a payload `Link` — here the destination — and `on_link_click` is
//! `Fn(Link) -> Message`). Resolving/opening the destination (wikilink
//! target, markdown link, or URL) is the app shell's job.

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
    preview_view_with::<'a, Message, ()>(blocks, &no_link, None::<fn(()) -> Message>)
}

/// Like [`preview_view`], but link spans are clickable: clicking one calls
/// `on_link` with the link destination (for markdown links the verbatim
/// `dest_url`; for wikilinks the target as written, e.g. `My Note` or
/// `Note#Section` — see [`crate::preview::SpanKind::Link`]) and publishes
/// the returned `Message`. Image destinations arrive the same way (the
/// preview parser reports images as link spans), so the caller decides
/// what to do with non-note destinations.
///
/// `on_link` must be `Clone` because one clone is handed to each rich-text
/// block that needs a click handler. A plain variant constructor such as
/// `Message::OpenPreviewLink` (a `fn(String) -> Message` pointer) satisfies
/// this trivially. No bound is imposed on `Message` beyond `'a`: the
/// destination `String` is the rich-text link payload (iced requires link
/// payloads to be `Clone + 'static`, which `String` is), and conversion to
/// `Message` happens at click time, not at construction.
pub fn preview_view_linked<'a, Message>(
    blocks: &[PreviewBlock],
    on_link: impl Fn(String) -> Message + Clone + 'a,
) -> Element<'a, Message>
where
    Message: 'a,
{
    preview_view_with::<'a, Message, String>(blocks, &string_link, Some(on_link))
}

/// Single rendering path behind [`preview_view`] and
/// [`preview_view_linked`]. `Link` is the rich-text span link-payload type
/// (`()` for inert links, `String` destination for clickable ones);
/// `link_for` decides, per destination, whether a span carries a payload,
/// and `on_link_click` (when present) is attached to every rich-text block.
fn preview_view_with<'a, Message, Link>(
    blocks: &[PreviewBlock],
    link_for: &dyn Fn(&str) -> Option<Link>,
    on_link_click: Option<impl Fn(Link) -> Message + Clone + 'a>,
) -> Element<'a, Message>
where
    Message: 'a,
    Link: Clone + 'static,
{
    let prefixes = list_prefixes(blocks);
    let mut col = Column::new().width(Fill).spacing(12);
    for (block, prefix) in blocks.iter().zip(prefixes.iter()) {
        col = col.push(block_element_with(
            block,
            prefix.as_deref(),
            link_for,
            on_link_click.clone(),
        ));
    }
    col.into()
}

fn block_element_with<'a, Message, Link>(
    block: &PreviewBlock,
    list_prefix: Option<&str>,
    link_for: &dyn Fn(&str) -> Option<Link>,
    on_link_click: Option<impl Fn(Link) -> Message + 'a>,
) -> Element<'a, Message>
where
    Message: 'a,
    Link: Clone + 'static,
{
    match block {
        PreviewBlock::Heading { level, spans } => {
            let size = f32::from(heading_size(*level));
            let rich = rich_text(rich_spans(spans, None, true, false, link_for));
            let rich = match on_link_click {
                Some(f) => rich.on_link_click(f),
                None => rich,
            };
            let rich = rich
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
            let rich = rich_text(rich_spans(spans, None, false, false, link_for));
            let rich = match on_link_click {
                Some(f) => rich.on_link_click(f),
                None => rich,
            };
            rich.size(16)
                .line_height(LineHeight::Relative(1.55))
                .width(Fill)
                .into()
        }
        PreviewBlock::ListItem { spans, .. } => {
            let rich = rich_text(rich_spans(spans, list_prefix, false, false, link_for));
            let rich = match on_link_click {
                Some(f) => rich.on_link_click(f),
                None => rich,
            };
            rich.size(16)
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
        PreviewBlock::Quote { spans } => {
            let rich = rich_text(rich_spans(spans, None, false, true, link_for));
            let rich = match on_link_click {
                Some(f) => rich.on_link_click(f),
                None => rich,
            };
            container(
                rich.size(16)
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
            .into()
        }
        PreviewBlock::Rule => container(text(""))
            .width(Fill)
            .height(1)
            .style(|theme: &Theme| {
                container::Style::default().background(rule_color(theme))
            })
            .into(),
    }
}

/// Destination of a link span, if any: the verbatim markdown destination
/// or wikilink target (including any `#heading` fragment) carried by
/// [`SpanKind::Link`]. Every other kind — including image destinations,
/// which the preview parser also reports as `Link` — maps as documented
/// on [`SpanKind::Link`]; non-link kinds yield `None`.
fn span_link_target(kind: &SpanKind) -> Option<&str> {
    match kind {
        SpanKind::Link(dest) => Some(dest.as_str()),
        _ => None,
    }
}

/// Inert-mode link converter: never attaches a payload, so spans render
/// exactly as [`preview_view`] always has (styled, not clickable).
fn no_link(_dest: &str) -> Option<()> {
    None
}

/// Linked-mode link converter: the destination itself is the payload.
fn string_link(dest: &str) -> Option<String> {
    Some(dest.to_owned())
}

/// Map preview spans to iced rich spans. Text is cloned into owned
/// fragments, so the resulting spans outlive `spans` (any `'a` works).
fn rich_spans<'a, Link>(
    spans: &[Span],
    prefix: Option<&str>,
    bold_base: bool,
    quote: bool,
    link_for: &dyn Fn(&str) -> Option<Link>,
) -> Vec<RichSpan<'a, Link, Font>> {
    let mut out: Vec<RichSpan<'a, Link, Font>> = Vec::with_capacity(spans.len() + 1);
    if let Some(prefix) = prefix {
        out.push(RichSpan::new(prefix.to_owned()));
    }
    for span in spans {
        out.push(to_rich_span(span, bold_base, quote, link_for));
    }
    out
}

fn to_rich_span<'a, Link>(
    span: &Span,
    bold_base: bool,
    quote: bool,
    link_for: &dyn Fn(&str) -> Option<Link>,
) -> RichSpan<'a, Link, Font> {
    let mut rich = RichSpan::new(span.text.clone());
    if let Some(font) = font_for_kind(&span.kind, bold_base, quote) {
        rich = rich.font(font);
    }
    if matches!(span.kind, SpanKind::Link(_)) {
        // Styling is unconditional (identical in both modes); only the
        // click payload depends on `link_for`.
        rich = rich.color(link_color()).underline(true);
        if let Some(dest) = span_link_target(&span.kind) {
            if let Some(link) = link_for(dest) {
                rich = rich.link(link);
            }
        }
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

    #[test]
    fn span_link_target_mapping() {
        // Markdown-link destination, verbatim.
        assert_eq!(
            span_link_target(&SpanKind::Link("https://example.com".into())),
            Some("https://example.com")
        );
        // Wikilink target, verbatim — including a #heading fragment.
        assert_eq!(
            span_link_target(&SpanKind::Link("My Note".into())),
            Some("My Note")
        );
        assert_eq!(
            span_link_target(&SpanKind::Link("Note#Section".into())),
            Some("Note#Section")
        );
        // An empty destination passes through untouched (the caller's
        // resolver decides what to do with it).
        assert_eq!(span_link_target(&SpanKind::Link(String::new())), Some(""));
        // Every non-link kind yields no payload.
        assert_eq!(span_link_target(&SpanKind::Plain), None);
        assert_eq!(span_link_target(&SpanKind::Bold), None);
        assert_eq!(span_link_target(&SpanKind::Italic), None);
        assert_eq!(span_link_target(&SpanKind::Code), None);
    }

    #[test]
    fn link_converters_match_modes() {
        // Inert mode never attaches a payload.
        assert_eq!(no_link("https://example.com"), None);
        assert_eq!(no_link("My Note"), None);
        // Linked mode carries the destination verbatim.
        assert_eq!(
            string_link("https://example.com"),
            Some("https://example.com".to_owned())
        );
        assert_eq!(string_link("My Note"), Some("My Note".to_owned()));
        assert_eq!(string_link(""), Some(String::new()));
    }

    #[test]
    fn span_link_targets_from_rendered_preview() {
        let blocks = crate::preview::render_preview(
            "See [[My Note|the note]] and [docs](https://example.com) plus [[Note#Section]]\n",
        );
        let targets: Vec<Option<&str>> = blocks
            .iter()
            .flat_map(|block| match block {
                PreviewBlock::Paragraph { spans }
                | PreviewBlock::Heading { spans, .. }
                | PreviewBlock::ListItem { spans, .. }
                | PreviewBlock::Quote { spans } => {
                    spans.iter().map(|s| span_link_target(&s.kind)).collect::<Vec<_>>()
                }
                PreviewBlock::CodeBlock { .. } | PreviewBlock::Rule => Vec::new(),
            })
            .collect();
        assert_eq!(
            targets,
            vec![
                None,
                Some("My Note"),
                None,
                Some("https://example.com"),
                None,
                Some("Note#Section"),
            ]
        );
    }
}
