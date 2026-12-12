//! Design tokens for app-shell: spacing, radii, surfaces, accent, text.
//! Dark-first; a light palette is provided but not wired to a toggle yet.

use iced::border;
use iced::theme::Palette;
use iced::widget::{button, container, scrollable, text_editor, text_input};
use iced::{Background, Border, Color, Font, Shadow, Theme, Vector};

// Spacing scale (logical px).
pub const SPACE_4: f32 = 4.0;
pub const SPACE_8: f32 = 8.0;
pub const SPACE_12: f32 = 12.0;
pub const SPACE_16: f32 = 16.0;
pub const SPACE_24: f32 = 24.0;

// Corner radii (logical px).
pub const RADIUS_SM: f32 = 6.0;
pub const RADIUS_MD: f32 = 10.0;

// Dark surfaces: sidebar recessed, canvas main, floating raised.
pub const SURFACE_SIDEBAR: Color = Color::from_rgb8(0x19, 0x1B, 0x20);
pub const SURFACE_CANVAS: Color = Color::from_rgb8(0x22, 0x24, 0x2B);
pub const SURFACE_FLOATING: Color = Color::from_rgb8(0x2C, 0x2F, 0x38);
/// White at 5% alpha — hairline borders on dark surfaces (design pass:
/// was 8%, read as a hard box outline on every panel).
pub const BORDER: Color = Color::from_rgba8(255, 255, 255, 0.05);
pub const ACCENT: Color = Color::from_rgb8(0x62, 0xC9, 0xA7);
/// Accent at 12% alpha (design pass: was 18%) — selected-row wash and
/// text-input selection colour; softer so selection reads as a tint.
pub const ACCENT_SOFT: Color = Color::from_rgba8(0x62, 0xC9, 0xA7, 0.12);
pub const TEXT_PRIMARY: Color = Color::from_rgb8(0xE8, 0xE9, 0xEC);
/// Muted text, kept at #9BA0AA for this prototype: the accessibility audit
/// (A11Y.md) was not present when this was written, and DESIGN_NOTES cites
/// no contrast ratio for this value. Computed WCAG relative-luminance
/// contrast (prototype, 2026-12-10): 6.56:1 on SURFACE_SIDEBAR #191B20,
/// 5.90:1 on SURFACE_CANVAS #22242B, 5.09:1 on SURFACE_FLOATING #2C2F38 —
/// passes AA for normal text on all three. Swap in the A11Y-corrected hex
/// here when that audit lands.
pub const TEXT_MUTED: Color = Color::from_rgb8(0x9B, 0xA0, 0xAA);

// Embedded font families (registered in main.rs via include_bytes!).
// Internal family names verified from the shipped files' name tables with
// fc-scan/fc-query (fontTools not installed): InterVariable.ttf reports
// family "Inter Variable" (NOT "Inter"), JetBrainsMono[wght].ttf reports
// "JetBrains Mono". TODO(integrator, first screenshot): if Inter text
// renders in a fallback font, the runtime may be matching on the
// candidate name "Inter" instead — change FONT_UI and re-shoot.
pub const FONT_UI: &str = "Inter Variable";
pub const FONT_MONO: &str = "JetBrains Mono";

/// UI font (Inter variable). Weight axis is selectable at call sites via
/// `Font { weight: iced::font::Weight::Semibold, ..ui_font() }`.
pub fn ui_font() -> Font {
    Font::with_name(FONT_UI)
}

/// Monospace font (JetBrains Mono variable) for code surfaces. Prefer this
/// over the generic `Font::MONOSPACE`, which resolves to a system font.
pub fn mono_font() -> Font {
    Font::with_name(FONT_MONO)
}

// Light variants (cheap mirror of the dark tokens above).
pub const LIGHT_SURFACE_SIDEBAR: Color = Color::from_rgb8(0xEC, 0xEE, 0xF1);
pub const LIGHT_SURFACE_CANVAS: Color = Color::WHITE;
pub const LIGHT_SURFACE_FLOATING: Color = Color::from_rgb8(0xF4, 0xF5, 0xF7);
/// Black at 5% alpha — hairline borders on light surfaces (design pass:
/// was 8%, matching the dark BORDER softening).
pub const LIGHT_BORDER: Color = Color::from_rgba8(0, 0, 0, 0.05);
pub const LIGHT_ACCENT: Color = Color::from_rgb8(0x2F, 0x7D, 0x5F);
pub const LIGHT_TEXT_PRIMARY: Color = Color::from_rgb8(0x1E, 0x20, 0x26);
pub const LIGHT_TEXT_MUTED: Color = Color::from_rgb8(0x6B, 0x70, 0x7A);

/// The app's dark theme (default).
pub fn dark_theme() -> Theme {
    Theme::custom(
        "app-shell-dark",
        Palette {
            background: SURFACE_CANVAS,
            text: TEXT_PRIMARY,
            primary: ACCENT,
            ..Palette::DARK
        },
    )
}

/// The app's light theme (defined, not yet toggled in the UI).
pub fn light_theme() -> Theme {
    Theme::custom(
        "app-shell-light",
        Palette {
            background: LIGHT_SURFACE_CANVAS,
            text: LIGHT_TEXT_PRIMARY,
            primary: LIGHT_ACCENT,
            ..Palette::LIGHT
        },
    )
}

/// Full-height panel surface: flat corners, hairline border all round.
pub fn panel(color: Color) -> container::Style {
    container::Style::default()
        .background(color)
        .border(Border {
            color: BORDER,
            width: 1.0,
            radius: border::radius(0.0),
        })
}

/// Raised floating surface: SURFACE_FLOATING + soft shadow (black 35%
/// alpha, offset (0, 4), blur 16). For palette/menus/dropdowns only —
/// conservative variant, no blur/glass (iced 0.14 container Style supports
/// `shadow`, verified in DESIGN_NOTES §6). Usage:
/// `container(..).style(|_| floating_style())`.
pub fn floating_style() -> container::Style {
    container::Style::default()
        .background(SURFACE_FLOATING)
        .shadow(Shadow {
            color: Color::from_rgba8(0, 0, 0, 0.35),
            offset: Vector::new(0.0, 4.0),
            blur_radius: 16.0,
        })
}

/// Palette/dropdown card: floating surface + hairline border + MD radius.
/// Usage: `container(..).style(|_| palette_style())`.
pub fn palette_style() -> container::Style {
    floating_style().border(Border {
        color: BORDER,
        width: 1.0,
        radius: border::radius(RADIUS_MD),
    })
}

/// Accent selection bar for nav rows: a 3px-wide, full-height accent fill.
/// iced 0.14 `Border` has no per-side widths, so compose the row instead:
/// `row![container("").width(3).height(Fill).style(|_| selection_bar_style()), content]`
/// inside the row's button/container, paired with the ACCENT_SOFT wash
/// from `nav_button_style` — replaces the old filled-block selection.
pub fn selection_bar_style() -> container::Style {
    container::Style::default().background(ACCENT)
}

/// Code-block surface for the preview: raised background + hairline border
/// + SM radius (6px). Padding is the caller's job (the preview widget
/// already applies its own padding around code blocks).
/// Usage: `container(code).style(|_| code_surface_style())`.
pub fn code_surface_style() -> container::Style {
    container::Style::default()
        .background(SURFACE_FLOATING)
        .border(Border {
            color: BORDER,
            width: 1.0,
            radius: border::radius(RADIUS_SM),
        })
}

/// Row style for file-tree entries and ghost toolbar buttons.
/// Selected rows get a soft accent wash; hover gets the floating surface.
pub fn nav_button_style(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme: &Theme, status: button::Status| {
        let (background, text_color) = if selected {
            (Some(Background::Color(ACCENT_SOFT)), TEXT_PRIMARY)
        } else {
            match status {
                button::Status::Hovered | button::Status::Pressed => {
                    (Some(Background::Color(SURFACE_FLOATING)), TEXT_PRIMARY)
                }
                _ => (None, TEXT_MUTED),
            }
        };
        button::Style {
            background,
            text_color,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: border::radius(RADIUS_SM),
            },
            ..button::Style::default()
        }
    }
}

/// Search field style: floating surface, muted placeholder.
/// Focused: accent border (visible focus ring, A11Y.md R1); every other
/// status keeps the original hairline border unchanged.
pub fn search_style(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let (border_color, border_width) = if matches!(status, text_input::Status::Focused { .. }) {
        (ACCENT, 2.0)
    } else {
        (BORDER, 1.0)
    };
    text_input::Style {
        background: Background::Color(SURFACE_FLOATING),
        border: Border {
            color: border_color,
            width: border_width,
            radius: border::radius(RADIUS_MD),
        },
        icon: TEXT_MUTED,
        placeholder: TEXT_MUTED,
        value: TEXT_PRIMARY,
        selection: ACCENT_SOFT,
    }
}

/// Editor style: flush with the canvas panel it sits on (UI_SCREENSHOT_AUDIT
/// C1/P1-1) — the widget must not paint its own box over the pane. Background
/// is the panel's SURFACE_CANVAS (same token as `theme::panel(SURFACE_CANVAS)`
/// in `center_pane`); the border is transparent/zero except when focused,
/// where the iced default's accent (palette `primary.strong`) is kept as the
/// ACCENT focus cue. Selection fill uses ACCENT_SOFT instead of the derived
/// palette `primary.weak` (contrast rationale: A11Y.md R2). Placeholder/value
/// colours are taken unchanged from the iced default.
pub fn editor_style(theme: &Theme, status: text_editor::Status) -> text_editor::Style {
    let iced_default = text_editor::default(theme, status);
    let (border_color, border_width) = if matches!(status, text_editor::Status::Focused { .. }) {
        (ACCENT, 1.0)
    } else {
        (Color::TRANSPARENT, 0.0)
    };
    text_editor::Style {
        background: Background::Color(SURFACE_CANVAS),
        border: Border {
            color: border_color,
            width: border_width,
            radius: border::radius(0.0),
        },
        placeholder: iced_default.placeholder,
        value: iced_default.value,
        selection: ACCENT_SOFT,
    }
}

/// Scrollbar style: transparent track (`background: None`) and a quiet
/// `SURFACE_FLOATING` thumb with a `BORDER` hairline + SM radius (same
/// surface combo as `code_surface_style`). The iced default paints the
/// rail/thumb from the palette (`background.weak`/`background.strongest`)
/// and brightens the thumb to `primary` on hover/drag — the thick
/// grey-violet strip at the tree's right edge in UI_SCREENSHOT_AUDIT §5
/// G1. Status is deliberately ignored beyond the spread below: the thumb
/// never flashes accent, and its width still comes from the widget's
/// default `Scrollbar` (width is a `Direction` property, not part of
/// `scrollable::Style`), keeping hit area and layout unchanged.
/// Container/gap/auto-scroll stay at the iced defaults via the spread,
/// mirroring `editor_style`.
/// Usage: `scrollable(..).style(scrollbar_style)`.
pub fn scrollbar_style(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let rail = scrollable::Rail {
        background: None,
        border: Border::default(),
        scroller: scrollable::Scroller {
            background: Background::Color(SURFACE_FLOATING),
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: border::radius(RADIUS_SM),
            },
        },
    };
    scrollable::Style {
        vertical_rail: rail,
        horizontal_rail: rail,
        ..scrollable::default(theme, status)
    }
}
