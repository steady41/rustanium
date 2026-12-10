//! Rustanium app shell: top bar / left files / center pane /
//! right inspector / status bar, wired to a real local vault.
//!
//! Wave 2B stage A: vault resolution + seeding, index build, polling
//! reindex, file tree, highlighted text editor with autosave,
//! preview mode, quick-switcher search, graph center mode. MVP limits
//! (polling reindex, no dialogs, graph node click does not open) are
//! listed in WAVE2B_STAGE_A.md.

use std::collections::HashSet;
use std::env;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use editor_preview::{
    preview_view_linked, render_preview, to_format, MarkdownHighlighter, MarkdownSettings,
    PreviewBlock,
};
use graph_view::{ForceLayout, GraphData, GraphEvent, GraphNode, Viewport};
use iced::keyboard::{self, key::Named, Key};
use iced::widget::{button, column, container, pane_grid, row, scrollable, text, text_editor, text_input};
use iced::{Alignment, Element, Fill, Subscription, Task, Theme};
use markdown_index::{parse_note, HeadingInfo, Index};
use switcher::{rank, Candidate, PaletteState, RecentNotes};
use vault_core::{Vault, VaultEvent};

mod graph_adapter;
pub mod logging;

// Tokens include the reserved light palette, unused until a theme toggle lands.
#[allow(dead_code)]
pub mod theme;

use theme::{
    ACCENT, SPACE_12, SPACE_16, SPACE_24, SPACE_4, SPACE_8, SURFACE_CANVAS, SURFACE_SIDEBAR,
    TEXT_MUTED, TEXT_PRIMARY,
};

const LEFT_WIDTH: f32 = 240.0;
const RIGHT_WIDTH: f32 = 260.0;
const SEARCH_ID: iced::widget::Id = iced::widget::Id::new("rustanium-search");
const EDITOR_ID: iced::widget::Id = iced::widget::Id::new("rustanium-editor");
const GRAPH_MIN_SCALE: f32 = 0.05;
const GRAPH_MAX_SCALE: f32 = 8.0;
const SEARCH_MAX_RESULTS: usize = 8;

const WELCOME_MD: &str = "\
# Welcome to Rustanium

Welcome! This is your local vault. Start with
[[Getting Started]], then edit this note — changes save
automatically after a short pause, and your edits are
picked up by the backlinks and tags panels on the right.

## Things to try

- Ctrl+B toggles the file sidebar
- Ctrl+Shift+B toggles the inspector
- Ctrl+E switches between editor and preview
- Ctrl+O jumps to search (type to filter, arrows + Enter to open)

#welcome #guide
";

const GETTING_STARTED_MD: &str = "\
# Getting Started

This is the second sample note. Link back to [[Welcome]]
with a wikilink, or with a plain markdown link
[Welcome](Welcome.md).

## Editing

- Headings like this one appear in the Outline panel
- #tags you write appear in the Tags panel
- The Graph button in the pane header shows the note graph

#guide
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CenterMode {
    Editor,
    Preview,
    Graph,
}

/// Application state. Flat by design; later waves add fields here.
pub struct App {
    pub show_left: bool,
    pub show_right: bool,
    pub panes: pane_grid::State<()>,
    // Vault + index.
    pub vault: Option<Vault>,
    pub vault_path: PathBuf,
    pub vault_rx: Option<Receiver<VaultEvent>>,
    /// Keeps the notify watcher alive. Boxed as `dyn Any` because
    /// vault-core returns `notify::RecommendedWatcher` without
    /// re-exporting the type (adapter assumption, see report).
    pub watcher: Option<Box<dyn std::any::Any + Send>>,
    pub files: Vec<String>,
    pub index: Index,
    pub collapsed: HashSet<String>,
    pub status: String,
    // Editor.
    pub current_id: Option<String>,
    pub content: text_editor::Content,
    pub dirty: bool,
    pub last_edit: Option<Instant>,
    /// Text as last known on disk for the current note (set on load
    /// and on every successful save). Lets PollVault tell our own
    /// autosave echoes apart from external edits.
    pub last_saved_text: String,
    pub external_changed: bool,
    pub preview_blocks: Vec<PreviewBlock>,
    pub current_headings: Vec<String>,
    /// Headings of the current note with positions (title, 1-based
    /// line_no, ATX level), parallel to `current_headings`. Set by
    /// `refresh_derived` from the same parse as `current_headings`.
    pub current_heading_infos: Vec<HeadingInfo>,
    // Quick switcher.
    pub search_query: String,
    pub search_focused: bool,
    pub palette: PaletteState,
    pub search_results: Vec<String>,
    pub tag_filter: Option<String>,
    pub recent: RecentNotes,
    // Center pane mode + graph.
    pub center: CenterMode,
    pub graph_data: Option<GraphData>,
    pub graph_layout: Option<ForceLayout>,
    pub graph_degrees: Vec<usize>,
    pub graph_viewport: Viewport,
    pub graph_dirty: bool,
    pub graph_drag_idx: Option<usize>,
    pub graph_drag_world: (f32, f32),
    pub graph_pan_last: Option<(f32, f32)>,
}

#[derive(Debug, Clone)]
pub enum Message {
    ToggleLeft,
    ToggleRight,
    TogglePreview,
    ShowEditor,
    ShowGraph,
    FocusSearch,
    SearchChanged(String),
    MoveSearchUp,
    MoveSearchDown,
    OpenSearchSelected,
    ClearSearch,
    OpenFile(String),
    /// A preview-mode link was clicked; payload is the raw destination
    /// (wikilink target or markdown dest_url) from `preview_view_linked`.
    OpenPreviewLink(String),
    ToggleFolder(String),
    OpenTag(String),
    JumpToHeading(usize),
    CreateNote,
    OpenToday,
    RenameCurrent,
    DeleteCurrent,
    EditorAction(text_editor::Action),
    SaveNow,
    PollVault,
    AutosaveTick,
    Graph(GraphEvent),
    PaneDragged(pane_grid::DragEvent),
    PaneResized(pane_grid::ResizeEvent),
}

impl From<GraphEvent> for Message {
    fn from(event: GraphEvent) -> Self {
        Message::Graph(event)
    }
}

pub fn new() -> App {
    let vault_path = resolve_vault_path();
    // Seed sample notes only into a vault directory the app is about to
    // create itself; never write into a pre-existing (e.g. user-supplied)
    // vault directory. Captured before seed_vault's create_dir_all.
    let existed_before = vault_path.exists();
    let mut seed_error: Option<String> = None;
    if let Err(e) = seed_vault(&vault_path, !existed_before) {
        logging::log_line(&format!("vault setup failed vault={}: {e}", path_tail(&vault_path)));
        seed_error = Some(format!("vault setup failed: {e}"));
    }

    let mut vault: Option<Vault> = None;
    let mut vault_rx: Option<Receiver<VaultEvent>> = None;
    let mut watcher: Option<Box<dyn std::any::Any + Send>> = None;
    let mut vault_error: Option<String> = None;
    match Vault::open(&vault_path) {
        Ok(v) => {
            logging::log_line(&format!("vault opened {}", path_tail(&vault_path)));
            let (tx, rx) = mpsc::channel();
            match vault_core::watch(v.clone(), tx) {
                Ok(w) => {
                    watcher = Some(Box::new(w) as Box<dyn std::any::Any + Send>);
                    vault_rx = Some(rx);
                }
                Err(e) => {
                    logging::log_line(&format!(
                        "file watching failed vault={}: {e}",
                        path_tail(&vault_path)
                    ));
                    vault_error = Some(format!("file watching failed: {e}"));
                }
            }
            vault = Some(v);
        }
        Err(e) => {
            logging::log_line(&format!(
                "vault open failed vault={}: {e}",
                path_tail(&vault_path)
            ));
            vault_error = Some(format!("could not open vault: {e}"));
        }
    }

    let (panes, _first_pane) = pane_grid::State::new(());
    let mut app = App {
        show_left: true,
        show_right: true,
        panes,
        vault,
        vault_path,
        vault_rx,
        watcher,
        files: Vec::new(),
        index: Index::default(),
        collapsed: HashSet::new(),
        status: seed_error.or(vault_error).unwrap_or_default(),
        current_id: None,
        content: text_editor::Content::new(),
        dirty: false,
        last_edit: None,
        last_saved_text: String::new(),
        external_changed: false,
        preview_blocks: Vec::new(),
        current_headings: Vec::new(),
        current_heading_infos: Vec::new(),
        search_query: String::new(),
        search_focused: false,
        palette: PaletteState::new(),
        search_results: Vec::new(),
        tag_filter: None,
        recent: RecentNotes::new(),
        center: CenterMode::Editor,
        graph_data: None,
        graph_layout: None,
        graph_degrees: Vec::new(),
        graph_viewport: Viewport {
            scale: 1.0,
            offset: (0.0, 0.0),
        },
        graph_dirty: true,
        graph_drag_idx: None,
        graph_drag_world: (0.0, 0.0),
        graph_pan_last: None,
    };

    reindex(&mut app);
    let first = if app.files.iter().any(|id| id == "Welcome.md") {
        Some("Welcome.md".to_string())
    } else {
        app.files.first().cloned()
    };
    if let Some(id) = first {
        open_note(&mut app, &id);
    }
    rebuild_search(&mut app);
    app
}

// ---------------------------------------------------------------------------
// Vault resolution, seeding, indexing
// ---------------------------------------------------------------------------

fn resolve_vault_path() -> PathBuf {
    if let Some(arg) = env::args().nth(1) {
        if !arg.is_empty() {
            return PathBuf::from(arg);
        }
    }
    if let Ok(dir) = env::var("RUSTANIUM_VAULT") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    let home = env::var("HOME").unwrap_or_else(|_| ".".to_string());
    Path::new(&home).join("Documents").join("RustaniumVault")
}

/// Create the vault dir if needed. Seed the two sample notes (each only
/// when missing, so re-runs never overwrite user edits) only when `seed`
/// is set — i.e. the directory did not exist before (`new` passes
/// `!existed_before`). A pre-existing vault directory, however it was
/// resolved (CLI arg, `RUSTANIUM_VAULT`, or the default path) and even if
/// it is empty, is never written to here.
fn seed_vault(path: &Path, seed: bool) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    if !seed {
        return Ok(());
    }
    let welcome = path.join("Welcome.md");
    if !welcome.exists() {
        std::fs::write(&welcome, WELCOME_MD)?;
    }
    let getting_started = path.join("Getting Started.md");
    if !getting_started.exists() {
        std::fs::write(&getting_started, GETTING_STARTED_MD)?;
    }
    Ok(())
}

/// Full rescan + reparse. MVP limit: rebuilt wholesale on any vault
/// event (see PollVault), not incrementally.
fn reindex(app: &mut App) {
    let Some(vault) = app.vault.clone() else {
        return;
    };
    match vault.scan() {
        Ok(infos) => {
            app.files = infos.iter().map(|info| info.id.clone()).collect();
            app.files.sort();
            app.index = Index::default();
            for id in &app.files {
                match vault.load(id) {
                    Ok(text) => {
                        let parsed = parse_note(&text);
                        app.index.upsert(id, &parsed);
                    }
                    Err(_) => app.index.register(id),
                }
            }
            app.graph_dirty = true;
        }
        Err(e) => {
            logging::log_line(&format!("reindex scan failed: {e}"));
            app.status = format!("scan failed: {e}");
        }
    }
}

/// Last path component only, for logging (never log full vault paths).
fn path_tail(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "<unnamed>".to_string())
}

fn file_label(id: &str) -> String {
    id.rsplit('/').next().unwrap_or(id).to_string()
}

/// Folder prefixes containing `id`, shallowest first:
/// `"a/b/c.md"` -> `["a", "a/b"]`; a root file (`"Welcome.md"`) -> `[]`.
/// Mirrors the folder-prefix construction in `tree_rows`; note ids are
/// file paths, so a trailing-slash id never occurs (the last segment is
/// the file name and is not itself an ancestor).
fn ancestor_paths(id: &str) -> Vec<String> {
    let segments: Vec<&str> = id.split('/').collect();
    let mut out = Vec::new();
    let mut prefix = String::new();
    for segment in &segments[..segments.len().saturating_sub(1)] {
        if prefix.is_empty() {
            prefix = segment.to_string();
        } else {
            prefix.push('/');
            prefix.push_str(segment);
        }
        out.push(prefix.clone());
    }
    out
}

fn renamed_id(old: &str) -> String {
    let path = Path::new(old);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| old.to_string());
    let renamed = format!("{stem} renamed.md");
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            format!("{}/{}", parent.to_string_lossy().replace('\\', "/"), renamed)
        }
        _ => renamed,
    }
}

/// Convert days since 1970-01-01 (proleptic Gregorian) to `(year, month, day)`.
/// Howard Hinnant's civil-from-days algorithm; pure and unit-tested, no
/// date/time dependency. Handles negative days (pre-1970) too.
fn ymd_from_days(days_since_epoch: i64) -> (i32, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11], March = 0
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32; // [1, 12]
    let year = if m <= 2 { y + 1 } else { y };
    (year as i32, m, d)
}

/// Vault-root note id for "today": `YYYY-MM-DD.md` (Obsidian daily-note
/// default). MVP uses the **UTC** date from `SystemTime`: std offers no local
/// timezone offset and this patch adds no dependency (no chrono/time in
/// tree). Near local midnight the UTC date can differ from the local date —
/// switching to local time is a documented follow-up (see DAILY_NOTE.md).
fn today_id() -> String {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| (d.as_secs() / 86_400) as i64)
        .unwrap_or(0);
    let (y, m, d) = ymd_from_days(days);
    format!("{y:04}-{m:02}-{d:02}.md")
}

/// Canonical daily-note template: vault-relative id of the one template
/// consulted by `OpenToday`. Single fixed path by design (MVP); making it
/// configurable is deferred (see DAILY_TEMPLATE.md).
const DAILY_TEMPLATE_ID: &str = "Templates/Daily.md";

/// Time-of-day `(hour, minute, second)` in UTC from seconds since the
/// Unix epoch; wraps every 24h (date rollover is `ymd_from_days`' job).
/// Pure and unit-tested. UTC because the daily patch is UTC throughout.
fn hms_from_secs(secs: u64) -> (u32, u32, u32) {
    let day_secs = secs % 86_400;
    (
        (day_secs / 3_600) as u32,
        ((day_secs % 3_600) / 60) as u32,
        (day_secs % 60) as u32,
    )
}

/// Current Unix time in seconds (0 before the epoch / on clock error,
/// matching `today_id`'s fallback).
fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Substitute template variables in `template` (single left-to-right
/// pass; substituted values are never rescanned):
///
/// * `{{date}}` → `date_id` without a trailing `.md` (the caller passes
///   e.g. `"2026-12-10.md"`, yielding `"2026-12-10"`; a bare stem passes
///   through unchanged);
/// * `{{title}}` → `title` verbatim (for daily notes the caller passes
///   the same date stem; the helper stays generic);
/// * `{{time}}` → `HH:MM:SS` **UTC** time-of-day of `now_unix_secs`
///   (UTC limitation inherited from the daily patch's `today_id`).
///
/// Tokens are exact: whitespace inside the braces is **not** trimmed, so
/// `{{ date }}` is not a token. Unknown `{{...}}` tokens (and an
/// unclosed `{{`) are left verbatim.
fn apply_template_vars(
    template: &str,
    date_id: &str,
    title: &str,
    now_unix_secs: u64,
) -> String {
    let date = date_id.strip_suffix(".md").unwrap_or(date_id);
    let (h, m, s) = hms_from_secs(now_unix_secs);
    let time = format!("{h:02}:{m:02}:{s:02}");
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                match &after[..end] {
                    "date" => out.push_str(date),
                    "time" => out.push_str(&time),
                    "title" => out.push_str(title),
                    // Unknown token: copy through verbatim.
                    other => {
                        out.push_str("{{");
                        out.push_str(other);
                        out.push_str("}}");
                    }
                }
                rest = &after[end + 2..];
            }
            // Unclosed "{{": the remainder is literal text.
            None => {
                out.push_str(&rest[start..]);
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Create today's note (`daily_id`, an exact `YYYY-MM-DD.md` name).
///
/// If the canonical template [`DAILY_TEMPLATE_ID`] is present and
/// readable, it is loaded, variable-substituted via
/// [`apply_template_vars`], and written with `vault.save` (atomic
/// temp+rename, parent dirs created). Any template-load failure
/// (missing, unreadable, non-UTF-8) falls back to today's previous
/// behaviour: `vault.create` an empty note. A template *save* failure
/// is returned as-is (no silent empty-note fallback).
///
/// Race guard: if a file already exists at `daily_id` by the time we
/// would save (externally created between the caller's `app.files`
/// check and here), return `AlreadyExists` instead of overwriting it —
/// the caller reindexes and opens it, mirroring the plain-create path.
/// (A pre-existing but unreadable/non-UTF-8 file slips past the load
/// probe and would be overwritten by the template; accepted edge.)
fn create_today_note(vault: &Vault, daily_id: &str) -> std::io::Result<()> {
    let Ok(template) = vault.load(&DAILY_TEMPLATE_ID.to_string()) else {
        return vault.create(&daily_id.to_string());
    };
    if vault.load(&daily_id.to_string()).is_ok() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "daily note already exists",
        ));
    }
    let stem = daily_id.strip_suffix(".md").unwrap_or(daily_id);
    let substituted = apply_template_vars(&template, daily_id, stem, now_unix_secs());
    vault.save(&daily_id.to_string(), &substituted)
}

// ---------------------------------------------------------------------------
// Editor helpers
// ---------------------------------------------------------------------------

fn refresh_derived(app: &mut App) {
    let text = app.content.text();
    app.preview_blocks = render_preview(&text);
    let parsed = parse_note(&text);
    app.current_headings = parsed.headings.clone();
    // `heading_infos` is parallel to `headings` once the heading-lines
    // patch is applied to markdown-index. Fallback (should not happen
    // then): if infos are missing but titles exist, derive positions by
    // scanning the text for the titles in order, instead of panicking
    // or leaving the outline without jump targets.
    app.current_heading_infos = if parsed.heading_infos.is_empty()
        && !parsed.headings.is_empty()
    {
        fallback_heading_infos(&text, &parsed.headings)
    } else {
        parsed.heading_infos
    };
}

/// Best-effort positions for `headings` (titles only) by scanning `text`
/// lines for a matching ATX heading line, in document order. Fence- and
/// frontmatter-unaware by design: it only runs if `parse_note` returned
/// titles without infos, which cannot happen post-heading-lines-patch.
/// Titles that match no line get line 1 / level 1 (no panic, no gaps in
/// the vec), keeping the outline renderable.
fn fallback_heading_infos(text: &str, headings: &[String]) -> Vec<HeadingInfo> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::with_capacity(headings.len());
    let mut start = 0usize;
    for title in headings {
        let mut found: Option<(usize, u8)> = None;
        for (idx, line) in lines.iter().enumerate().skip(start) {
            let s = line.trim_start();
            let hashes = s.chars().take_while(|&c| c == '#').count();
            if hashes == 0 || hashes > 6 {
                continue;
            }
            let rest = &s[hashes..];
            if !rest.starts_with(|c: char| c.is_whitespace()) {
                continue;
            }
            let mut t = rest.trim();
            if t.ends_with('#') {
                let stripped = t.trim_end_matches('#');
                if stripped.is_empty() {
                    continue;
                }
                if stripped.ends_with(|c: char| c.is_whitespace()) {
                    t = stripped.trim_end();
                }
            }
            if t == title.as_str() && !t.is_empty() {
                found = Some((idx + 1, hashes as u8));
                start = idx + 1;
                break;
            }
        }
        let (line_no, level) = found.unwrap_or((1, 1));
        out.push(HeadingInfo {
            title: title.clone(),
            line_no,
            level,
        });
    }
    out
}

fn save_current(app: &mut App) -> bool {
    let (Some(vault), Some(id)) = (app.vault.clone(), app.current_id.clone()) else {
        return false;
    };
    let text = app.content.text();
    match vault.save(&id, &text) {
        Ok(()) => {
            app.dirty = false;
            app.external_changed = false;
            app.last_saved_text = text;
            app.status = format!("saved {id}");
            true
        }
        Err(e) => {
            logging::log_line(&format!("autosave save failed id={id}: {e}"));
            app.status = format!("save failed: {e}");
            false
        }
    }
}

/// Pure decision for a preview-link click, factored for tests: opens the
/// resolved note id, or reports the raw target as unresolved. Image
/// destinations also land in `Unresolved` (they do not resolve to a note;
/// rendering images is a separate preview-images feature).
#[derive(Debug, Clone, PartialEq, Eq)]
enum PreviewLinkAction {
    Open(String),
    Unresolved(String),
}

fn preview_link_action(resolved: Option<String>, target: &str) -> PreviewLinkAction {
    match resolved {
        Some(id) => PreviewLinkAction::Open(id),
        None => PreviewLinkAction::Unresolved(target.to_string()),
    }
}

/// Save a dirty current note first (aborting the switch if that
/// fails), then load `id` into the editor.
fn open_note(app: &mut App, id: &str) -> bool {
    if app.dirty && !save_current(app) {
        return false;
    }
    let Some(vault) = app.vault.clone() else {
        return false;
    };
    match vault.load(&id.to_string()) {
        Ok(text) => {
            app.current_id = Some(id.to_string());
            // Auto-reveal: expand every folder containing the opened
            // file in the tree (selection row must be visible).
            for ancestor in ancestor_paths(id) {
                app.collapsed.remove(&ancestor);
            }
            app.content = text_editor::Content::with_text(&text);
            app.dirty = false;
            app.external_changed = false;
            app.last_saved_text = text.clone();
            app.recent.touch(id.to_string());
            refresh_derived(app);
            app.status = format!("opened {id}");
            true
        }
        Err(e) => {
            app.status = format!("could not open {id}: {e}");
            false
        }
    }
}

fn clear_search(app: &mut App) {
    app.search_query.clear();
    app.search_focused = false;
    app.tag_filter = None;
    rebuild_search(app);
}

/// Recompute dropdown rows: exact tag IDs when a tag filter is
/// active (gap-analysis fix: never route tag clicks through the
/// title-only fuzzy ranker), recency-ordered for an empty query,
/// fuzzy-ranked (switcher::rank, max 8) otherwise.
fn rebuild_search(app: &mut App) {
    let mut ids: Vec<String> = Vec::new();
    if let Some(tag) = app.tag_filter.clone() {
        ids = app
            .index
            .all_tags()
            .into_iter()
            .find(|(t, _)| *t == tag)
            .map(|(_, note_ids)| note_ids)
            .unwrap_or_default();
    } else if app.search_query.trim().is_empty() {
        let mut seen: HashSet<String> = HashSet::new();
        for id in app.recent.list() {
            if app.files.contains(&id) && seen.insert(id.clone()) {
                ids.push(id);
            }
        }
        for id in &app.files {
            if seen.insert(id.clone()) {
                ids.push(id.clone());
            }
        }
    } else {
        let candidates: Vec<Candidate> = app
            .files
            .iter()
            .map(|id| Candidate {
                id: id.clone(),
                title: file_label(id),
                path: id.clone(),
            })
            .collect();
        for scored in rank(&app.search_query, &candidates) {
            ids.push(scored.item.id);
        }
    }
    ids.truncate(SEARCH_MAX_RESULTS);
    let count = ids.len();
    app.palette.set_query(app.search_query.clone(), count);
    app.search_results = ids;
}

fn build_graph(app: &mut App) {
    let mut index_of: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut nodes: Vec<GraphNode> = Vec::new();
    for (i, id) in app.files.iter().enumerate() {
        index_of.insert(id.clone(), i);
        nodes.push(GraphNode::new(id.clone(), file_label(id)));
    }
    let mut edge_set: HashSet<(usize, usize)> = HashSet::new();
    for (i, id) in app.files.iter().enumerate() {
        for target in app.index.outgoing(id) {
            if let Some(&j) = index_of.get(&target) {
                if i != j {
                    edge_set.insert((i.min(j), i.max(j)));
                }
            }
        }
    }
    let mut edges: Vec<(usize, usize)> = edge_set.into_iter().collect();
    edges.sort_unstable();
    let data = GraphData::new(nodes, edges);
    let degrees = data.degrees();
    let layout = ForceLayout::new(&data);
    let viewport = graph_adapter::fit(layout.positions());
    app.graph_data = Some(data);
    app.graph_layout = Some(layout);
    app.graph_degrees = degrees;
    app.graph_viewport = viewport;
    app.graph_dirty = false;
    app.graph_drag_idx = None;
    app.graph_pan_last = None;
}

// ---------------------------------------------------------------------------
// Update
// ---------------------------------------------------------------------------

pub fn update(app: &mut App, message: Message) -> Task<Message> {
    let mut task = Task::none();
    match message {
        Message::ToggleLeft => app.show_left = !app.show_left,
        Message::ToggleRight => app.show_right = !app.show_right,
        Message::TogglePreview => {
            app.center = match app.center {
                CenterMode::Editor => CenterMode::Preview,
                CenterMode::Preview | CenterMode::Graph => CenterMode::Editor,
            };
        }
        Message::ShowEditor => app.center = CenterMode::Editor,
        Message::ShowGraph => {
            app.center = if app.center == CenterMode::Graph {
                CenterMode::Editor
            } else {
                CenterMode::Graph
            };
            if app.center == CenterMode::Graph && (app.graph_data.is_none() || app.graph_dirty) {
                build_graph(app);
            }
        }
        Message::FocusSearch => {
            app.search_focused = true;
            task = iced::widget::operation::focus(SEARCH_ID);
        }
        Message::SearchChanged(query) => {
            app.tag_filter = None;
            app.search_query = query;
            app.search_focused = true;
            rebuild_search(app);
        }
        Message::MoveSearchUp => {
            if app.search_focused && !app.search_query.is_empty() {
                let count = app.search_results.len();
                app.palette.move_up(count);
            }
        }
        Message::MoveSearchDown => {
            if app.search_focused && !app.search_query.is_empty() {
                let count = app.search_results.len();
                app.palette.move_down(count);
            }
        }
        Message::OpenSearchSelected => {
            if app.search_results.is_empty() && !app.search_query.trim().is_empty() {
                // Create-on-unmatched (gap analysis): sanitize the
                // query into a fresh note name and create it.
                let mut name: String = app
                    .search_query
                    .chars()
                    .filter(|c| *c != '/' && *c != '\\' && !c.is_control())
                    .collect::<String>()
                    .trim()
                    .to_string();
                if name.is_empty() {
                    name = "Untitled".to_string();
                }
                if !name.to_lowercase().ends_with(".md") {
                    name.push_str(".md");
                }
                if let Some(vault) = app.vault.clone() {
                    match vault.create_unique(&name) {
                        Ok(id) => {
                            reindex(app);
                            if open_note(app, &id) {
                                clear_search(app);
                            }
                        }
                        Err(e) => app.status = format!("create failed: {e}"),
                    }
                }
            } else {
                let picked = app
                    .search_results
                    .get(app.palette.selected())
                    .cloned()
                    .or_else(|| app.search_results.first().cloned());
                if let Some(id) = picked {
                    if open_note(app, &id) {
                        clear_search(app);
                    }
                }
            }
        }
        Message::ClearSearch => {
            if app.search_focused || !app.search_query.is_empty() {
                clear_search(app);
                // Escape while searching: hand keyboard focus back to the
                // editor so typing continues in the note (A11Y.md R5).
                task = iced::widget::operation::focus(EDITOR_ID);
            }
        }
        Message::OpenPreviewLink(target) => {
            // Resolve against the current note (alias/heading/.md stripped,
            // path-then-unique-basename, per markdown-index `resolve`).
            // Centre mode is left unchanged: still in Preview, `open_note`
            // refreshes the preview blocks for the target note.
            let resolved = app
                .current_id
                .as_ref()
                .and_then(|cur| app.index.resolve(cur, &target));
            match preview_link_action(resolved, &target) {
                PreviewLinkAction::Open(id) => {
                    open_note(app, &id);
                }
                PreviewLinkAction::Unresolved(t) => {
                    app.status = format!("unresolved link: {t}");
                }
            }
        }
        Message::OpenFile(id) => {
            if open_note(app, &id) {
                clear_search(app);
            }
        }
        Message::ToggleFolder(path) => {
            if !app.collapsed.remove(&path) {
                app.collapsed.insert(path);
            }
        }
        Message::OpenTag(tag) => {
            app.tag_filter = Some(tag.clone());
            app.search_query = tag;
            app.search_focused = true;
            rebuild_search(app);
        }
        Message::JumpToHeading(line_no) => {
            // Approach (iced 0.14.0, docs.rs `widget::text_editor`):
            // `Content::move_to(&mut self, cursor: Cursor)` is the only
            // absolute-position API — "Moves the current cursor to
            // reflect the given one". There is no `Action::MoveTo`
            // variant (Action is Move/Select/SelectWord/SelectLine/
            // SelectAll/Edit/Click/Drag/Scroll{lines}, the last being
            // relative), and `Cursor` has no `new` constructor, only
            // pub fields. Reveal-on-move_to (viewport following the
            // cursor) is not documented; verify in manual QA.
            if app.current_id.is_some() && line_no >= 1 {
                // The editor (and its cursor/viewport) only exists in
                // Editor mode, so jumping from Preview/Graph switches
                // there (mirrors Message::ShowEditor).
                app.center = CenterMode::Editor;
                let last_line = app.content.line_count().saturating_sub(1);
                let target_line = (line_no - 1).min(last_line);
                app.content.move_to(text_editor::Cursor {
                    position: text_editor::Position {
                        line: target_line,
                        column: 0,
                    },
                    selection: None,
                });
            }
        }
        Message::CreateNote => {
            if let Some(vault) = app.vault.clone() {
                let want = "Untitled.md".to_string();
                match vault.create_unique(&want) {
                    Ok(id) => {
                        reindex(app);
                        if open_note(app, &id) {
                            clear_search(app);
                        }
                    }
                    Err(e) => app.status = format!("create failed: {e}"),
                }
            }
        }
        Message::OpenToday => {
            // Search gating lives here, not in the subscription closure
            // (which must stay non-capturing — see `subscription`): the
            // Ctrl+Shift+D hotkey must not yank the user out of an active
            // search, mirroring MoveSearchUp/Down gating in update. The
            // sidebar button shares this message, so it is gated too while
            // search is active (status line explains; Esc clears search).
            if app.search_focused {
                app.status = "finish search first (Esc) to open today's note".to_string();
            } else if let Some(vault) = app.vault.clone() {
                let id = today_id();
                if app.files.contains(&id) {
                    if open_note(app, &id) {
                        clear_search(app);
                    }
                } else {
                    // Exact date name (not create_unique). `create_today_note`
                    // applies Templates/Daily.md when present (see its docs)
                    // and otherwise creates the note empty; a race with
                    // external creation surfaces as AlreadyExists, in which
                    // case we fall through and just open the note.
                    match create_today_note(&vault, &id) {
                        Ok(()) => {
                            reindex(app);
                            if open_note(app, &id) {
                                clear_search(app);
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                            reindex(app);
                            if open_note(app, &id) {
                                clear_search(app);
                            }
                        }
                        Err(e) => app.status = format!("create failed: {e}"),
                    }
                }
            }
        }
        Message::RenameCurrent => {
            if app.dirty && !save_current(app) {
                // Aborted: renaming would strand unsaved edits.
            } else if let (Some(vault), Some(old)) = (app.vault.clone(), app.current_id.clone()) {
                let new_id = renamed_id(&old);
                match vault.rename(&old, &new_id) {
                    Ok(()) => {
                        let ids = app.files.clone();
                        for id in &ids {
                            if *id != old {
                                if let Ok(text) = vault.load(id) {
                                    let rewritten =
                                        markdown_index::rewrite_links(&text, &old, &new_id);
                                    if rewritten != text {
                                        let _ = vault.save(id, &rewritten);
                                    }
                                }
                            }
                        }
                        reindex(app);
                        app.current_id = Some(new_id.clone());
                        if let Ok(text) = vault.load(&new_id) {
                            app.content = text_editor::Content::with_text(&text);
                            app.last_saved_text = text;
                            app.dirty = false;
                            app.external_changed = false;
                            refresh_derived(app);
                        }
                        rebuild_search(app);
                        app.status = format!("renamed {old} -> {new_id}");
                    }
                    Err(e) => {
                        logging::log_line(&format!("rename failed id={old}: {e}"));
                        app.status = format!("rename failed: {e}");
                    }
                }
            }
        }
        Message::DeleteCurrent => {
            if let (Some(vault), Some(id)) = (app.vault.clone(), app.current_id.clone()) {
                match vault.delete(&id) {
                    Ok(()) => {
                        reindex(app);
                        app.current_id = None;
                        app.content = text_editor::Content::new();
                        app.dirty = false;
                        app.last_edit = None;
                        app.last_saved_text.clear();
                        app.external_changed = false;
                        refresh_derived(app);
                        rebuild_search(app);
                        app.status = format!("deleted {id}");
                    }
                    Err(e) => {
                        logging::log_line(&format!("delete failed id={id}: {e}"));
                        app.status = format!("delete failed: {e}");
                    }
                }
            }
        }
        Message::EditorAction(action) => {
            // No-current trap guard: with no note open, edit actions
            // are ignored entirely so dirty can never get stuck set
            // with nothing to save (which would block every switch).
            if app.current_id.is_some() {
                let before = app.content.text();
                app.content.perform(action);
                let after = app.content.text();
                if before != after {
                    app.dirty = true;
                    app.last_edit = Some(Instant::now());
                    refresh_derived(app);
                }
            }
        }
        Message::SaveNow => {
            // Explicit overwrite: local buffer wins over disk edits.
            if app.current_id.is_some() && (app.dirty || app.external_changed) {
                save_current(app);
            }
        }
        Message::AutosaveTick => {
            if app.current_id.is_none() {
                // Belt-and-braces for the no-current trap.
                app.dirty = false;
                app.last_edit = None;
            } else if app.external_changed {
                // Blocked: disk has a newer external version; only
                // Ctrl+S (SaveNow) may overwrite it.
            } else {
                let due = app
                    .last_edit
                    .map(|t| t.elapsed() > Duration::from_millis(600))
                    .unwrap_or(true);
                if app.dirty && due {
                    save_current(app);
                }
            }
        }
        Message::PollVault => {
            let mut drained = 0usize;
            let mut watcher_dead = false;
            if let Some(rx) = &app.vault_rx {
                loop {
                    match rx.try_recv() {
                        Ok(_) => drained += 1,
                        Err(mpsc::TryRecvError::Empty) => break,
                        Err(mpsc::TryRecvError::Disconnected) => {
                            watcher_dead = true;
                            break;
                        }
                    }
                }
            }
            if watcher_dead {
                // Log once, then stop polling a dead watcher every tick.
                logging::log_line("watcher disconnected (vault events stopped)");
                app.vault_rx = None;
            }
            if drained > 0 {
                reindex(app);
                if let (Some(vault), Some(current)) =
                    (app.vault.clone(), app.current_id.clone())
                {
                    if app.files.contains(&current) {
                        if let Ok(disk) = vault.load(&current) {
                            if disk == app.last_saved_text || disk == app.content.text() {
                                // Own autosave echo (or disk already
                                // matches the buffer): not external.
                            } else if app.dirty {
                                app.external_changed = true;
                                app.status = format!(
                                    "{current} changed on disk - autosave paused, Ctrl+S to overwrite"
                                );
                            } else {
                                app.content = text_editor::Content::with_text(&disk);
                                app.last_saved_text = disk;
                                app.external_changed = false;
                                refresh_derived(app);
                                app.status = format!("reloaded {current} from disk");
                            }
                        }
                    } else {
                        app.current_id = None;
                        app.content = text_editor::Content::new();
                        app.dirty = false;
                        app.last_edit = None;
                        app.last_saved_text.clear();
                        app.external_changed = false;
                        refresh_derived(app);
                        app.status = format!("{current} was deleted on disk");
                    }
                }
                rebuild_search(app);
            }
        }
        Message::Graph(event) => match event {
            GraphEvent::Tick => {
                let dragging = app.graph_drag_idx;
                let world = app.graph_drag_world;
                if let (Some(data), Some(layout)) = (&app.graph_data, &mut app.graph_layout) {
                    layout.tick(data);
                    // Pin the dragged node so ticks don't fight the pointer.
                    if let Some(idx) = dragging {
                        layout.set_position(idx, world);
                    }
                }
            }
            GraphEvent::DragNode { idx, pos } => {
                let world = app.graph_viewport.to_world(pos);
                app.graph_drag_idx = Some(idx);
                app.graph_drag_world = world;
                if let Some(layout) = &mut app.graph_layout {
                    layout.set_position(idx, world);
                }
            }
            GraphEvent::DragEnd => app.graph_drag_idx = None,
            GraphEvent::OpenNode(idx) => {
                // Resolve against the graph snapshot the canvas drew;
                // skip if a reindex already invalidated that snapshot.
                if !app.graph_dirty {
                    let id = app
                        .graph_data
                        .as_ref()
                        .and_then(|data| data.nodes.get(idx))
                        .map(|node| node.id.clone());
                    if let Some(id) = id {
                        if open_note(app, &id) {
                            app.center = CenterMode::Editor;
                        }
                    }
                }
            }
            GraphEvent::PanStart { pos } => app.graph_pan_last = Some(pos),
            GraphEvent::Pan { pos } => {
                if let Some(last) = app.graph_pan_last {
                    app.graph_viewport.offset.0 += pos.0 - last.0;
                    app.graph_viewport.offset.1 += pos.1 - last.1;
                }
                app.graph_pan_last = Some(pos);
            }
            GraphEvent::PanEnd => app.graph_pan_last = None,
            GraphEvent::Zoom { delta, cursor } => {
                let vp = &mut app.graph_viewport;
                let world = vp.to_world(cursor);
                vp.scale = (vp.scale * delta).clamp(GRAPH_MIN_SCALE, GRAPH_MAX_SCALE);
                vp.offset = (
                    cursor.0 - world.0 * vp.scale,
                    cursor.1 - world.1 * vp.scale,
                );
            }
        },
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
    task
}

/// Ctrl+B / Ctrl+Shift+B toggles, Ctrl+E preview, Ctrl+O search focus,
/// Ctrl+Shift+D open-or-create today's daily note (our binding; Obsidian
/// leaves its daily-note hotkey unbound by default).
/// PollVault every 500ms while a vault is open; AutosaveTick every
/// 200ms while dirty; graph Tick every 16ms only while the graph is
/// visible and unsettled (mirrors E's demo gating, plus drag/pan
/// activity keeps it alive through the layout being unsettled).
pub fn subscription(app: &App) -> Subscription<Message> {
    // NOTE: the filter_map closure must be non-capturing (iced
    // const-checks this), so search arrow/escape gating on the
    // focused flag happens in `update`, not here.
    let mut subs: Vec<Subscription<Message>> = vec![keyboard::listen().filter_map(|event| {
        match event {
            keyboard::Event::KeyPressed {
                key,
                modifiers,
                repeat: false,
                ..
            } => {
                if modifiers.control() {
                    if let Key::Character(c) = key.as_ref() {
                        if c.eq_ignore_ascii_case("b") {
                            return Some(if modifiers.shift() {
                                Message::ToggleRight
                            } else {
                                Message::ToggleLeft
                            });
                        }
                        if c.eq_ignore_ascii_case("e") && !modifiers.shift() {
                            return Some(Message::TogglePreview);
                        }
                        if c.eq_ignore_ascii_case("o") && !modifiers.shift() {
                            return Some(Message::FocusSearch);
                        }
                        if c.eq_ignore_ascii_case("n") && !modifiers.shift() {
                            return Some(Message::CreateNote);
                        }
                        if c.eq_ignore_ascii_case("g") && !modifiers.shift() {
                            return Some(Message::ShowGraph);
                        }
                        if c.eq_ignore_ascii_case("s") && !modifiers.shift() {
                            return Some(Message::SaveNow);
                        }
                        if c.eq_ignore_ascii_case("d") && modifiers.shift() {
                            return Some(Message::OpenToday);
                        }
                    }
                    return None;
                }
                if let Key::Named(named) = key.as_ref() {
                    return match named {
                        Named::ArrowUp => Some(Message::MoveSearchUp),
                        Named::ArrowDown => Some(Message::MoveSearchDown),
                        Named::Escape => Some(Message::ClearSearch),
                        _ => None,
                    };
                }
                None
            }
            _ => None,
        }
    })];

    if app.vault.is_some() {
        subs.push(iced::time::every(Duration::from_millis(500)).map(|_| Message::PollVault));
    }
    if app.dirty {
        subs.push(iced::time::every(Duration::from_millis(200)).map(|_| Message::AutosaveTick));
    }
    let graph_running = app.center == CenterMode::Graph
        && app
            .graph_layout
            .as_ref()
            .map(|layout| !layout.settled())
            .unwrap_or(false);
    if graph_running {
        subs.push(
            iced::time::every(Duration::from_millis(16))
                .map(|_| Message::Graph(GraphEvent::Tick)),
        );
    }
    Subscription::batch(subs)
}

pub fn theme(_app: &App) -> Theme {
    theme::dark_theme()
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

pub fn view(app: &App) -> Element<'_, Message> {
    let mut middle = row![].height(Fill).spacing(0);
    if app.show_left {
        middle = middle.push(left_sidebar(app));
    }
    middle = middle.push(center_pane(app));
    if app.show_right {
        middle = middle.push(right_inspector(app));
    }

    column![top_bar(app), middle, status_bar(app)]
        .height(Fill)
        .into()
}

fn ghost_button<'a>(
    label: impl Into<String>,
    selected: bool,
    on_press: Option<Message>,
) -> iced::widget::Button<'a, Message> {
    button(text(label.into()).size(13))
        .style(theme::nav_button_style(selected))
        .padding([SPACE_4, SPACE_8])
        .on_press_maybe(on_press)
}

fn top_bar(app: &App) -> Element<'_, Message> {
    row![
        ghost_button("Files", app.show_left, Some(Message::ToggleLeft)),
        text("Rustanium").size(14).color(TEXT_PRIMARY),
        text_input("Search notes…", &app.search_query)
            .id(SEARCH_ID)
            .on_input(Message::SearchChanged)
            .on_submit(Message::OpenSearchSelected)
            .style(theme::search_style)
            .padding([SPACE_4, SPACE_12])
            .width(Fill),
        ghost_button("Inspector", app.show_right, Some(Message::ToggleRight)),
    ]
    .align_y(Alignment::Center)
    .spacing(SPACE_12)
    .height(44)
    .padding([0.0, SPACE_12])
    .into()
}

enum TreeRow {
    Folder { path: String, depth: usize },
    File { id: String, depth: usize },
}

/// Flatten sorted ids into folder/file rows honoring collapsed folders.
fn tree_rows(app: &App) -> Vec<TreeRow> {
    let mut rows: Vec<TreeRow> = Vec::new();
    let mut seen_folders: HashSet<String> = HashSet::new();
    for id in &app.files {
        let segments: Vec<&str> = id.split('/').collect();
        let mut prefix = String::new();
        let mut skip = false;
        for (depth, segment) in segments[..segments.len().saturating_sub(1)]
            .iter()
            .enumerate()
        {
            prefix = if prefix.is_empty() {
                segment.to_string()
            } else {
                format!("{prefix}/{segment}")
            };
            if seen_folders.insert(prefix.clone()) {
                rows.push(TreeRow::Folder {
                    path: prefix.clone(),
                    depth,
                });
            }
            if app.collapsed.contains(&prefix) {
                skip = true;
                break;
            }
        }
        if !skip {
            rows.push(TreeRow::File {
                id: id.clone(),
                depth: segments.len().saturating_sub(1),
            });
        }
    }
    rows
}

fn left_sidebar(app: &App) -> Element<'_, Message> {
    let mut files_col = column![].spacing(SPACE_4).padding([SPACE_8, SPACE_12]);
    for row in tree_rows(app) {
        match row {
            TreeRow::Folder { path, depth } => {
                let arrow = if app.collapsed.contains(&path) { ">" } else { "v" };
                let label = format!(
                    "{}{} {}",
                    "  ".repeat(depth),
                    arrow,
                    file_label(&path)
                );
                files_col = files_col.push(
                    ghost_button(label, false, Some(Message::ToggleFolder(path))).width(Fill),
                );
            }
            TreeRow::File { id, depth } => {
                let selected = app.current_id.as_deref() == Some(id.as_str());
                let label = format!("{}{}", "  ".repeat(depth), file_label(&id));
                files_col = files_col.push(
                    button(text(label).size(13).width(Fill))
                        .width(Fill)
                        .style(theme::nav_button_style(selected))
                        .padding([SPACE_4, SPACE_8])
                        .on_press(Message::OpenFile(id)),
                );
            }
        }
    }

    let mut parts = column![]
        .spacing(SPACE_8)
        .padding([SPACE_12, 0.0]);

    // Quick-switcher dropdown at the top of the sidebar (under the topbar).
    let show_dropdown =
        (app.search_focused || !app.search_query.is_empty()) && !app.search_results.is_empty();
    if show_dropdown {
        let mut dropdown = column![text("Results").size(12).color(TEXT_MUTED)]
            .spacing(SPACE_4)
            .padding([0.0, SPACE_12]);
        for (i, id) in app.search_results.iter().enumerate() {
            let label = file_label(id);
            let label = if label == *id {
                label
            } else {
                format!("{label} ({id})")
            };
            dropdown = dropdown.push(
                button(text(label).size(13).width(Fill))
                    .width(Fill)
                    .style(theme::nav_button_style(i == app.palette.selected()))
                    .padding([SPACE_4, SPACE_8])
                    .on_press(Message::OpenFile(id.clone())),
            );
        }
        parts = parts.push(dropdown);
    }

    let has_current = app.current_id.is_some();
    parts = parts
        .push(
            row![
                text("Files").size(13).color(TEXT_MUTED),
                ghost_button("+", false, Some(Message::CreateNote)),
                // Text-only for now; calendar.svg icon is a design-pass follow-up.
                ghost_button("Today", false, Some(Message::OpenToday)),
            ]
            .spacing(SPACE_8)
            .padding([0.0, SPACE_12]),
        )
        .push(scrollable(files_col).height(Fill))
        .push(
            row![
                ghost_button(
                    "Rename",
                    false,
                    has_current.then_some(Message::RenameCurrent)
                ),
                ghost_button(
                    "Delete",
                    false,
                    has_current.then_some(Message::DeleteCurrent)
                ),
            ]
            .spacing(SPACE_8)
            .padding([0.0, SPACE_12]),
        );

    container(parts)
        .width(LEFT_WIDTH)
        .height(Fill)
        .style(|_| theme::panel(SURFACE_SIDEBAR))
        .into()
}

fn center_pane(app: &App) -> Element<'_, Message> {
    pane_grid(&app.panes, |_pane, _state, _maximized| {
        let title = app
            .current_id
            .clone()
            .unwrap_or_else(|| "No note open".to_string());
        let buttons = row![
            ghost_button("Editor", app.center == CenterMode::Editor, Some(Message::ShowEditor)),
            ghost_button(
                "Preview",
                app.center == CenterMode::Preview,
                Some(Message::TogglePreview)
            ),
            ghost_button("Graph", app.center == CenterMode::Graph, Some(Message::ShowGraph)),
        ]
        .spacing(SPACE_4);
        let title_bar = pane_grid::TitleBar::new(
            row![text(title).size(13).color(TEXT_MUTED), buttons]
                .spacing(SPACE_12)
                .align_y(Alignment::Center),
        );

        let body: Element<'_, Message> = match app.center {
            CenterMode::Graph => match (&app.graph_data, &app.graph_layout) {
                (Some(data), Some(layout)) => graph_adapter::graph_canvas(
                    data,
                    layout,
                    &app.graph_degrees,
                    app.graph_viewport,
                ),
                _ => text("No graph data — open the graph from a vault with notes")
                    .size(14)
                    .color(TEXT_MUTED)
                    .into(),
            },
            CenterMode::Preview => {
                if app.current_id.is_none() {
                    text("Open a note to preview it")
                        .size(14)
                        .color(TEXT_MUTED)
                        .into()
                } else {
                    container(
                        scrollable(preview_view_linked(
                            &app.preview_blocks,
                            Message::OpenPreviewLink,
                        ))
                        .height(Fill),
                    )
                        .padding(SPACE_24)
                        .width(Fill)
                        .height(Fill)
                        .style(|_| theme::panel(SURFACE_CANVAS))
                        .into()
                }
            }
            CenterMode::Editor => container(
                text_editor(&app.content)
                    .id(EDITOR_ID)
                    .placeholder("Write markdown…")
                    .on_action(Message::EditorAction)
                    .highlight_with::<MarkdownHighlighter>(
                        MarkdownSettings {
                            query: None,
                            unresolved: std::collections::HashSet::new(),
                            highlight_word: None,
                        },
                        to_format,
                    )
                    .style(theme::editor_style)
                    .height(Fill),
            )
            .padding(SPACE_12)
            .width(Fill)
            .height(Fill)
            .style(|_| theme::panel(SURFACE_CANVAS))
            .into(),
        };

        pane_grid::Content::new(body).title_bar(title_bar)
    })
    .width(Fill)
    .height(Fill)
    .spacing(0)
    .on_drag(Message::PaneDragged)
    .on_resize(10, Message::PaneResized)
    .into()
}

fn section_header(title: &str) -> Element<'_, Message> {
    text(title.to_uppercase()).size(12).color(TEXT_MUTED).into()
}

fn note_button<'a>(id: &str, selected: bool) -> iced::widget::Button<'a, Message> {
    button(text(file_label(id)).size(13).width(Fill))
        .width(Fill)
        .style(theme::nav_button_style(selected))
        .padding([SPACE_4, SPACE_8])
        .on_press(Message::OpenFile(id.to_string()))
}

fn right_inspector(app: &App) -> Element<'_, Message> {
    let current = app.current_id.clone();

    let backlinks: Vec<String> = current
        .as_ref()
        .map(|id| app.index.backlinks(id))
        .unwrap_or_default();
    let outgoing: Vec<String> = current
        .as_ref()
        .map(|id| app.index.outgoing(id))
        .unwrap_or_default();

    let mut back_col = column![section_header("Backlinks")].spacing(SPACE_8);
    if current.is_none() {
        back_col = back_col.push(text("Open a note to see backlinks").size(13).color(TEXT_MUTED));
    } else if backlinks.is_empty() {
        back_col = back_col.push(text("No backlinks yet").size(13).color(TEXT_MUTED));
    } else {
        for id in &backlinks {
            back_col = back_col.push(note_button(id, false));
        }
    }

    let mut out_col = column![section_header("Outgoing links")].spacing(SPACE_8);
    if current.is_none() {
        out_col =
            out_col.push(text("Open a note to see its links").size(13).color(TEXT_MUTED));
    } else if outgoing.is_empty() {
        out_col = out_col.push(text("No outgoing links").size(13).color(TEXT_MUTED));
    } else {
        for id in &outgoing {
            out_col = out_col.push(note_button(id, false));
        }
    }

    let mut tags_col = column![section_header("Tags")].spacing(SPACE_8);
    let all_tags = app.index.all_tags();
    if all_tags.is_empty() {
        tags_col = tags_col.push(text("No tags yet").size(13).color(TEXT_MUTED));
    } else {
        for (tag, notes) in &all_tags {
            tags_col = tags_col.push(
                ghost_button(
                    format!("{tag} ({})", notes.len()),
                    false,
                    Some(Message::OpenTag(tag.clone())),
                )
                .width(Fill),
            );
        }
    }

    let mut outline_col = column![section_header("Outline")].spacing(SPACE_8);
    if current.is_none() {
        outline_col =
            outline_col.push(text("Open a note to see its outline").size(13).color(TEXT_MUTED));
    } else if app.current_heading_infos.is_empty() {
        outline_col = outline_col.push(text("No headings").size(13).color(TEXT_MUTED));
    } else {
        for info in &app.current_heading_infos {
            // Indent by ATX level: (level-1)*8px on top of the base
            // horizontal padding, via the button's padding.
            let indent = SPACE_8 * f32::from(info.level.saturating_sub(1));
            outline_col = outline_col.push(
                button(
                    text(format!("- {}", info.title))
                        .size(13)
                        .color(TEXT_PRIMARY)
                        .width(Fill),
                )
                .width(Fill)
                .style(theme::nav_button_style(false))
                .padding([SPACE_4, SPACE_8 + indent])
                .on_press(Message::JumpToHeading(info.line_no)),
            );
        }
    }

    let body = scrollable(
        column![
            Element::from(back_col),
            Element::from(out_col),
            Element::from(tags_col),
            Element::from(outline_col),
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

fn status_bar(app: &App) -> Element<'_, Message> {
    let vault_name = app
        .vault_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| app.vault_path.display().to_string());
    let words = if app.current_id.is_some() {
        app.content.text().split_whitespace().count()
    } else {
        0
    };
    let (state_text, state_color) = if app.dirty {
        ("unsaved changes", ACCENT)
    } else if app.external_changed {
        ("changed on disk", ACCENT)
    } else if app.current_id.is_some() {
        ("saved", TEXT_MUTED)
    } else {
        ("no note open", TEXT_MUTED)
    };

    row![
        text(vault_name).size(12).color(TEXT_MUTED),
        text(format!("{} notes", app.files.len())).size(12).color(TEXT_MUTED),
        text(format!("{words} words")).size(12).color(TEXT_MUTED),
        text(state_text).size(12).color(state_color),
        text(app.status.clone()).size(12).color(TEXT_MUTED).width(Fill),
        text("local vault").size(12).color(TEXT_MUTED),
    ]
    .spacing(SPACE_24)
    .padding([SPACE_4, SPACE_12])
    .height(28)
    .align_y(Alignment::Center)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ymd_from_days_known_dates() {
        // (days since 1970-01-01, (year, month, day))
        let cases = [
            (0, (1970, 1, 1)),
            (4, (1970, 1, 5)),
            (11_016, (2000, 2, 29)),  // 2000 is a leap year
            (19_782, (2024, 2, 29)),  // leap day
            (20_797, (2026, 12, 10)), // audit date
        ];
        for (days, expected) in cases {
            assert_eq!(ymd_from_days(days), expected, "days={days}");
        }
    }

    #[test]
    fn ymd_from_days_1900_is_not_a_leap_year() {
        // 1900 is divisible by 100 but not 400: Feb has 28 days, so
        // 1900-02-28 is immediately followed by 1900-03-01. Negative
        // (pre-1970) days exercise the era floor-division path.
        assert_eq!(ymd_from_days(-25_509), (1900, 2, 28));
        assert_eq!(ymd_from_days(-25_508), (1900, 3, 1));
    }

    // -- daily template substitution ---------------------------------------
    //
    // Pure logic only. The OpenToday handler / template file loading /
    // vault.save path needs the GUI + a real vault (manual QA; see
    // DAILY_TEMPLATE.md) — no coverage attempted here.

    #[test]
    fn template_substitutes_all_three_vars() {
        // 90061s = 1 day + 01:01:01 UTC.
        let out = apply_template_vars(
            "# {{date}}\nTime {{time}} — {{title}}",
            "2026-12-10.md",
            "2026-12-10",
            90_061,
        );
        assert_eq!(out, "# 2026-12-10\nTime 01:01:01 — 2026-12-10");
        // Generic title: `title` is used verbatim, independent of date_id.
        let out = apply_template_vars(
            "{{title}} on {{date}}",
            "2026-12-10.md",
            "My Note",
            0,
        );
        assert_eq!(out, "My Note on 2026-12-10");
    }

    #[test]
    fn template_unknown_and_spaced_tokens_left_verbatim() {
        // Exact tokens only: unknown names and whitespace-padded braces
        // are not substituted and pass through untouched.
        let template = "{{unknown}} {{ date }} {{}} {date} {{time2}}";
        assert_eq!(
            apply_template_vars(template, "2026-12-10.md", "2026-12-10", 0),
            template
        );
    }

    #[test]
    fn template_repeated_tokens_all_replaced() {
        let out = apply_template_vars(
            "{{date}} {{date}} {{time}} {{time}} {{title}}{{title}}",
            "2026-01-05.md",
            "2026-01-05",
            3_661, // 01:01:01 UTC
        );
        assert_eq!(out, "2026-01-05 2026-01-05 01:01:01 01:01:01 2026-01-052026-01-05");
    }

    #[test]
    fn template_date_comes_from_date_id() {
        // date_id with or without the .md suffix yields the same {{date}}.
        assert_eq!(
            apply_template_vars("{{date}}", "2026-12-10.md", "x", 0),
            "2026-12-10"
        );
        assert_eq!(
            apply_template_vars("{{date}}", "2026-12-10", "x", 0),
            "2026-12-10"
        );
    }

    #[test]
    fn template_no_vars_passthrough() {
        let template = "# Plain note\n\nNo tokens here.\n";
        assert_eq!(
            apply_template_vars(template, "2026-12-10.md", "2026-12-10", 12_345),
            template
        );
        assert_eq!(apply_template_vars("", "2026-12-10.md", "t", 0), "");
        // Unclosed token is literal text.
        assert_eq!(
            apply_template_vars("a {{date", "2026-12-10.md", "t", 0),
            "a {{date"
        );
    }

    #[test]
    fn hms_from_secs_cases() {
        let cases = [
            (0, (0, 0, 0)),
            (3_661, (1, 1, 1)),
            (45_296, (12, 34, 56)),
            (86_399, (23, 59, 59)),
            (90_061, (1, 1, 1)), // wraps past midnight: time-of-day only
        ];
        for (secs, expected) in cases {
            assert_eq!(hms_from_secs(secs), expected, "secs={secs}");
        }
    }

    #[test]
    fn preview_link_action_opens_resolved() {
        assert_eq!(
            preview_link_action(Some("folder/Note.md".to_string()), "My Note"),
            PreviewLinkAction::Open("folder/Note.md".to_string())
        );
    }

    #[test]
    fn preview_link_action_unresolved_keeps_raw_target() {
        assert_eq!(
            preview_link_action(None, "Missing Note"),
            PreviewLinkAction::Unresolved("Missing Note".to_string())
        );
        // Image destinations resolve to None and report verbatim.
        assert_eq!(
            preview_link_action(None, "pic.png"),
            PreviewLinkAction::Unresolved("pic.png".to_string())
        );
    }

    #[test]
    fn preview_link_action_empty_target_unresolved() {
        assert_eq!(
            preview_link_action(None, ""),
            PreviewLinkAction::Unresolved(String::new())
        );
    }
    #[test]
    fn ancestor_paths_root_file_is_empty() {
        assert_eq!(ancestor_paths("Welcome.md"), Vec::<String>::new());
        assert!(ancestor_paths("").is_empty());
    }

    #[test]
    fn ancestor_paths_nested_file() {
        assert_eq!(
            ancestor_paths("a/b/c.md"),
            vec!["a".to_string(), "a/b".to_string()]
        );
    }

    #[test]
    fn ancestor_paths_deep_file() {
        assert_eq!(
            ancestor_paths("Paper Notes/2026/deep/note.md"),
            vec![
                "Paper Notes".to_string(),
                "Paper Notes/2026".to_string(),
                "Paper Notes/2026/deep".to_string(),
            ]
        );
        // One folder deep.
        assert_eq!(ancestor_paths("folder/note.md"), vec!["folder".to_string()]);
    }

    #[test]
    fn fallback_heading_infos_recovers_positions_in_order() {
        let text = "# Title\nbody\n## Section One ##\n### Sub\n";
        let headings = vec![
            "Title".to_string(),
            "Section One".to_string(),
            "Sub".to_string(),
        ];
        assert_eq!(
            fallback_heading_infos(text, &headings),
            vec![
                HeadingInfo { title: "Title".to_string(), line_no: 1, level: 1 },
                HeadingInfo { title: "Section One".to_string(), line_no: 3, level: 2 },
                HeadingInfo { title: "Sub".to_string(), line_no: 4, level: 3 },
            ]
        );
    }

    #[test]
    fn fallback_heading_infos_unmatched_title_does_not_panic() {
        let infos = fallback_heading_infos("no headings here\n", &["Ghost".to_string()]);
        assert_eq!(
            infos,
            vec![HeadingInfo { title: "Ghost".to_string(), line_no: 1, level: 1 }]
        );
    }
}
