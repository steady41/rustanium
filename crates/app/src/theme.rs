//! Design tokens for app-shell: spacing, radii, surfaces, accent, text.
//! Dark-first; a light palette is provided but not wired to a toggle yet.

use iced::border;
use iced::theme::Palette;
use iced::widget::{button, container, text_editor, text_input};
use iced::{Background, Border, Color, Theme};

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
/// White at ~8% alpha — hairline borders on dark surfaces.
pub const BORDER: Color = Color::from_rgba8(255, 255, 255, 0.08);
pub const ACCENT: Color = Color::from_rgb8(0x62, 0xC9, 0xA7);
pub const ACCENT_SOFT: Color = Color::from_rgba8(0x62, 0xC9, 0xA7, 0.18);
pub const TEXT_PRIMARY: Color = Color::from_rgb8(0xE8, 0xE9, 0xEC);
pub const TEXT_MUTED: Color = Color::from_rgb8(0x9B, 0xA0, 0xAA);

// Light variants (cheap mirror of the dark tokens above).
pub const LIGHT_SURFACE_SIDEBAR: Color = Color::from_rgb8(0xEC, 0xEE, 0xF1);
pub const LIGHT_SURFACE_CANVAS: Color = Color::WHITE;
pub const LIGHT_SURFACE_FLOATING: Color = Color::from_rgb8(0xF4, 0xF5, 0xF7);
/// Black at ~8% alpha — hairline borders on light surfaces.
pub const LIGHT_BORDER: Color = Color::from_rgba8(0, 0, 0, 0.08);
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

/// Editor style: the iced default in every respect except the selection
/// fill, which uses ACCENT_SOFT instead of the derived palette
/// `primary.weak` (contrast rationale: A11Y.md R2).
pub fn editor_style(theme: &Theme, status: text_editor::Status) -> text_editor::Style {
    text_editor::Style {
        selection: ACCENT_SOFT,
        ..text_editor::default(theme, status)
    }
}
