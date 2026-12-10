//! Minimal local file logging + panic hook (std-only, no crates).
//!
//! - Logs go to a single local file (see [`resolve_log_path`]); nothing
//!   is sent over the network and there is no telemetry.
//! - All I/O is best-effort: logging never panics and never propagates
//!   errors to the caller. The panic hook additionally chains to the
//!   previously installed hook (usually the default stderr printer).
//! - Call [`init`] once, first thing in `main()`, before anything can
//!   panic. [`log_line`] called before `init()` is a no-op.

use std::backtrace::Backtrace;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// Rotate (rename to `rustanium.log.old`) once the log exceeds this size.
const MAX_LOG_BYTES: u64 = 1_000_000;

static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

/// Resolve the log path, create its parent directory, install the panic
/// hook, and append a `log opened` line.
///
/// Path resolution: `$RUSTANIUM_LOG` if set and non-empty; otherwise
/// Linux `$XDG_STATE_HOME/rustanium/rustanium.log` (fallback
/// `~/.local/state/rustanium/rustanium.log`), macOS
/// `~/Library/Logs/Rustanium/rustanium.log`, Windows
/// `%LOCALAPPDATA%\Rustanium\logs\rustanium.log`.
///
/// Returns the log path, or `None` if it could not be resolved/created
/// (logging is then disabled; the app runs unaffected). Calling `init`
/// a second time is a no-op returning the first path.
pub fn init() -> Option<PathBuf> {
    if let Some(existing) = LOG_PATH.get() {
        return Some(existing.clone());
    }
    let path = resolve_log_path()?;
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return None;
        }
    }
    // Set before installing the hook so log_line works from other code.
    let _ = LOG_PATH.set(path.clone());

    let hook_path = path.clone();
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Writing the panic record must never panic recursively.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let payload: String =
                if let Some(s) = info.payload().downcast_ref::<&str>() {
                    (*s).to_string()
                } else if let Some(s) = info.payload().downcast_ref::<String>() {
                    s.clone()
                } else {
                    "unknown payload".to_string()
                };
            let location = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown location".to_string());
            let backtrace = Backtrace::capture();
            append_line(
                &hook_path,
                &format!("PANIC payload={payload:?} location={location}\n{backtrace}"),
            );
        }));
        // Chain to the previously installed hook (default: stderr).
        previous_hook(info);
    }));

    append_line(&path, "log opened");
    Some(path)
}

/// Append one timestamped line (`<utc> <msg>`) to the log file.
///
/// Best-effort: before [`init()`] this is a no-op; I/O errors are
/// ignored and this function never panics.
pub fn log_line(msg: &str) {
    let Some(path) = LOG_PATH.get() else {
        return;
    };
    append_line(path, msg);
}

fn resolve_log_path() -> Option<PathBuf> {
    if let Some(override_path) = non_empty_env("RUSTANIUM_LOG") {
        return Some(PathBuf::from(override_path));
    }
    if cfg!(target_os = "windows") {
        let base = non_empty_env("LOCALAPPDATA")?;
        return Some(
            PathBuf::from(base)
                .join("Rustanium")
                .join("logs")
                .join("rustanium.log"),
        );
    }
    if cfg!(target_os = "macos") {
        let home = home_dir()?;
        return Some(
            home.join("Library")
                .join("Logs")
                .join("Rustanium")
                .join("rustanium.log"),
        );
    }
    // Linux and other Unix fallbacks.
    if let Some(state_home) = non_empty_env("XDG_STATE_HOME") {
        return Some(
            PathBuf::from(state_home)
                .join("rustanium")
                .join("rustanium.log"),
        );
    }
    let home = home_dir()?;
    Some(
        home.join(".local")
            .join("state")
            .join("rustanium")
            .join("rustanium.log"),
    )
}

fn non_empty_env(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name).filter(|v| !v.is_empty())
}

fn home_dir() -> Option<PathBuf> {
    non_empty_env("HOME")
        .or_else(|| non_empty_env("USERPROFILE"))
        .map(PathBuf::from)
}

fn append_line(path: &Path, msg: &str) {
    let _ = append_line_inner(path, msg);
}

fn append_line_inner(path: &Path, msg: &str) -> std::io::Result<()> {
    // Rotation: a single .old backup, overwritten each rotation.
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.len() > MAX_LOG_BYTES {
            let old = path.with_file_name("rustanium.log.old");
            let _ = std::fs::remove_file(&old);
            std::fs::rename(path, &old)?;
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(file, "{} {}", timestamp_now_utc(), msg)
}

/// Current UTC time as `YYYY-MM-DDTHH:MM:SSZ`, hand-rolled from epoch
/// seconds (no chrono). Falls back to the epoch on clock errors.
fn timestamp_now_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_utc(secs)
}

fn format_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (hour, minute, second) = (rem / 3_600, (rem % 3_600) / 60, rem % 60);

    // Civil-from-days (Howard Hinnant's algorithm), proleptic Gregorian.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // day of era, [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
    )
}
