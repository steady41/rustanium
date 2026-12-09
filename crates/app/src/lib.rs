//! Rustanium app shell: top bar / left files / center pane grid /
//! right inspector / status bar. Placeholders only — no real editor, vault,
//! search, or sync yet (wave 2b wires those in).

// Tokens include the reserved light palette, unused until a theme toggle lands.
#[allow(dead_code)]
pub mod theme;

use iced::keyboard::{self, Key};
use iced::widget::{button, column, container, pane_grid, row, scrollable, text, text_input};
use iced::{Alignment, Element, Fill, Subscription, Task, Theme};

use theme::{
    SPACE_12, SPACE_16, SPACE_24, SPACE_4, SPACE_8, SURFACE_CANVAS, SURFACE_SIDEBAR, TEXT_MUTED,
    TEXT_PRIMARY,
};

const LEFT_WIDTH: f32 = 240.0;
const RIGHT_WIDTH: f32 = 260.0;

/// Static sample file tree (placeholder until the vault layer lands).
const FILES: [&str; 6] = [
    "Inbox.md",
    "Projects / app-shell plan.md",
    "Projects / release checklist.md",
    "People / Ada.md",
    "Reading / paper notes.md",
    "Archive / 2025 retro.md",
];

const EDITOR_PLACEHOLDER: &str = "Untitled note\n\
\n\
This pane is a placeholder. The real editor will be dropped in here.\n\
Selection, splitting and resizing are already wired through pane_grid;\n\
there is just one pane for now, so there is nothing to split yet.\n\
\n\
- Ctrl+B toggles the file sidebar\n\
- Ctrl+Shift+B toggles the inspector\n";

/// Application state. Kept flat on purpose: later agents add fields here
/// (vault path, editor state, link graph) instead of nesting screens.
pub struct App {
    pub show_left: bool,
    pub show_right: bool,
    pub panes: pane_grid::State<()>,
    pub selected_file: usize,
    pub search_query: String,
}

#[derive(Debug, Clone)]
pub enum Message {
    ToggleLeft,
    ToggleRight,
    SelectFile(usize),
    SearchChanged(String),
    PaneDragged(pane_grid::DragEvent),
    PaneResized(pane_grid::ResizeEvent),
}

pub fn new() -> App {
    let (panes, _first_pane) = pane_grid::State::new(());
    App {
        show_left: true,
        show_right: true,
        panes,
        selected_file: 0,
        search_query: String::new(),
    }
}

pub fn update(app: &mut App, message: Message) -> Task<Message> {
    match message {
        Message::ToggleLeft => app.show_left = !app.show_left,
        Message::ToggleRight => app.show_right = !app.show_right,
        Message::SelectFile(index) => app.selected_file = index,
        Message::SearchChanged(query) => app.search_query = query,
        Message::PaneDragged(pane_grid::DragEvent::Dropped { pane, target, .. }) => {
            if let pane_grid::Target::Pane(other, _) = target {
                if pane != other {
                    app.panes.swap(pane, other);
                }
            }
        }
        Message::PaneDragged(_) => {}
        Message::PaneResized(event) => app.panes.resize(event.split, event.ratio),
    }
    Task::none()
}

/// Ctrl+B toggles the left sidebar, Ctrl+Shift+B the right inspector.
/// No timer subscription: the app only redraws on real events.
pub fn subscription(_app: &App) -> Subscription<Message> {
    keyboard::listen().filter_map(|event| match event {
        keyboard::Event::KeyPressed {
            key,
            modifiers,
            repeat: false,
            ..
        } if modifiers.control() => match key.as_ref() {
            Key::Character(c) if c.eq_ignore_ascii_case("b") => Some(if modifiers.shift() {
                Message::ToggleRight
            } else {
                Message::ToggleLeft
            }),
            _ => None,
        },
        _ => None,
    })
}

pub fn theme(_app: &App) -> Theme {
    theme::dark_theme()
}

pub fn view(app: &App) -> Element<'_, Message> {
    let mut middle = row![].height(Fill).spacing(0);
    if app.show_left {
        middle = middle.push(left_sidebar(app));
    }
    middle = middle.push(center_pane(app));
    if app.show_right {
        middle = middle.push(right_inspector());
    }

    column![top_bar(app), middle, status_bar()]
        .height(Fill)
        .into()
}

fn top_bar(app: &App) -> Element<'_, Message> {
    let toggle = |label: &'static str, selected: bool, msg: Message| {
        button(text(label).size(13))
            .style(theme::nav_button_style(selected))
            .padding([SPACE_4, SPACE_8])
            .on_press(msg)
    };

    row![
        toggle("Files", app.show_left, Message::ToggleLeft),
        text("Rustanium").size(14).color(TEXT_PRIMARY),
        text_input("Search notes…", &app.search_query)
            .on_input(Message::SearchChanged)
            .style(theme::search_style)
            .padding([SPACE_4, SPACE_12])
            .width(Fill),
        toggle("Inspector", app.show_right, Message::ToggleRight),
    ]
    .align_y(Alignment::Center)
    .spacing(SPACE_12)
    .height(44)
    .padding([0.0, SPACE_12])
    .into()
}

fn left_sidebar(app: &App) -> Element<'_, Message> {
    let mut files = column![].spacing(SPACE_4).padding([SPACE_8, SPACE_12]);
    for (index, name) in FILES.iter().enumerate() {
        files = files.push(
            button(text(*name).size(13).width(Fill))
                .width(Fill)
                .style(theme::nav_button_style(index == app.selected_file))
                .padding([SPACE_4, SPACE_8])
                .on_press(Message::SelectFile(index)),
        );
    }

    let body = column![
        text("Files").size(13).color(TEXT_MUTED),
        scrollable(files).height(Fill),
    ]
    .spacing(SPACE_8)
    .padding([SPACE_12, 0.0]);

    container(body)
        .width(LEFT_WIDTH)
        .height(Fill)
        .style(|_| theme::panel(SURFACE_SIDEBAR))
        .into()
}

fn center_pane(_app: &App) -> Element<'_, Message> {
    pane_grid(&_app.panes, |_pane, _state, _maximized| {
        pane_grid::Content::new(
            container(
                text(EDITOR_PLACEHOLDER)
                    .size(15)
                    .color(TEXT_PRIMARY)
                    .width(Fill),
            )
            .padding(SPACE_24)
            .width(Fill)
            .height(Fill)
            .style(|_| theme::panel(SURFACE_CANVAS)),
        )
        .title_bar(pane_grid::TitleBar::new(text("Untitled note").size(13)))
    })
    .width(Fill)
    .height(Fill)
    .spacing(0)
    .on_drag(Message::PaneDragged)
    .on_resize(10, Message::PaneResized)
    .into()
}

fn right_inspector() -> Element<'static, Message> {
    let body = scrollable(
        column![
            section("Backlinks", &["app-shell plan", "release checklist"]),
            section("Outline", &["Design tokens", "Layout", "Open questions"]),
            section("Tags", &["#skeleton", "#iced"]),
        ]
        .spacing(SPACE_24)
        .padding(SPACE_16),
    )
    .height(Fill);

    container(body)
        .width(RIGHT_WIDTH)
        .height(Fill)
        .style(|_| theme::panel(SURFACE_SIDEBAR))
        .into()
}

fn section<'a>(title: &'static str, rows: &'a [&'a str]) -> Element<'a, Message> {
    let mut col = column![text(title.to_uppercase()).size(12).color(TEXT_MUTED)].spacing(SPACE_8);
    for row in rows {
        col = col.push(text(*row).size(13).color(TEXT_PRIMARY));
    }
    col.into()
}

fn status_bar() -> Element<'static, Message> {
    row![
        text("vault: sample-vault").size(12).color(TEXT_MUTED),
        text("0 words").size(12).color(TEXT_MUTED),
        text("sync: off").size(12).color(TEXT_MUTED),
    ]
    .spacing(SPACE_24)
    .padding([SPACE_4, SPACE_12])
    .height(28)
    .align_y(Alignment::Center)
    .into()
}


