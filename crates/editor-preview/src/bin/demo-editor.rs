//! Demo for the markdown highlighter (and a wiring proof for the preview
//! renderer): a `TextEditor` over sample markdown, with a toggle button
//! switching highlighting on/off, and a live preview-block count.
//!
//! Run: `cargo run --bin demo-editor`

use editor_preview::{
    render_preview, to_format, MarkdownHighlighter, MarkdownSettings,
};
use iced::widget::{button, column, text, text_editor};
use iced::{Element, Fill, Task};

const SAMPLE: &str = "\
# Demo note **bold heading**

A paragraph with *italic*, `inline code`, a [link](https://example.com),
a [[Wikilink|wikilink with alias]] and a #demo tag.

> A quote with **bold** inside.

- first bullet
- second bullet with `code`

1. numbered item

```rust
fn main() {
    // fenced code: **no markdown in here**
}
```

---
End of note.
";

struct State {
    content: text_editor::Content,
    highlight: bool,
}

#[derive(Debug, Clone)]
enum Message {
    Edit(text_editor::Action),
    ToggleHighlight,
}

fn new() -> State {
    State {
        content: text_editor::Content::with_text(SAMPLE),
        highlight: true,
    }
}

fn update(state: &mut State, message: Message) -> Task<Message> {
    match message {
        Message::Edit(action) => state.content.perform(action),
        Message::ToggleHighlight => state.highlight = !state.highlight,
    }
    Task::none()
}

fn view(state: &State) -> Element<'_, Message> {
    let editor = text_editor(&state.content)
        .placeholder("Type markdown here...")
        .on_action(Message::Edit)
        .height(Fill);

    // The two branches have different TextEditor type parameters
    // (PlainText vs MarkdownHighlighter); both convert into Element.
    let editor: Element<'_, Message> = if state.highlight {
        editor
            .highlight_with::<MarkdownHighlighter>(MarkdownSettings::default(), to_format)
            .into()
    } else {
        editor.into()
    };

    let toggle_label = if state.highlight {
        "Highlighting: ON (click to disable)"
    } else {
        "Highlighting: OFF (click to enable)"
    };
    let preview_blocks = render_preview(&state.content.text()).len();

    column![
        button(text(toggle_label)).on_press(Message::ToggleHighlight),
        text(format!("preview blocks: {preview_blocks}")),
        editor,
    ]
    .spacing(10)
    .padding(10)
    .into()
}

fn theme(_state: &State) -> iced::Theme {
    iced::Theme::TokyoNight
}

pub fn main() -> iced::Result {
    iced::application(new, update, view).theme(theme).run()
}
