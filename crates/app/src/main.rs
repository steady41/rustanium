//! Rustanium binary: thin entry point over the `app` library shell.

fn main() -> iced::Result {
    // First thing: enable file logging + the panic hook, before the GUI
    // exists, so a panic never surfaces as a silently closing window.
    let _ = app::logging::init();
    app::logging::log_line(&format!(
        "startup version={} os={} arch={} vault_arg={}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::args()
            .nth(1)
            .map(|a| !a.is_empty())
            .unwrap_or(false),
    ));

    // Single-instance guard: acquire before the GUI exists so a second
    // instance exits before touching session/vault/reindex (all inside
    // `app::new`). The binding lives until `run()` returns; its Drop
    // releases the lock. Contention is a graceful exit 0.
    let _instance_guard = match app::acquire_single_instance() {
        app::AcquireOutcome::Held(guard) => Some(guard),
        app::AcquireOutcome::Bypassed => None,
        app::AcquireOutcome::Contended { pid } => {
            let pid_text = pid
                .map(|p| p.to_string())
                .unwrap_or_else(|| "unknown".to_string());
            let msg = format!("Rustanium is already running (pid {pid_text})");
            app::logging::log_line(&format!("single-instance contention: {msg}"));
            eprintln!("{msg}");
            return Ok(());
        }
    };

    iced::application(app::new, app::update, app::view)
        .title(|_app: &app::App| "Rustanium".to_string())
        .theme(app::theme)
        .subscription(app::subscription)
        .window(window_settings())
        .font(include_bytes!("../assets/fonts/InterVariable.ttf"))
        .font(include_bytes!("../assets/fonts/JetBrainsMono.ttf"))
        .default_font(app::theme::ui_font())
        .run()
}

/// Initial window settings: size (previously `.window_size(...)`), the
/// embedded app icon, and — on Linux — the `rustanium` application id
/// (Wayland `app_id` / X11 WM_CLASS via winit's `with_name`), matching
/// the basename of `rustanium.desktop` so launchers/docks associate the
/// running window with the installed icon.
fn window_settings() -> iced::window::Settings {
    iced::window::Settings {
        size: iced::Size::new(1280.0, 800.0),
        icon: app_icon(),
        // Linux-only field shape (`PlatformSpecific` differs per OS);
        // elsewhere `..Default::default()` supplies the platform default.
        #[cfg(target_os = "linux")]
        platform_specific: iced::window::settings::PlatformSpecific {
            application_id: "rustanium".to_string(),
            override_redirect: false,
        },
        ..Default::default()
    }
}

/// Decode embedded PNG bytes into a window icon. Any failure (bad bytes,
/// decode error, dimension mismatch) logs a line and yields `None`, so
/// the window simply opens without an icon instead of failing startup.
/// Factored over raw bytes so the garbage-input path is unit-testable;
/// `iced::window::icon::from_rgba` itself is pure data (no GPU/winit).
fn icon_from_png_bytes(bytes: &[u8]) -> Option<iced::window::Icon> {
    let reader = match image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format() {
        Ok(reader) => reader,
        Err(e) => {
            app::logging::log_line(&format!("window icon: format guess failed: {e}"));
            return None;
        }
    };
    let decoded = match reader.decode() {
        Ok(decoded) => decoded,
        Err(e) => {
            app::logging::log_line(&format!("window icon: PNG decode failed: {e}"));
            return None;
        }
    };
    let (width, height) = (decoded.width(), decoded.height());
    let rgba = decoded.to_rgba8().into_raw();
    match iced::window::icon::from_rgba(rgba, width, height) {
        Ok(icon) => Some(icon),
        Err(e) => {
            app::logging::log_line(&format!("window icon rejected: {e}"));
            None
        }
    }
}

fn app_icon() -> Option<iced::window::Icon> {
    icon_from_png_bytes(include_bytes!("../assets/rustanium-512.png"))
}

#[cfg(test)]
mod tests {
    use super::{app_icon, icon_from_png_bytes};

    #[test]
    fn garbage_icon_bytes_yield_no_icon() {
        assert!(icon_from_png_bytes(b"not a png").is_none());
        assert!(icon_from_png_bytes(&[]).is_none());
    }

    #[test]
    fn embedded_icon_decodes() {
        assert!(app_icon().is_some());
    }
}
