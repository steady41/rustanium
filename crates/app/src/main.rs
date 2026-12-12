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
        .window_size(iced::Size::new(1280.0, 800.0))
        .run()
}
