//! Rustanium binary: thin entry point over the `app` library shell.

fn main() -> iced::Result {
    iced::application(app::new, app::update, app::view)
        .title(|_app: &app::App| "Rustanium".to_string())
        .theme(app::theme)
        .subscription(app::subscription)
        .window_size(iced::Size::new(1280.0, 800.0))
        .run()
}
