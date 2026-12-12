//! Rustanium app shell: top bar / left files / center pane /
//! right inspector / status bar, wired to a real local vault.
//!
//! Wave 2B stage A: vault resolution + seeding, index build, polling
//! reindex, file tree, highlighted text editor with autosave,
//! preview mode, quick-switcher search, graph center mode. MVP limits
//! (polling reindex, no dialogs, graph node click does not open) are
//! listed in WAVE2B_STAGE_A.md.

use std::collections::{HashMap, HashSet};
use std::env;
use std::io::{Cursor, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use editor_preview::{
    preview_view_linked, render_preview, to_format, MarkdownHighlighter, MarkdownSettings,
    PreviewBlock,
};
use graph_view::{
    local_graph_depth, node_index_by_id, render_png_fitted, render_svg_fitted, ForceLayout,
    GraphData, GraphEvent, GraphNode, Viewport,
};
use iced::keyboard::{
    self,
    key::{Code, Named, Physical},
    Key,
};
use iced::widget::{button, column, container, mouse_area, pane_grid, row, scrollable, stack, svg, text, text_editor, text_input};
use iced::widget::text::Wrapping;
use iced::{Alignment, Background, Border, Color, Element, Fill, Point, Shrink, Size, Subscription, Task, Theme};
use markdown_index::{find_unlinked_mentions, parse_note, HeadingInfo, Index, NoteId, ParsedNote, VaultStats};
use switcher::{rank, search_contents, Candidate, PaletteState, RecentNotes, ScoredCandidate, SearchHit};
use vault_core::{Vault, VaultEvent};

mod graph_adapter;
pub mod logging;

#[allow(dead_code)]
pub mod theme;

use theme::{
    ThemeMode, ACCENT, BORDER, RADIUS_MD, SPACE_12, SPACE_16, SPACE_24, SPACE_4, SPACE_8,
    SURFACE_FLOATING, SURFACE_SIDEBAR, TEXT_MUTED, TEXT_PRIMARY,
};

const LEFT_WIDTH: f32 = 240.0;
const RIGHT_WIDTH: f32 = 260.0;
/// Max width of the centered text column in the center pane. Editor,
/// preview and home all use it with the same `SPACE_24` padding, so
/// the text measure tops out at 768 - 2*24 = 720px on a wide pane and
/// the inset does not jump when switching modes.
const TEXT_COLUMN_MAX_WIDTH: f32 = 768.0;
const SEARCH_ID: iced::widget::Id = iced::widget::Id::new("rustanium-search");
const FIND_ID: iced::widget::Id = iced::widget::Id::new("rustanium-find");
const REPLACE_ID: iced::widget::Id = iced::widget::Id::new("rustanium-replace");
const PALETTE_ID: iced::widget::Id = iced::widget::Id::new("rustanium-palette");
const EDITOR_ID: iced::widget::Id = iced::widget::Id::new("rustanium-editor");
const GOTO_ID: iced::widget::Id = iced::widget::Id::new("rustanium-goto");
const GRAPH_MIN_SCALE: f32 = 0.05;
const GRAPH_MAX_SCALE: f32 = 8.0;
const SEARCH_MAX_RESULTS: usize = 8;
const SEARCH_HIT_MAX_RESULTS: usize = 8;

// Embedded icons (assets/icons/, from design-assets/icons/ — see
// DESIGN_WIRING.md). include_bytes! yields &'static [u8], satisfying
// svg::Handle::from_memory(impl Into<Cow<'static, [u8]>>).
const ICON_PANEL_LEFT: &[u8] = include_bytes!("../assets/icons/panel-left.svg");
const ICON_PANEL_RIGHT: &[u8] = include_bytes!("../assets/icons/panel-right.svg");
const ICON_SEARCH: &[u8] = include_bytes!("../assets/icons/search.svg");
const ICON_PLUS: &[u8] = include_bytes!("../assets/icons/plus.svg");
const ICON_PENCIL: &[u8] = include_bytes!("../assets/icons/pencil.svg");
const ICON_TRASH: &[u8] = include_bytes!("../assets/icons/trash.svg");
const ICON_GRAPH: &[u8] = include_bytes!("../assets/icons/graph.svg");
const ICON_EYE: &[u8] = include_bytes!("../assets/icons/eye.svg");
const ICON_CODE_BRACKETS: &[u8] = include_bytes!("../assets/icons/code-brackets.svg");
const ICON_FILE_TEXT: &[u8] = include_bytes!("../assets/icons/file-text.svg");
const ICON_FOLDER: &[u8] = include_bytes!("../assets/icons/folder.svg");
const ICON_CHEVRON_DOWN: &[u8] = include_bytes!("../assets/icons/chevron-down.svg");
const ICON_CHEVRON_RIGHT: &[u8] = include_bytes!("../assets/icons/chevron-right.svg");
const ICON_X: &[u8] = include_bytes!("../assets/icons/x.svg");

/// Note texts longer than this are still parsed/indexed for links and
/// tags, but their text is not retained for content search (memory bound;
/// oversized notes are simply absent from `search_contents` results).
const MAX_TEXT_BYTES: usize = 512 * 1024;
/// Max unlinked-mention rows shown in the inspector (rest is "+N more").
/// 5, not 20: at 20 this section alone pushed Tags/Outline/Stats below
/// the fold (UI screenshot audit R1; Stats/Home caps are 5/3 likewise).
const UNLINKED_MAX_SHOWN: usize = 5;
/// Max unresolved-link rows stored for the inspector dashboard
/// (the true total is counted separately for the "+N more" row).
const UNRESOLVED_CAP: usize = 200;
/// Max unresolved rows actually rendered in the inspector.
const UNRESOLVED_DISPLAY_CAP: usize = 20;

/// Every keyboard binding handled in `subscription()`/`update()`,
/// sorted by key (integrity-test asserted). Ctrl+N / Ctrl+G are
/// deliberately absent: not handled yet (A11Y R3 TODO).
const SHORTCUTS: &[(&str, &str)] = &[
    ("Ctrl+,", "Toggle settings panel"),
    ("Ctrl+/", "Toggle this shortcuts panel"),
    ("Ctrl+1-9", "Activate tab by number"),
    ("Ctrl+B", "Toggle file sidebar"),
    ("Ctrl+E", "Switch editor / preview"),
    ("Ctrl+O", "Focus search"),
    ("Ctrl+P", "Toggle command palette"),
    ("Ctrl+S", "Save current note now"),
    ("Ctrl+Shift+B", "Toggle inspector"),
    ("Ctrl+Shift+Tab", "Previous tab"),
    ("Ctrl+Tab", "Next tab"),
    ("Ctrl+W", "Close active tab"),
    ("Esc", "Close palette / clear search (or close this panel)"),
    ("↑", "Previous search result"),
    ("↓", "Next search result"),
];

// Editor font zoom (Ctrl+= / Ctrl+- / Ctrl+0). Bounds rationale: 10px is
// still legible for dense editing, 32px is double the default without
// making line lengths absurd in the 240px-sidebar layout. The copy sets
// no explicit editor size today, so the default here mirrors iced's own
// renderer default (Settings::default_text_size = Pixels(16.0); the
// TextEditor falls back to renderer.default_size() when .size() unset),
// which keeps the initial render pixel-identical to before this patch.
// State invariant: integer-valued f32 only (init + whole steps below).
const EDITOR_FONT_DEFAULT: f32 = 16.0;
const EDITOR_FONT_MIN: f32 = 10.0;
const EDITOR_FONT_MAX: f32 = 32.0;
const EDITOR_FONT_STEP: f32 = 1.0;

/// One step up, snapped to whole numbers: (floor(size) + 1) clamped to
/// [MIN, MAX]. Integer input moves by exactly one step (16 -> 17);
/// fractional input snaps to the next whole size strictly above it
/// (16.5 -> 17), which cannot occur from UI state but keeps the pure
/// helper total and deterministic. At the max bound it stays (32 -> 32).
fn zoom_in(size: f32) -> f32 {
    (size.floor() + EDITOR_FONT_STEP).clamp(EDITOR_FONT_MIN, EDITOR_FONT_MAX)
}

/// One step down, snapped to whole numbers: (ceil(size) - 1) clamped to
/// [MIN, MAX] (16 -> 15; 16.5 -> 16; at the min bound it stays, 10 -> 10).
fn zoom_out(size: f32) -> f32 {
    (size.ceil() - EDITOR_FONT_STEP).clamp(EDITOR_FONT_MIN, EDITOR_FONT_MAX)
}

/// Reset size: the (pre-patch) iced default editor size.
fn zoom_reset() -> f32 {
    EDITOR_FONT_DEFAULT
}

/// Display percentage relative to the default size, rounded half away
/// from zero via f32::round (10 -> 63, since 10/16*100 = 62.5).
fn zoom_percent(size: f32) -> u16 {
    (size / EDITOR_FONT_DEFAULT * 100.0).round() as u16
}

/// A zoom gesture abstracted from iced/hotkey plumbing so the mapping is
/// unit-testable without a keyboard event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ZoomAction {
    In,
    Out,
    Reset,
}

/// The physical key positions that can mean zoom, abstracted from
/// `keyboard::key::Code` (which has Equal/Minus/Digit0/Numpad* — the
/// logical `Named` enum has none of these in iced 0.14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ZoomPhysical {
    Equal,
    Minus,
    Digit0,
    NumpadAdd,
    NumpadSubtract,
    Numpad0,
    NumpadEqual,
    Other,
}

/// Map a Ctrl-chord to a zoom action. Character layer first (`=`, `+`,
/// `-`, `_`, `0`, `)` — the last two cover the unshifted/shifted US
/// Digit0 characters; `+`/`_` cover shifted and numpad-logical forms),
/// then physical-code fallback for layouts where the Equal/Minus/Digit0
/// or numpad keys yield different characters. Without Ctrl: no action.
fn zoom_action_for(
    control: bool,
    character: Option<&str>,
    physical: ZoomPhysical,
) -> Option<ZoomAction> {
    if !control {
        return None;
    }
    if let Some(c) = character {
        match c {
            "=" | "+" => return Some(ZoomAction::In),
            "-" | "_" => return Some(ZoomAction::Out),
            "0" | ")" => return Some(ZoomAction::Reset),
            _ => {}
        }
    }
    match physical {
        ZoomPhysical::Equal | ZoomPhysical::NumpadAdd | ZoomPhysical::NumpadEqual => {
            Some(ZoomAction::In)
        }
        ZoomPhysical::Minus | ZoomPhysical::NumpadSubtract => Some(ZoomAction::Out),
        ZoomPhysical::Digit0 | ZoomPhysical::Numpad0 => Some(ZoomAction::Reset),
        ZoomPhysical::Other => None,
    }
}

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
- Ctrl+G goes to a line number, Ctrl+Shift+G shows the graph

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

/// One find-in-note match position: 0-based line, and byte column within
/// the line in the *original* text (directly usable as the `column` of
/// `text_editor::Position`, which is a byte index — see `jump_to_match`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchPos {
    pub line: usize,
    pub byte_col: usize,
}

/// Sort order for the inspector's Backlinks list. A session-wide user
/// preference: persists across notes (only the filter text resets on
/// note change — see `open_note`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BacklinkSort {
    #[default]
    NameAsc,
    NameDesc,
    RecentlyModified,
}

impl BacklinkSort {
    /// Next mode in the cycle button's rotation:
    /// NameAsc -> NameDesc -> RecentlyModified -> NameAsc.
    fn next(self) -> Self {
        match self {
            BacklinkSort::NameAsc => BacklinkSort::NameDesc,
            BacklinkSort::NameDesc => BacklinkSort::RecentlyModified,
            BacklinkSort::RecentlyModified => BacklinkSort::NameAsc,
        }
    }
}

/// Which notes the graph center mode shows: the whole vault (`Global`,
/// default) or only the current note plus its direct neighbors
/// (`Local`, depth 1 via `graph_view::local_graph_depth`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GraphScope {
    #[default]
    Global,
    Local,
}

fn toggled(scope: GraphScope) -> GraphScope {
    match scope {
        GraphScope::Global => GraphScope::Local,
        GraphScope::Local => GraphScope::Global,
    }
}

/// Scope actually used to build the graph: Local needs a current note
/// to center on, otherwise it falls back to Global.
fn effective_scope(requested: GraphScope, has_current: bool) -> GraphScope {
    if requested == GraphScope::Local && !has_current {
        GraphScope::Global
    } else {
        requested
    }
}

/// Maximum simultaneously open tabs (see `open_note`).
const MAX_TABS: usize = 12;

/// Per-tab editor state for an inactive tab (tabs stage-2, superset
/// of the stage-1 `TabStash`): on switch-away the outgoing tab's
/// per-note fields are parked here (see `park_active_tab`), and on
/// reactivation they are restored into the live App fields (see
/// `restore_tab_state`) only when the file on disk still matches
/// `last_saved_text` — otherwise the parked state is discarded and
/// the fresh load wins (see `open_note`).
///
/// `tab_ids`/`active_tab` remain the tab list and the App fields
/// below remain the single live (active-tab) buffer; `TabState`
/// holds every inactive tab's buffer. The map key in `tab_stashes`
/// always equals `state.id`.
pub struct TabState {
    pub id: String,
    pub content: text_editor::Content,
    pub dirty: bool,
    pub last_edit: Option<Instant>,
    /// Text as last known on disk for this tab's note (set on load
    /// and on every successful save); the validity key for restore.
    pub last_saved_text: String,
    pub external_changed: bool,
    pub preview_blocks: Vec<PreviewBlock>,
    /// Parallel to `current_heading_infos` (both parsed fields are
    /// parked as-is; unifying them is not part of this increment).
    pub current_headings: Vec<String>,
    pub current_heading_infos: Vec<HeadingInfo>,
    pub current_unlinked: Vec<String>,
    /// Owner id `current_unlinked` was computed for (cache key).
    pub unlinked_for: Option<String>,
}

/// Stage-1 name for the parked per-tab state; kept so stage-1 call
/// sites (map type, rename/delete/poll pruning) read unchanged.
pub type TabStash = TabState;

impl TabState {
    /// A clean parked tab carrying an existing buffer (cursor,
    /// scroll and selection live inside `content`).
    #[allow(dead_code)] // reached via `from_text` (tests); park uses a struct literal
    fn new(id: String, content: text_editor::Content, last_saved_text: String) -> Self {
        Self {
            id,
            content,
            dirty: false,
            last_edit: None,
            last_saved_text,
            external_changed: false,
            preview_blocks: Vec::new(),
            current_headings: Vec::new(),
            current_heading_infos: Vec::new(),
            current_unlinked: Vec::new(),
            unlinked_for: None,
        }
    }

    /// A clean parked tab freshly loaded from `text` on disk.
    #[allow(dead_code)] // exercised by tests; fresh-load path uses App fields directly
    fn from_text(id: String, text: &str) -> Self {
        Self::new(
            id,
            text_editor::Content::with_text(text),
            text.to_string(),
        )
    }

    /// True when disk still holds exactly what this tab last saved
    /// (or loaded): the parked buffer may be restored. Any external
    /// edit, rename link-rewrite or concurrent change invalidates it.
    fn valid_for_disk(&self, disk_text: &str) -> bool {
        self.last_saved_text == disk_text
    }

    /// Record a successful save of `saved_text`: clears the dirty
    /// and external-changed flags and the pending-edit timestamp.
    #[allow(dead_code)] // for the future Vec<TabState> save path; tested below
    fn mark_saved(&mut self, saved_text: String) {
        self.dirty = false;
        self.external_changed = false;
        self.last_edit = None;
        self.last_saved_text = saved_text;
    }

    /// Retarget this state at a renamed note id. The unlinked cache
    /// key names the old owner, so it is cleared to force a recompute
    /// for the new id on activation.
    fn retarget(&mut self, new_id: String) {
        self.id = new_id;
        self.unlinked_for = None;
    }
}

/// Application state. Flat by design; later waves add fields here.
pub struct App {
    pub show_left: bool,
    pub show_right: bool,
    /// Zen/focus mode (session-only; no persistence in this patch):
    /// hides topbar, both sidebars and the status bar. Panel flags
    /// above are preserved underneath and restored on exit.
    pub zen: bool,
    pub show_shortcuts: bool,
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
    /// Scan modified time per note id, captured in `reindex` from
    /// `NoteInfo.modified` (the scan otherwise discards it, keeping
    /// only ids in `files`). Backlinks sorting reads this map instead
    /// of statting files per frame. Missing id = unknown time (`None`
    /// sorts last under `RecentlyModified`).
    pub file_modified: HashMap<String, SystemTime>,
    /// Backlinks filter text (inspector). Cleared whenever the
    /// current note changes; see `open_note`.
    pub backlink_filter: String,
    /// Backlinks sort mode; persists across notes (session preference).
    /// SHARED with the Outgoing links section (one sort mental model,
    /// less state — see outgoing-filter patch notes).
    pub backlink_sort: BacklinkSort,
    /// Outgoing-links filter text (inspector). Separate from
    /// `backlink_filter`; cleared on the same note-change sites.
    pub outgoing_filter: String,
    /// Full texts retained from the last reindex for content search,
    /// `(note_id, text)` pairs in scan order. Ids are `String` here as
    /// everywhere in this app (`markdown_index::NoteId` is a `String`
    /// alias, and `switcher::search_contents` takes `(String, String)`).
    /// Texts over `MAX_TEXT_BYTES` are skipped (still parsed/indexed).
    pub note_texts: Vec<(String, String)>,
    /// Vault-wide unresolved links (source note, raw target),
    /// capped at UNRESOLVED_CAP rows; recomputed in `reindex`.
    pub unresolved_links: Vec<(NoteId, String)>,
    /// True vault-wide unresolved count (may exceed the stored
    /// rows); drives the inspector header and "+N more" row.
    pub unresolved_total: usize,
    // Sidebar TAGS section: (tag, note count) rows in `index.all_tags()`
    // order (sorted by lowercased tag), rebuilt in `reindex` from the
    // freshly built index (same funnel as the index itself; this copy
    // has no vault-switch/reset path — the vault is resolved once in
    // `new()` — so reindex is the only site that must maintain it).
    // `tags_expanded` is the Show all / Show fewer toggle for the section.
    pub all_tags_list: Vec<(String, usize)>,
    pub tags_expanded: bool,
    /// Cached vault-wide stats, recomputed once per successful
    /// `reindex` (never per frame: `Index::stats()` builds the
    /// resolved link adjacency, O(total links × resolve) — see
    /// vault-stats patch cost notes). `None` until the first
    /// successful reindex (e.g. no vault open / scan failed).
    pub vault_stats: Option<VaultStats>,
    // Calendar mini-view: month currently shown (initialised from the
    // local today via `today_ymd`) and dates that have a daily note.
    // `daily_dates` is rebuilt in `reindex` from the scan ids via
    // `daily_date_of` (basename match anywhere in the vault).
    pub cal_year: i32,
    pub cal_month: u32,
    pub daily_dates: HashSet<(i32, u32, u32)>,
    /// Last parse per note, keyed by the scan's (mtime, len) at parse
    /// time. Lets `reindex` skip load+parse for unchanged notes
    /// (PERF.md finding (b)). Memory: duplicates the parses `Index`
    /// already stores — bounded by vault size, and parsed notes are
    /// small next to the note texts they replace.
    pub parsed_cache: HashMap<NoteId, (SystemTime, u64, ParsedNote)>,
    pub collapsed: HashSet<String>,
    /// File-tree filter text. Persists across note opens (filtering
    /// while clicking results); clears only via the × button / emptying
    /// the input (and, when a vault-switch fn exists, there — TODO).
    pub tree_filter: String,
    /// Keyboard-focus flag for the file tree (inferred, mirrors the
    /// search-focus pattern): set by tree row clicks, cleared by editor
    /// activity / search focus / panel toggles. Gates tree arrow keys.
    pub tree_focused: bool,
    /// Keyboard selection in the file tree. Also revealed (set) whenever
    /// a note is opened by any path; disappearing rows are repaired by
    /// `resolve_selection` at move/normalize time.
    pub tree_selected: Option<RowId>,
    /// Snapshot names in `.snapshots/`, ascending (oldest first); refreshed
    /// only inside `reindex` (the single scan funnel), never per frame.
    pub snapshots: Vec<String>,
    /// Original ids currently in the vault trash (`.trash/`), refreshed
    /// alongside every `reindex` scan. Empty when the trash is empty or
    /// the vault could not list it.
    pub trash_entries: Vec<String>,
    pub status: String,
    // Editor.
    pub current_id: Option<String>,
    // Tabs: ordered open-tab ids + active index into it.
    // `tab_ids[active_tab]` is `current_id` whenever a note is open;
    // inactive tabs hold only their id here plus their parked
    // `TabState` (`tab_stashes`, keyed by id, never for the active
    // tab) — the live editor fields below remain the single
    // active-tab buffer (stage-2 parks/restores them on switch).
    pub tab_ids: Vec<String>,
    pub active_tab: usize,
    pub tab_stashes: HashMap<String, TabStash>,
    pub content: text_editor::Content,
    pub dirty: bool,
    pub last_edit: Option<Instant>,
    /// Last accepted `CreateNote` time (debounce guard, see
    /// `create_allowed`): rapid repeat clicks are ignored.
    pub last_create_at: Option<Instant>,
    /// Text as last known on disk for the current note (set on load
    /// and on every successful save). Lets PollVault tell our own
    /// autosave echoes apart from external edits.
    pub last_saved_text: String,
    pub external_changed: bool,
    pub preview_blocks: Vec<PreviewBlock>,
    /// Cached whole-note word count for the status bar, recomputed
    /// in `refresh_derived` from the text clone already taken there
    /// (PERF.md finding (d)): `status_bar` used to clone+scan the
    /// whole document on every `view()`. Every content-replacing
    /// path funnels through `refresh_derived`, so the cache cannot
    /// go stale without headings going stale first.
    pub word_count: usize,
    pub current_headings: Vec<String>,
    // wave4-cluster6 unlinked-panel zone (own zone; Esc ladder untouched — panel adds no Message/Esc handling):
    /// Notes that plain-mention the open note without linking it
    /// (`find_unlinked_mentions`, refreshed in `refresh_derived`).
    pub current_unlinked: Vec<String>,
    /// Owner id `current_unlinked` was computed for. Cache key so the
    /// per-keystroke `refresh_derived` does not rescan all texts;
    /// cleared by `reindex` (texts/backlinks may have changed).
    pub unlinked_for: Option<String>,
    // Find in note (Ctrl+F). `find_*` prefix is deliberate: distinct from
    // the quick-switcher `search_*` state and the palette patch's names.
    pub find_open: bool,
    pub find_query: String,
    pub find_matches: Vec<MatchPos>,
    /// Index into `find_matches` of the current match.
    pub find_index: usize,
    // Editor font zoom (Ctrl+= / Ctrl+- / Ctrl+0), session-persistent only.
    // TODO(settings): persist via the settings file once a font-size key
    // exists there; do not add ad-hoc persistence.
    pub editor_font_size: f32,
    /// Headings of the current note with positions (title, 1-based
    /// line_no, ATX level), parallel to `current_headings`. Set by
    /// `refresh_derived` from the same parse as `current_headings`.
    pub current_heading_infos: Vec<HeadingInfo>,
    /// Whole parse of the current note (single source for the
    /// Properties section: tags/aliases/word_goal), set alongside
    /// `current_headings` in `refresh_derived`; `None` when no note is
    /// open. Tags here are the parser's merged frontmatter+inline list
    /// (the parser does not retain their sources separately).
    pub current_parsed: Option<ParsedNote>,
    /// Word count of the current buffer, computed in `refresh_derived`
    /// from the text clone already made there (for the Properties goal
    /// line). Shares the single scan with `word_count` (status bar):
    /// both fields are assigned from that one count in the same funnel.
    pub current_word_count: usize,
    /// Word-count goal from the current note's frontmatter (`goal:` /
    /// `wordgoal:` via `markdown_index`), set in `refresh_derived`.
    /// `None` when the note declares no (valid) goal.
    pub current_goal: Option<u32>,
    // Quick switcher.
    pub search_query: String,
    pub search_focused: bool,
    /// Tracked physical Ctrl state for Ctrl+click link opening: iced
    /// mouse events carry no modifiers, so this is fed by
    /// `ModifiersChanged` in `subscription` (`CtrlStateChanged`) and
    /// reset on window blur (`FlushSave` arm — a release delivered
    /// while unfocused can be missed and would stick this at true).
    /// The Ctrl+. chord does not read it.
    pub ctrl_down: bool,
    // Goto-line bar (Ctrl+G). Errors for invalid input go to the shared
    // `status` field (existing convention), so no error field is needed.
    pub goto_open: bool,
    pub goto_query: String,
    /// Replace row expanded under the find bar (Ctrl+H).
    pub replace_open: bool,
    pub replace_query: String,
    pub palette: PaletteState,
    pub search_results: Vec<DropdownItem>,
    // Ctrl+P command palette overlay. `command_palette` is separate from
    // `palette` above, which remains the quick-switcher search state.
    pub palette_open: bool,
    pub palette_query: String,
    pub command_palette: PaletteState,
    pub palette_results: Vec<ScoredCandidate>,
    pub tag_filter: Option<String>,
    pub recent: RecentNotes,
    // Center pane mode + graph.
    pub center: CenterMode,
    pub graph_scope: GraphScope,
    pub graph_data: Option<GraphData>,
    pub graph_layout: Option<ForceLayout>,
    pub graph_degrees: Vec<usize>,
    pub graph_viewport: Viewport,
    pub graph_dirty: bool,
    pub graph_drag_idx: Option<usize>,
    pub graph_drag_world: (f32, f32),
    pub graph_pan_last: Option<(f32, f32)>,
    // Editor context menu + geometry for its placement/clamping.
    /// Open menu anchor in editor-relative points, if the menu is open.
    pub context_menu: Option<Point>,
    /// Last mouse position inside the editor (from MouseArea on_move);
    /// the right-press message carries no position, so the menu opens
    /// at this most-recent move position.
    pub editor_mouse_pos: Option<Point>,
    /// Drag latch set after a Ctrl+click successfully navigates: the
    /// `Drag` actions belonging to that same press would otherwise
    /// perform against the newly opened note. Cleared by the next
    /// editor `Click` (a new press owns the next drag sequence).
    pub suppress_next_editor_drag: bool,
    /// Last known window size (window resize events), for clamping.
    pub window_size: Option<Size>,
    // Settings overlay (Ctrl+, / topbar button).
    pub show_settings: bool,
    pub theme_mode: ThemeMode,
    /// Vault `.md` bytes as of the last storage refresh (settings open
    /// or Refresh button); `None` until first refresh / no vault.
    pub storage_bytes: Option<u64>,
}

/// Raw RGBA pixels fetched from the OS clipboard (see
/// `fetch_clipboard_image`). Carried through `Task::perform` from
/// `PasteImageRequest` to `ClipboardImage`.
#[derive(Debug, Clone)]
pub struct ClipboardImageData {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone)]
pub enum Message {
    ToggleLeft,
    ToggleRight,
    ToggleZen,
    TogglePreview,
    ShowEditor,
    ShowGraph,
    SetGraphScope(GraphScope),
    /// Export the graph as SVG (fitted 1280x960) via
    /// `graph_view::render_svg_fitted` into the vault root.
    ExportGraphSvg,
    /// Export the graph as PNG (fitted 1280x960) via
    /// `graph_view::render_png_fitted` (feature `png-export`).
    ExportGraphPng,
    FocusSearch,
    SearchChanged(String),
    MoveSearchUp,
    MoveSearchDown,
    /// Answer to a periodic `operation::is_focused(SEARCH_ID)` query
    /// (iced 0.14 TextInput has no focus/blur callbacks): reconciles the
    /// tracked `search_focused` flag with the widget's real focus state.
    SearchFocusQueried(bool),
    /// Answer to the on-demand focus query issued by an arrow key when
    /// the tracked flag said "not focused" (mouse-click focus case):
    /// applies the pending move iff the search input is actually focused.
    SearchArrowQueried { focused: bool, up: bool },
    OpenSearchSelected,
    ClearSearch,
    TogglePalette,
    PaletteQuery(String),
    PaletteRun(Option<usize>),
    OpenFile(String),
    /// Like OpenFile, but from a tree row click: also sets tree focus +
    /// selection (OpenFile from backlinks/search reveals without focusing).
    OpenTreeFile(String),
    /// Open a content-search hit's note and jump the editor cursor to
    /// the hit line (click on a Hit row; Enter delegates here too).
    OpenHit(SearchHit),
    /// A preview-mode link was clicked; payload is the raw destination
    /// (wikilink target or markdown dest_url) from `preview_view_linked`.
    OpenPreviewLink(String),
    ToggleFolder(String),
    TreeFilterChanged(String),
    /// Tree keyboard navigation (gated by `tree_keys_active` in update):
    /// Up/Down/Home/End ride TreeMove deltas (extremes for Home/End),
    /// Right expands/steps in, Left collapses/steps out, Enter activates.
    TreeMove(i32),
    TreeRight,
    TreeLeft,
    TreeActivate,
    OpenTag(String),
    BacklinkFilterChanged(String),
    CycleBacklinkSort,
    OutgoingFilterChanged(String),
    ToggleTagsExpanded,
    ActivateTab(usize),
    CloseTab(usize),
    CloseActiveTab,
    NextTab,
    PrevTab,
    JumpToHeading(usize),
    CreateNote,
    OpenToday,
    CalPrevMonth,
    CalNextMonth,
    OpenDate(String),
    RenameCurrent,
    DeleteCurrent,
    RestoreTrash(String),
    EraseTrash(String),
    EditorAction(text_editor::Action),
    ToggleFind,
    FindChanged(String),
    FindNext,
    FindPrev,
    FindClose,
    EditorMouseMoved(Point),
    EditorContextMenuRequest,
    ContextMenuCut,
    ContextMenuCopy,
    ContextMenuPaste,
    ContextMenuSelectAll,
    ClipboardText(Option<String>),
    PasteImageRequest,
    ClipboardImage(Option<ClipboardImageData>),
    WindowResized(Size),
    /// Open the link under the editor cursor (Ctrl+. chord / button).
    OpenLinkAtCursor,
    /// `keyboard::Event::ModifiersChanged` from `subscription`: tracks
    /// the physical Ctrl key so the `EditorAction(Click)` arm can tell
    /// a Ctrl+click from a plain click (mouse events carry no
    /// modifiers in iced 0.14).
    CtrlStateChanged(bool),
    /// Ctrl+G / goto-bar Close button: toggle the goto-line bar.
    ToggleGoto,
    GotoChanged(String),
    /// Enter in the goto input, or the Jump button.
    GotoSubmit,
    ToggleReplace,
    ReplaceChanged(String),
    ReplaceCurrent,
    ReplaceAll,
    SaveNow,
    TakeSnapshot,
    RestoreSnapshot(String),
    BackupZip,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleShortcuts,
    ToggleSettings,
    CloseSettings,
    SetThemeMode(ThemeMode),
    RefreshStorage,
    FlushSave,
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

// ---------------------------------------------------------------------------
// Command palette (Ctrl+P overlay)
// ---------------------------------------------------------------------------

/// One entry in the command palette. `keywords` ride along as the
/// switcher `Candidate::path`, so `rank` fuzzy-matches title first,
/// then keywords, exactly like the note quick switcher matches paths.
pub struct PaletteCommand {
    pub id: &'static str,
    pub title: &'static str,
    pub keywords: &'static str,
}

/// Every entry must dispatch to a `Message` that exists in this file
/// (see `command_message`). `save-now` is the explicit Ctrl+S save
/// (`SaveNow`: local buffer wins over disk edits), unlike tick autosave.
pub static COMMANDS: &[PaletteCommand] = &[
    PaletteCommand { id: "toggle-left", title: "Toggle file sidebar", keywords: "files sidebar left panel" },
    PaletteCommand { id: "toggle-right", title: "Toggle inspector", keywords: "inspector right panel details" },
    PaletteCommand { id: "show-editor", title: "Editor mode", keywords: "edit source write markdown" },
    PaletteCommand { id: "toggle-preview", title: "Toggle preview", keywords: "preview reading render" },
    PaletteCommand { id: "show-graph", title: "Graph view", keywords: "graph nodes links visualize" },
    PaletteCommand { id: "create-note", title: "New note", keywords: "create new untitled note" },
    PaletteCommand { id: "focus-search", title: "Focus search", keywords: "search quick switcher find note" },
    PaletteCommand { id: "rename-note", title: "Rename note", keywords: "rename current" },
    PaletteCommand { id: "delete-note", title: "Delete note", keywords: "delete current remove" },
    PaletteCommand { id: "save-now", title: "Save now", keywords: "save ctrl s" },
];

fn command_message(id: &str) -> Option<Message> {
    Some(match id {
        "toggle-left" => Message::ToggleLeft,
        "toggle-right" => Message::ToggleRight,
        "show-editor" => Message::ShowEditor,
        "toggle-preview" => Message::TogglePreview,
        "show-graph" => Message::ShowGraph,
        "create-note" => Message::CreateNote,
        "focus-search" => Message::FocusSearch,
        "rename-note" => Message::RenameCurrent,
        "delete-note" => Message::DeleteCurrent,
        "save-now" => Message::SaveNow,
        _ => return None,
    })
}

fn palette_candidates() -> Vec<Candidate> {
    COMMANDS
        .iter()
        .map(|c| Candidate {
            id: c.id.to_string(),
            title: c.title.to_string(),
            path: c.keywords.to_string(),
        })
        .collect()
}

fn rebuild_palette_results(app: &mut App) {
    app.palette_results = rank(&app.palette_query, &palette_candidates());
    let count = app.palette_results.len();
    app.command_palette.set_query(app.palette_query.clone(), count);
}

fn close_palette(app: &mut App) {
    app.palette_open = false;
    app.palette_query.clear();
    app.palette_results.clear();
    app.command_palette.set_query(String::new(), 0);
}

pub fn new() -> App {
    // Session restore (wave-3): read the persisted session first.
    // Precedence for the vault path: explicit CLI arg / RUSTANIUM_VAULT
    // always win; otherwise the session vault (only when it still exists
    // as a directory) wins over the default path. See choose_vault.
    let session = load_session();
    let session_vault = session.vault.clone().filter(|p| p.is_dir());
    let vault_path = choose_vault(explicit_vault_path(), session_vault, default_vault_path());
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
    let (cal_year, cal_month, _today_day) = today_ymd();
    let mut app = App {
        show_left: true,
        show_right: true,
        zen: false,
        show_shortcuts: false,
        panes,
        vault,
        vault_path,
        vault_rx,
        watcher,
        files: Vec::new(),
        index: Index::default(),
        file_modified: HashMap::new(),
        backlink_filter: String::new(),
        backlink_sort: BacklinkSort::default(),
        outgoing_filter: String::new(),
        note_texts: Vec::new(),
        unresolved_links: Vec::new(),
        unresolved_total: 0,
        vault_stats: None,
        all_tags_list: Vec::new(),
        tags_expanded: false,
        cal_year,
        cal_month,
        daily_dates: HashSet::new(),
        parsed_cache: HashMap::new(),
        collapsed: HashSet::new(),
        tree_filter: String::new(),
        tree_focused: false,
        tree_selected: None,
        snapshots: Vec::new(),
        trash_entries: Vec::new(),
        status: seed_error.or(vault_error).unwrap_or_default(),
        current_id: None,
        tab_ids: Vec::new(),
        active_tab: 0,
        tab_stashes: HashMap::new(),
        content: text_editor::Content::new(),
        dirty: false,
        last_edit: None,
        last_create_at: None,
        last_saved_text: String::new(),
        external_changed: false,
        preview_blocks: Vec::new(),
        word_count: 0,
        current_headings: Vec::new(),
        current_unlinked: Vec::new(),
        unlinked_for: None,
        find_open: false,
        find_query: String::new(),
        find_matches: Vec::new(),
        find_index: 0,
        editor_font_size: EDITOR_FONT_DEFAULT,
        current_heading_infos: Vec::new(),
        current_parsed: None,
        current_word_count: 0,
        current_goal: None,
        search_query: String::new(),
        search_focused: false,
        ctrl_down: false,
        goto_open: false,
        goto_query: String::new(),
        replace_open: false,
        replace_query: String::new(),
        palette: PaletteState::new(),
        search_results: Vec::new(),
        palette_open: false,
        palette_query: String::new(),
        command_palette: PaletteState::new(),
        palette_results: Vec::new(),
        tag_filter: None,
        recent: RecentNotes::new(),
        center: CenterMode::Editor,
        graph_scope: GraphScope::Global,
        context_menu: None,
        editor_mouse_pos: None,
        suppress_next_editor_drag: false,
        window_size: None,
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
        show_settings: false,
        // Loaded synchronously here so the very first frame (and the
        // .theme() fn) already use the persisted mode.
        theme_mode: load_theme_mode(),
        storage_bytes: None,
    };

    reindex(&mut app);
    // Restore session state ONLY when the session belongs to this vault
    // (session_applies: a vault path is present and denotes the resolved
    // vault). Previously collapsed folders were restored ungated — only
    // intersected with folders in the current vault — so e.g.
    // `collapsed=Meetings` leaked onto a fresh copy of a vault at a
    // different absolute path (qa-live3). The note was already gated.
    // When the gate passes: collapsed folders are intersected with
    // folders that still exist in this vault, and the session's open
    // note is preferred only when it still exists in the scan;
    // otherwise keep the existing default-open behaviour below
    // (Welcome, else first file) untouched.
    let session_applies = session_applies(session.vault.as_deref(), &app.vault_path);
    if session_applies {
        let saved_collapsed: HashSet<String> = session.collapsed.iter().cloned().collect();
        app.collapsed = apply_collapsed_restore(&saved_collapsed, &app.files);
    }
    // Tabs stage-1 restore, under the SAME session_applies gate as
    // collapsed/note above (never ungated): wanted ids are the `tab=`
    // lines when present, else the legacy single `note=`; existence
    // filtering happens here at restore (not parse), capped at
    // MAX_TABS. Activation is by identity when the saved active tab
    // survived (active_tab index into the wanted list, else the
    // note= mirror), else by clamped index. The app is clean at
    // startup, so routing through open_note (which then sees the
    // restored tab_ids and activates in place) is safe — no
    // save-guard concerns, nothing dirty to lose.
    let restored_tabs: Vec<String> = if session_applies {
        let wanted = session_tab_ids(&session);
        let mut kept = restorable_tabs(&wanted, |id| {
            app.files.iter().any(|f| f.as_str() == id)
        });
        kept.truncate(MAX_TABS);
        kept
    } else {
        Vec::new()
    };
    if !restored_tabs.is_empty() {
        let wanted = session_tab_ids(&session);
        let active_id = session
            .active_tab
            .and_then(|i| wanted.get(i).cloned())
            .or_else(|| session.note.clone());
        let active_idx = active_id
            .and_then(|aid| restored_tabs.iter().position(|t| t == &aid))
            .or_else(|| clamp_active_tab(session.active_tab, restored_tabs.len()))
            .unwrap_or(0);
        app.tab_ids = restored_tabs.clone();
        let to_open = restored_tabs[active_idx].clone();
        open_note(&mut app, &to_open);
    } else {
        let session_note = if session_applies {
            session
                .note
                .clone()
                .filter(|n| app.files.contains(n))
        } else {
            None
        };
        let first = session_note.or_else(|| {
            if app.files.iter().any(|id| id == "Welcome.md") {
                Some("Welcome.md".to_string())
            } else {
                app.files.first().cloned()
            }
        });
        if let Some(id) = first {
            open_note(&mut app, &id);
        }
    }
    rebuild_search(&mut app);
    // Record the just-restored/opened session (vault + note + collapsed).
    // open_note already persisted on its own success path; this covers
    // the no-note-opened case. No-op when no vault could be opened.
    persist_session(&app);
    app
}

// ---------------------------------------------------------------------------
// Vault resolution, seeding, indexing
// ---------------------------------------------------------------------------

/// Explicit vault from CLI arg or `RUSTANIUM_VAULT`, if any. These always
/// win over the session vault and the default path (see `choose_vault`).
fn explicit_vault_path() -> Option<PathBuf> {
    if let Some(arg) = env::args().nth(1) {
        if !arg.is_empty() {
            return Some(PathBuf::from(arg));
        }
    }
    if let Ok(dir) = env::var("RUSTANIUM_VAULT") {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    None
}

/// The default vault path used when nothing explicit or persisted applies.
fn default_vault_path() -> PathBuf {
    let home = env::var("HOME").unwrap_or_else(|_| ".".to_string());
    Path::new(&home).join("Documents").join("RustaniumVault")
}

/// Vault-path precedence: explicit (arg/env) > session (already filtered
/// by the caller to an existing directory) > default.
fn choose_vault(
    explicit: Option<PathBuf>,
    session: Option<PathBuf>,
    default_path: PathBuf,
) -> PathBuf {
    explicit.or(session).unwrap_or(default_path)
}

// ---------------------------------------------------------------------------
// Session persistence (wave-3 session restore)
//
// File `session.txt` in the state dir (see `session_path`), line format:
//   vault=<path>          (at most one meaningful line; last wins)
//   note=<note id>        (at most one meaningful line; last wins; the
//                          active tab id — pre-tabs builds read ONLY this)
//   tab=<note id>         (repeated, one per open tab, in tab order)
//   active_tab=<idx>      (0-based index into the tab= lines)
//   collapsed=<path>      (repeated, one folder per line; deduped on parse)
// Unknown keys and corrupt lines are ignored. Values have CR/LF stripped
// on write (paths/note ids cannot contain them in practice). Backward
// compatible both ways: legacy files with only note= parse as a
// single-tab session, and this build's note= mirror lets older builds
// reopen the active note (they ignore tab=/active_tab= as unknown).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SessionData {
    vault: Option<PathBuf>,
    note: Option<String>,
    collapsed: Vec<String>,
    /// Open tabs in order (`tab=` lines), de-duplicated on parse.
    tabs: Vec<String>,
    /// Index into `tabs` of the active tab, when written.
    active_tab: Option<usize>,
}

fn parse_session(text: &str) -> SessionData {
    let mut data = SessionData::default();
    for raw in text.lines() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(v) = line.strip_prefix("vault=") {
            if !v.is_empty() {
                data.vault = Some(PathBuf::from(v));
            }
        } else if let Some(v) = line.strip_prefix("note=") {
            if !v.is_empty() {
                data.note = Some(v.to_string());
            }
        } else if let Some(v) = line.strip_prefix("tab=") {
            if !v.is_empty() && !data.tabs.iter().any(|t| t == v) {
                data.tabs.push(v.to_string());
            }
        } else if let Some(v) = line.strip_prefix("active_tab=") {
            data.active_tab = v.trim().parse::<usize>().ok();
        } else if let Some(v) = line.strip_prefix("collapsed=") {
            if !v.is_empty() && !data.collapsed.iter().any(|c| c == v) {
                data.collapsed.push(v.to_string());
            }
        }
        // Unknown keys and corrupt lines are ignored (tolerant parse).
    }
    data
}

fn clean_session_value(v: &str) -> String {
    v.chars().filter(|c| *c != '\r' && *c != '\n').collect()
}

fn serialize_session(data: &SessionData) -> String {
    let mut out = String::new();
    if let Some(v) = &data.vault {
        out.push_str(&format!("vault={}\n", clean_session_value(&v.to_string_lossy())));
    }
    if let Some(n) = &data.note {
        out.push_str(&format!("note={}\n", clean_session_value(n)));
    }
    for tab in &data.tabs {
        out.push_str(&format!("tab={}\n", clean_session_value(tab)));
    }
    if let Some(idx) = data.active_tab {
        out.push_str(&format!("active_tab={idx}\n"));
    }
    // Sorted + deduped so the file content is deterministic even though
    // `collapsed` is a HashSet at rest.
    let mut collapsed = data.collapsed.clone();
    collapsed.sort_unstable();
    collapsed.dedup();
    for c in &collapsed {
        out.push_str(&format!("collapsed={}\n", clean_session_value(c)));
    }
    out
}

/// Session file location, mirroring the logging module's state-dir
/// convention (std-only, `cfg!` branches):
/// Linux `$XDG_STATE_HOME/rustanium/session.txt` (fallback
/// `~/.local/state/rustanium/session.txt`); macOS
/// `~/Library/Application Support/Rustanium/session.txt`; Windows
/// `%LOCALAPPDATA%\Rustanium\session.txt`.
fn session_path() -> PathBuf {
    if cfg!(target_os = "windows") {
        if let Some(base) = non_empty_env_os("LOCALAPPDATA") {
            return PathBuf::from(base).join("Rustanium").join("session.txt");
        }
    } else if cfg!(target_os = "macos") {
        if let Some(home) = home_dir_os() {
            return home
                .join("Library")
                .join("Application Support")
                .join("Rustanium")
                .join("session.txt");
        }
    } else if let Some(state_home) = non_empty_env_os("XDG_STATE_HOME") {
        return PathBuf::from(state_home).join("rustanium").join("session.txt");
    }
    if let Some(home) = home_dir_os() {
        return home
            .join(".local")
            .join("state")
            .join("rustanium")
            .join("session.txt");
    }
    PathBuf::from(".local")
        .join("state")
        .join("rustanium")
        .join("session.txt")
}

/// Canonical settings file location: same state dir as `session.txt`
/// on every OS via the existing `session_path` — zero new path logic
/// (mirrors `single_instance_lock_path` below). Stage 0: always use
/// this instead of a second resolver, or settings split across files
/// on macOS/Windows and get orphaned on unification.
#[allow(dead_code)]
fn settings_path() -> PathBuf {
    session_path().with_file_name("settings.txt")
}

fn non_empty_env_os(name: &str) -> Option<std::ffi::OsString> {
    env::var_os(name).filter(|v| !v.is_empty())
}

fn home_dir_os() -> Option<PathBuf> {
    non_empty_env_os("HOME")
        .or_else(|| non_empty_env_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn load_session() -> SessionData {
    match std::fs::read_to_string(session_path()) {
        Ok(text) => parse_session(&text),
        Err(_) => SessionData::default(),
    }
}

/// Best-effort session write from live app state, tabs included: the
/// `tab=` lines (in tab order) and `active_tab=` index cover full
/// restore, while `note=` mirrors the active tab id so pre-tabs builds
/// downgrading to this file still reopen the active note. No-op when no
/// vault is open (never overwrite a good session with a failed startup).
/// Errors are logged, never propagated. Call sites: `new()` tail (covers
/// the vault-open moment), `open_note` success, `ToggleFolder`,
/// `close_tab` success, `RenameCurrent`/`DeleteCurrent` success
/// (PollVault prunes are written by the next persist moment, or by the
/// neighbour `open_note` when the active tab vanished). NOTE for the
/// vault-picker integration: also call this at the end of the picker's
/// vault-switch/apply path once the new vault is open+reindexed (the
/// insertion point is wherever `vault`/`vault_path` are replaced) — that
/// code does not exist in this base yet.
fn persist_session(app: &App) {
    if app.vault.is_none() {
        return;
    }
    let data = SessionData {
        vault: Some(app.vault_path.clone()),
        note: app.current_id.clone(),
        collapsed: app.collapsed.iter().cloned().collect(),
        tabs: app.tab_ids.clone(),
        active_tab: (!app.tab_ids.is_empty()).then_some(app.active_tab),
    };
    let path = session_path();
    let result = (|| -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, serialize_session(&data))
    })();
    if let Err(e) = result {
        logging::log_line(&format!("session persist failed: {e}"));
    }
}

// ---------------------------------------------------------------------------
// Settings persistence (Stage 0 foundation — not wired to any UI yet)
//
// File `settings.txt` in the state dir (see `settings_path` above),
// generic `key=value` lines (e.g. `theme=dark`, `accent=teal`,
// `bind.<action>=<chord>` as those owners land). Integration contract
// for the settings-chain / accent patches: NEVER write a single key
// with `fs::write` (that clobbers every other key in the file).
// Instead: `load_settings()` -> mutate the map -> `save_settings()`
// (one unified whole-file writer, atomic). Unknown keys survive the
// load->save roundtrip (they parse into the map like any other key);
// comments, blank lines and duplicate keys are normalized away on
// save. Tolerant parse mirroring `parse_session`: lines without `=`,
// empty keys and empty values are ignored, last value wins, missing /
// unreadable file -> empty map (callers map absent keys to defaults).
// ---------------------------------------------------------------------------

#[allow(dead_code)]
type SettingsData = std::collections::BTreeMap<String, String>;

#[allow(dead_code)]
fn parse_settings(text: &str) -> SettingsData {
    let mut data = SettingsData::new();
    for raw in text.lines() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim();
            let value = value.trim();
            if !key.is_empty() && !value.is_empty() {
                data.insert(key.to_string(), value.to_string());
            }
        }
        // Unknown keys are kept (unlike `parse_session`): a key whose
        // owner has not landed yet must survive another owner's save.
    }
    data
}

#[allow(dead_code)]
fn serialize_settings(data: &SettingsData) -> String {
    let mut out = String::new();
    // BTreeMap iteration is sorted by key, so output is deterministic.
    for (key, value) in data {
        let key = clean_session_value(key).trim().to_string();
        let value = clean_session_value(value).trim().to_string();
        // Empty key/value carry no meaning on parse; an '=' in the key
        // would forge extra pairs on re-parse. Skip such entries.
        if key.is_empty() || value.is_empty() || key.contains('=') {
            continue;
        }
        out.push_str(&format!("{key}={value}\n"));
    }
    out
}

/// Missing / unreadable / invalid-UTF-8 file -> empty map.
#[allow(dead_code)]
fn read_settings_from(path: &Path) -> SettingsData {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_settings(&text),
        Err(_) => SettingsData::new(),
    }
}

#[allow(dead_code)]
fn load_settings() -> SettingsData {
    read_settings_from(&settings_path())
}

/// Unified whole-file settings write. Returns `Err` for the caller to
/// surface (chain/accent handlers show it in the status bar), unlike
/// `persist_session` which only logs.
#[allow(dead_code)]
fn write_settings_to(path: &Path, data: &SettingsData) -> std::io::Result<()> {
    write_atomically(path, &serialize_settings(data))
}

#[allow(dead_code)]
fn save_settings(data: &SettingsData) -> std::io::Result<()> {
    write_settings_to(&settings_path(), data)
}

static SETTINGS_TMP_COUNTER: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Atomically replace `path` with `contents`: write a create-new temp
/// file in the same directory (unique pid+counter name), `sync_all`,
/// then rename over the target — mirroring `vault_core::Vault::save`.
/// Parent dirs are created. The temp file is removed on any error, so
/// a failed write never leaves a torn file behind nor touches the
/// previous one.
#[allow(dead_code)]
fn write_atomically(path: &Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write as _;

    let file_name = path
        .file_name()
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no file name")
        })?
        .to_string_lossy()
        .into_owned();
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent {
        std::fs::create_dir_all(parent)?;
    }
    let dir = parent.unwrap_or_else(|| Path::new("."));

    for _ in 0..16 {
        let counter =
            SETTINGS_TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = dir.join(format!(
            "{file_name}.settings-tmp-{}-{counter}",
            std::process::id()
        ));
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let result = file
            .write_all(contents.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        if result.is_ok() {
            match std::fs::rename(&tmp, path) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e);
                }
            }
        }
        let _ = std::fs::remove_file(&tmp);
        return result;
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not allocate a unique temp file name",
    ))
}

/// Absolute, lexically normalized form of `p` (no filesystem access):
/// absolutize against the CWD when relative, then resolve `.`/`..`
/// components lexically (`..` pops the previous normal component and
/// clamps at the root; trailing slashes/redundant separators vanish via
/// `components`). Component equality is exact, so on Linux this is
/// case-sensitive. Used only as the fallback when `canonicalize` fails
/// (e.g. a vault path that does not exist), where symlink resolution is
/// impossible anyway.
fn lexical_absolute(p: &Path) -> PathBuf {
    let absolute = if p.is_absolute() {
        p.to_path_buf()
    } else {
        env::current_dir()
            .map(|c| c.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    };
    let mut out = PathBuf::new();
    for comp in absolute.components() {
        match comp {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(Path::new("/")),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) => out.push(name),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Single-instance guard
//
// Lock file `rustanium.lock` in the same state dir as `session.txt`
// (see `single_instance_lock_path`), acquired in `main` after logging
// init and before the GUI starts, so a second instance exits before
// touching session/vault/reindex (all inside `new()`). The file is
// created with `create_new` (atomic) and holds `pid=` / `started=` /
// `vault=` lines. A pre-existing lock is contended only while its pid
// is alive and younger than 7 days (pid-reuse escape); otherwise it is
// reclaimed (remove + one `create_new` retry). The guard's `Drop`
// removes the file only if it still parses to our own pid. All I/O
// errors fail open (`Bypassed`): an unwritable state dir must not brick
// the app, mirroring best-effort session writes above. Std-only: the
// only FFI is the per-OS liveness probe in `pid_alive`.
// ---------------------------------------------------------------------------

/// Escape hatch: `RUSTANIUM_ALLOW_MULTI_INSTANCE=1` skips the guard.
const MULTI_INSTANCE_ENV: &str = "RUSTANIUM_ALLOW_MULTI_INSTANCE";

/// A lock older than this (by mtime) is reclaimed even if its pid looks
/// alive — the pid-reuse escape. Tradeoff: a genuine instance running
/// for >7 days can have its lock stolen; accepted (see SINGLE_INSTANCE.md).
const LOCK_STALE_AFTER_SECS: u64 = 7 * 24 * 60 * 60;

/// Lock file location: same directory as `session.txt` on every OS via
/// the existing `session_path` — zero new path logic.
fn single_instance_lock_path() -> PathBuf {
    session_path().with_file_name("rustanium.lock")
}

/// Pure env-hatch check: only the exact (trimmed) value `"1"` allows
/// multiple instances.
fn multi_instance_allowed(value: Option<&str>) -> bool {
    matches!(value, Some(v) if v.trim() == "1")
}

/// First parseable `pid=` line wins; corrupt lines are skipped
/// (tolerant parse, mirroring `parse_session`). Non-positive pids are
/// treated as unparseable so the lock is reclaimed.
fn parse_lock_pid(text: &str) -> Option<i32> {
    for raw in text.lines() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(v) = line.strip_prefix("pid=") {
            if let Ok(pid) = v.trim().parse::<i32>() {
                if pid > 0 {
                    return Some(pid);
                }
            }
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockDecision {
    Fresh,
    Contended,
    Reclaim,
}

/// Pure contention decision. The `exists` flag resolves the ambiguity
/// between "no file" and "unparseable file" (both otherwise `None` pid).
fn lock_decision(exists: bool, pid: Option<i32>, alive: bool, age_secs: u64) -> LockDecision {
    if !exists {
        return LockDecision::Fresh;
    }
    match pid {
        None => LockDecision::Reclaim,
        Some(_) if !alive => LockDecision::Reclaim,
        Some(_) if age_secs > LOCK_STALE_AFTER_SECS => LockDecision::Reclaim,
        Some(_) => LockDecision::Contended,
    }
}

/// Held single-instance lock. Removing it on `Drop` is best-effort and
/// only happens when the file still names our own pid, so a successor's
/// lock (after a crash-reclaim race) is never deleted by a late drop.
#[derive(Debug)]
pub struct SingleInstanceGuard {
    path: PathBuf,
    pid: i32,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if let Ok(text) = std::fs::read_to_string(&self.path) {
            if parse_lock_pid(&text) == Some(self.pid) {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

/// Outcome of [`acquire_single_instance`]. `Bypassed` covers both the
/// env hatch and fail-open lock I/O errors (the log line distinguishes
/// the two); `main` must keep a `Held` guard alive for the whole run.
#[derive(Debug)]
pub enum AcquireOutcome {
    Held(SingleInstanceGuard),
    Bypassed,
    Contended { pid: Option<i32> },
}

/// Liveness probe (std-only FFI, `cfg`-gated):
/// Linux `/proc/<pid>` exists; other Unix `kill(pid, 0)` (success or
/// EPERM = alive); Windows `OpenProcess` (null + `ERROR_INVALID_PARAMETER`
/// = dead, any other null = conservatively alive so a live instance is
/// never falsely reclaimed).
#[allow(unreachable_code)]
fn pid_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        return Path::new(&format!("/proc/{pid}")).exists();
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // SAFETY: signal 0 only probes existence/permission; no effect
        // on the target process.
        let rc = unsafe { kill(pid, 0) };
        if rc == 0 {
            return true;
        }
        // EPERM (errno 1): process exists but is owned by another user.
        return std::io::Error::last_os_error().raw_os_error() == Some(1);
    }
    #[cfg(windows)]
    {
        extern "system" {
            fn OpenProcess(
                desired_access: u32,
                inherit_handle: i32,
                pid: u32,
            ) -> *mut std::ffi::c_void;
            fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
            fn GetLastError() -> u32;
        }
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const ERROR_INVALID_PARAMETER: u32 = 87;
        // SAFETY: plain Win32 queries; the handle is closed when obtained.
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid as u32,
            )
        };
        if !handle.is_null() {
            unsafe {
                CloseHandle(handle);
            }
            return true;
        }
        // Null + ERROR_INVALID_PARAMETER = no such process (dead); any
        // other failure (e.g. access denied) is conservatively alive.
        return unsafe { GetLastError() } != ERROR_INVALID_PARAMETER;
    }
    #[cfg(not(any(unix, windows)))]
    {
        return false;
    }
    false
}

fn create_lock_file(lock_path: &Path, pid: i32) -> std::io::Result<()> {
    use std::io::Write as _;
    let started = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Vault is not yet resolved this early (resolution happens inside
    // `new()`); record only the explicit arg/env tail, or `-`.
    let vault = explicit_vault_path()
        .map(|p| clean_session_value(&path_tail(&p)))
        .unwrap_or_else(|| "-".to_string());
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(lock_path)?;
    writeln!(file, "pid={pid}")?;
    writeln!(file, "started={started}")?;
    writeln!(file, "vault={vault}")?;
    Ok(())
}

/// One `create_new` attempt on a path expected to be free. An
/// `AlreadyExists` race loss is re-read and reported as `Contended`.
fn attempt_fresh_lock(lock_path: &Path, pid: i32) -> AcquireOutcome {
    match create_lock_file(lock_path, pid) {
        Ok(()) => {
            logging::log_line(&format!("single-instance lock acquired pid={pid}"));
            AcquireOutcome::Held(SingleInstanceGuard {
                path: lock_path.to_path_buf(),
                pid,
            })
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let existing = std::fs::read_to_string(lock_path)
                .ok()
                .and_then(|t| parse_lock_pid(&t));
            logging::log_line(&format!(
                "single-instance already running pid={existing:?}"
            ));
            AcquireOutcome::Contended { pid: existing }
        }
        Err(e) => {
            logging::log_line(&format!(
                "single-instance lock failed, failing open: {e}"
            ));
            AcquireOutcome::Bypassed
        }
    }
}

fn acquire_at_with(dir: &Path, alive: impl Fn(i32) -> bool) -> AcquireOutcome {
    let lock_path = dir.join("rustanium.lock");
    let pid = std::process::id() as i32;
    if let Some(parent) = lock_path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            logging::log_line(&format!(
                "single-instance lock dir failed, failing open: {e}"
            ));
            return AcquireOutcome::Bypassed;
        }
    }
    // Fast path: `create_new` is the atomic gate.
    match create_lock_file(&lock_path, pid) {
        Ok(()) => {
            logging::log_line(&format!("single-instance lock acquired pid={pid}"));
            return AcquireOutcome::Held(SingleInstanceGuard {
                path: lock_path,
                pid,
            });
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => {
            logging::log_line(&format!(
                "single-instance lock failed, failing open: {e}"
            ));
            return AcquireOutcome::Bypassed;
        }
    }
    // A lock already exists: decide from its contents + mtime age.
    // A file that vanished between the two steps is `Fresh`; a file
    // that exists but cannot be read is treated as unparseable
    // (claim-reclaim below will fail safe to `Contended` via
    // `attempt_fresh_lock` if the remove does not go through).
    let (exists, existing_pid) = match std::fs::read_to_string(&lock_path) {
        Ok(text) => (true, parse_lock_pid(&text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (false, None),
        Err(_) => (true, None),
    };
    // Mtime unreadable => age 0 (conservative: never stale by age alone).
    let age_secs = std::fs::metadata(&lock_path)
        .and_then(|m| m.modified())
        .map(|t| {
            SystemTime::now()
                .duration_since(t)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        })
        .unwrap_or(0);
    let is_alive = existing_pid.map(|p| alive(p)).unwrap_or(false);
    match lock_decision(exists, existing_pid, is_alive, age_secs) {
        LockDecision::Fresh => attempt_fresh_lock(&lock_path, pid),
        LockDecision::Contended => {
            logging::log_line(&format!(
                "single-instance already running pid={existing_pid:?}"
            ));
            AcquireOutcome::Contended {
                pid: existing_pid,
            }
        }
        LockDecision::Reclaim => {
            logging::log_line(&format!(
                "single-instance reclaiming stale lock pid={existing_pid:?} age_secs={age_secs}"
            ));
            // TOCTOU between two simultaneous reclaimers is accepted:
            // exactly one `create_new` retry wins, the loser re-reads
            // and reports `Contended` (see SINGLE_INSTANCE.md).
            let _ = std::fs::remove_file(&lock_path);
            attempt_fresh_lock(&lock_path, pid)
        }
    }
}

/// Acquire the lock in `dir` using the real per-OS liveness probe.
fn acquire_at(dir: &Path) -> AcquireOutcome {
    acquire_at_with(dir, pid_alive)
}

/// Acquire the single-instance lock for this process. Call once from
/// `main` after `logging::init()` and before starting the GUI; keep the
/// returned guard alive for the whole run (`Drop` releases the lock).
/// Fails open (`Bypassed`) on env hatch or lock I/O errors.
pub fn acquire_single_instance() -> AcquireOutcome {
    let hatch = env::var(MULTI_INSTANCE_ENV).ok();
    if multi_instance_allowed(hatch.as_deref()) {
        logging::log_line(&format!(
            "single-instance bypassed ({MULTI_INSTANCE_ENV}=1)"
        ));
        return AcquireOutcome::Bypassed;
    }
    let lock_path = single_instance_lock_path();
    let dir = lock_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    acquire_at(&dir)
}

/// Whether the session vault path and the resolved vault path denote the
/// same directory: canonicalize both (resolves symlinks/`..`), falling
/// back to [`lexical_absolute`] when canonicalize fails. A missing
/// session vault (`None`) never matches.
fn same_vault_path(session_vault: Option<&Path>, resolved: &Path) -> bool {
    fn canon(p: &Path) -> PathBuf {
        std::fs::canonicalize(p).unwrap_or_else(|_| lexical_absolute(p))
    }
    match session_vault {
        Some(sv) => canon(sv) == canon(resolved),
        None => false,
    }
}

/// The same-vault gate for session restore: the saved session applies
/// only when it recorded a vault path AND that path denotes the vault
/// resolved for this launch. Vault-path *selection* (`choose_vault`:
/// explicit > session > default) is unaffected — this gates only
/// whether the saved note/collapsed state may be applied to it.
fn session_applies(session_vault: Option<&Path>, resolved: &Path) -> bool {
    same_vault_path(session_vault, resolved)
}

/// Saved collapsed folders intersected with folders that still exist in
/// the current scan: the folder set is every ancestor path of a scanned
/// note id (`"a/b/c.md"` contributes `"a"` and `"a/b"`; a root-level
/// file contributes none, so it cannot keep/create a phantom folder).
/// Pure: no filesystem access. Callers must apply the same-vault gate
/// ([`session_applies`]) first — intersection alone happily keeps a
/// same-named folder from a *different* vault.
fn apply_collapsed_restore(saved: &HashSet<String>, scan_ids: &[NoteId]) -> HashSet<String> {
    let mut folders: HashSet<String> = HashSet::new();
    for id in scan_ids {
        for ancestor in ancestor_paths(id) {
            folders.insert(ancestor);
        }
    }
    saved
        .iter()
        .filter(|c| folders.contains(*c))
        .cloned()
        .collect()
}

/// Tab ids to restore, before existence filtering: the `tab=` lines when
/// present, else the legacy single `note=` (pre-tabs session files).
fn session_tab_ids(data: &SessionData) -> Vec<String> {
    if !data.tabs.is_empty() {
        data.tabs.clone()
    } else {
        data.note.iter().cloned().collect()
    }
}

/// Clamp an active-tab index into `0..len`: `None` (no tabs) stays
/// `None`; an absent index falls back to the last tab; an out-of-range
/// index clamps to the last tab.
fn clamp_active_tab(idx: Option<usize>, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(idx.unwrap_or(len - 1).min(len - 1))
}

/// The subset of `ids` that still exist (`exists` decides), de-duplicated
/// preserving order. Existence filtering happens here at restore time,
/// never at parse time, so parse stays a faithful round-trip.
fn restorable_tabs(ids: &[String], exists: impl Fn(&str) -> bool) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for id in ids {
        if exists(id) && seen.insert(id.clone()) {
            out.push(id.clone());
        }
    }
    out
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

/// Cache-reuse predicate for one scanned note: reuse the cached
/// parse only when both mtime and length match the entry stored at
/// parse time. Length guards same-mtime rewrites (timestamp
/// granularity); a same-size in-place rewrite inside one timestamp
/// tick can still slip through — the watcher-event path
/// (PERF.md finding (a)) is the authoritative fix for that residue.
fn should_reuse(cached_mtime: SystemTime, cached_len: u64, mtime: SystemTime, len: u64) -> bool {
    cached_mtime == mtime && cached_len == len
}

/// Full rescan, but parse only notes whose (mtime, len) changed
/// since the last reindex (PERF.md finding (b)). Hits still pay
/// `Index::upsert`'s internal clone of the cached parse — saving
/// is the load + parse work, which dominates for unchanged notes.
/// Scan stays O(N) stats (vault-core already stats per file for
/// mtime); the extra per-note len stat below roughly doubles the
/// stat count but stays far cheaper than read+parse on a hit.
fn reindex(app: &mut App) {
    let Some(vault) = app.vault.clone() else {
        return;
    };
    match vault.scan() {
        Ok(infos) => {
            // scan() sorts by id (vault-core); no re-sort here.
            app.files = infos.iter().map(|info| info.id.clone()).collect();
            app.file_modified = infos
                .iter()
                .map(|info| (info.id.clone(), info.modified))
                .collect();
            // Calendar funnel: `reindex` is the single place that rebuilds
            // `app.files` from a vault scan, so `daily_dates` is recomputed
            // here from the fresh ids (basename `YYYY-MM-DD.md` anywhere in
            // the vault counts — see `daily_date_of`). On scan error the old
            // set is kept, mirroring `app.files` retention above.
            app.daily_dates = app.files.iter().filter_map(|id| daily_date_of(id)).collect();
            app.index = Index::default();
            // Retained texts for content search, rebuilt wholesale below
            // in scan order (see note_texts field doc).
            let mut texts: Vec<(String, String)> = Vec::new();
            let mut seen: HashSet<&str> = HashSet::with_capacity(infos.len());
            for info in &infos {
                seen.insert(info.id.as_str());
                // u64::MAX on stat failure forces a miss, falling
                // through to load — which then registers the id if
                // the file really is unreadable/gone.
                let len = std::fs::metadata(vault.root().join(&info.id))
                    .map(|m| m.len())
                    .unwrap_or(u64::MAX);
                let hit = app
                    .parsed_cache
                    .get(&info.id)
                    .map(|(mtime, cached_len, _)| {
                        should_reuse(*mtime, *cached_len, info.modified, len)
                    })
                    .unwrap_or(false);
                if hit {
                    // Content-search retention (perf-cache port): a
                    // cache hit skips parsing, but note_texts must still
                    // cover every scanned note, so load the text here
                    // for retention only (parse remains skipped).
                    // Oversized texts are parsed/indexed as before but
                    // not retained (see MAX_TEXT_BYTES).
                    if let Ok(text) = vault.load(&info.id) {
                        if text.len() <= MAX_TEXT_BYTES {
                            texts.push((info.id.clone(), text));
                        }
                    }
                    if let Some((_, _, parsed)) = app.parsed_cache.get(&info.id) {
                        let parsed = parsed.clone();
                        app.index.upsert(&info.id, &parsed);
                    }
                    continue;
                }
                match vault.load(&info.id) {
                    Ok(text) => {
                        let parsed = parse_note(&text);
                        // Retain for content search unless oversized
                        // (parse/index above always uses the full text).
                        if text.len() <= MAX_TEXT_BYTES {
                            texts.push((info.id.clone(), text));
                        }
                        app.parsed_cache
                            .insert(info.id.clone(), (info.modified, len, parsed.clone()));
                        // Owned move into the index: the cache keeps
                        // the one clone above, the index takes the
                        // original instead of cloning it a second time.
                        app.index.upsert_owned(info.id.clone(), parsed);
                    }
                    Err(_) => {
                        // Register-only, exactly as before this
                        // cache existed; also drop any stale entry
                        // so it can never resurrect on a later hit.
                        app.parsed_cache.remove(&info.id);
                        app.index.register(&info.id);
                    }
                }
            }
            // Prune entries for notes no longer scanned.
            app.parsed_cache.retain(|id, _| seen.contains(id.as_str()));
            app.note_texts = texts;
            // Texts/backlinks changed: force unlinked recompute on the
            // next refresh_derived (see unlinked_for cache key).
            // wave4-cluster6 unlinked-panel zone (own zone).
            app.unlinked_for = None;
            // Tabs stage-2: parked tabs' unlinked caches are keyed by
            // the same texts/backlinks, so invalidate them too —
            // otherwise a restored tab would reuse a stale list
            // (`valid_for_disk` only compares the tab's own file).
            for state in app.tab_stashes.values_mut() {
                state.unlinked_for = None;
            }
            // Stats once per reindex, right after the index rebuild —
            // never in view()/per frame (`stats()` re-resolves every
            // link; see the `vault_stats` field doc).
            app.vault_stats = Some(app.index.stats());
            // Vault-wide unresolved dashboard, recomputed here (the
            // same funnel that rebuilds index-derived state) so it
            // is never computed per frame. Cost: one unresolved()
            // pass over every note at reindex time (see helper).
            let (rows, total) =
                collect_unresolved(&app.index, &app.files, UNRESOLVED_CAP);
            app.unresolved_links = rows;
            app.unresolved_total = total;
            // Sidebar TAGS rows derive from the index just built above
            // (reindex is the single scan funnel for index-derived
            // state). O(tags) mapping to counts; order is all_tags'
            // own (sorted by lowercased tag). On scan error the old
            // list is kept, mirroring app.files/app.index retention.
            app.all_tags_list = app
                .index
                .all_tags()
                .into_iter()
                .map(|(tag, notes)| (tag, notes.len()))
                .collect();
            app.graph_dirty = true;
            // Single refresh site for the snapshot list: every reindex
            // (startup, watcher polls, create/rename/delete,
            // snapshot/restore handlers) keeps it current.
            refresh_snapshots(app);
            refresh_trash(app);
        }
        Err(e) => {
            logging::log_line(&format!("reindex scan failed: {e}"));
            app.status = format!("scan failed: {e}");
        }
    }
}

/// Aggregate every unresolved link in the vault in one pass:
/// iterate `note_ids` in the given order (callers pass the sorted
/// scan ids), and for each note append `(note, target)` for every
/// target of `index.unresolved(note)` in its returned order
/// (first-appearance, de-duplicated within that note by the index
/// API). Returns `(rows, total)` where `rows` holds at most `cap`
/// entries and `total` is the exact uncapped count — one pass, so
/// the header/"more" math never re-runs resolution. There is NO
/// de-duplication across notes: the same missing target linked
/// from three notes yields three rows (each is a distinct fix
/// site). Cost is O(notes × links × resolution) — acceptable at
/// reindex time only; never call this per frame.
fn collect_unresolved(
    index: &Index,
    note_ids: &[NoteId],
    cap: usize,
) -> (Vec<(NoteId, String)>, usize) {
    let mut rows: Vec<(NoteId, String)> = Vec::new();
    let mut total: usize = 0;
    for id in note_ids {
        for target in index.unresolved(id) {
            total += 1;
            if rows.len() < cap {
                rows.push((id.clone(), target));
            }
        }
    }
    (rows, total)
}

/// Refresh `trash_entries` from the vault. Called from `reindex` (so
/// startup, watcher-triggered rescans, and every create/rename/delete
/// keep it current) and after erase. On error the list is cleared and
/// the failure is logged only — the status line is left to whoever
/// triggered the rescan (no status overwrite on the happy scan path).
fn refresh_trash(app: &mut App) {
    let Some(vault) = app.vault.clone() else {
        app.trash_entries.clear();
        return;
    };
    match vault.list_trash() {
        Ok(entries) => app.trash_entries = entries,
        Err(e) => {
            logging::log_line(&format!("trash list failed: {e}"));
            app.trash_entries.clear();
        }
    }
}

/// (stem, parent path) for a trashed original id: `folder/note (2).md`
/// -> `("note (2)", "folder")`, a root file -> `("note", "")`. The stem
/// strips a trailing `.md` (any case); uniquifier suffixes are kept.
fn trash_label(id: &str) -> (String, String) {
    let (file, parent) = match id.rfind('/') {
        Some(i) => (&id[i + 1..], &id[..i]),
        None => (id, ""),
    };
    let bytes = file.as_bytes();
    let stem = if bytes.len() >= 3 && bytes[bytes.len() - 3..].eq_ignore_ascii_case(b".md") {
        // Last 3 bytes are ASCII ".md", so len-3 is a char boundary.
        &file[..file.len() - 3]
    } else {
        file
    };
    (stem.to_string(), parent.to_string())
}

/// The inspector Trash section is hidden entirely when there is nothing
/// in the trash (cleaner than an always-present empty state line).
fn show_trash(entries_len: usize) -> bool {
    entries_len > 0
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

/// File name without directories and without a trailing `.md`
/// (the sort/filter label for a note id).
fn backlink_stem(id: &str) -> String {
    let label = file_label(id);
    label.strip_suffix(".md").unwrap_or(&label).to_string()
}

/// Short label for the backlinks sort-cycle button.
fn backlink_sort_label(sort: BacklinkSort) -> &'static str {
    match sort {
        BacklinkSort::NameAsc => "A→Z",
        BacklinkSort::NameDesc => "Z→A",
        BacklinkSort::RecentlyModified => "Recent",
    }
}

/// Filter + sort note ids (with their scan modified times). Shared by
/// the Backlinks and Outgoing links inspector sections.
///
/// Filter: case-insensitive substring match of the trimmed query
/// against the full id path **and** the file stem, so `"proj"`
/// matches `folder/Project X.md` and `"ada"` matches `Ada.md`.
/// Empty query keeps everything.
///
/// Sort: `NameAsc` stem ascending (case-insensitive), then id
/// ascending; `NameDesc` stem descending, then id ascending;
/// `RecentlyModified` modified descending with `None` (unknown)
/// times last, then id ascending. All ties are deterministic.
fn filter_sort_ids(
    items: &[(String, Option<SystemTime>)],
    query: &str,
    sort: BacklinkSort,
) -> Vec<String> {
    let q = query.trim().to_lowercase();
    let mut matched: Vec<&(String, Option<SystemTime>)> = items
        .iter()
        .filter(|(id, _)| {
            q.is_empty()
                || id.to_lowercase().contains(&q)
                || backlink_stem(id).to_lowercase().contains(&q)
        })
        .collect();
    match sort {
        BacklinkSort::NameAsc => matched.sort_by(|a, b| {
            backlink_stem(&a.0)
                .to_lowercase()
                .cmp(&backlink_stem(&b.0).to_lowercase())
                .then_with(|| a.0.cmp(&b.0))
        }),
        BacklinkSort::NameDesc => matched.sort_by(|a, b| {
            backlink_stem(&b.0)
                .to_lowercase()
                .cmp(&backlink_stem(&a.0).to_lowercase())
                .then_with(|| a.0.cmp(&b.0))
        }),
        BacklinkSort::RecentlyModified => matched.sort_by(|a, b| match (a.1, b.1) {
            (Some(x), Some(y)) => y.cmp(&x).then_with(|| a.0.cmp(&b.0)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.0.cmp(&b.0),
        }),
    }
    matched.into_iter().map(|(id, _)| id.clone()).collect()
}

/// Backlinks call-site wrapper kept from the backlinks-filter patch;
/// the shared logic lives in `filter_sort_ids`.
fn filter_backlinks(
    items: &[(String, Option<SystemTime>)],
    query: &str,
    sort: BacklinkSort,
) -> Vec<String> {
    filter_sort_ids(items, query, sort)
}

/// Human label for a snapshot name: `"20261210-143022"` ->
/// `"2026-12-10 14:30"` (seconds dropped); a trailing collision suffix is
/// kept (`"…-143022-2"` -> `"2026-12-10 14:30-2"`). Anything that is not a
/// `YYYYMMDD-HHMMSS[-n]` name passes through unchanged.
fn snapshot_label(name: &str) -> String {
    let (base, suffix) = match name.rfind('-') {
        Some(idx) if idx > 0 => {
            let tail = &name[idx + 1..];
            let has_suffix = !tail.is_empty()
                && tail.bytes().all(|b| b.is_ascii_digit())
                && name[..idx].contains('-');
            if has_suffix {
                (&name[..idx], &name[idx..])
            } else {
                (name, "")
            }
        }
        _ => (name, ""),
    };
    let valid = base.len() == 15
        && base.as_bytes().get(8) == Some(&b'-')
        && base.bytes().enumerate().all(|(i, b)| i == 8 || b.is_ascii_digit());
    if !valid {
        return name.to_string();
    }
    format!(
        "{}-{}-{} {}:{}{}",
        &base[0..4],
        &base[4..6],
        &base[6..8],
        &base[9..11],
        &base[11..13],
        suffix
    )
}

/// Index of the active tab after removing the tab at `closed_idx` from
/// a list of `len` tabs (`active_idx` is the active index before the
/// removal). `None` when no tabs remain. Precondition (callers uphold):
/// `closed_idx < len` and `active_idx < len` when `len > 0`.
fn tab_index_after_close(len: usize, closed_idx: usize, active_idx: usize) -> Option<usize> {
    if len <= 1 {
        return None; // empty before, or closing the sole tab
    }
    if closed_idx < active_idx {
        Some(active_idx - 1) // active tab shifts down one slot
    } else if closed_idx > active_idx {
        Some(active_idx) // active tab unaffected
    } else {
        // Closing the active tab: the next tab slides into its place,
        // unless it was the last tab, in which case the previous one.
        Some(closed_idx.min(len - 2))
    }
}

/// Next tab index, wrapping at the end. `None` for an empty tab list.
fn activate_next(len: usize, active_idx: usize) -> Option<usize> {
    if len == 0 {
        None
    } else {
        Some((active_idx + 1) % len)
    }
}

/// Previous tab index, wrapping at the start. `None` for an empty list.
fn activate_prev(len: usize, active_idx: usize) -> Option<usize> {
    if len == 0 {
        None
    } else {
        Some((active_idx + len - 1) % len)
    }
}

/// Folder prefixes containing `id`, shallowest first:
/// `"a/b/c.md"` -> `["a", "a/b"]`; a root file (`"Welcome.md"`) -> `[]`.
/// Mirrors the folder-prefix construction in `visible_rows`; note ids are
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

/// One-line stats summary for the inspector's Stats section.
fn stats_headline(s: &VaultStats) -> String {
    format!(
        "Notes {} · Links {} · Unresolved {} · Tags {}",
        s.notes, s.total_links, s.unresolved_links, s.distinct_tags
    )
}

/// Display label for a note id in stats lists: file name without
/// directories and without a trailing `.md`.
fn stats_stem(id: &str) -> String {
    let label = file_label(id);
    label
        .strip_suffix(".md")
        .unwrap_or(&label)
        .to_string()
}

/// First `cap` ids from `recents`, de-duplicated preserving order.
/// (RecentNotes already dedupes; this keeps the dashboard helper pure
/// and robust for any caller-supplied list.)
fn recent_labels(recents: &[String], cap: usize) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for id in recents {
        if out.len() >= cap {
            break;
        }
        if seen.insert(id.clone()) {
            out.push(id.clone());
        }
    }
    out
}

/// `"+N more"` label when `total` exceeds the `shown` rows rendered,
/// else `None`.
fn orphan_more_label(total: usize, shown: usize) -> Option<String> {
    if total > shown {
        Some(format!("+{} more", total - shown))
    } else {
        None
    }
}

/// Whether the Properties section should render at all: a note is open
/// (checked by the caller) and it declares at least one property —
/// any tags, any aliases, or a word goal. Pure; unit-tested.
fn has_props(tags: &[String], aliases: &[String], goal: Option<u32>) -> bool {
    !tags.is_empty() || !aliases.is_empty() || goal.is_some()
}

/// Word-goal progress line for Properties, delegating to
/// `word_goal_label`. `None` when there is no goal. Pure; unit-tested.
fn props_word_line(words: usize, goal: Option<u32>) -> Option<String> {
    goal.map(|_| word_goal_label(words, goal))
}

// Sidebar tag browser: collapsed shows the first 12 rows (alphabetical —
// all_tags order, not by count) with a "Show all ({total})" toggle;
// expanded renders up to 200 rows and a muted "+{hidden} more" line
// beyond that (200 DOM rows is the practical cap for this sidebar).
const TAG_COLLAPSED_LIMIT: usize = 12;
const TAG_EXPANDED_LIMIT: usize = 200;

/// "{tag} ({count})" — byte-identical to the right-inspector Tags row
/// label. Count 0 cannot occur for rows built from `all_tags()` (a tag
/// enters the map only together with at least one note id); the helper
/// does not special-case it.
fn format_tag_row(tag: &str, count: usize) -> String {
    format!("{tag} ({count})")
}

fn tag_row_limit(expanded: bool) -> usize {
    if expanded {
        TAG_EXPANDED_LIMIT
    } else {
        TAG_COLLAPSED_LIMIT
    }
}

/// Visible slice + hidden count for the sidebar section. Order is the
/// caller's (all_tags sorted order preserved, never re-sorted here).
fn take_tag_rows(tags: &[(String, usize)], expanded: bool) -> (&[(String, usize)], usize) {
    let limit = tag_row_limit(expanded).min(tags.len());
    (&tags[..limit], tags.len() - limit)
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

/// `YYYYMMDD-HHMMSS` (UTC) for a Unix timestamp, for timestamped asset
/// ids. Pure; the civil date comes from the existing `ymd_from_days`
/// (ported adaptation: at the original patch's base that helper did
/// not exist, so the patch duplicated the civil-from-days algorithm).
fn timestamp_id(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let (year, month, day) = ymd_from_days(days);
    let (hour, minute, second) = (rem / 3_600, (rem % 3_600) / 60, rem % 60);
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

/// Wikilink embed inserted into the note text for a saved asset.
fn embed_wikilink(note_id: &str) -> String {
    format!("![[{note_id}]]")
}

/// Encode raw RGBA pixels as PNG bytes. Returns `None` (without calling
/// the encoder, which panics on length mismatch) unless `rgba` holds
/// exactly `width * height * 4` bytes.
fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    use image::ImageEncoder as _;
    let expected = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    if rgba.len() != expected {
        return None;
    }
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(out)
}

/// Blocking clipboard image fetch (arboard). Called inside
/// `Task::perform`'s future; clipboard reads are local and fast, but
/// this does synchronous IPC, so it never runs directly in `update`'s
/// synchronous path beyond that future. `None` covers: no clipboard
/// backend, no image offered, or unconvertible dimensions.
/// (iced 0.14's clipboard API is text-only — no `read_image` — which
/// is why the pixels come from arboard instead; see CLIPBOARD_PLAN.)
fn fetch_clipboard_image() -> Option<ClipboardImageData> {
    let mut clipboard = arboard::Clipboard::new().ok()?;
    let image_data = clipboard.get_image().ok()?;
    let width = u32::try_from(image_data.width).ok()?;
    let height = u32::try_from(image_data.height).ok()?;
    Some(ClipboardImageData {
        width,
        height,
        rgba: image_data.into_owned_bytes().into_owned(),
    })
}

/// Whether a paste-image request may proceed right now: editor center
/// mode, a note open, and no active search. Pure, so the gating matrix
/// is unit-testable; the handler maps each failing arm to a status line.
fn paste_image_allowed(center: CenterMode, has_current: bool, search_focused: bool) -> bool {
    center == CenterMode::Editor && has_current && !search_focused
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

/// Inverse of `ymd_from_days`: Howard Hinnant's days-from-civil algorithm.
/// Returns days since 1970-01-01 (proleptic Gregorian). Assumes a valid
/// date (`month` 1..=12, `day` within the month); invalid inputs still
/// produce an arithmetic result, so validators such as `daily_date_of`
/// round-trip through `ymd_from_days` to reject them.
fn days_from_ymd(year: i32, month: u32, day: u32) -> i64 {
    let mut y = year as i64;
    if month <= 2 {
        y -= 1;
    }
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = if month > 2 {
        month as i64 - 3 // March = 0
    } else {
        month as i64 + 9
    }; // [0, 11]
    let doy = (153 * mp + 2) / 5 + day as i64 - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

/// Weekday for `days` since 1970-01-01: 0 = Sunday, ..., 6 = Saturday.
/// Day 0 (1970-01-01) was a Thursday, hence the +4 offset; `rem_euclid`
/// keeps the remainder positive for negative (pre-1970) days.
fn weekday_from_days(days: i64) -> usize {
    (days + 4).rem_euclid(7) as usize
}

/// English month names for the calendar header (January = month 1).
const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

fn month_name(month: u32) -> &'static str {
    MONTH_NAMES
        .get(month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("?")
}

/// Next month with year rollover: (2026, 12) -> (2027, 1).
/// Input is normalised arithmetically, so (2026, 13) also rolls over.
fn next_month(year: i32, month: u32) -> (i32, u32) {
    let total = year * 12 + (month as i32 - 1) + 1;
    (total.div_euclid(12), (total.rem_euclid(12) + 1) as u32)
}

/// Previous month with year rollover: (2026, 1) -> (2025, 12).
fn prev_month(year: i32, month: u32) -> (i32, u32) {
    let total = year * 12 + (month as i32 - 1) - 1;
    (total.div_euclid(12), (total.rem_euclid(12) + 1) as u32)
}

/// Monday-first 6x7 month grid: ALWAYS exactly 42 cells.
/// The first cell is the Monday on/before the 1st, so the number of
/// leading blanks is `(weekday_from_days(first) + 6) % 7` (weekday of
/// the 1st converted from Sunday-first to Monday-first). Monday-first
/// keeps the Mon-Fri work week in the first five columns and puts the
/// weekend (Sa/Su) at the right edge. Days in month is derived from
/// the first-of-month day difference, so leap Februaries fall out of
/// `days_from_ymd` for free. An out-of-range `month` yields 42 blanks.
fn month_grid(year: i32, month: u32) -> Vec<Option<u32>> {
    let mut grid = vec![None; 42];
    if !(1..=12).contains(&month) {
        return grid;
    }
    let first = days_from_ymd(year, month, 1);
    let offset = (weekday_from_days(first) + 6) % 7;
    let (next_year, next_mon) = next_month(year, month);
    let days_in_month = (days_from_ymd(next_year, next_mon, 1) - first) as u32;
    for day in 1..=days_in_month {
        grid[offset + (day as usize) - 1] = Some(day);
    }
    grid
}

/// Parse a strict daily-note date from a vault id. Decision: the
/// **basename** decides, anywhere in the vault — `journal/2026-12-10.md`
/// counts as a daily note for 2026-12-10, not just vault-root files.
/// The basename must be exactly `YYYY-MM-DD.md` (4-2-2 digits, lowercase
/// `.md`): manual digit checks, month 1..=12, and a round-trip
/// `ymd_from_days(days_from_ymd(y, m, d)) == (y, m, d)` rejects impossible
/// days such as 2026-02-30 or 2100-02-29 (2100 is not a leap year).
fn daily_date_of(note_id: &str) -> Option<(i32, u32, u32)> {
    let base = note_id.rsplit('/').next().unwrap_or(note_id);
    let bytes = base.as_bytes();
    if bytes.len() != 13
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'.'
        || bytes[11] != b'm'
        || bytes[12] != b'd'
    {
        return None;
    }
    let digit = |i: usize| -> Option<u32> {
        let b = bytes[i];
        if b.is_ascii_digit() {
            Some((b - b'0') as u32)
        } else {
            None
        }
    };
    let year = digit(0)? * 1000 + digit(1)? * 100 + digit(2)? * 10 + digit(3)?;
    let month = digit(5)? * 10 + digit(6)?;
    let day = digit(8)? * 10 + digit(9)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let parsed = (year as i32, month, day);
    if ymd_from_days(days_from_ymd(parsed.0, parsed.1, parsed.2)) == parsed {
        Some(parsed)
    } else {
        None
    }
}

/// Pure UTC date for `unix_secs`: the fallback every platform path below
/// degrades to when no local-time source is available, or it fails. This
/// was the pre-local-date behaviour of `today_ymd`/`today_id` verbatim.
fn utc_ymd(unix_secs: u64) -> (i32, u32, u32) {
    ymd_from_days((unix_secs / 86_400) as i64)
}

/// Range-check platform local parts `(year, month, day, hour, min, sec)`;
/// out-of-range input (e.g. a negative `tm_mon` cast to `u32`) becomes
/// `None` so callers take the UTC fallback instead of trusting garbage.
#[cfg(any(unix, windows))]
fn valid_local_parts(p: (i32, u32, u32, u32, u32, u32)) -> Option<(i32, u32, u32, u32, u32, u32)> {
    if (1..=12).contains(&p.1) && (1..=31).contains(&p.2) && p.3 <= 23 && p.4 <= 59 && p.5 <= 60 {
        Some(p)
    } else {
        None
    }
}

/// Unix `struct tm` mirror. Layout reasoning: glibc (Linux) and Darwin
/// (macOS) `struct tm` both start with the same nine `int` fields
/// (`tm_sec`..=`tm_isdst`, 36 bytes, stable by POSIX across both libcs),
/// then continue with `long tm_gmtoff` + `const char *tm_zone`. We read
/// only the first nine; the 64-byte opaque `_tail` exists solely so
/// `localtime_r`'s writes to that trailing part fit (on 64-bit
/// Linux/macOS `sizeof(struct tm) == 56`, tail included). Never read
/// `_tail`, `tm_wday`, `tm_yday` or `tm_isdst` — hence `dead_code` allow.
#[cfg(unix)]
#[allow(dead_code)]
// `align(8)`: glibc/Darwin `struct tm` is 8-aligned on 64-bit (its
// `long`/pointer tail fields); mirror that so the stack buffer handed
// to `localtime_r` is suitably aligned for those writes.
#[repr(C, align(8))]
struct TmLocal {
    tm_sec: i32,
    tm_min: i32,
    tm_hour: i32,
    tm_mday: i32,
    tm_mon: i32,
    tm_year: i32,
    tm_wday: i32,
    tm_yday: i32,
    tm_isdst: i32,
    _tail: [u8; 64],
}

#[cfg(unix)]
extern "C" {
    // `time_t` is 64-bit on every supported Unix target (Linux/macOS
    // 64-bit; this app ships 64-bit only), hence `i64` here.
    fn localtime_r(timep: *const i64, result: *mut TmLocal) -> *mut TmLocal;
}

#[cfg(unix)]
fn unix_local_parts(unix_secs: u64) -> Option<(i32, u32, u32, u32, u32, u32)> {
    let secs = i64::try_from(unix_secs).ok()?;
    let mut tm = TmLocal {
        tm_sec: 0,
        tm_min: 0,
        tm_hour: 0,
        tm_mday: 0,
        tm_mon: 0,
        tm_year: 0,
        tm_wday: 0,
        tm_yday: 0,
        tm_isdst: 0,
        _tail: [0; 64],
    };
    // SAFETY: `secs` outlives the call; `tm` is a fully-initialised
    // (zeroed) buffer at least as large as libc's `struct tm` on
    // Linux/macOS (see layout note on `TmLocal`), and `localtime_r`
    // (the `_r` variant) writes only into it and is thread-safe. The
    // returned pointer is null-checked before any field is read; on
    // success it equals `&mut tm` per POSIX. The first nine fields are
    // identically laid out at the struct start by glibc and Darwin
    // libc, so reading them through this mirror is sound regardless of
    // the tail's exact shape.
    let ret = unsafe { localtime_r(&secs, &mut tm) };
    if ret.is_null() {
        return None;
    }
    valid_local_parts((
        tm.tm_year + 1900,
        (tm.tm_mon + 1) as u32,
        tm.tm_mday as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
        tm.tm_sec as u32,
    ))
}

/// Windows `SYSTEMTIME`: eight `u16`s in Win32 order. Only the date/time
/// fields are read; `w_day_of_week`/`w_milliseconds` are FFI-written.
#[cfg(windows)]
#[allow(dead_code)]
#[repr(C)]
#[derive(Default)]
struct SystemTimeWin {
    w_year: u16,
    w_month: u16,
    w_day_of_week: u16,
    w_day: u16,
    w_hour: u16,
    w_minute: u16,
    w_second: u16,
    w_milliseconds: u16,
}

/// Windows `FILETIME`: 100-ns intervals since 1601-01-01 (low/high u32s).
#[cfg(windows)]
#[allow(dead_code)]
#[repr(C)]
struct FileTimeWin {
    dw_low_date_time: u32,
    dw_high_date_time: u32,
}

#[cfg(windows)]
extern "system" {
    // `GetLocalTime` was considered for this branch but takes no time
    // input (it always reports *now*), so it cannot implement the
    // `unix_secs` seam. `FileTimeToSystemTime` is the general primitive
    // behind it (`GetLocalTime` == converting "now" through it): it
    // converts an explicit FILETIME to local SYSTEMTIME. BOOL return.
    fn FileTimeToSystemTime(
        file_time: *const FileTimeWin,
        system_time: *mut SystemTimeWin,
    ) -> i32;
}

#[cfg(windows)]
fn windows_local_parts(unix_secs: u64) -> Option<(i32, u32, u32, u32, u32, u32)> {
    // FILETIME epoch (1601-01-01) is 11_644_473_600 s before the Unix epoch.
    let intervals = unix_secs
        .checked_add(11_644_473_600)?
        .checked_mul(10_000_000)?;
    let ft = FileTimeWin {
        dw_low_date_time: intervals as u32,
        dw_high_date_time: (intervals >> 32) as u32,
    };
    let mut st = SystemTimeWin::default();
    // SAFETY: `ft`/`st` are valid, aligned and exclusively borrowed for
    // the call; the API writes a full SYSTEMTIME into `st` on success
    // (non-zero BOOL), and we read its fields only after that check
    // (plus range validation in `valid_local_parts`).
    let ok = unsafe { FileTimeToSystemTime(&ft, &mut st) };
    if ok == 0 {
        return None;
    }
    valid_local_parts((
        st.w_year as i32,
        st.w_month as u32,
        st.w_day as u32,
        st.w_hour as u32,
        st.w_minute as u32,
        st.w_second as u32,
    ))
}

/// Platform local parts `(year, month, day, hour, minute, second)` for
/// `unix_secs`, or `None` when this platform has no local source below
/// (or the conversion failed) — callers then fall back to UTC. Std-only
/// FFI, no new dependency on any platform (see LOCAL_DATE.md).
#[cfg(unix)]
fn local_parts_from_unix_secs(unix_secs: u64) -> Option<(i32, u32, u32, u32, u32, u32)> {
    unix_local_parts(unix_secs)
}

#[cfg(windows)]
fn local_parts_from_unix_secs(unix_secs: u64) -> Option<(i32, u32, u32, u32, u32, u32)> {
    windows_local_parts(unix_secs)
}

#[cfg(not(any(unix, windows)))]
fn local_parts_from_unix_secs(_unix_secs: u64) -> Option<(i32, u32, u32, u32, u32, u32)> {
    None
}

/// Local date `(year, month, day)` for `unix_secs` — the testable seam:
/// takes seconds explicitly (Unix honours them via `localtime_r`;
/// Windows via FILETIME conversion), never reads the clock itself.
fn today_ymd_local(unix_secs: u64) -> (i32, u32, u32) {
    match local_parts_from_unix_secs(unix_secs) {
        Some((y, m, d, _, _, _)) => (y, m, d),
        None => utc_ymd(unix_secs),
    }
}

/// Local time-of-day `(hour, minute, second)` for `unix_secs`; UTC
/// fallback identical to the pre-local-date behaviour.
fn local_hms(unix_secs: u64) -> (u32, u32, u32) {
    match local_parts_from_unix_secs(unix_secs) {
        Some((_, _, _, h, m, s)) => (h, m, s),
        None => utc_hms(unix_secs),
    }
}

/// Today's date as `(year, month, day)` in **local** time (UTC fallback
/// where no local source exists — see `today_ymd_local`).
/// Extracted from `today_id` so the calendar can initialise its
/// displayed month from the same clock reading logic (one definition
/// of "today").
fn today_ymd() -> (i32, u32, u32) {
    today_ymd_local(now_unix_secs())
}

/// Vault-root note id for the **local** today: `YYYY-MM-DD.md`
/// (Obsidian daily-note default), from `SystemTime::now` via the local
/// conversion above. Signature-stable successor to the old UTC
/// `today_id` (the daily patch's documented limitation, fixed here).
fn today_id_local() -> String {
    let (y, m, d) = today_ymd_local(now_unix_secs());
    format!("{y:04}-{m:02}-{d:02}.md")
}

/// `today_id` kept under its original name/signature so existing
/// callers (OpenToday handler, calendar highlight, later patches)
/// get the local date without churn.
fn today_id() -> String {
    today_id_local()
}

/// Canonical daily-note template: vault-relative id of the one template
/// consulted by `OpenToday`. Single fixed path by design (MVP); making it
/// configurable is deferred (see DAILY_TEMPLATE.md).
const DAILY_TEMPLATE_ID: &str = "Templates/Daily.md";

/// Time-of-day `(hour, minute, second)` in UTC from seconds since the
/// Unix epoch; wraps every 24h (date rollover is `ymd_from_days`' job).
/// Pure and unit-tested. This is the UTC fallback `local_hms` degrades
/// to (and the exact pre-local-date `{{time}}` behaviour).
fn hms_from_secs(secs: u64) -> (u32, u32, u32) {
    let day_secs = secs % 86_400;
    (
        (day_secs / 3_600) as u32,
        ((day_secs % 3_600) / 60) as u32,
        (day_secs % 60) as u32,
    )
}

/// UTC time-of-day of `unix_secs` — named alias of `hms_from_secs` for
/// the fallback paths above (kept distinct so tests/callers can say
/// "UTC" explicitly next to `local_hms`).
fn utc_hms(unix_secs: u64) -> (u32, u32, u32) {
    hms_from_secs(unix_secs)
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
/// * `{{time}}` → `HH:MM:SS` **local** time-of-day of `now_unix_secs`
///   (via `local_hms`; UTC fallback where no local source exists, which
///   is the exact pre-local-date behaviour). `{{date}}` needs no change:
///   it derives from `date_id`, already local via the `today_id` path.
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
    let (h, m, s) = local_hms(now_unix_secs);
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
// Vault ZIP backup
// ---------------------------------------------------------------------------

/// First entry written into every backup archive.
const BACKUP_MANIFEST_NAME: &str = "_rustanium-manifest.txt";

/// ZIP entry name for a note id: identity. App ids are vault-relative
/// forward-slash paths (built by the scan join), which is exactly the
/// ZIP entry form. Pure; unit-tested.
fn zip_entry_name(id: &str) -> String {
    id.to_string()
}

/// Manifest entry content: creation UTC timestamp reusing the daily
/// helpers already in this file (`ymd_from_days`/`hms_from_secs`), the
/// vault folder name and the note count. Pure; unit-tested.
fn manifest_text(vault_name: &str, note_count: usize, unix_secs: u64) -> String {
    let (y, m, d) = ymd_from_days((unix_secs / 86_400) as i64);
    let (hh, mm, ss) = hms_from_secs(unix_secs);
    format!(
        "Rustanium vault backup\ncreated: {y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02} UTC\nvault: {vault_name}\nnotes: {note_count}\n"
    )
}

/// Backup filename stem (no extension): `rustanium-backup-{vault}-{YYYYMMDD-HHMMSS}`
/// in UTC (same helpers/limitation as the manifest). Pure; unit-tested
/// via `manifest_text`'s companion assertions.
fn backup_zip_stem(vault_name: &str, unix_secs: u64) -> String {
    let (y, m, d) = ymd_from_days((unix_secs / 86_400) as i64);
    let (hh, mm, ss) = hms_from_secs(unix_secs);
    format!("rustanium-backup-{vault_name}-{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}")
}

/// First free backup path under `parent`: `{stem}.zip`, then
/// `{stem} {n}.zip` for n = 2..=100; `None` when all 100 exist.
/// `exists` is injected for pure unit tests (production passes
/// `Path::exists`). The destination is a *sibling of the vault*
/// (parent dir), never inside it — see the BackupZip handler.
fn unique_zip_path(parent: &Path, stem: &str, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let first = parent.join(format!("{stem}.zip"));
    if !exists(&first) {
        return Some(first);
    }
    for n in 2..=100u32 {
        let candidate = parent.join(format!("{stem} {n}.zip"));
        if !exists(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Parent directory of the vault root — the backup destination lives
/// there as a sibling *file*, never inside the vault (so the watcher /
/// scan never see it and the archive cannot contain itself). `None`
/// for a root path like `/`. Pure wrapper; unit-tested.
fn parent_of_root(root: &Path) -> Option<PathBuf> {
    root.parent().map(|p| p.to_path_buf())
}

/// Build the backup archive fully in memory: manifest entry first, then
/// one Deflated entry per `(entry_name, bytes)`. Building before any
/// filesystem write is what guarantees "no partial zip on failure" in
/// the handler. API (docs.rs zip 9.9): `ZipWriter::new`, `start_file`,
/// `Write::write_all`, `finish` -> writer, `into_inner` -> bytes.
fn build_backup_zip(
    manifest: &str,
    entries: &[(String, Vec<u8>)],
) -> Result<Vec<u8>, zip::result::ZipError> {
    let cursor = Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    writer.start_file(BACKUP_MANIFEST_NAME, options)?;
    writer.write_all(manifest.as_bytes())?;
    for (name, bytes) in entries {
        writer.start_file(name.as_str(), options)?;
        writer.write_all(bytes)?;
    }
    let cursor = writer.finish()?;
    Ok(cursor.into_inner())
}

/// Approximate menu (width, height) in points, for clamping.
const CONTEXT_MENU_SIZE: (f32, f32) = (180.0, 120.0);

/// (cut_enabled, copy_enabled) for the editor context menu: both need a
/// non-empty selection. Paste is always enabled (clipboard contents are
/// only known after the async read), as is Select All.
fn context_actions_enabled(has_selection: bool) -> (bool, bool) {
    (has_selection, has_selection)
}

/// Clamp a menu anchor so the menu stays inside `available` points:
/// never negative, and pushed back by the menu size near the far edges.
/// Pure and unit-tested; `available` itself is estimated in the view
/// (window size minus sidebars/chrome), so this is best-effort.
fn clamp_position(pos: Point, available: (f32, f32), menu: (f32, f32)) -> Point {
    let max_x = (available.0 - menu.0).max(0.0);
    let max_y = (available.1 - menu.1).max(0.0);
    Point::new(pos.x.clamp(0.0, max_x), pos.y.clamp(0.0, max_y))
}

/// Estimated editor-pane size for menu clamping: last window size minus
/// visible sidebars and a fixed allowance for top/status bars and pane
/// padding. `None` until the first window-resize event arrives.
fn editor_available_size(app: &App) -> Option<(f32, f32)> {
    let size = app.window_size?;
    let mut width = size.width;
    if app.show_left {
        width -= LEFT_WIDTH;
    }
    if app.show_right {
        width -= RIGHT_WIDTH;
    }
    Some((width.max(0.0), (size.height - 72.0).max(0.0)))
}

// ---------------------------------------------------------------------------
// List continuation (Enter auto-bullet) — pure helpers
// ---------------------------------------------------------------------------

/// Parsed list marker at the start of a line.
struct ListInfo {
    /// Bytes of leading spaces/tabs.
    indent_len: usize,
    /// Byte index just past the marker token (bullet / `N.` / `N)` /
    /// `- [ ]`), excluding any spaces after it.
    marker_end: usize,
    /// Byte index where item content starts (past marker and its spaces).
    content_start: usize,
    /// Prefix for the next item: indent + marker + one space
    /// (tasks always unchecked).
    next_prefix: String,
}

/// Parse a list marker (bullet `-`/`*`/`+`, ordered `N.`/`N)`, optional task
/// checkbox) at the start of `line`. The marker must be followed by a
/// space/tab or end-of-line (`"-foo"`, `"1.x"` are not lists). Numbers that
/// overflow `u64` are not lists. Returns None for non-list lines.
fn parse_list_line(line: &str) -> Option<ListInfo> {
    let indent_len = line
        .bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .count();
    let indent = &line[..indent_len];
    let rest = &line[indent_len..];
    if rest.is_empty() {
        return None;
    }

    let after_spaces = |s: &str| s.len() - s.trim_start_matches([' ', '\t']).len();

    // Bullet markers, optionally with a task checkbox.
    let bullet = rest.as_bytes()[0];
    if matches!(bullet, b'-' | b'*' | b'+') {
        let marker = bullet as char;
        let after_bullet = &rest[1..];
        if !after_bullet.is_empty() && !after_bullet.starts_with([' ', '\t']) {
            return None;
        }
        let spaces = after_spaces(after_bullet);
        let after_marker_spaces = &after_bullet[spaces..];
        let is_task = ["[ ]", "[x]", "[X]"].iter().any(|tok| {
            after_marker_spaces.starts_with(tok)
                && (after_marker_spaces.len() == 3
                    || after_marker_spaces[3..].starts_with([' ', '\t']))
        });
        if is_task {
            let marker_end = indent_len + 1 + spaces + 3;
            let content_start = marker_end + after_spaces(&line[marker_end..]);
            return Some(ListInfo {
                indent_len,
                marker_end,
                content_start,
                next_prefix: format!("{indent}{marker} [ ] "),
            });
        }
        return Some(ListInfo {
            indent_len,
            marker_end: indent_len + 1,
            content_start: indent_len + 1 + spaces,
            next_prefix: format!("{indent}{marker} "),
        });
    }

    // Ordered markers: digits, then '.' or ')'.
    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let delim = *rest.as_bytes().get(digits)?;
    if delim != b'.' && delim != b')' {
        return None;
    }
    let after_delim = &rest[digits + 1..];
    if !after_delim.is_empty() && !after_delim.starts_with([' ', '\t']) {
        return None;
    }
    let number: u64 = rest[..digits].parse().ok()?;
    let next = number.checked_add(1)?;
    Some(ListInfo {
        indent_len,
        marker_end: indent_len + digits + 1,
        content_start: indent_len + digits + 1 + after_spaces(after_delim),
        next_prefix: format!("{indent}{next}{} ", delim as char),
    })
}

/// Prefix for the next line when Enter ends the given list line: indent and
/// marker preserved, numbers incremented, tasks always unchecked
/// (`"- [x] done"` -> `"- [ ] "`). Parse-level only: an empty item
/// (`"-"`, `"- [ ]"`) still yields a prefix here; the empty-item exit
/// decision is `empty_list_item` / `should_continue`. None for non-lists.
fn continuation_prefix(line: &str) -> Option<String> {
    parse_list_line(line).map(|info| info.next_prefix)
}

/// If `line` is an empty list item (only indent + marker + optional spaces),
/// returns `(indent_len, marker_end_byte)` — the byte range of the marker
/// token to delete when Enter exits the list.
fn empty_list_item(line: &str) -> Option<(usize, usize)> {
    let info = parse_list_line(line)?;
    if line[info.content_start..].trim().is_empty() {
        Some((info.indent_len, info.marker_end))
    } else {
        None
    }
}

/// Should Enter at byte column `col_byte` of `line` continue the list?
/// True (returns the next-line prefix) only when the cursor is at the end
/// of the line's content (`col_byte >= line.trim_end().len()`, so trailing
/// whitespace after the cursor is allowed), the line is a non-empty list
/// item, and `col_byte` is a valid char boundary within the line. Mid-line
/// Enter and empty items return None (plain newline / list exit instead).
fn should_continue(line: &str, col_byte: usize) -> Option<String> {
    if col_byte > line.len() || !line.is_char_boundary(col_byte) {
        return None;
    }
    if empty_list_item(line).is_some() {
        return None;
    }
    if col_byte < line.trim_end().len() {
        return None;
    }
    continuation_prefix(line)
}

/// True when the editor action is the Enter key
/// (`Action::Edit(Edit::Enter)` — what iced's text_editor publishes for
/// Enter; see LIST_PLAN.md research evidence).
fn is_enter_action(action: &text_editor::Action) -> bool {
    matches!(action, text_editor::Action::Edit(text_editor::Edit::Enter))
}

/// `(line_no, col_byte, line_text)` of the editor cursor, if there is no
/// active selection (substitution only applies to caret Enter).
fn cursor_line(app: &App) -> Option<(usize, usize, String)> {
    let cursor = app.content.cursor();
    if cursor.selection.is_some() {
        return None;
    }
    let line = app.content.line(cursor.position.line)?.text.into_owned();
    Some((cursor.position.line, cursor.position.column, line))
}

/// Minimum word length (chars) for word-at-cursor highlighting: shorter
/// words (`a`, `I`) would tint half the prose and carry no signal.
const MIN_WORD_LEN: usize = 2;

/// The word under byte column `byte_col` of `line`, if any. Word chars
/// are `char::is_alphanumeric() || '_'` (Unicode-aware). The byte column
/// is clamped to the line length and walked down to a char boundary
/// first (same convention as the status-bar Ln/Col helper). The caret
/// counts as on a word when it is inside one **or immediately after its
/// last char** (typing/clicking at a word's end still highlights it);
/// on whitespace/punctuation elsewhere (or an empty line) → None.
fn word_at(line: &str, byte_col: usize) -> Option<String> {
    fn is_word_char(c: char) -> bool {
        c.is_alphanumeric() || c == '_'
    }
    fn char_at(line: &str, byte: usize) -> Option<char> {
        line[byte..].chars().next()
    }
    let mut col = byte_col.min(line.len());
    while col > 0 && !line.is_char_boundary(col) {
        col -= 1;
    }
    // Anchor: char at the caret if it's a word char, else the char
    // before the caret (caret immediately after a word).
    let anchor = if char_at(line, col).is_some_and(is_word_char) {
        col
    } else if col > 0 {
        let prev = line[..col].char_indices().next_back()?.0;
        if char_at(line, prev).is_some_and(is_word_char) {
            prev
        } else {
            return None;
        }
    } else {
        return None;
    };
    let mut start = anchor;
    while start > 0 {
        let prev = line[..start].char_indices().next_back()?.0;
        if char_at(line, prev).is_some_and(is_word_char) {
            start = prev;
        } else {
            break;
        }
    }
    let mut end = anchor;
    while end < line.len() {
        let c = char_at(line, end)?;
        if is_word_char(c) {
            end += c.len_utf8();
        } else {
            break;
        }
    }
    Some(line[start..end].to_string())
}

/// Word-at-cursor for the highlighter settings, derived per view render:
/// `content.cursor()` + `content.line()` — O(line length), same cost
/// class as the status-bar Ln/Col. None below [`MIN_WORD_LEN`] chars.
fn cursor_highlight_word(app: &App) -> Option<String> {
    let pos = app.content.cursor().position;
    let line = app.content.line(pos.line)?.text.into_owned();
    let word = word_at(&line, pos.column)?;
    if word.chars().count() >= MIN_WORD_LEN {
        Some(word)
    } else {
        None
    }
}

/// Substitute action for Enter-at-end-of-list-item: a single Paste of
/// `"\n" + prefix` (one undo step), or None to fall through to the plain
/// action. Gated on Editor mode and no selection, mirroring the editor
/// edit path.
fn enter_continuation_action(
    app: &App,
    action: &text_editor::Action,
) -> Option<text_editor::Action> {
    if app.center != CenterMode::Editor || !is_enter_action(action) {
        return None;
    }
    let (_, col, line) = cursor_line(app)?;
    let prefix = should_continue(&line, col)?;
    Some(text_editor::Action::Edit(text_editor::Edit::Paste(
        Arc::new(format!("\n{prefix}")),
    )))
}

/// If Enter was pressed on an empty list item (cursor at/after the marker),
/// the `(line_no, indent_len, marker_end)` range whose deletion exits the
/// list. None otherwise.
fn empty_item_exit(app: &App, action: &text_editor::Action) -> Option<(usize, usize, usize)> {
    if app.center != CenterMode::Editor || !is_enter_action(action) {
        return None;
    }
    let (line_no, col, line) = cursor_line(app)?;
    let (indent_len, marker_end) = empty_list_item(&line)?;
    if col < marker_end {
        return None;
    }
    Some((line_no, indent_len, marker_end))
}


// ---------------------------------------------------------------------------
// Editor helpers
// ---------------------------------------------------------------------------

/// Whole-note word count with exactly `split_whitespace` semantics
/// (the status bar's historic definition, shared with
/// `selection_stats`): whitespace-separated tokens.
fn count_words(text: &str) -> usize {
    text.split_whitespace().count()
}

/// Whether `refresh_derived` should pay for a preview render:
/// `preview_blocks` are only ever displayed in Preview mode
/// (PERF.md finding (c)), so Editor/Graph mode skips the second
/// full parse per keystroke. The only transition into Preview is
/// `TogglePreview` from Editor, which recomputes on entry.
fn should_render_preview(center: CenterMode) -> bool {
    center == CenterMode::Preview
}

/// Whether an editor action can change the buffer text. Non-edit
/// actions (move/select/click/drag/scroll) never mutate text, so
/// the `EditorAction` handler can skip its before/after `text()`
/// clones for them; edit actions keep the clone-compare so a
/// no-op edit (Backspace at offset 0) still does not set `dirty`.
fn action_may_change_text(action: &text_editor::Action) -> bool {
    action.is_edit()
}

fn refresh_derived(app: &mut App) {
    let text = app.content.text();
    app.word_count = count_words(&text);
    if should_render_preview(app.center) {
        app.preview_blocks = render_preview(&text);
    }
    let parsed = parse_note(&text);
    app.current_headings = parsed.headings.clone();
    // Same `split_whitespace` scan as `word_count` above (the
    // Properties goal line landed after that cache): reuse it
    // instead of scanning the same text a second time.
    app.current_word_count = app.word_count;
    app.current_goal = parsed.word_goal;
    // Single recompute site for find matches: refresh_derived runs on
    // open_note, external reload, rename/delete reloads and every
    // effective edit, so find state stays in sync with the buffer
    // without touching each of those call sites.
    apply_find_matches(app, &text);
    // `heading_infos` is parallel to `headings` once the heading-lines
    // patch is applied to markdown-index. Fallback (should not happen
    // then): if infos are missing but titles exist, derive positions by
    // scanning the text for the titles in order, instead of panicking
    // or leaving the outline without jump targets. Cloned (not moved)
    // so the whole parse can be retained below for Properties.
    app.current_heading_infos = if parsed.heading_infos.is_empty()
        && !parsed.headings.is_empty()
    {
        fallback_heading_infos(&text, &parsed.headings)
    } else {
        parsed.heading_infos.clone()
    };
    // Single retention site for the current parse: every load/edit/
    // reload path already funnels through refresh_derived, so the
    // Properties section never needs its own parse. Cleared when no
    // note is open (delete-current path calls this with current_id
    // already taken, so headings/props both reset together).
    app.current_parsed = if app.current_id.is_some() {
        Some(parsed)
    } else {
        None
    };
    // wave4-cluster6 unlinked-panel zone (own zone; runs in refresh_derived, never view()):
    // Unlinked mentions of the open note. Cost: O(total retained text)
    // per recompute — but recompute only when the open note changes
    // (unlinked_for cache key) or reindex invalidated it; this fn itself
    // runs per keystroke, so the owner check keeps the scan off the
    // typing path. Never computed in view().
    match &app.current_id {
        Some(id) => {
            if app.note_texts.is_empty() {
                app.current_unlinked.clear();
                app.unlinked_for = None;
            } else if app.unlinked_for.as_deref() != Some(id.as_str()) {
                app.current_unlinked =
                    find_unlinked_mentions(id, &app.note_texts, &app.index);
                app.unlinked_for = Some(id.clone());
            }
        }
        None => {
            app.current_unlinked.clear();
            app.unlinked_for = None;
        }
    }
}

/// Pure find-in-note search over `text`, line by line. Returns one
/// [`MatchPos`] per non-overlapping occurrence, in document order.
///
/// Case semantics mirror the editor highlighter overlay
/// (`editor_preview::MarkdownSettings::query`): **ASCII-case-insensitive
/// only** — both sides folded with `to_ascii_lowercase`, which preserves
/// byte lengths/offsets, so `byte_col` is exact in the original text
/// (and a valid `text_editor::Position.column`). Non-ASCII characters
/// must match exactly; full Unicode folding is deliberately not done
/// (see the highlighter docs for the byte-length rationale).
/// Empty query yields no matches.
fn find_in_text(text: &str, query: &str) -> Vec<MatchPos> {
    if query.is_empty() {
        return Vec::new();
    }
    let needle = query.to_ascii_lowercase();
    let mut out = Vec::new();
    for (line_no, line) in text.lines().enumerate() {
        let lower = line.to_ascii_lowercase();
        for (byte_col, _) in lower.match_indices(&needle) {
            // Valid needle occurrences in valid UTF-8 land on char
            // boundaries; guard anyway so byte_col stays cursor-safe.
            if line.is_char_boundary(byte_col) {
                out.push(MatchPos {
                    line: line_no,
                    byte_col,
                });
            }
        }
    }
    out
}

/// Recompute `find_matches` (+ clamp `find_index`) from `text`, when the
/// find bar is open. No-op while closed (matches are recomputed on open
/// and on query change).
fn apply_find_matches(app: &mut App, text: &str) {
    if !app.find_open {
        return;
    }
    if app.find_query.is_empty() {
        app.find_matches.clear();
        app.find_index = 0;
        return;
    }
    app.find_matches = find_in_text(text, &app.find_query);
    app.find_index = if app.find_matches.is_empty() {
        0
    } else {
        app.find_index.min(app.find_matches.len() - 1)
    };
}

/// Recompute find matches from the current editor buffer (query-change
/// and bar-open paths, where no fresh `text` clone is already at hand).
fn recompute_find_matches(app: &mut App) {
    let text = app.content.text();
    apply_find_matches(app, &text);
}

/// Move the editor cursor to the current find match and switch to Editor
/// mode so the match is visible. Jump API (iced 0.14, verified against
/// vendored sources + the outline-jump patch's research):
/// `text_editor::Content::move_to(Cursor { position: Position { line,
/// column }, selection })` is the only absolute-position API — there is
/// no `Action::MoveTo` variant — and `Position.column` is a byte index
/// (cosmic-text `Cursor.index` is the first-byte index in the line),
/// matching [`MatchPos::byte_col`] exactly. Reveal-on-move (viewport
/// scrolling to an off-screen cursor) is **not** documented for
/// `move_to`; manual QA must confirm a far-below-the-fold match scrolls
/// into view — if it does not, the fallback is a relative
/// `Action::Scroll { lines }` computed from `content.cursor()`.
fn jump_to_match(app: &mut App) {
    let Some(m) = app.find_matches.get(app.find_index).copied() else {
        return;
    };
    if m.line >= app.content.line_count() {
        return;
    }
    app.center = CenterMode::Editor;
    app.content.move_to(text_editor::Cursor {
        position: text_editor::Position {
            line: m.line,
            column: m.byte_col,
        },
        selection: None,
    });
}

/// Absolute byte ranges `(start, end)` of every [`find_in_text`] match
/// in `text`, in document order. Line starts are computed over
/// `split_inclusive('\n')` segments, so offsets stay exact for CRLF
/// text (whose `\r` is part of the segment but not of the line).
/// Range length is `query.len()` bytes: ASCII folding preserves byte
/// length, so a match spans exactly that many bytes in the original.
fn match_ranges(text: &str, query: &str) -> Vec<(usize, usize)> {
    if query.is_empty() {
        return Vec::new();
    }
    let mut line_starts: Vec<usize> = Vec::new();
    let mut offset = 0usize;
    for segment in text.split_inclusive('\n') {
        line_starts.push(offset);
        offset += segment.len();
    }
    find_in_text(text, query)
        .iter()
        .map(|m| {
            let start = line_starts[m.line] + m.byte_col;
            (start, start + query.len())
        })
        .collect()
}

/// Replace the first find match in `text` with `repl` (verbatim).
/// Semantics mirror [`find_in_text`]: ASCII-case-insensitive,
/// non-overlapping, computed on the original text. `None` when the
/// query is empty or has no match.
fn replace_first(text: &str, query: &str, repl: &str) -> Option<String> {
    let (start, end) = match_ranges(text, query).into_iter().next()?;
    let mut out = String::with_capacity(text.len() - (end - start) + repl.len());
    out.push_str(&text[..start]);
    out.push_str(repl);
    out.push_str(&text[end..]);
    Some(out)
}

/// Replace every find match in `text` with `repl` (verbatim),
/// returning `(count, new_text)`. Matches are computed on the
/// ORIGINAL text and applied right-to-left so earlier offsets stay
/// valid; replacement text is never rescanned (query `"aa"`,
/// replacement `"a"` on `"aaaa"` yields `"aa"`, count 2 — and
/// replacement `"aa"` for query `"a"` terminates). Empty query is a
/// no-op: `(0, text)`.
fn replace_all(text: &str, query: &str, repl: &str) -> (usize, String) {
    let ranges = match_ranges(text, query);
    let count = ranges.len();
    let mut out = text.to_string();
    for (start, end) in ranges.iter().rev() {
        out.replace_range(*start..*end, repl);
    }
    (count, out)
}

/// Replace the text at match `m` with the current replace query by
/// performing a real editor edit: select the match range via
/// `Content::move_to` (selection = `Some(end)`), then
/// `Action::Edit(Edit::Paste(..))` over the selection. Performing
/// the edit on the live `Content` (instead of rebuilding it from a
/// new `String`, as the reload path does) keeps the editor's undo
/// history intact — Ctrl+Z can undo a replace. Match length in
/// bytes is `find_query.len()` (ASCII folding preserves lengths).
/// Does NOT touch dirty/last_edit/derived state; callers mirror the
/// `EditorAction` handler after editing (see `Message::ReplaceCurrent`).
fn paste_over_match(app: &mut App, m: MatchPos) {
    if m.line >= app.content.line_count() {
        return;
    }
    let end = m.byte_col + app.find_query.len();
    app.center = CenterMode::Editor;
    app.content.move_to(text_editor::Cursor {
        position: text_editor::Position {
            line: m.line,
            column: m.byte_col,
        },
        selection: Some(text_editor::Position {
            line: m.line,
            column: end,
        }),
    });
    app.content
        .perform(text_editor::Action::Edit(text_editor::Edit::Paste(
            std::sync::Arc::new(app.replace_query.clone()),
        )));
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

/// Whether a blur flush should save now: the active note is dirty,
/// one is open, and no external change is pending (the autosave
/// guard — a blur must not silently overwrite disk edits; only
/// Ctrl+S/`SaveNow` may, same as `AutosaveTick`).
fn should_flush(dirty: bool, has_current: bool, external_changed: bool) -> bool {
    dirty && has_current && !external_changed
}

/// Map a window event to a flush request. Only `Unfocused` (window
/// lost focus: alt-tab, click-away, taskbar switch) maps — save-flush
/// on blur is the reliable trigger. `CloseRequested` is deliberately
/// NOT mapped: under iced's default `exit_on_close_request = true`,
/// iced_winit handles it internally and never broadcasts it to
/// subscriptions (see SAVE_FLUSH.md / patch notes).
fn flush_message_for_window(event: &iced::window::Event) -> Option<Message> {
    match event {
        iced::window::Event::Unfocused => Some(Message::FlushSave),
        _ => None,
    }
}

/// `iced::event::listen_with` adapter (plain `fn` item, as required).
fn window_flush_message(
    event: iced::event::Event,
    _status: iced::event::Status,
    _window: iced::window::Id,
) -> Option<Message> {
    match event {
        iced::event::Event::Window(window_event) => flush_message_for_window(&window_event),
        _ => None,
    }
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

/// Refresh `snapshots` from the vault. Called only from `reindex` (the
/// single funnel). On error the old list is kept and the failure logged
/// (status belongs to whoever triggered the rescan).
fn refresh_snapshots(app: &mut App) {
    let Some(vault) = app.vault.clone() else {
        return;
    };
    match vault.list_snapshots() {
        Ok(list) => app.snapshots = list,
        Err(e) => {
            logging::log_line(&format!("snapshot list failed: {e}"));
        }
    }
}

/// Save-first guard shared by the snapshot handlers (mirrors the
/// `open_note` pattern): a dirty current note is saved before any
/// snapshot/restore, so disk state == editor buffer at the moment the
/// vault operation runs. If the save fails, abort with a status error —
/// snapshotting stale disk state while edits sit unsaved in the buffer
/// would be misleading. Returns true when it is safe to proceed.
fn saved_or_abort(app: &mut App, action: &str) -> bool {
    if app.dirty && !save_current(app) {
        let detail = app.status.clone();
        app.status = format!("{action} aborted: {detail}");
        false
    } else {
        true
    }
}

/// Reload the current note's editor buffer from disk unconditionally
/// (post-restore path: the caller has already save-first guarded, so the
/// buffer is clean and disk is the authority again). Mirrors PollVault's
/// reload-if-clean branch, minus its status line — callers set their own
/// status. Returns true when a note was reloaded; no-op with no note open.
/// If the current file vanished from `app.files`, clears the editor like
/// PollVault's deleted-on-disk branch.
fn reload_current(app: &mut App) -> bool {
    let (Some(vault), Some(current)) = (app.vault.clone(), app.current_id.clone()) else {
        return false;
    };
    if !app.files.contains(&current) {
        app.current_id = None;
        app.content = text_editor::Content::new();
        app.dirty = false;
        app.last_edit = None;
        app.last_saved_text.clear();
        app.external_changed = false;
        refresh_derived(app);
        return false;
    }
    match vault.load(&current) {
        Ok(disk) => {
            app.content = text_editor::Content::with_text(&disk);
            app.last_saved_text = disk;
            app.dirty = false;
            app.external_changed = false;
            refresh_derived(app);
            true
        }
        Err(e) => {
            logging::log_line(&format!("reload current failed id={current}: {e}"));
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

/// Parse a 1-based human line number into a 0-based line index.
/// Trims whitespace; rejects empty/non-digit input (signs and decimals
/// included). `0` clamps to line 1 (documented decision). Values beyond
/// `total_lines` clamp to the last line; accumulation saturates at
/// `total_lines` so arbitrarily long digit strings cannot overflow.
/// `total_lines == 0` (empty document) yields `None`.
fn parse_goto_line(input: &str, total_lines: usize) -> Option<usize> {
    if total_lines == 0 {
        return None;
    }
    let s = input.trim();
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let cap = total_lines as u64;
    let mut v: u64 = 0;
    for b in s.bytes() {
        v = v
            .saturating_mul(10)
            .saturating_add((b - b'0') as u64)
            .min(cap);
    }
    let human_line = v.max(1).min(cap);
    Some((human_line - 1) as usize)
}

/// Prefill text for the goto bar: the cursor's current 1-based line.
fn goto_prefill(cursor_line0: usize) -> String {
    cursor_line0.saturating_add(1).to_string()
}

/// Which action a Ctrl+G-family chord maps to. Plain Ctrl+G = goto-line
/// (editor convention); Ctrl+Shift+G = graph (the a11y wave's plain-Ctrl+G
/// ShowGraph binding moved to the shift variant so both stay reachable).
/// The caller guarantees Ctrl is down; `is_g` is the
/// `eq_ignore_ascii_case("g")` test on the Character key. Shift is
/// decided first so the plain arm can never swallow the shift variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GotoGraphChord {
    Goto,
    Graph,
}

fn goto_graph_chord(shift: bool, is_g: bool) -> Option<GotoGraphChord> {
    if !is_g {
        return None;
    }
    Some(if shift {
        GotoGraphChord::Graph
    } else {
        GotoGraphChord::Goto
    })
}

/// Park the active tab's per-note fields into its [`TabState`]
/// (switch-away, stage-2): every editor field moves out, leaving
/// the live App fields at their empty defaults for the incoming
/// tab. Callers uphold the stage-1 invariant that this runs only
/// after the save guard passed and the incoming load succeeded,
/// so a parked state is always clean at park time.
fn park_active_tab(app: &mut App, old_id: String) {
    let state = TabState {
        id: old_id.clone(),
        content: std::mem::replace(&mut app.content, text_editor::Content::new()),
        dirty: std::mem::replace(&mut app.dirty, false),
        last_edit: app.last_edit.take(),
        last_saved_text: std::mem::take(&mut app.last_saved_text),
        external_changed: std::mem::replace(&mut app.external_changed, false),
        preview_blocks: std::mem::take(&mut app.preview_blocks),
        current_headings: std::mem::take(&mut app.current_headings),
        current_heading_infos: std::mem::take(&mut app.current_heading_infos),
        current_unlinked: std::mem::take(&mut app.current_unlinked),
        unlinked_for: app.unlinked_for.take(),
    };
    app.tab_stashes.insert(old_id, state);
}

/// Restore a parked [`TabState`] into the live App fields (the
/// inverse of `park_active_tab`); the caller sets `current_id`
/// and the clean flags afterwards, as in stage-1.
fn restore_tab_state(app: &mut App, state: TabState) {
    let TabState {
        id: _,
        content,
        dirty,
        last_edit,
        last_saved_text,
        external_changed,
        preview_blocks,
        current_headings,
        current_heading_infos,
        current_unlinked,
        unlinked_for,
    } = state;
    app.content = content;
    app.dirty = dirty;
    app.last_edit = last_edit;
    app.last_saved_text = last_saved_text;
    app.external_changed = external_changed;
    app.preview_blocks = preview_blocks;
    app.current_headings = current_headings;
    app.current_heading_infos = current_heading_infos;
    app.current_unlinked = current_unlinked;
    app.unlinked_for = unlinked_for;
}

/// Save a dirty current note first (aborting the switch if that
/// fails), then load `id` into the editor — as the active tab
/// (stage-1 tabs): an id already in `tab_ids` is activated in place,
/// a new id is pushed (cap `MAX_TABS`). The outgoing buffer is
/// stashed on switch-away (see `TabStash`) and restored on
/// reactivation only when disk still matches its last-saved text;
/// otherwise the fresh load wins. Re-opening the already-active
/// note is a no-op that preserves cursor/scroll (the jump helpers
/// still move the caret afterwards).
fn open_note(app: &mut App, id: &str) -> bool {
    if app.current_id.as_deref() == Some(id) {
        app.recent.touch(id.to_string());
        app.status = format!("opened {id}");
        return true;
    }
    if app.dirty && !save_current(app) {
        return false;
    }
    let prev_id = app.current_id.clone();
    let existing_idx = app.tab_ids.iter().position(|t| t.as_str() == id);
    if existing_idx.is_none() && app.tab_ids.len() >= MAX_TABS {
        app.status = format!("tab limit ({MAX_TABS}): close a tab first");
        return false;
    }
    let Some(vault) = app.vault.clone() else {
        return false;
    };
    // Load first: a load failure leaves the outgoing note untouched
    // (apart from the save-guard write above, as before).
    let text = match vault.load(&id.to_string()) {
        Ok(text) => text,
        Err(e) => {
            app.status = format!("could not open {id}: {e}");
            return false;
        }
    };
    // Park the outgoing tab's full TabState for cursor/scroll and
    // derived-cache restore. This runs only after the incoming load
    // succeeded and the save guard passed, so a parked state is
    // always clean at park time.
    if let Some(old_id) = app.current_id.clone() {
        if old_id.as_str() != id {
            park_active_tab(app, old_id);
        }
    }
    // Restore the incoming parked state only when disk still
    // matches what was last saved for it; an external edit, a
    // rename link-rewrite, or a concurrent change discards it and
    // the load above wins.
    let restored = app
        .tab_stashes
        .remove(id)
        .filter(|s| s.valid_for_disk(&text));
    match restored {
        Some(state) => restore_tab_state(app, state),
        None => {
            app.content = text_editor::Content::with_text(&text);
            app.last_saved_text = text;
            // No valid parked state: derived caches must not leak
            // from the outgoing tab into this fresh buffer
            // (`refresh_derived` below recomputes them).
            app.preview_blocks.clear();
            app.current_headings.clear();
            app.current_heading_infos.clear();
            app.current_unlinked.clear();
            app.unlinked_for = None;
        }
    }
    app.current_id = Some(id.to_string());
    // Backlinks/outgoing filters are per-note: clear them when
    // the current note actually changes (sort mode persists).
    if prev_id.as_deref() != Some(id) {
        app.backlink_filter.clear();
        app.outgoing_filter.clear();
    }
    // Reveal: any open path selects the file in the tree (focus
    // flag is the caller's decision — tree clicks set it after).
    app.tree_selected = Some(RowId::File(id.to_string()));
    // Auto-reveal: expand every folder containing the opened
    // file in the tree (selection row must be visible).
    for ancestor in ancestor_paths(id) {
        app.collapsed.remove(&ancestor);
    }
    app.dirty = false;
    app.external_changed = false;
    app.last_edit = None;
    app.recent.touch(id.to_string());
    // Tab list: activate the existing tab or push the new one (the
    // cap was checked above, before any load).
    match existing_idx {
        Some(idx) => app.active_tab = idx,
        None => {
            app.tab_ids.push(id.to_string());
            app.active_tab = app.tab_ids.len() - 1;
        }
    }
    refresh_derived(app);
    app.status = format!("opened {id}");
    // Current-note change recenters a Local graph (same funnel
    // as reindex's graph_dirty flag, rebuilt eagerly when the
    // graph is already on screen).
    if app.graph_scope == GraphScope::Local {
        app.graph_dirty = true;
        if app.center == CenterMode::Graph {
            build_graph(app);
            app.status = format!("opened {id}");
        }
    }
    persist_session(app);
    true
}

/// Switch the active tab to `idx` by opening its note (stage-1:
/// activation reloads-or-restores via `open_note`, whose save guard
/// preserves the pre-tabs switch semantics). Out-of-range is a no-op.
fn activate_tab(app: &mut App, idx: usize) -> bool {
    if idx >= app.tab_ids.len() {
        return false;
    }
    let id = app.tab_ids[idx].clone();
    open_note(app, &id)
}

/// Close the tab at `idx` (stage-1): an active dirty tab is saved
/// first (abort when the save fails, mirroring the switch guard);
/// background tabs hold no unsaved buffer (leaving a tab saved it
/// synchronously), so closing one is just list surgery. Closing the
/// active tab activates the neighbour (next slides in, else
/// previous) via `open_note` after clearing the closed buffer, so
/// nothing is stashed for the closed id; closing the last tab
/// leaves the Home/empty state. Updates `active_tab` via
/// `tab_index_after_close`.
fn close_tab(app: &mut App, idx: usize) -> bool {
    if idx >= app.tab_ids.len() {
        return false;
    }
    let was_active = app.current_id.is_some() && idx == app.active_tab;
    if was_active && app.dirty && !save_current(app) {
        return false;
    }
    let closed_id = app.tab_ids[idx].clone();
    let new_active = tab_index_after_close(app.tab_ids.len(), idx, app.active_tab);
    app.tab_ids.remove(idx);
    app.tab_stashes.remove(&closed_id);
    if was_active {
        app.current_id = None;
        app.content = text_editor::Content::new();
        app.dirty = false;
        app.last_edit = None;
        app.last_saved_text.clear();
        app.external_changed = false;
        // Derived caches of the closed tab must not leak into the
        // neighbour (or the empty state if its load fails).
        app.preview_blocks.clear();
        app.current_headings.clear();
        app.current_heading_infos.clear();
        app.current_unlinked.clear();
        app.unlinked_for = None;
        app.active_tab = new_active.unwrap_or(0);
        match app.tab_ids.get(app.active_tab).cloned() {
            Some(neighbour) => {
                let _ = open_note(app, &neighbour);
            }
            None => refresh_derived(app),
        }
    } else {
        app.active_tab = new_active.unwrap_or(0);
    }
    app.status = format!("closed {closed_id}");
    persist_session(app);
    true
}

/// Whether an editor action should additionally open the link at the
/// (post-`perform`) cursor: only a fresh mouse press (`Action::Click`)
/// while Ctrl is tracked down. Plain clicks, drags, edits and scrolls
/// never open — they keep their stock caret/selection behaviour.
fn ctrl_click_should_open(ctrl_down: bool, is_click: bool) -> bool {
    ctrl_down && is_click
}

/// Open the link under the editor cursor, if any. Shared by the Ctrl+.
/// chord and by Ctrl+click in the editor (there the preceding
/// `perform(Action::Click)` has already placed the cursor on the
/// clicked glyph via the widget's own hit-test). Operates on the editor
/// `Content` regardless of center mode (its cursor state exists in Preview
/// mode too); on a successful resolve it switches to Editor mode and opens
/// the target via `open_note` (save-before-switch semantics included).
/// No link / fenced line: status "no link at cursor". Unresolvable target:
/// status "unresolved link: <target>". `position.column` is a BYTE index
/// (cosmic-text cursor index passthrough — see docs in link_at).
/// Returns true iff a note was actually opened (the Ctrl+click caller
/// uses this to latch drag suppression for the rest of that press).
fn open_link_at_cursor(app: &mut App) -> bool {
    let Some(current) = app.current_id.clone() else {
        app.status = "no link at cursor".to_string();
        return false;
    };
    let pos = app.content.cursor().position;
    let text = app.content.text();
    let lines: Vec<&str> = text.lines().collect();
    let Some(&line_text) = lines.get(pos.line) else {
        app.status = "no link at cursor".to_string();
        return false;
    };
    if line_in_fence(&lines, pos.line) {
        app.status = "no link at cursor".to_string();
        return false;
    }
    let Some(target_raw) = link_at(line_text, pos.column) else {
        app.status = "no link at cursor".to_string();
        return false;
    };
    match app.index.resolve(&current, &target_raw) {
        Some(id) => {
            app.center = CenterMode::Editor;
            open_note(app, &id)
        }
        None => {
            app.status = format!("unresolved link: {target_raw}");
            false
        }
    }
}

/// Whether logical line `upto` sits inside a fenced code block (or is a
/// fence delimiter line itself), mirroring markdown-index's toggle rule.
fn line_in_fence(lines: &[&str], upto: usize) -> bool {
    let mut in_fence = false;
    for (idx, line) in lines.iter().enumerate() {
        let t = line.trim_start();
        let delim = t.starts_with("```") || t.starts_with("~~~");
        if idx == upto {
            return in_fence || delim;
        }
        if delim {
            in_fence = !in_fence;
        }
    }
    false
}

/// Raw link target under byte column `byte_col` on `line`, if any.
///
/// Constructs recognised (mirroring markdown-index `RawLink` semantics):
/// wikilinks `[[target]]`, `[[target|alias]]`, `[[target#heading]]` and
/// embeds `![[target]]`, plus markdown links `[text](dest)` and image
/// embeds `![alt](dest)` — embeds are included deliberately (a wikilink
/// embed target opens its note; an image destination simply resolves to
/// nothing in the caller and lands on the unresolved-link status).
/// The returned target is stripped to the note part: alias (after `|`)
/// and `#fragment` are dropped; markdown destinations keep any `.md`.
/// An empty target (`[[#Heading]]`, `[x]()`) yields `None` — a same-note
/// heading jump is a separate outline behaviour, not link opening.
/// Containment is `[start, end)` over the whole construct in original
/// line bytes: cursor on the opening delimiter counts, on the alias or
/// heading part counts, just past the closing delimiter does not.
/// `byte_col` is clamped down to a char boundary first (byte columns
/// from cosmic-text are always boundaries in practice). Patterns inside
/// same-line inline code spans never match. Byte scanning only ever
/// slices at ASCII delimiters, which are always char boundaries, so
/// multibyte text before/inside constructs is safe.
fn link_at(line: &str, byte_col: usize) -> Option<String> {
    let mut col = byte_col.min(line.len());
    while col > 0 && !line.is_char_boundary(col) {
        col -= 1;
    }
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        // Inline code span: skip it entirely (cursor inside => no link).
        if bytes[i] == b'`' {
            let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            match find_code_close_run(&line[i + run..], run) {
                Some(close) => {
                    let end = i + run + close + run;
                    if col >= i && col < end {
                        return None;
                    }
                    i = end;
                }
                None => break,
            }
            continue;
        }
        // Wikilink, plain or embed.
        let wiki_prefix = if line[i..].starts_with("![[") {
            3
        } else if line[i..].starts_with("[[") {
            2
        } else {
            0
        };
        if wiki_prefix > 0 {
            if let Some(rel) = line[i + wiki_prefix..].find("]]") {
                let inner_start = i + wiki_prefix;
                let inner_end = inner_start + rel;
                let end = inner_end + 2;
                if col >= i && col < end {
                    let inner = &line[inner_start..inner_end];
                    let target = inner.split('|').next().unwrap_or("");
                    let target = target.split('#').next().unwrap_or("").trim();
                    if target.is_empty() {
                        return None;
                    }
                    return Some(target.to_string());
                }
                i = end;
                continue;
            }
        }
        // Markdown link or image embed.
        let md_embed = bytes[i] == b'!' && line[i + 1..].starts_with('[');
        if bytes[i] == b'[' || md_embed {
            let bracket = if md_embed { i + 1 } else { i };
            if let Some((dest, end)) = scan_markdown_link(line, bracket) {
                if col >= i && col < end {
                    return dest;
                }
                i = end;
                continue;
            }
        }
        i += line[i..]
            .chars()
            .next()
            .map(|c| c.len_utf8())
            .unwrap_or(1);
    }
    None
}

/// Byte offset of a closing backtick run of exactly `run_len` in `s`.
fn find_code_close_run(s: &str, run_len: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            if run == run_len {
                return Some(i);
            }
            i += run;
        } else {
            i += s[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        }
    }
    None
}

/// Scan `[text](dest)` at `bracket` (byte index of `[`). On a structural
/// match returns `(target, end)` where target is the destination's note
/// part (fragment stripped, `<…>` unwrapped, title dropped; `None` for an
/// empty destination) and `end` is just past the closing `)`.
fn scan_markdown_link(line: &str, bracket: usize) -> Option<(Option<String>, usize)> {
    let after = &line[bracket + 1..];
    let close_bracket = after.find(']')?;
    let rest = &after[close_bracket + 1..];
    if !rest.starts_with('(') {
        return None;
    }
    let close_paren = rest.find(')')?;
    let end = bracket + 1 + close_bracket + 1 + close_paren + 1;
    let raw = rest[1..close_paren].trim();
    let token = if let Some(inner) = raw
        .strip_prefix('<')
        .and_then(|r| r.find('>').map(|i| &r[..i]))
    {
        inner
    } else {
        raw.split_whitespace().next().unwrap_or("")
    };
    let note_part = token.split('#').next().unwrap_or("");
    if note_part.is_empty() {
        return Some((None, end));
    }
    Some((Some(note_part.to_string()), end))
}

fn clear_search(app: &mut App) {
    app.search_query.clear();
    app.search_focused = false;
    app.tag_filter = None;
    rebuild_search(app);
}

/// Open-or-create a daily note by exact id, shared by the Today button /
/// hotkey (`OpenToday`, id from `today_id()`) and calendar day clicks
/// (`OpenDate`, id validated by `daily_date_of` first). Mirrors the
/// daily-note handler exactly: exact-name creation via
/// `create_today_note` (not `create_unique`; applies
/// Templates/Daily.md when present, empty otherwise — the landed
/// daily-template behaviour, adapted at pre-port time from the
/// calendar patch's original plain-`create` base), reindex then open;
/// an `AlreadyExists` race also reindexes and opens.
/// Precedence when several files share a date: the exact (root) id wins,
/// else the first vault file whose basename is that date (a nested daily
/// such as `journal/2026-12-10.md` counts, per `daily_date_of`) is opened
/// instead of creating a duplicate root note; only when no file has the
/// date is the root id created. Search gating stays in the `OpenToday`
/// handler (hotkey safety); this helper clears search on success like
/// `OpenFile`/`CreateNote`. With no vault open this is a silent no-op,
/// exactly as the previous `OpenToday` handler behaved.
fn open_or_create_daily(app: &mut App, date_id: &str) {
    let Some(vault) = app.vault.clone() else {
        return;
    };
    if app.files.iter().any(|f| f.as_str() == date_id) {
        if open_note(app, date_id) {
            clear_search(app);
        }
        return;
    }
    if let Some(date) = daily_date_of(date_id) {
        if let Some(existing) = app
            .files
            .iter()
            .find(|f| daily_date_of(f.as_str()) == Some(date))
            .cloned()
        {
            if open_note(app, &existing) {
                clear_search(app);
            }
            return;
        }
    }
    // Exact date name (not create_unique) via `create_today_note`:
    // applies Templates/Daily.md when present and otherwise creates
    // the note empty; a race with external creation surfaces as
    // AlreadyExists, in which case we fall through and just open it.
    match create_today_note(&vault, date_id) {
        Ok(()) => {
            reindex(app);
            if open_note(app, date_id) {
                clear_search(app);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            reindex(app);
            if open_note(app, date_id) {
                clear_search(app);
            }
        }
        Err(e) => app.status = format!("create failed: {e}"),
    }
}

/// One row in the search dropdown: a title/recency/tag note row, or a
/// content-search hit row (snippet + line number).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropdownItem {
    Note(String),
    Hit(SearchHit),
}

/// Merge title-ranked note ids with content hits into dropdown rows.
///
/// Semantics (chosen for wave-3 candidate 1):
/// - Title rows come first, in their given (rank/recency/tag) order,
///   capped at `title_cap`.
/// - Hit rows follow, in `search_contents` order, capped at `hit_cap`.
/// - A hit is KEPT even when its note is already among the title rows:
///   the snippet shows *why* the note matched in its text, which a title
///   row cannot. The caps keep the combined list bounded regardless.
/// - Within hits, exact duplicates by `(id, line_no)` are dropped after
///   the first occurrence (first snippet wins); different lines of the
///   same note are separate rows.
pub fn merge_results(
    title_ids: Vec<String>,
    hits: Vec<SearchHit>,
    title_cap: usize,
    hit_cap: usize,
) -> Vec<DropdownItem> {
    let mut out: Vec<DropdownItem> = title_ids
        .into_iter()
        .take(title_cap)
        .map(DropdownItem::Note)
        .collect();
    let mut seen: HashSet<(String, usize)> = HashSet::new();
    let mut hits_kept = 0usize;
    for hit in hits {
        if hits_kept >= hit_cap {
            break;
        }
        if !seen.insert((hit.id.clone(), hit.line_no)) {
            continue;
        }
        out.push(DropdownItem::Hit(hit));
        hits_kept += 1;
    }
    out
}

/// Clamp a 1-based hit line number to a 0-based editor line index.
/// Defensive: `line_no == 0` (should not occur — `search_contents`
/// numbers lines from 1) is treated as line 1 → 0; a stale hit past the
/// end of the (possibly changed) buffer clamps to the last line;
/// `total_lines == 0` yields 0. Pure; unit-tested.
fn jump_target_line(hit_line_no: usize, total_lines: usize) -> usize {
    if total_lines == 0 {
        return 0;
    }
    hit_line_no.saturating_sub(1).min(total_lines - 1)
}

/// Jump the editor cursor to the 1-based `hit_line_no` (clamped via
/// [`jump_target_line`]), switching the center pane to Editor mode first
/// (mirroring outline-jump's `JumpToHeading` handler: the editor
/// cursor/viewport only exist in Editor mode).
///
/// Jump API is outline-jump's, verbatim (iced 0.14.0 docs): there is no
/// `Action::MoveTo` variant and `Cursor` has no constructor, so the
/// struct-literal `Content::move_to` call below is the only
/// absolute-position API:
/// `pub fn move_to(&mut self, cursor: Cursor)`,
/// `pub struct Cursor { pub position: Position, pub selection:
/// Option<Position> }`, `pub struct Position { pub line: usize, pub
/// column: usize }`.
///
/// Reveal caveat (documented in outline-jump, unchanged here): nothing
/// promises the viewport scrolls to reveal the caret on `move_to`. This
/// patch deliberately uses `move_to` only; if QA shows the caret moves
/// but the viewport does not follow, the fallback is to read
/// `content.cursor().position.line` first (getter verified to exist in
/// outline-jump's research) and also `perform(Action::Scroll { lines:
/// target - current })` — not implemented until QA decides.
fn jump_to_hit_line(app: &mut App, hit_line_no: usize) {
    if app.current_id.is_none() {
        return;
    }
    app.center = CenterMode::Editor;
    let target = jump_target_line(hit_line_no, app.content.line_count());
    app.content.move_to(text_editor::Cursor {
        position: text_editor::Position {
            line: target,
            column: 0,
        },
        selection: None,
    });
}

/// Open a content-search hit's note and jump to its line. Shared by the
/// Hit-row click (`Message::OpenHit`) and Enter on a selected Hit row
/// (`OpenSearchSelected`). Jumps only after a successful `open_note`
/// (a failed save/load abort leaves the current note and mode alone);
/// on success the search is cleared first, then the jump runs.
fn open_hit(app: &mut App, hit: &SearchHit) -> bool {
    if !open_note(app, &hit.id) {
        return false;
    }
    clear_search(app);
    jump_to_hit_line(app, hit.line_no);
    true
}

/// Recompute dropdown rows: exact tag IDs when a tag filter is
/// active (gap-analysis fix: never route tag clicks through the
/// title-only fuzzy ranker), recency-ordered for an empty query,
/// fuzzy-ranked (switcher::rank, max 8) otherwise. In the ranked
/// branch only, content hits (`switcher::search_contents` over the
/// retained `note_texts`) are appended after the title rows via
/// `merge_results`; tag mode stays exact-IDs-only and the empty-query
/// recency order is unchanged (no hits in either).
fn rebuild_search(app: &mut App) {
    let mut title_ids: Vec<String> = Vec::new();
    let mut hits: Vec<SearchHit> = Vec::new();
    if let Some(tag) = app.tag_filter.clone() {
        title_ids = app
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
                title_ids.push(id);
            }
        }
        for id in &app.files {
            if seen.insert(id.clone()) {
                title_ids.push(id.clone());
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
            title_ids.push(scored.item.id);
        }
        hits = search_contents(&app.search_query, &app.note_texts);
    }
    app.search_results = merge_results(
        title_ids,
        hits,
        SEARCH_MAX_RESULTS,
        SEARCH_HIT_MAX_RESULTS,
    );
    let count = app.search_results.len();
    app.palette.set_query(app.search_query.clone(), count);
}

/// Whether a previously built graph's node ids are exactly the new
/// data's node ids, in the same order (PERF.md finding (e) step 1):
/// the common case after an autosave echo, where only links changed.
/// Order matters — positions are index-aligned, so a permuted id
/// list must rebuild (and refit) instead of reusing.
///
/// Rebase note (local graph): the comparison is against the newly
/// built `data`, not against `app.files`. Since the local-graph
/// scope landed, `build_graph`'s output is not always `files` in
/// order — Local is the center-first depth-1 subset — so comparing
/// the old graph against `files` would wrongly "reuse" a Global
/// layout's positions for a reordered/subset Local node list (and
/// vice versa). That mismatch would also corrupt the graph PNG/SVG
/// export, which renders the cloned `(data, layout)` pair. Comparing
/// old vs new node sequences keeps the reuse for the Global
/// autosave-echo case and for a Local rebuild with the same
/// center/neighbours, and falls back to reseed+refit on any
/// scope/center/set/order change.
fn graph_ids_match(old: Option<&GraphData>, new: &GraphData) -> bool {
    old.is_some_and(|old| {
        old.nodes.len() == new.nodes.len()
            && old
                .nodes
                .iter()
                .zip(new.nodes.iter())
                .all(|(a, b)| a.id == b.id)
    })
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
    let global = GraphData::new(nodes, edges);
    // Scope: Local shows only the current note + direct neighbors
    // (depth 1, center first). Falls back to Global when there is no
    // current note or it is not in the graph data.
    let data = match effective_scope(app.graph_scope, app.current_id.is_some()) {
        GraphScope::Global => global,
        GraphScope::Local => {
            let center = app
                .current_id
                .as_deref()
                .and_then(|cid| node_index_by_id(&global, cid));
            center
                .and_then(|idx| local_graph_depth(&global, idx, 1))
                .unwrap_or(global)
        }
    };
    let degrees = data.degrees();
    if graph_ids_match(app.graph_data.as_ref(), &data) && app.graph_layout.is_some() {
        // Same node ids in the same order (e.g. only links changed
        // since the last build): keep the settled positions and the
        // user's viewport instead of reseeding to a circle and
        // refitting. The layout is marked unsettled so the tick
        // subscription resumes and the new edges re-settle from the
        // current positions in a few ticks (PERF.md finding (e)).
        if let Some(layout) = &mut app.graph_layout {
            layout.invalidate_settled();
        }
        app.graph_data = Some(data);
        app.graph_degrees = degrees;
    } else {
        let layout = ForceLayout::new(&data);
        let viewport = graph_adapter::fit(layout.positions());
        app.graph_data = Some(data);
        app.graph_layout = Some(layout);
        app.graph_degrees = degrees;
        app.graph_viewport = viewport;
    }
    app.graph_dirty = false;
    app.graph_drag_idx = None;
    app.graph_pan_last = None;
}

/// Pick the first free export filename: `want` itself, else
/// `"<stem> {n}.<ext>"` for n = 2..=100 (`"graph-export 2.svg"`, …).
/// Returns `None` when all 100 candidates exist (exhaustion sentinel;
/// the handler turns it into a failure status). `exists` is injected so
/// the naming logic is pure/unit-testable; it receives bare filenames
/// (no separators — callers pass a plain constant name, and `vault.save`
/// re-checks traversal on the result regardless).
fn unique_export_id<F: Fn(&str) -> bool>(want: &str, exists: F) -> Option<String> {
    if !exists(want) {
        return Some(want.to_string());
    }
    let (stem, ext) = match want.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => (stem, ext),
        _ => (want, ""),
    };
    for n in 2..=100u32 {
        let candidate = if ext.is_empty() {
            format!("{stem} {n}")
        } else {
            format!("{stem} {n}.{ext}")
        };
        if !exists(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Whether the graph export buttons are enabled (factored for tests):
/// a graph has been built and the vault has notes. The handlers repeat
/// the guard against cloned state and report why when it fails.
fn graph_export_enabled(has_data: bool, has_layout: bool, has_files: bool) -> bool {
    has_data && has_layout && has_files
}

// ---------------------------------------------------------------------------
// Update
// ---------------------------------------------------------------------------

/// Arrow-key gate for the quick switcher (existing policy, factored for
/// tests): arrows navigate only while the search field is tracked as
/// focused AND the query is non-empty. Empty-query recents are therefore
/// intentionally not arrow-navigable in this wave.
fn arrows_active(search_focused: bool, query_non_empty: bool) -> bool {
    search_focused && query_non_empty
}

/// Reconcile the tracked search-focus flag with a widget-reported focus
/// answer (`operation::is_focused`): the query result wins. Plain bool
/// assignment — idempotent, so inference clears/sets racing a query
/// response can never double-apply.
fn reconcile_focus(flag: &mut bool, focused: bool) {
    *flag = focused;
}

/// Minimum spacing between accepted `CreateNote` messages: a repeat
/// within this window is ignored, so rapid multi-clicks (or a bouncy
/// held button) create at most one note per window.
const CREATE_DEBOUNCE: Duration = Duration::from_millis(500);

/// Debounce gate for `CreateNote` (factored for tests): `None` (no
/// create accepted yet this session) always allows; otherwise allows
/// iff at least [`CREATE_DEBOUNCE`] has elapsed since `last`.
fn create_allowed(last: Option<Instant>, now: Instant) -> bool {
    match last {
        None => true,
        Some(last) => now
            .checked_duration_since(last)
            .map_or(false, |elapsed| elapsed >= CREATE_DEBOUNCE),
    }
}

pub fn update(app: &mut App, message: Message) -> Task<Message> {
    // Shortcuts overlay open: only Esc (arrives as ClearSearch) and
    // Ctrl+/ (ToggleShortcuts) act; other keyboard-shortcut messages
    // are swallowed. Non-keyboard messages (polls, autosave, graph,
    // editor actions) fall through untouched. Mirrors the
    // search-focus gating pattern used for the switcher below.
    if app.show_shortcuts {
        match &message {
            Message::ToggleShortcuts | Message::ClearSearch => {
                app.show_shortcuts = false;
                return Task::none();
            }
            Message::ToggleLeft
            | Message::ToggleRight
            | Message::TogglePreview
            | Message::TogglePalette
            | Message::PaletteQuery(_)
            | Message::PaletteRun(_)
            | Message::FocusSearch
            | Message::MoveSearchUp
            | Message::MoveSearchDown
            | Message::ActivateTab(_)
            | Message::CloseTab(_)
            | Message::CloseActiveTab
            | Message::NextTab
            | Message::PrevTab => return Task::none(),
            _ => {}
        }
    }
    // Editor context menu lifecycle: almost any message closes it. Left
    // clicks/drags in the editor arrive as EditorAction (the wrapping
    // MouseArea never sees them — the editor captures clicks first), so
    // they are handled here rather than via mouse_area on_press.
    if app.context_menu.is_some() {
        let editor_click_or_drag = matches!(
            message,
            Message::EditorAction(
                text_editor::Action::Click(_) | text_editor::Action::Drag(_)
            )
        );
        let keep_open = matches!(
            message,
            Message::ContextMenuCut
                | Message::ContextMenuCopy
                | Message::ContextMenuPaste
                | Message::ContextMenuSelectAll
                | Message::ClipboardText(_)
                | Message::EditorMouseMoved(_)
                | Message::EditorContextMenuRequest
                | Message::WindowResized(_)
        );
        if editor_click_or_drag || !keep_open {
            app.context_menu = None;
        }
    }
    let mut task = Task::none();
    match message {
        Message::ToggleShortcuts => {
            app.show_shortcuts = !app.show_shortcuts;
            if app.show_shortcuts {
                app.tree_focused = false;
            }
        }
        Message::ToggleLeft => {
            app.show_left = !app.show_left;
            app.tree_focused = false;
        }
        Message::ToggleZen => {
            app.zen = !app.zen;
            app.tree_focused = false;
        }
        Message::ToggleRight => {
            app.show_right = !app.show_right;
            app.tree_focused = false;
        }
        Message::ToggleSettings => {
            // Refresh on open (one vault scan, synchronous — vaults are
            // local and this only runs when the overlay opens).
            if !app.show_settings {
                refresh_storage_bytes(app);
            }
            app.show_settings = !app.show_settings;
        }
        Message::RefreshStorage => refresh_storage_bytes(app),
        Message::CloseSettings => app.show_settings = false,
        Message::SetThemeMode(mode) => {
            app.theme_mode = mode;
            // Best-effort persistence via the Stage 0 unified writer:
            // load the whole map, mutate `theme` only, save the whole
            // file atomically (other keys survive). The mode applies
            // in-memory regardless; a write failure is surfaced in
            // the status bar only.
            let mut data = load_settings();
            data.insert("theme".to_string(), mode.to_str().to_string());
            if let Err(e) = save_settings(&data) {
                app.status = format!("settings save failed: {e}");
            }
        }
        Message::TogglePreview => {
            app.center = match app.center {
                CenterMode::Editor => CenterMode::Preview,
                CenterMode::Preview | CenterMode::Graph => CenterMode::Editor,
            };
            // Compute-on-entry: this arm is the only transition into
            // Preview mode, and `refresh_derived` now renders the
            // preview only while in Preview (see
            // `should_render_preview`), so entering must refresh or
            // the pane would show blocks from the last Preview stay.
            if should_render_preview(app.center) {
                refresh_derived(app);
            }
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
        Message::SetGraphScope(scope) => {
            app.graph_scope = effective_scope(scope, app.current_id.is_some());
            if app.center == CenterMode::Graph {
                build_graph(app);
            } else {
                app.graph_dirty = true;
            }
        }
        Message::ExportGraphSvg => {
            // Fitted export (not the live viewport): the handler does not
            // know the real pane size, and the app viewport was fitted to
            // an assumed pane box — threading it into a 1280x960 canvas
            // would misplace/clip the graph. `render_svg_fitted` fits the
            // finite positions to 1280x960 with Auto labels and no
            // background (its API takes no SvgExportOptions, so the
            // theme canvas surface SURFACE_CANVAS #22242B is not used
            // here; a viewport-threaded export can adopt it later).
            // Data/layout are cloned so the save below cannot borrow-conflict
            // with the status updates (export is a rare manual action).
            let guard = (
                app.vault.clone(),
                app.graph_data.clone(),
                app.graph_layout.clone(),
            );
            match guard {
                (Some(vault), Some(data), Some(layout)) if !data.nodes.is_empty() => {
                    let degrees = app.graph_degrees.clone();
                    let svg = render_svg_fitted(&data, &layout, &degrees, 1280, 960);
                    let root = app.vault_path.clone();
                    match unique_export_id("graph-export.svg", |name| root.join(name).exists()) {
                        Some(dest) => match vault.save(&dest, &svg) {
                            Ok(()) => app.status = format!("exported: {dest}"),
                            Err(e) => app.status = format!("export failed: {e}"),
                        },
                        None => {
                            app.status =
                                "export failed: graph-export.svg already exists".to_string()
                        }
                    }
                }
                _ => app.status = "open the graph first to export it".to_string(),
            }
        }
        Message::ExportGraphPng => {
            // Mirrors ExportGraphSvg (same fitted rationale), with two
            // contract differences, both verified in their source patches:
            // - `render_png_fitted` returns Result<_, ExportError>, and
            //   ExportError has a manual Display impl (graph-view
            //   export.rs), so `{e}` is the right format.
            // - Filename uniquification is owned by
            //   `vault.save_bytes_unique(want, bytes) -> io::Result<NoteId>`
            //   (vault-core): it tries `want`, then " 1", " 2", ... (cap
            //   1000) and returns the actual id used. Pre-uniquifying here
            //   with `unique_export_id` (the SVG helper: starts at " 2",
            //   cap 100) would double-number files, so this handler
            //   deliberately does not call it. Note the resulting naming
            //   asymmetry vs SVG exports ("graph-export 1.png" vs
            //   "graph-export 2.svg") — accepted, harmonizing the vault
            //   helper is a follow-up.
            // Labels render via graph-view's shared system font database
            // (landed with the png-export feature); the first PNG export
            // in a process may stall briefly on font loading, on this
            // (UI) thread.
            let guard = (
                app.vault.clone(),
                app.graph_data.clone(),
                app.graph_layout.clone(),
            );
            match guard {
                (Some(vault), Some(data), Some(layout)) if !data.nodes.is_empty() => {
                    let degrees = app.graph_degrees.clone();
                    match render_png_fitted(&data, &layout, &degrees, 1280, 960) {
                        Ok(png) => {
                            // `NoteId` is `String` in vault-core, so the
                            // want-id must be an owned String (its tests
                            // call `&"assets/paste.png".to_string()`).
                            let want_id = "graph-export.png".to_string();
                            match vault.save_bytes_unique(&want_id, &png) {
                                Ok(actual) => app.status = format!("exported: {actual}"),
                                Err(e) => app.status = format!("export failed: {e}"),
                            }
                        }
                        Err(e) => app.status = format!("export failed: {e}"),
                    }
                }
                _ => app.status = "open the graph first to export it".to_string(),
            }
        }
        Message::FocusSearch => {
            app.tree_focused = false;
            app.search_focused = true;
            task = iced::widget::operation::focus(SEARCH_ID);
        }
        Message::ToggleFind => {
            app.find_open = !app.find_open;
            if app.find_open {
                app.tree_focused = false;
                // Opening may happen in any center mode; the jump (not
                // the bar) is what switches to Editor mode.
                app.find_index = 0;
                recompute_find_matches(app);
                jump_to_match(app);
                task = iced::widget::operation::focus(FIND_ID);
            } else {
                // Keep the query for a later reopen; drop matches.
                app.find_matches.clear();
                app.find_index = 0;
                app.replace_open = false;
            }
        }
        Message::FindChanged(query) => {
            app.find_query = query;
            if app.find_open {
                app.find_index = 0;
                recompute_find_matches(app);
                jump_to_match(app);
            }
        }
        Message::FindNext => {
            if app.find_open && !app.find_matches.is_empty() {
                app.find_index = (app.find_index + 1) % app.find_matches.len();
                jump_to_match(app);
            }
        }
        Message::FindPrev => {
            if app.find_open && !app.find_matches.is_empty() {
                let len = app.find_matches.len();
                app.find_index = (app.find_index + len - 1) % len;
                jump_to_match(app);
            }
        }
        Message::FindClose => {
            app.find_open = false;
            app.find_matches.clear();
            app.find_index = 0;
            app.replace_open = false;
        }
        Message::ToggleReplace => {
            if !app.find_open {
                // Ctrl+H with the find bar closed opens BOTH bars
                // (and focuses the replace input).
                app.tree_focused = false;
                app.find_open = true;
                app.replace_open = true;
                app.find_index = 0;
                recompute_find_matches(app);
                jump_to_match(app);
                task = iced::widget::operation::focus(REPLACE_ID);
            } else {
                app.replace_open = !app.replace_open;
                if app.replace_open {
                    app.tree_focused = false;
                    task = iced::widget::operation::focus(REPLACE_ID);
                }
            }
        }
        Message::ReplaceChanged(query) => {
            app.replace_query = query;
        }
        Message::ReplaceCurrent => {
            if app.find_open {
                if let Some(m) = app.find_matches.get(app.find_index).copied() {
                    paste_over_match(app, m);
                    app.dirty = true;
                    app.last_edit = Some(Instant::now());
                    // Recomputes preview/headings + find matches
                    // (index clamped by apply_find_matches).
                    refresh_derived(app);
                    app.status = "Replaced 1 occurrence".to_string();
                    // Cursor to the next match (the clamped index
                    // now points at the match after the replaced
                    // one; jump no-ops when none remain).
                    jump_to_match(app);
                }
            }
        }
        Message::ReplaceAll => {
            if app.find_open && !app.find_matches.is_empty() {
                let targets = app.find_matches.clone();
                let count = targets.len();
                // Right-to-left on the live buffer: edits at later
                // positions cannot shift earlier match positions.
                // Each Paste is its own undo step (see plan doc).
                for m in targets.iter().rev() {
                    paste_over_match(app, *m);
                }
                app.dirty = true;
                app.last_edit = Some(Instant::now());
                refresh_derived(app);
                app.find_index = 0;
                app.status = if count == 1 {
                    "Replaced 1 occurrence".to_string()
                } else {
                    format!("Replaced {count} occurrences")
                };
            }
        }
        Message::SearchChanged(query) => {
            app.tree_focused = false;
            app.tag_filter = None;
            app.search_query = query;
            app.search_focused = true;
            rebuild_search(app);
        }
        Message::MoveSearchUp => {
            // While the command palette is open, arrows drive it instead
            // (subscription cannot gate on app state; see subscription()).
            if app.palette_open {
                let count = app.palette_results.len();
                app.command_palette.move_up(count);
            } else if arrows_active(app.search_focused, !app.search_query.is_empty()) {
                let count = app.search_results.len();
                app.palette.move_up(count);
            } else if tree_keys_active(app) {
                // Tree keyboard navigation (wave4): the subscription
                // emits MoveSearchUp/Down unconditionally for Up/Down;
                // when the palette/switcher are not active but the tree
                // is focused, the same keys browse the tree instead (the
                // original tree-keyboard patch left Up/Down unwired).
                apply_tree_move(app, -1);
            } else {
                // The tracked flag may be stale after a mouse click into
                // the search field (iced 0.14 emits no focus event): ask
                // the widget itself, then apply the pending move iff it
                // is actually focused (see SearchArrowQueried arm).
                task = iced::widget::operation::is_focused(SEARCH_ID)
                    .map(|focused| Message::SearchArrowQueried { focused, up: true });
            }
        }
        Message::MoveSearchDown => {
            if app.palette_open {
                let count = app.palette_results.len();
                app.command_palette.move_down(count);
            } else if arrows_active(app.search_focused, !app.search_query.is_empty()) {
                let count = app.search_results.len();
                app.palette.move_down(count);
            } else if tree_keys_active(app) {
                // See MoveSearchUp: tree-focused Up/Down browses the tree.
                apply_tree_move(app, 1);
            } else {
                task = iced::widget::operation::is_focused(SEARCH_ID)
                    .map(|focused| Message::SearchArrowQueried { focused, up: false });
            }
        }
        Message::SearchFocusQueried(focused) => {
            // Clear-only on this periodic path: a manual clear (open via
            // Enter, Escape) must stick even though the widget may still
            // be focused after Enter-open. Setting the flag true is
            // reserved for the inference points (typing, Ctrl+O) and the
            // on-demand arrow query below.
            if !focused {
                reconcile_focus(&mut app.search_focused, false);
            }
        }
        Message::SearchArrowQueried { focused, up } => {
            reconcile_focus(&mut app.search_focused, focused);
            if arrows_active(app.search_focused, !app.search_query.is_empty()) {
                let count = app.search_results.len();
                if up {
                    app.palette.move_up(count);
                } else {
                    app.palette.move_down(count);
                }
            }
        }
        Message::OpenSearchSelected => {
            app.tree_focused = false;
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
                    .or_else(|| app.search_results.first())
                    .cloned();
                match picked {
                    Some(DropdownItem::Note(id)) => {
                        if open_note(app, &id) {
                            clear_search(app);
                        }
                    }
                    // Enter on a Hit row opens the note and jumps to the
                    // hit line (same path as clicking the row).
                    Some(DropdownItem::Hit(hit)) => {
                        let _ = open_hit(app, &hit);
                    }
                    None => {}
                }
            }
        }
        Message::ClearSearch => {
            // Escape precedence (subscription maps Escape here
            // unconditionally; gating lives in update): shortcuts
            // overlay (prelude above) > command palette > settings
            // overlay > goto bar > replace row > find bar > zen (only
            // when the quick search is NOT active) > context menu >
            // search.
            let search_active = app.search_focused && !app.search_query.is_empty();
            if app.palette_open {
                // Esc: an open command palette closes first (it is the
                // topmost overlay below the shortcuts panel); otherwise
                // the precedence below is unchanged.
                close_palette(app);
                app.tree_focused = false;
            } else if app.show_settings {
                app.show_settings = false;
            } else if app.goto_open {
                app.goto_open = false;
                app.tree_focused = false;
                task = iced::widget::operation::focus(EDITOR_ID);
            } else if app.replace_open {
                // An open replace row consumes the first Escape
                // (the find bar stays open underneath it).
                app.replace_open = false;
                app.tree_focused = false;
            } else if app.find_open {
                // An open find bar consumes the first Escape; only
                // then does Escape clear the switcher.
                app.find_open = false;
                app.find_matches.clear();
                app.find_index = 0;
                app.tree_focused = false;
            } else if app.zen && !search_active {
                app.zen = false;
            } else if app.context_menu.is_some() {
                app.context_menu = None;
            } else if app.search_focused || !app.search_query.is_empty() {
                app.tree_focused = false;
                clear_search(app);
                // Escape while searching: hand keyboard focus back to the
                // editor so typing continues in the note (A11Y.md R5).
                task = iced::widget::operation::focus(EDITOR_ID);
            }
        }
        Message::TogglePalette => {
            if app.palette_open {
                close_palette(app);
            } else {
                app.tree_focused = false;
                app.palette_open = true;
                rebuild_palette_results(app);
                task = iced::widget::operation::focus(PALETTE_ID);
            }
        }
        Message::PaletteQuery(query) => {
            if app.palette_open {
                app.palette_query = query;
                rebuild_palette_results(app);
            }
        }
        Message::PaletteRun(clicked) => {
            let picked = clicked.unwrap_or_else(|| app.command_palette.selected());
            let Some(id) = app
                .palette_results
                .get(picked)
                .map(|scored| scored.item.id.clone())
            else {
                close_palette(app);
                return task;
            };
            close_palette(app);
            // Dispatch depth is 1: every command maps to a leaf handler
            // (none re-opens the palette), so recursing into update()
            // reuses those handlers and their returned Tasks verbatim.
            return match command_message(&id) {
                Some(command) => update(app, command),
                None => Task::none(),
            };
        }
        Message::OpenPreviewLink(target) => {
            app.tree_focused = false;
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
            // Non-tree open (backlinks/outgoing/search rows): reveal the
            // file in the tree via open_note, but do not focus the tree.
            app.tree_focused = false;
            if open_note(app, &id) {
                clear_search(app);
            }
        }
        Message::OpenTreeFile(id) => {
            app.tree_focused = true;
            app.tree_selected = Some(RowId::File(id.clone()));
            if open_note(app, &id) {
                clear_search(app);
                app.tree_focused = true;
            }
        }
        Message::OpenHit(hit) => {
            app.tree_focused = false;
            let _ = open_hit(app, &hit);
        }
        Message::ToggleFolder(path) => {
            app.tree_focused = true;
            app.tree_selected = Some(RowId::Folder(path.clone()));
            if !app.collapsed.remove(&path) {
                app.collapsed.insert(path);
            }
            normalize_selection(app);
            // Tiny best-effort write per click; keeps the collapsed set
            // restorable exactly as left.
            persist_session(app);
        }
        Message::TreeFilterChanged(query) => {
            app.tree_filter = query;
            // Stack handshake (deviates from TREE_FILTER.md's documented
            // `tree_focused = true`): typing in a text input must not
            // leave tree keys live — Left/Right/Home/End would move the
            // filter caret AND the tree selection (caret moves emit no
            // TreeFilterChanged, so unlike the editor race this would
            // not self-clear). Mirror SearchChanged instead: editing
            // text releases tree (and switcher) focus; clicking a
            // filtered row (OpenTreeFile/ToggleFolder) re-focuses the
            // tree, and navigation then follows the filtered rows.
            app.tree_focused = false;
            app.search_focused = false;
        }
        Message::TreeMove(delta) => {
            if tree_keys_active(app) {
                apply_tree_move(app, delta);
            }
        }
        Message::TreeRight => {
            if tree_keys_active(app) {
                tree_right(app);
            }
        }
        Message::TreeLeft => {
            if tree_keys_active(app) {
                tree_left(app);
            }
        }
        Message::TreeActivate => {
            if tree_keys_active(app) {
                tree_activate(app);
            }
        }
        Message::OpenTag(tag) => {
            app.tree_focused = false;
            app.tag_filter = Some(tag.clone());
            app.search_query = tag;
            app.search_focused = true;
            rebuild_search(app);
        }
        Message::BacklinkFilterChanged(query) => {
            app.backlink_filter = query;
        }
        Message::CycleBacklinkSort => {
            app.backlink_sort = app.backlink_sort.next();
        }
        Message::OutgoingFilterChanged(query) => {
            app.outgoing_filter = query;
        }
        Message::ActivateTab(idx) => {
            activate_tab(app, idx);
        }
        Message::CloseTab(idx) => {
            close_tab(app, idx);
        }
        Message::CloseActiveTab => {
            if app.current_id.is_some() {
                let idx = app.active_tab;
                close_tab(app, idx);
            }
        }
        Message::NextTab => {
            if let Some(idx) = activate_next(app.tab_ids.len(), app.active_tab) {
                activate_tab(app, idx);
            }
        }
        Message::PrevTab => {
            if let Some(idx) = activate_prev(app.tab_ids.len(), app.active_tab) {
                activate_tab(app, idx);
            }
        }
        Message::JumpToHeading(line_no) => {
            app.tree_focused = false;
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
        Message::ToggleTagsExpanded => {
            app.tags_expanded = !app.tags_expanded;
        }
        Message::CreateNote => {
            app.tree_focused = false;
            // Debounce rapid repeats: ignore silently within
            // CREATE_DEBOUNCE of the last accepted create (status and
            // the returned task -- none -- are unchanged).
            let now = Instant::now();
            if create_allowed(app.last_create_at, now) {
                app.last_create_at = Some(now);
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
        }
        Message::OpenToday => {
            // Search gating lives here, not in the subscription closure
            // (which must stay non-capturing — see `subscription`): the
            // Ctrl+Shift+D hotkey must not yank the user out of an active
            // search, mirroring MoveSearchUp/Down gating in update. The
            // sidebar button shares this message, so it is gated too while
            // search is active (status line explains; Esc clears search).
            // Calendar day clicks (`OpenDate`) are deliberate mouse
            // navigation like `OpenFile`, so they are not gated here.
            if app.search_focused {
                app.status = "finish search first (Esc) to open today's note".to_string();
            } else {
                app.tree_focused = false;
                let id = today_id();
                open_or_create_daily(app, &id);
            }
        }
        Message::OpenDate(id) => {
            app.tree_focused = false;
            if daily_date_of(&id).is_none() {
                app.status = format!("not a daily-note date: {id}");
            } else {
                open_or_create_daily(app, &id);
            }
        }
        Message::CalPrevMonth => {
            let (year, month) = prev_month(app.cal_year, app.cal_month);
            app.cal_year = year;
            app.cal_month = month;
        }
        Message::CalNextMonth => {
            let (year, month) = next_month(app.cal_year, app.cal_month);
            app.cal_year = year;
            app.cal_month = month;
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
                        // Keep the keyboard selection on the renamed file
                        // (it would otherwise point at the stale old id).
                        if app.tree_selected == Some(RowId::File(old.clone())) {
                            app.tree_selected = Some(RowId::File(new_id.clone()));
                        }
                        // Tabs stage-1: retarget the tab id (and any
                        // stash key, defensively — the active tab has
                        // none) so the tab list follows the rename.
                        // Stashes of OTHER tabs may now be stale via
                        // the link-rewrite loop above; activation
                        // validates against disk and discards them.
                        if let Some(pos) =
                            app.tab_ids.iter().position(|t| t.as_str() == old.as_str())
                        {
                            app.tab_ids[pos] = new_id.clone();
                        }
                        if let Some(mut state) = app.tab_stashes.remove(&old) {
                            state.retarget(new_id.clone());
                            app.tab_stashes.insert(new_id.clone(), state);
                        }
                        app.current_id = Some(new_id.clone());
                        app.backlink_filter.clear(); // current note changed (renamed)
                        app.outgoing_filter.clear(); // current note changed (renamed)
                        if let Ok(text) = vault.load(&new_id) {
                            app.content = text_editor::Content::with_text(&text);
                            app.last_saved_text = text;
                            app.dirty = false;
                            app.external_changed = false;
                            refresh_derived(app);
                        }
                        rebuild_search(app);
                        app.status = format!("renamed {old} -> {new_id}");
                        // The center id changed: recenter a Local graph
                        // now if it is on screen (reindex already set
                        // graph_dirty for the Global rebuild path).
                        if app.graph_scope == GraphScope::Local && app.center == CenterMode::Graph {
                            build_graph(app);
                            app.status = format!("renamed {old} -> {new_id}");
                        }
                        persist_session(app);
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
                        normalize_selection(app);
                        // Tabs stage-1: drop the deleted id (+stash);
                        // the neighbour to activate is captured BEFORE
                        // removal (it slides into the closed index, or
                        // is the previous tab when closing the last).
                        let mut neighbour_id: Option<String> = None;
                        if let Some(cidx) =
                            app.tab_ids.iter().position(|t| t.as_str() == id.as_str())
                        {
                            if let Some(nidx) = tab_index_after_close(
                                app.tab_ids.len(),
                                cidx,
                                app.active_tab,
                            ) {
                                let src = if nidx >= cidx { nidx + 1 } else { nidx };
                                neighbour_id = app.tab_ids.get(src).cloned();
                            }
                            app.tab_ids.remove(cidx);
                        }
                        app.tab_stashes.remove(&id);
                        app.current_id = None;
                        app.backlink_filter.clear(); // current note changed (deleted)
                        app.outgoing_filter.clear(); // current note changed (deleted)
                        app.content = text_editor::Content::new();
                        app.dirty = false;
                        app.last_edit = None;
                        app.last_saved_text.clear();
                        app.external_changed = false;
                        app.preview_blocks.clear();
                        app.current_headings.clear();
                        app.current_heading_infos.clear();
                        app.current_unlinked.clear();
                        app.unlinked_for = None;
                        if let Some(nid) = neighbour_id {
                            // Current cleared above: nothing is stashed
                            // for the deleted id; loads the neighbour.
                            let _ = open_note(app, &nid);
                        }
                        refresh_derived(app);
                        rebuild_search(app);
                        // No current note anymore: a Local graph would
                        // fall back to Global on rebuild — do it now if
                        // the graph is on screen instead of leaving the
                        // deleted note's neighborhood stale.
                        if app.center == CenterMode::Graph {
                            build_graph(app);
                        }
                        app.status = format!("moved to trash: {id}");
                        persist_session(app);
                    }
                    Err(e) => {
                        logging::log_line(&format!("delete failed id={id}: {e}"));
                        app.status = format!("delete failed: {e}");
                    }
                }
            }
        }
        Message::RestoreTrash(id) => {
            // Save-first guard mirrors open_note's switch logic:
            // restoring opens the note, so a failed save aborts it
            // (save_current has already set the status line).
            if app.dirty && !save_current(app) {
                // Aborted.
            } else if let Some(vault) = app.vault.clone() {
                match vault.restore(&id) {
                    Ok(restored) => {
                        reindex(app);
                        if open_note(app, &restored) {
                            clear_search(app);
                            app.status = format!("restored: {restored}");
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                        app.status = format!("cannot restore: {id} already exists");
                    }
                    Err(e) => {
                        logging::log_line(&format!("restore failed id={id}: {e}"));
                        app.status = format!("restore failed: {e}");
                    }
                }
            }
        }
        Message::EraseTrash(id) => {
            // MVP: no confirmation dialog — Erase is immediate (the row
            // is in the Trash panel, not the file tree, by design).
            if app.current_id.as_deref() == Some(id.as_str()) {
                app.status = format!("cannot erase open note: {id}");
            } else if let Some(vault) = app.vault.clone() {
                match vault.erase(&id) {
                    Ok(()) => {
                        refresh_trash(app);
                        app.status = format!("erased: {id}");
                    }
                    Err(e) => {
                        logging::log_line(&format!("erase failed id={id}: {e}"));
                        refresh_trash(app);
                        app.status = format!("erase failed: {e}");
                    }
                }
            }
        }
        Message::EditorAction(action) => {
            // Editor interaction implies the editor (not the search field)
            // holds focus: clear the tracked search flag. Scroll is exempt
            // (wheel-over-editor does not move keyboard focus). This is the
            // blur inference for click-into-editor, since iced 0.14
            // TextInput offers no focus/blur callbacks.
            if !matches!(action, text_editor::Action::Scroll { .. }) {
                app.search_focused = false;
                // Same inference for the tree (focus-tracking pattern):
                // any non-Scroll editor activity releases tree focus.
                // Before the no-current guard, so clicking the empty
                // editor also clears.
                app.tree_focused = false;
            }
            // No-current trap guard: with no note open, edit actions
            // are ignored entirely so dirty can never get stuck set
            // with nothing to save (which would block every switch).
            // Record click-ness before `perform` consumes the action:
            // after performing a Click the editor's own hit-test has
            // placed the cursor on the clicked glyph, so a Ctrl+click
            // can reuse `open_link_at_cursor` with no coordinate math.
            // A fresh Click also clears the drag latch left by a
            // previous Ctrl+click navigation (a new press owns the
            // next drag sequence).
            let is_click = matches!(action, text_editor::Action::Click(_));
            let is_drag = matches!(action, text_editor::Action::Drag(_));
            if is_click {
                app.suppress_next_editor_drag = false;
            }
            if is_drag && app.suppress_next_editor_drag {
                // Swallow: this Drag belongs to the press that just
                // navigated away via Ctrl+click; performing it would
                // move the cursor in the newly opened note.
            } else if app.current_id.is_some() {
                // Perf (PERF.md finding (c)): cursor moves, clicks,
                // drags and scrolls arrive here too and cannot change
                // the text, so only edit actions pay for the
                // before-clone; the after-clone/compare still guards
                // edit actions so no-op edits stay clean (see
                // `action_may_change_text`).
                let before = if action_may_change_text(&action) {
                    Some(app.content.text())
                } else {
                    None
                };
                // List continuation intercepts Enter BEFORE perform (the
                // app applies actions itself, so substitution is clean):
                // empty item -> exit list (select marker range, Paste(""));
                // end of list item -> single Paste("\n" + prefix);
                // anything else -> the action as-is. All three flow through
                // the same dirty/last_edit marking below. Undo: each path
                // is one undoable edit (selection moves are not edits).
                if let Some((line_no, indent_len, marker_end)) = empty_item_exit(app, &action) {
                    app.content.move_to(text_editor::Cursor {
                        position: text_editor::Position {
                            line: line_no,
                            column: indent_len,
                        },
                        selection: Some(text_editor::Position {
                            line: line_no,
                            column: marker_end,
                        }),
                    });
                    app.content
                        .perform(text_editor::Action::Edit(text_editor::Edit::Paste(
                            Arc::new(String::new()),
                        )));
                } else if let Some(sub) = enter_continuation_action(app, &action) {
                    app.content.perform(sub);
                } else {
                    app.content.perform(action);
                }
                let changed = before
                    .as_ref()
                    .is_some_and(|before| app.content.text() != *before);
                if changed {
                    app.dirty = true;
                    app.last_edit = Some(Instant::now());
                    refresh_derived(app);
                }
                // Ctrl+click: `perform` above already hit-tested the
                // press and parked the cursor on the clicked glyph, so
                // the shared at-cursor opener needs no (x, y) mapping.
                // Plain clicks skip this entirely (caret placement only;
                // selection/cursor behaviour unchanged). Only a
                // successful navigation latches drag suppression.
                if ctrl_click_should_open(app.ctrl_down, is_click)
                    && open_link_at_cursor(app)
                {
                    app.suppress_next_editor_drag = true;
                }
            }
        }
        Message::ToggleGoto => {
            if app.goto_open {
                app.goto_open = false;
            } else if !app.search_focused {
                // Don't steal the keyboard from the quick switcher while
                // it is focused; once open, Ctrl+G toggles closed (above).
                app.tree_focused = false;
                app.goto_open = true;
                app.goto_query = goto_prefill(app.content.cursor().position.line);
                task = iced::widget::operation::focus(GOTO_ID);
            }
        }
        Message::GotoChanged(query) => {
            app.goto_query = query;
        }
        Message::GotoSubmit => {
            let total = app.content.text().lines().count();
            match parse_goto_line(&app.goto_query, total) {
                Some(line0) => {
                    app.center = CenterMode::Editor;
                    app.content.move_to(text_editor::Cursor {
                        position: text_editor::Position {
                            line: line0,
                            column: 0,
                        },
                        selection: None,
                    });
                    app.goto_open = false;
                    app.status = format!("line {}", line0 + 1);
                    // Hand keyboard focus back to the editor (EDITOR_ID
                    // landed with the a11y wave) so typing continues at
                    // the jumped-to line.
                    task = iced::widget::operation::focus(EDITOR_ID);
                }
                None => {
                    // Keep the bar open; shared status field carries the error.
                    app.status = "invalid line number".to_string();
                }
            }
        }
        Message::OpenLinkAtCursor => {
            // The opened/not result only matters to the Ctrl+click
            // caller (drag latch); the chord ignores it.
            let _ = open_link_at_cursor(app);
        }
        Message::CtrlStateChanged(down) => app.ctrl_down = down,
        Message::EditorMouseMoved(pos) => {
            app.editor_mouse_pos = Some(pos);
        }
        Message::EditorContextMenuRequest => {
            app.tree_focused = false;
            // Right-press carries no position in iced's MouseArea, so the
            // anchor is the most recent move position inside the editor.
            // A fresh right-click while open simply re-anchors here.
            if let Some(pos) = app.editor_mouse_pos {
                app.context_menu = Some(pos);
            }
        }
        Message::ContextMenuCut => {
            app.context_menu = None;
            if app.current_id.is_some() {
                if let Some(selected) = app.content.selection().filter(|s| !s.is_empty()) {
                    task = iced::clipboard::write(selected);
                }
                // Edit::Delete removes the selection (same pairing the
                // text_editor's own Cut binding uses).
                let before = app.content.text();
                app.content.perform(text_editor::Action::Edit(
                    text_editor::Edit::Delete,
                ));
                if app.content.text() != before {
                    app.dirty = true;
                    app.last_edit = Some(Instant::now());
                    refresh_derived(app);
                }
            }
        }
        Message::ContextMenuCopy => {
            app.context_menu = None;
            if let Some(selected) = app.content.selection().filter(|s| !s.is_empty()) {
                let n = selected.chars().count();
                task = iced::clipboard::write(selected);
                app.status = format!("copied {n} chars");
            }
        }
        Message::ContextMenuPaste => {
            app.context_menu = None;
            task = iced::clipboard::read().map(Message::ClipboardText);
        }
        Message::ContextMenuSelectAll => {
            app.context_menu = None;
            if app.current_id.is_some() {
                app.content
                    .perform(text_editor::Action::SelectAll);
            }
        }
        Message::ClipboardText(text) => {
            match text {
                Some(text) if app.current_id.is_some() && app.center == CenterMode::Editor => {
                    let before = app.content.text();
                    app.content.perform(text_editor::Action::Edit(
                        text_editor::Edit::Paste(Arc::new(text.clone())),
                    ));
                    if app.content.text() != before {
                        app.dirty = true;
                        app.last_edit = Some(Instant::now());
                        refresh_derived(app);
                        app.status = format!("pasted {} chars", text.chars().count());
                    }
                }
                Some(_) => {
                    app.status = "paste cancelled: no note open in Editor".to_string();
                }
                None => {
                    app.status = "paste: clipboard has no text".to_string();
                }
            }
        }
        Message::PasteImageRequest => {
            // Gating mirrors the search-focused pattern used for search
            // keys (checked here in update, since the subscription
            // closure cannot capture app state). Ctrl+V is deliberately
            // NOT intercepted: the focused text_editor consumes it for
            // text paste (Binding::Paste + capture_event in iced_widget),
            // so the hotkey is Ctrl+Shift+V plus the pane-header button.
            if app.search_focused {
                app.status = "finish search first (Esc) to paste an image".to_string();
            } else if app.current_id.is_none() {
                app.status = "open a note first to paste an image".to_string();
            } else if app.center != CenterMode::Editor {
                app.status = "switch to Editor to paste an image".to_string();
            } else {
                app.status = "reading clipboard image…".to_string();
                task = Task::perform(
                    async move { fetch_clipboard_image() },
                    Message::ClipboardImage,
                );
            }
        }
        Message::ClipboardImage(image) => {
            // Re-check note/mode at completion (search is not re-gated:
            // the request was already gated, and this fetch was the
            // user's explicit action moments ago).
            if !paste_image_allowed(app.center, app.current_id.is_some(), false) {
                app.status = "paste image cancelled: no note open in Editor".to_string();
            } else if let Some(image) = image {
                match encode_png_rgba(image.width, image.height, &image.rgba) {
                    Some(png) => {
                        let secs = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        let want = format!("assets/paste-{}.png", timestamp_id(secs));
                        match app.vault.clone().map(|vault| vault.save_bytes_unique(&want, &png)) {
                            Some(Ok(saved_id)) => {
                                // Insert at the cursor (replaces any
                                // selection) via the editor's Paste edit,
                                // then let autosave persist the note; the
                                // attachment itself is already on disk.
                                // Bookkeeping mirrors ClipboardText above
                                // (before/after text comparison).
                                let embed = embed_wikilink(&saved_id);
                                let before = app.content.text();
                                app.content.perform(text_editor::Action::Edit(
                                    text_editor::Edit::Paste(Arc::new(embed)),
                                ));
                                if app.content.text() != before {
                                    app.dirty = true;
                                    app.last_edit = Some(Instant::now());
                                    refresh_derived(app);
                                }
                                app.status = format!("image pasted: {saved_id}");
                            }
                            Some(Err(e)) => {
                                logging::log_line(&format!("paste image save failed: {e}"));
                                app.status = format!("paste image save failed: {e}");
                            }
                            None => {
                                app.status = "paste image failed: no vault open".to_string();
                            }
                        }
                    }
                    None => {
                        app.status = "paste image failed: malformed clipboard pixel data".to_string();
                    }
                }
            } else {
                app.status = "paste image: no image on the clipboard".to_string();
            }
        }
        Message::WindowResized(size) => {
            app.window_size = Some(size);
        }
        Message::FlushSave => {
            // Window blurred (alt-tab / click-away): flush the pending
            // edit immediately instead of waiting out the 600ms
            // debounce, so closing/sleeping/switching right after
            // typing doesn't lose the tail. Same save path (and
            // failure logging/status) as the autosave tick; a no-op
            // when clean. CloseRequested never reaches update under
            // the default exit_on_close_request=true — see
            // SAVE_FLUSH.md for the vetoable-close follow-up.
            // Blur is also exactly when a Ctrl release can be missed
            // (released while unfocused), so resync the tracked
            // modifier flag here: a stuck `ctrl_down` would make the
            // next plain click open a link. The next real
            // `ModifiersChanged` re-syncs it if Ctrl is genuinely
            // still held on return.
            app.ctrl_down = false;
            if should_flush(app.dirty, app.current_id.is_some(), app.external_changed) {
                save_current(app);
            } else if app.dirty && app.current_id.is_some() && app.external_changed {
                logging::log_line("blur flush skipped: external change pending (Ctrl+S to overwrite)");
            }
        }
        Message::SaveNow => {
            // Explicit overwrite: local buffer wins over disk edits.
            if app.current_id.is_some() && (app.dirty || app.external_changed) {
                save_current(app);
            }
        }
        Message::BackupZip => {
            // Save-first guard mirrors open_note/RenameCurrent: a dirty
            // buffer must reach disk before its bytes are read back for
            // the archive; abort (status already set by save_current)
            // when that save fails.
            if app.dirty && !save_current(app) {
                // Aborted: backup would otherwise archive stale disk bytes.
            } else if let Some(vault) = app.vault.clone() {
                let vault_name = vault
                    .root()
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "vault".to_string());
                match parent_of_root(vault.root()) {
                    None => {
                        app.status = "backup failed: vault has no parent directory".to_string()
                    }
                    Some(parent) => {
                        // Collect entry bytes first; any read failure aborts
                        // the whole backup before anything is written.
                        let ids = app.files.clone();
                        let mut entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(ids.len());
                        let mut failed: Option<String> = None;
                        for id in &ids {
                            match vault.load(id) {
                                Ok(text) => entries.push((zip_entry_name(id), text.into_bytes())),
                                Err(e) => {
                                    failed = Some(format!("backup failed: {id}: {e}"));
                                    break;
                                }
                            }
                        }
                        match failed {
                            Some(status) => app.status = status,
                            None => {
                                let secs = now_unix_secs();
                                let manifest =
                                    manifest_text(&vault_name, entries.len(), secs);
                                match build_backup_zip(&manifest, &entries) {
                                    Ok(bytes) => {
                                        let stem = backup_zip_stem(&vault_name, secs);
                                        match unique_zip_path(&parent, &stem, |p| p.exists()) {
                                            Some(dest) => {
                                                let dest_name = dest
                                                    .file_name()
                                                    .map(|s| s.to_string_lossy().into_owned())
                                                    .unwrap_or_default();
                                                match std::fs::write(&dest, &bytes) {
                                                    Ok(()) => {
                                                        app.status = format!(
                                                            "backup saved: {dest_name} ({} notes)",
                                                            entries.len()
                                                        )
                                                    }
                                                    Err(e) => {
                                                        app.status = format!("backup failed: {e}")
                                                    }
                                                }
                                            }
                                            None => {
                                                app.status =
                                                    "backup failed: backup file already exists"
                                                        .to_string()
                                            }
                                        }
                                    }
                                    Err(e) => app.status = format!("backup failed: {e}"),
                                }
                            }
                        }
                    }
                }
            } else {
                app.status = "backup failed: no vault open".to_string();
            }
        }
        Message::ZoomIn => {
            // Global app-level zoom like the other Ctrl arms (ungated in
            // `update`; see `subscription`): it changes no focus and no
            // note, and Ctrl+<char> is never typed into a text field, so
            // zooming while search (or a future find input) is focused is
            // safe and useful. Status mirrors the `saved {id}` pattern.
            app.editor_font_size = zoom_in(app.editor_font_size);
            app.status = format!("editor font {}%", zoom_percent(app.editor_font_size));
        }
        Message::ZoomOut => {
            app.editor_font_size = zoom_out(app.editor_font_size);
            app.status = format!("editor font {}%", zoom_percent(app.editor_font_size));
        }
        Message::ZoomReset => {
            app.editor_font_size = zoom_reset();
            app.status = format!("editor font {}%", zoom_percent(app.editor_font_size));
        }
        Message::TakeSnapshot => {
            // Save-first: snapshot disk state must include the buffer.
            // vault.snapshot() copies synchronously in update() — the UI
            // freezes for O(vault size) I/O. Accepted MVP tradeoff (vaults
            // are .md text); a future patch can move it to a thread+poll.
            if saved_or_abort(app, "snapshot") {
                if let Some(vault) = app.vault.clone() {
                    match vault.snapshot() {
                        Ok(name) => {
                            // reindex refreshes app.snapshots (single funnel).
                            reindex(app);
                            app.status = format!("snapshot created: {name}");
                        }
                        Err(e) => {
                            logging::log_line(&format!("snapshot failed: {e}"));
                            app.status = format!("snapshot failed: {e}");
                        }
                    }
                }
            }
        }
        Message::RestoreSnapshot(name) => {
            // Ordering: (1) save-first guard makes buffer == disk,
            // (2) safety snapshot of the pre-restore state (abort if it
            // fails), (3) overlay restore, (4) reindex + reload current
            // note from disk (now clean) + rebuild search rows.
            if saved_or_abort(app, "restore") {
                if let Some(vault) = app.vault.clone() {
                    match vault.snapshot() {
                        Err(e) => {
                            logging::log_line(&format!("restore safety snapshot failed: {e}"));
                            app.status =
                                format!("restore aborted: safety snapshot failed: {e}");
                        }
                        Ok(safety) => {
                            logging::log_line(&format!(
                                "pre-restore safety snapshot {safety}"
                            ));
                            match vault.restore_snapshot(&name) {
                                Ok(count) => {
                                    reindex(app);
                                    reload_current(app);
                                    rebuild_search(app);
                                    app.status = format!("restored {name} ({count} files)");
                                }
                                Err(e) => {
                                    // A partial overlay may already have
                                    // landed; resync UI with disk either way.
                                    logging::log_line(&format!(
                                        "restore snapshot {name} failed: {e}"
                                    ));
                                    reindex(app);
                                    reload_current(app);
                                    rebuild_search(app);
                                    app.status = format!("restore failed: {e}");
                                }
                            }
                        }
                    }
                }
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
            // Periodic focus reconciliation (~500 ms via this poll): ask
            // the search widget whether it is actually focused and let
            // the answer correct the tracked flag. Task operations run
            // against the widget tree; the reply arrives as
            // SearchFocusQueried. (Only issued while a vault is open,
            // matching the PollVault subscription gate; the on-demand
            // arrow query in MoveSearchUp/Down covers the no-vault case.)
            task = iced::widget::operation::is_focused(SEARCH_ID)
                .map(Message::SearchFocusQueried);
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
                // Tabs stage-1: ids whose files vanished leave the tab
                // list (and their stashes) before the single-current
                // reconciliation below. The neighbour to activate when
                // the CURRENT tab vanished is captured pre-prune (the
                // element sliding into its index, else the previous).
                let mut vanished_current: Option<String> = None;
                let mut vanished_neighbour: Option<String> = None;
                if let Some(cur) = app.current_id.clone() {
                    if !app.files.contains(&cur) {
                        vanished_current = Some(cur.clone());
                        if let Some(cidx) =
                            app.tab_ids.iter().position(|t| t.as_str() == cur.as_str())
                        {
                            if let Some(nidx) = tab_index_after_close(
                                app.tab_ids.len(),
                                cidx,
                                app.active_tab,
                            ) {
                                let src = if nidx >= cidx { nidx + 1 } else { nidx };
                                vanished_neighbour = app.tab_ids.get(src).cloned();
                            }
                        }
                    }
                }
                let mut tidx = app.tab_ids.len();
                while tidx > 0 {
                    tidx -= 1;
                    let tid = app.tab_ids[tidx].clone();
                    if !app.files.contains(&tid) {
                        let new_active =
                            tab_index_after_close(app.tab_ids.len(), tidx, app.active_tab);
                        app.tab_ids.remove(tidx);
                        app.tab_stashes.remove(&tid);
                        app.active_tab = new_active.unwrap_or(0);
                    }
                }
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
                        app.backlink_filter.clear(); // current note changed (deleted on disk)
                        app.outgoing_filter.clear(); // current note changed (deleted on disk)
                        app.content = text_editor::Content::new();
                        app.dirty = false;
                        app.last_edit = None;
                        app.last_saved_text.clear();
                        app.external_changed = false;
                        refresh_derived(app);
                        app.status = format!("{current} was deleted on disk");
                    }
                }
                if let (Some(gone), Some(nid)) = (vanished_current, vanished_neighbour) {
                    // The current buffer was cleared above (guarded:
                    // only open when that clear actually ran); open the
                    // neighbour (its persist writes the pruned tab
                    // list). The deleted-file status wins last, as in
                    // the single-current path.
                    if app.current_id.is_none() {
                        let _ = open_note(app, &nid);
                    }
                    app.status = format!("{gone} was deleted on disk");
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
/// Ctrl+P command palette,
/// Ctrl+Shift+V paste clipboard image (Ctrl+V itself is left to the
/// editor's text paste — see PasteImageRequest handler),
/// Ctrl+G goto-line, Ctrl+Shift+G graph,
/// Ctrl+Shift+D open-or-create today's daily note (our binding; Obsidian
/// leaves its daily-note hotkey unbound by default),
/// Ctrl+Tab / Ctrl+Shift+Tab / Ctrl+W / Ctrl+1..9 tab switching,
/// Ctrl+= / Ctrl+- / Ctrl+0 editor zoom (also numpad forms via the
/// physical key code; mapping in `zoom_action_for`),
/// Ctrl+Shift+. zen toggle (ported binding — Ctrl+. is link-at-cursor;
/// see the porting note in `subscription`),
/// Ctrl+click in the editor opens the link at the clicked position
/// (modifier state tracked via `ModifiersChanged` → `CtrlStateChanged`;
/// the editor's post-`perform` cursor does the hit-testing),
/// Ctrl+, settings overlay.
/// Also tracks window resizes (context-menu clamping) from startup.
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
            // Mouse events carry no modifiers in iced 0.14, so the
            // physical Ctrl state for Ctrl+click is tracked here and
            // read by the EditorAction arm. (Blur resync: `FlushSave`.)
            keyboard::Event::ModifiersChanged(modifiers) => {
                Some(Message::CtrlStateChanged(modifiers.control()))
            }
            keyboard::Event::KeyPressed {
                key,
                physical_key,
                modifiers,
                repeat: false,
                ..
            } => {
                if modifiers.control() {
                    if let Key::Named(Named::Tab) = key.as_ref() {
                        return Some(if modifiers.shift() {
                            Message::PrevTab
                        } else {
                            Message::NextTab
                        });
                    }
                    // Ctrl+/ arrives as the locale character "/" (or "?"
                    // with Shift held); iced 0.14 has no Named::Slash.
                    if let Key::Character(c) = key.as_ref() {
                        if c == "/" || c == "?" {
                            return Some(Message::ToggleShortcuts);
                        }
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
                        if c.eq_ignore_ascii_case("f") && !modifiers.shift() {
                            return Some(Message::ToggleFind);
                        }
                        if c.eq_ignore_ascii_case("p") && !modifiers.shift() {
                            return Some(Message::TogglePalette);
                        }
                        if c.eq_ignore_ascii_case("n") && !modifiers.shift() {
                            return Some(Message::CreateNote);
                        }
                        // Ctrl+G chord split (see goto_graph_chord): the
                        // shift variant is decided FIRST (inside the
                        // helper) so plain Ctrl+G cannot swallow it.
                        // Plain Ctrl+G = goto-line bar (editor convention;
                        // deliberately not Ctrl+Enter — the editor inserts
                        // a newline on any Enter chord). Ctrl+Shift+G =
                        // graph (a11y wave's ShowGraph chord, moved to the
                        // shift variant so both remain keyboard-reachable;
                        // the header Graph button is unchanged). To swap
                        // the assignment, flip the shift condition inside
                        // goto_graph_chord — one place. Letters arrive as
                        // Character, never Named.
                        if let Some(chord) =
                            goto_graph_chord(modifiers.shift(), c.eq_ignore_ascii_case("g"))
                        {
                            return Some(match chord {
                                GotoGraphChord::Graph => Message::ShowGraph,
                                GotoGraphChord::Goto => Message::ToggleGoto,
                            });
                        }
                        if c.eq_ignore_ascii_case("s") && !modifiers.shift() {
                            return Some(Message::SaveNow);
                        }
                        if c.eq_ignore_ascii_case(",") && !modifiers.shift() {
                            return Some(Message::ToggleSettings);
                        }
                        if c.eq_ignore_ascii_case("h") && !modifiers.shift() {
                            return Some(Message::ToggleReplace);
                        }
                        if c.eq_ignore_ascii_case("v") && modifiers.shift() {
                            return Some(Message::PasteImageRequest);
                        }
                        if c.eq_ignore_ascii_case("d") && modifiers.shift() {
                            return Some(Message::OpenToday);
                        }
                        if c.eq_ignore_ascii_case("w") && !modifiers.shift() {
                            return Some(Message::CloseActiveTab);
                        }
                        if !modifiers.shift() {
                            if let Some(d) = c.chars().next() {
                                if ('1'..='9').contains(&d) && c.chars().count() == 1 {
                                    return Some(Message::ActivateTab(
                                        (d as usize) - ('1' as usize),
                                    ));
                                }
                            }
                        }
                        // Ctrl+. opens the link at the editor cursor.
                        // Deliberately NOT Ctrl+Enter: the text editor's
                        // Enter binding inserts a newline for any Enter
                        // chord (subscriptions cannot block widget
                        // handling), so Ctrl+Enter would open AND insert.
                        if c == "." && !modifiers.shift() {
                            return Some(Message::OpenLinkAtCursor);
                        }
                        // Ctrl+Shift+. toggles zen (see porting note at
                        // the top of the Ctrl block): shifted period is
                        // ">" logically on US layouts, "."+Shift as the
                        // unmodified key — accept both spellings.
                        if (c == ">" || c == ".") && modifiers.shift() {
                            return Some(Message::ToggleZen);
                        }
                    }
                    // Physical-period fallback (layouts where the period
                    // key yields a different character). The original
                    // patch spelled this `Named::Period`, but iced 0.14's
                    // `Named` enum has no Period variant (Period exists
                    // only as physical `Code::Period`) — ported here to
                    // the physical code, intent unchanged.
                    if let Physical::Code(Code::Period) = physical_key {
                        if !modifiers.shift() {
                            return Some(Message::OpenLinkAtCursor);
                        }
                    }
                    // Shifted physical period: zen toggle (see note at
                    // the top of the Ctrl block).
                    if let Physical::Code(Code::Period) = physical_key {
                        if modifiers.shift() {
                            return Some(Message::ToggleZen);
                        }
                    }
                    // Editor zoom (global, ungated — same style as the
                    // Ctrl+B/E/O/S arms above; the closure cannot read
                    // app focus flags anyway, and zoom steals no focus).
                    // Character forms first (=, +, -, 0, shifted variants
                    // via `zoom_action_for`), physical-code fallback for
                    // layouts/numpad where the logical char differs or is
                    // absent (Named has no Equals/Numpad in iced 0.14, so
                    // Code is the only source for numpad +/-/0). Note the
                    // `repeat: false` pattern above: holding the chord
                    // fires once per press, like every other hotkey here.
                    let zoom_character = match key.as_ref() {
                        Key::Character(c) => Some(c),
                        _ => None,
                    };
                    let zoom_physical = match physical_key {
                        Physical::Code(Code::Equal) => ZoomPhysical::Equal,
                        Physical::Code(Code::Minus) => ZoomPhysical::Minus,
                        Physical::Code(Code::Digit0) => ZoomPhysical::Digit0,
                        Physical::Code(Code::NumpadAdd) => ZoomPhysical::NumpadAdd,
                        Physical::Code(Code::NumpadSubtract) => ZoomPhysical::NumpadSubtract,
                        Physical::Code(Code::Numpad0) => ZoomPhysical::Numpad0,
                        Physical::Code(Code::NumpadEqual) => ZoomPhysical::NumpadEqual,
                        _ => ZoomPhysical::Other,
                    };
                    if let Some(action) =
                        zoom_action_for(modifiers.control(), zoom_character, zoom_physical)
                    {
                        return Some(match action {
                            ZoomAction::In => Message::ZoomIn,
                            ZoomAction::Out => Message::ZoomOut,
                            ZoomAction::Reset => Message::ZoomReset,
                        });
                    }
                    return None;
                }
                if let Key::Named(named) = key.as_ref() {
                    // Shift+Enter = previous find match. Plain Enter is
                    // deliberately *not* handled here: the find input's
                    // `on_submit` publishes FindNext for it. Gating on
                    // find_open happens in `update` (this closure must
                    // stay non-capturing, see the NOTE above). Known
                    // caveat: iced's text_input submits on *any* Enter
                    // (incl. Shift+Enter), so a Shift+Enter with the find
                    // input focused may also publish FindNext — verify
                    // in QA; if both fire, drop `on_submit` and handle
                    // plain Enter here instead (one-line change).
                    if named == Named::Enter && modifiers.shift() {
                        return Some(Message::FindPrev);
                    }
                    // Tree keys emit unconditionally like the search arrows;
                    // `tree_keys_active` gates them in update (palette /
                    // find / replace / goto / shortcuts / settings /
                    // context / search block). Up/Down stay on MoveSearchUp/Down (palette
                    // and switcher precedence, then the tree fallback, are
                    // checked in those arms in update — see MoveSearchUp).
                    // Ctrl chords never reach here (control block above
                    // returns), so Ctrl+arrows/Home/End are unaffected.
                    return match named {
                        Named::ArrowUp => Some(Message::MoveSearchUp),
                        Named::ArrowDown => Some(Message::MoveSearchDown),
                        Named::ArrowLeft => Some(Message::TreeLeft),
                        Named::ArrowRight => Some(Message::TreeRight),
                        Named::Enter => Some(Message::TreeActivate),
                        Named::Home => Some(Message::TreeMove(i32::MIN)),
                        Named::End => Some(Message::TreeMove(i32::MAX)),
                        Named::Escape => Some(Message::ClearSearch),
                        _ => None,
                    };
                }
                None
            }
            _ => None,
        }
    })];

    subs.push(
        iced::window::resize_events().map(|(_id, size)| Message::WindowResized(size)),
    );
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
    // Blur flush: save pending edits as soon as the window loses
    // focus (see `window_flush_message`). Always-on subscription;
    // the handler no-ops when clean.
    subs.push(iced::event::listen_with(window_flush_message));
    Subscription::batch(subs)
}

// ---------------------------------------------------------------------------
// Settings persistence for the theme key, on the Stage 0 unified writer
// (block near `session_path`): `settings.txt` via `load_settings` /
// `save_settings`. The `SetThemeMode` arm loads the whole map, mutates
// `theme` only, and saves the whole file atomically — NEVER write
// `theme=` alone with `fs::write`, that would clobber every other key
// (`accent=`, `bind.*`, ...) in the file. Absent/invalid `theme` ->
// Dark (`ThemeMode::default`); unknown keys ride through untouched.
// ---------------------------------------------------------------------------

/// Persisted mode from a loaded settings map (pure form for tests).
fn theme_mode_from_settings(data: &SettingsData) -> ThemeMode {
    data.get("theme")
        .and_then(|value| ThemeMode::from_str(value))
        .unwrap_or_default()
}

fn load_theme_mode() -> ThemeMode {
    theme_mode_from_settings(&load_settings())
}

/// Recompute `storage_bytes` from a fresh vault scan. Deliberately uses
/// vault-core's `Vault::total_bytes()` rather than any app-side cached
/// byte count, so this section is correct regardless of which app patch
/// set maintains a cached total.
fn refresh_storage_bytes(app: &mut App) {
    app.storage_bytes = app.vault.clone().and_then(|vault| vault.total_bytes().ok());
}

/// Human-readable byte size: exact bytes below 1 KiB, then KB/MB with
/// one decimal (binary units). Same rules as the vault-size app patch's
/// `format_vault_size` (duplicated small on purpose; dedupe at merge if
/// both land — `1048575` therefore shows `1024.0 KB`, a documented
/// rounding quirk just under the MB boundary).
fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Settings Storage row for the vault size (`None` = not refreshed yet
/// or no vault/scan failed). The State dir row is not duplicated here:
/// the Vault section above already renders it via `state_dir_display`.
fn storage_size_line(bytes: Option<u64>) -> String {
    match bytes {
        Some(b) => format!("Vault size: {}", format_size(b)),
        None => "Vault size: unavailable".to_string(),
    }
}

/// Display string for the state dir given the settings file path
/// (settings-advanced Vault-section line; pure form for tests).
fn state_dir_display(settings_file: Option<&Path>) -> String {
    match settings_file {
        Some(path) => path
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
        None => "—".to_string(),
    }
}

pub fn theme(app: &App) -> Theme {
    theme::theme_for(app.theme_mode)
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

/// Decide chrome visibility from zen mode and the panel flags.
/// Returns `(topbar, left_sidebar, right_inspector, status_bar)` visible:
/// zen hides everything regardless of the panel flags (which are
/// preserved untouched underneath and restored on exit); otherwise the
/// topbar/status bar always show and the sidebars mirror their flags.
/// Pure; unit-tested.
fn zen_visibility(zen: bool, show_left: bool, show_right: bool) -> (bool, bool, bool, bool) {
    if zen {
        (false, false, false, false)
    } else {
        (true, show_left, show_right, true)
    }
}

pub fn view(app: &App) -> Element<'_, Message> {
    let (topbar_visible, left_visible, right_visible, status_visible) =
        zen_visibility(app.zen, app.show_left, app.show_right);

    let mut middle = row![].height(Fill).spacing(0);
    if left_visible {
        middle = middle.push(left_sidebar(app));
    }
    // In zen the center pane gets extra horizontal breathing room
    // (48px each side), whatever its mode (editor/preview/graph);
    // zen never changes the mode itself.
    let center: Element<'_, Message> = if app.zen {
        container(center_pane(app))
            .padding([0.0f32, 48.0f32])
            .width(Fill)
            .height(Fill)
            .into()
    } else {
        center_pane(app)
    };
    middle = middle.push(center);
    if right_visible {
        middle = middle.push(right_inspector(app));
    }

    let mut base_col = column![].height(Fill);
    if topbar_visible {
        base_col = base_col.push(top_bar(app));
        // Tabs row under the top bar; hidden with it in zen (chrome).
        base_col = base_col.push(tab_bar(app));
    }
    base_col = base_col.push(middle);
    if status_visible {
        base_col = base_col.push(status_bar(app));
    }
    let base = base_col;
    // Overlays stack settings first, shortcuts last (topmost of the
    // two), matching the Esc precedence in `update` (shortcuts
    // prelude > settings). The command palette wrapping below stays
    // topmost, as on this base.
    let content: Element<'_, Message> = if app.show_shortcuts && app.show_settings {
        stack![base, settings_overlay(app), shortcuts_overlay()].into()
    } else if app.show_shortcuts {
        stack![base, shortcuts_overlay()].into()
    } else if app.show_settings {
        stack![base, settings_overlay(app)].into()
    } else {
        base.into()
    };
    if app.palette_open {
        stack![content, palette_overlay(app)].into()
    } else {
        content
    }
}

/// Dimmed centered panel listing `SHORTCUTS`. Minimal local overlay
/// code (no shared palette helper exists yet — dedupe when the
/// floating palette lands). `container` has no `on_press` in iced
/// 0.14, so there is no click-outside-to-close; Esc / Ctrl+/ /
/// Close button dismiss it.
fn shortcuts_overlay() -> Element<'static, Message> {
    let mut rows =
        column![text("Keyboard shortcuts").size(16).color(TEXT_PRIMARY)].spacing(SPACE_12);
    for (key, action) in SHORTCUTS {
        rows = rows.push(
            row![
                text(*key).size(13).color(TEXT_MUTED).width(140),
                text(*action).size(13).color(TEXT_PRIMARY),
            ]
            .spacing(SPACE_12),
        );
    }
    rows = rows
        .push(text("Esc to close").size(12).color(TEXT_MUTED))
        .push(
            button(text("Close").size(13))
                .style(theme::nav_button_style(false))
                .padding([SPACE_8, SPACE_12])
                .on_press(Message::ToggleShortcuts),
        );
    let card = container(rows)
        .width(480)
        .padding(SPACE_24)
        .style(|_| theme::panel(theme::SURFACE_FLOATING));
    container(card)
        .width(Fill)
        .height(Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(|_| container::Style::default().background(Color::from_rgba8(0, 0, 0, 0.35)))
        .into()
}

fn palette_overlay(app: &App) -> Element<'_, Message> {
    let mut results = column![].spacing(SPACE_4);
    if app.palette_results.is_empty() {
        results = results.push(text("No matching commands").size(13).color(TEXT_MUTED));
    }
    for (i, scored) in app.palette_results.iter().take(SEARCH_MAX_RESULTS).enumerate() {
        let selected = i == app.command_palette.selected();
        let row = row![
            text(scored.item.title.clone()).size(13).width(Fill),
            text(scored.item.path.clone()).size(12).color(TEXT_MUTED),
        ]
        .spacing(SPACE_12);
        results = results.push(
            button(row)
                .width(Fill)
                .style(theme::nav_button_style(selected))
                .padding([SPACE_4, SPACE_8])
                .on_press(Message::PaletteRun(Some(i))),
        );
    }

    let panel = container(
        column![
            text_input("Type a command…", &app.palette_query)
                .id(PALETTE_ID)
                .on_input(Message::PaletteQuery)
                .on_submit(Message::PaletteRun(None))
                .style(theme::search_style)
                .padding([SPACE_8, SPACE_12])
                .width(Fill),
            results,
        ]
        .spacing(SPACE_8)
        .padding(SPACE_12),
    )
    .width(620.0)
    .style(|_| {
        container::Style::default()
            .background(Background::Color(SURFACE_FLOATING))
            .border(Border {
                color: BORDER,
                width: 1.0,
                radius: iced::border::radius(RADIUS_MD),
            })
            .shadow(iced::Shadow {
                color: Color::from_rgba8(0, 0, 0, 0.45),
                offset: iced::Vector::new(0.0, 12.0),
                blur_radius: 32.0,
            })
    });

    // Dim layer. No click-outside handler: iced 0.14 `container` has no
    // on_press (verified against docs.rs method list), so closing is
    // Esc / Ctrl+P / Enter / row-click for now (see PALETTE.md).
    container(column![panel].padding([80.0, 0.0]).align_x(Alignment::Center))
        .width(Fill)
        .height(Fill)
        .style(|_| {
            container::Style::default()
                .background(Background::Color(Color::from_rgba8(0, 0, 0, 0.45)))
        })
        .into()
}

/// Text with the UI font pinned. (main.rs also registers it as the
/// default font; pinning per-widget keeps these surfaces correct
/// even if that registration moves. Editor font is untouched.)
fn ui_text<'a>(content: impl Into<String>) -> iced::widget::Text<'a> {
    text(content.into()).font(theme::ui_font())
}

/// A 16px icon. Tint via the svg Style color filter: the source SVGs
/// use stroke="currentColor" and iced's wgpu svg renderer overrides
/// the rasterised RGB with this color wherever alpha > 0.
fn icon(bytes: &'static [u8], color: Color) -> svg::Svg<'static> {
    svg::Svg::new(svg::Handle::from_memory(bytes))
        .width(16)
        .height(16)
        .style(move |_, _| svg::Style { color: Some(color) })
}

/// Tab chips row directly under the top bar (stage-1 tabs): one chip
/// per open tab in `tab_ids` order (stem label, "●" on the active chip
/// while dirty — background tabs hold no live buffer in this stage, so
/// only the active tab can be dirty), the active chip highlighted, and
/// a "+" button reusing the CreateNote flow. Always rendered with the
/// top bar (zero tabs = just "+"). The × closes that tab without
/// switching to it first.
fn tab_bar(app: &App) -> Element<'_, Message> {
    let mut bar = row![]
        .spacing(SPACE_4)
        .padding([SPACE_4, SPACE_12])
        .align_y(Alignment::Center);
    for (idx, id) in app.tab_ids.iter().enumerate() {
        let active = idx == app.active_tab && app.current_id.is_some();
        let stem = stats_stem(id);
        let label = if active && app.dirty {
            format!("● {stem}")
        } else {
            stem
        };
        let chip = button(text(label).size(13))
            .style(theme::nav_button_style(active))
            .padding([SPACE_4, SPACE_8])
            .on_press(Message::ActivateTab(idx));
        let close = ghost_button("×", false, Some(Message::CloseTab(idx)));
        bar = bar.push(row![chip, close].spacing(0).align_y(Alignment::Center));
    }
    bar = bar.push(ghost_button("+", false, Some(Message::CreateNote)));
    bar.into()
}

fn ghost_button<'a>(
    label: impl Into<String>,
    selected: bool,
    on_press: Option<Message>,
) -> iced::widget::Button<'a, Message> {
    button(ui_text(label).size(13))
        .style(theme::nav_button_style(selected))
        .padding([SPACE_4, SPACE_8])
        .on_press_maybe(on_press)
}

/// Like `ghost_button`, with a leading icon beside the label. An
/// empty label renders the icon alone (create-note "+" replacement).
fn icon_ghost_button<'a>(
    label: impl Into<String>,
    icon_bytes: &'static [u8],
    selected: bool,
    on_press: Option<Message>,
) -> iced::widget::Button<'a, Message> {
    let label = label.into();
    let tint = if selected { TEXT_PRIMARY } else { TEXT_MUTED };
    let mut content = row![icon(icon_bytes, tint)].align_y(Alignment::Center);
    if !label.is_empty() {
        content = content.push(ui_text(label).size(13)).spacing(SPACE_4);
    }
    button(content)
        .style(theme::nav_button_style(selected))
        .padding([SPACE_4, SPACE_8])
        .on_press_maybe(on_press)
}

/// Search focus tracking: iced 0.14 `TextInput` has no `on_focus`/
/// `on_blur` builders (verified on docs.rs — builder methods are
/// on_input/on_submit/on_paste et al. only), so `search_focused` is
/// maintained by inference (Ctrl+O, typing, editor clicks) plus
/// `operation::is_focused` query reconciliation. See the
/// SearchFocusQueried/SearchArrowQueried update arms. The search input
/// lives in the top bar, which is always rendered (sidebar toggles do
/// not unmount it), so its widget-tree focus state persists across
/// sidebar show/hide.
/// The editor right-click menu card (Cut / Copy / Paste / Select All).
/// Cut/Copy are disabled without a selection; Paste is always enabled
/// (clipboard contents are unknown until the async read returns).
fn context_menu_card(app: &App) -> Element<'_, Message> {
    let has_selection = app
        .content
        .selection()
        .map(|s| !s.is_empty())
        .unwrap_or(false);
    let (cut_enabled, copy_enabled) = context_actions_enabled(has_selection);
    let item = |label: &str, on_press: Option<Message>| {
        ghost_button(label, false, on_press).width(Fill)
    };
    container(
        column![
            item("Cut", cut_enabled.then_some(Message::ContextMenuCut)),
            item("Copy", copy_enabled.then_some(Message::ContextMenuCopy)),
            item("Paste", Some(Message::ContextMenuPaste)),
            item("Select All", Some(Message::ContextMenuSelectAll)),
        ]
        .spacing(SPACE_4)
        .width(164.0),
    )
    .padding(SPACE_8)
    .style(|_| theme::panel(theme::SURFACE_FLOATING))
    .into()
}

fn top_bar(app: &App) -> Element<'_, Message> {
    let brand = text("Rustanium").size(14).color(TEXT_PRIMARY).font(iced::Font {
        weight: iced::font::Weight::Bold,
        ..iced::Font::DEFAULT
    });
    // Leading search icon: TextInput::icon takes a font glyph (char +
    // font), not an Svg, so compose row![icon, input] instead. The
    // clear (x) button reuses the existing ClearSearch message and
    // only renders while the query is non-empty.
    let mut search_row = row![
        icon(ICON_SEARCH, TEXT_MUTED),
        text_input("Search notes…", &app.search_query)
            .id(SEARCH_ID)
            .on_input(Message::SearchChanged)
            .on_submit(Message::OpenSearchSelected)
            .style(theme::search_style)
            .font(theme::ui_font())
            .padding([SPACE_8, SPACE_12])
            .width(Fill),
    ]
    .align_y(Alignment::Center)
    .spacing(SPACE_4);
    if !app.search_query.is_empty() {
        search_row = search_row.push(
            button(icon(ICON_X, TEXT_MUTED))
                .style(theme::nav_button_style(false))
                .padding([SPACE_4, SPACE_4])
                .on_press(Message::ClearSearch),
        );
    }
    container(
        row![
            icon_ghost_button(
            "Files",
            ICON_PANEL_LEFT,
            app.show_left,
            Some(Message::ToggleLeft)
        ),
        brand,
        search_row,
        icon_ghost_button(
            "Inspector",
            ICON_PANEL_RIGHT,
            app.show_right,
            Some(Message::ToggleRight)
        ),
        ghost_button("Settings", app.show_settings, Some(Message::ToggleSettings)),
    ]
        .align_y(Alignment::Center)
        .spacing(SPACE_16)
        .height(44)
        .padding([0.0, SPACE_16]),
    )
    .width(Fill)
    .style(|_| theme::panel(SURFACE_SIDEBAR))
    .into()
}

/// Settings overlay: dimmed full-window backdrop with a centered panel.
/// MVP text button instead of a gear icon (icon wiring is a later patch).
/// Clicking the dim outside the panel closes (mouse_area behind the
/// panel; buttons capture their own presses). Esc/Close also close.
/// Panel width is fixed 520px (small-window overflow is a known MVP
/// limit). Snapshot/Trash sub-sections are intentionally absent here:
/// their app handlers belong to the snapshot/trash-panel ports, which
/// must land first (see the wave4 settings-chain report, Skipped).
/// The theme toggle persists via the Stage 0 unified writer (see the
/// `SetThemeMode` arm); the State dir line shows the canonical
/// `settings_path()` dir.
fn settings_overlay(app: &App) -> Element<'_, Message> {
    let muted = theme::text_muted_for(app.theme_mode);
    let theme_row = |label: &str, mode: ThemeMode| {
        let selected = app.theme_mode == mode;
        let marker = if selected { "●" } else { "○" };
        ghost_button(
            format!("{marker} {label}"),
            selected,
            Some(Message::SetThemeMode(mode)),
        )
        .width(Fill)
    };
    let panel = column![
        row![
            text("Settings").size(16).width(Fill),
            ghost_button("Close", false, Some(Message::CloseSettings)),
        ]
        .align_y(Alignment::Center),
        text("Theme").size(13).color(muted),
        theme_row("Dark", ThemeMode::Dark),
        theme_row("Light", ThemeMode::Light),
        text("Vault").size(13).color(muted),
        text(app.vault_path.display().to_string())
            .size(12)
            .color(muted)
            .width(Fill),
        text(format!("{} notes", app.files.len()))
            .size(12)
            .color(muted),
        text(format!(
            "State dir: {}",
            state_dir_display(Some(&settings_path()))
        ))
        .size(12)
        .color(muted)
        .width(Fill),
        text("Storage").size(13).color(muted),
        text(storage_size_line(app.storage_bytes))
            .size(12)
            .color(muted),
        ghost_button("Refresh sizes", false, Some(Message::RefreshStorage)),
        text("Shortcuts").size(13).color(muted),
        text("Ctrl+B files sidebar · Ctrl+Shift+B inspector")
            .size(12)
            .color(muted),
        text("Ctrl+E editor/preview · Ctrl+O search · Ctrl+S save")
            .size(12)
            .color(muted),
        text("Ctrl+, settings · Esc closes settings")
            .size(12)
            .color(muted),
        text(format!(
            "Rustanium {} — local vault only, no account or sync.",
            env!("CARGO_PKG_VERSION")
        ))
        .size(12)
        .color(muted)
        .width(Fill),
        ghost_button("Close", false, Some(Message::CloseSettings)),
    ]
    .spacing(SPACE_12)
    .padding(SPACE_16);

    let dim = container(container(panel).width(520.0).style(theme::panel_themed))
        .width(Fill)
        .height(Fill)
        .center_x(Fill)
        .center_y(Fill)
        .style(|_theme: &Theme| {
            container::Style::default().background(Color::from_rgba8(0, 0, 0, 0.45))
        });
    mouse_area(dim).on_press(Message::CloseSettings).into()
}

enum TreeRow {
    Folder { path: String, depth: usize },
    File { id: String, depth: usize },
}

/// Selection identity of a tree row (the keyboard selection survives
/// re-renders and collapse changes by identity, not by index).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowId {
    Folder(String),
    File(String),
}

fn row_id(row: &TreeRow) -> RowId {
    match row {
        TreeRow::Folder { path, .. } => RowId::Folder(path.clone()),
        TreeRow::File { id, .. } => RowId::File(id.clone()),
    }
}

fn row_key(id: &RowId) -> &str {
    match id {
        RowId::Folder(path) | RowId::File(path) => path,
    }
}

/// Parent row of a tree identity: a file's parent folder, a folder's
/// parent folder; None at the top level.
fn parent_row(id: &RowId) -> Option<RowId> {
    row_key(id)
        .rfind('/')
        .map(|i| RowId::Folder(row_key(id)[..i].to_string()))
}

/// Does `id` match the tree-filter query? Trimmed, Unicode-lowercased
/// substring match on the full id path (the file stem is part of the
/// path, so one check covers both). Empty/whitespace query matches all.
fn file_matches(id: &str, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty() || id.to_lowercase().contains(&q)
}

/// Ids visible under a tree-filter query: every matching file plus its
/// ancestor folder paths (top-down, deduped, input order preserved for
/// files). Ancestors are folder pseudo-ids, not files — the renderer
/// re-derives Folder rows from the matching files (see `left_sidebar`),
/// so this list is the semantic "visible set" other consumers (e.g.
/// tree-keyboard navigation) can share. Empty query = all files.
fn filter_visible_ids(files: &[String], query: &str) -> Vec<String> {
    if query.trim().is_empty() {
        return files.to_vec();
    }
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for id in files {
        if !file_matches(id, query) {
            continue;
        }
        let segments: Vec<&str> = id.split('/').collect();
        let mut prefix = String::new();
        for segment in &segments[..segments.len().saturating_sub(1)] {
            prefix = if prefix.is_empty() {
                segment.to_string()
            } else {
                format!("{prefix}/{segment}")
            };
            if seen.insert(prefix.clone()) {
                out.push(prefix.clone());
            }
        }
        if seen.insert(id.clone()) {
            out.push(id.clone());
        }
    }
    out
}

/// Flatten sorted ids into folder/file rows honoring collapsed folders.
/// Pure extraction of the former `tree_rows` body (the single flattening
/// definition shared by rendering and, in the stacked tree-keyboard
/// commit, keyboard navigation).
fn visible_rows(files: &[String], collapsed: &HashSet<String>) -> Vec<TreeRow> {
    let mut rows: Vec<TreeRow> = Vec::new();
    let mut seen_folders: HashSet<String> = HashSet::new();
    for id in files {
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
            if collapsed.contains(&prefix) {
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

/// Is a tree-filter query active (non-empty after trim)? Shared by
/// rendering and keyboard navigation so both agree on "filtering".
fn tree_filtering(app: &App) -> bool {
    !app.tree_filter.trim().is_empty()
}

/// Rows actually displayed in the sidebar (and, stacked, the rows
/// keyboard navigation walks): with an active filter, the matching
/// files flattened with an empty collapsed set (ancestor folders
/// expand, stored `collapsed` untouched); without one, `visible_rows`
/// over all files honoring `collapsed`. Pure core of
/// `displayed_tree_rows` (factored for tests).
fn displayed_rows(
    files: &[String],
    collapsed: &HashSet<String>,
    query: &str,
) -> Vec<TreeRow> {
    if query.trim().is_empty() {
        visible_rows(files, collapsed)
    } else {
        let visible = filter_visible_ids(files, query);
        let file_set: HashSet<&str> = files.iter().map(|s| s.as_str()).collect();
        let subset: Vec<String> = visible
            .into_iter()
            .filter(|id| file_set.contains(id.as_str()))
            .collect();
        visible_rows(&subset, &HashSet::new())
    }
}

fn tree_rows(app: &App) -> Vec<TreeRow> {
    visible_rows(&app.files, &app.collapsed)
}

/// Displayed rows for an `App` (see `displayed_rows`): the historical
/// `tree_rows` wrapper when unfiltered, the pure filtered flattening
/// when a filter is active. `left_sidebar` renders through this helper
/// and keyboard navigation (`current_visible_ids`) uses it too, so
/// both always see identical rows.
fn displayed_tree_rows(app: &App) -> Vec<TreeRow> {
    if tree_filtering(app) {
        displayed_rows(&app.files, &app.collapsed, &app.tree_filter)
    } else {
        tree_rows(app)
    }
}

/// Repair a wanted selection against the currently visible rows: exact
/// match wins; otherwise the nearest visible ancestor (selected file or
/// folder inside a collapsed folder lands on that folder); otherwise the
/// last row sorting before the wanted key; otherwise the first row.
fn resolve_selection(rows: &[RowId], wanted: &RowId) -> Option<RowId> {
    if rows.contains(wanted) {
        return Some(wanted.clone());
    }
    let mut ancestor = parent_row(wanted);
    while let Some(candidate) = ancestor {
        if rows.contains(&candidate) {
            return Some(candidate);
        }
        ancestor = parent_row(&candidate);
    }
    let key = row_key(wanted);
    rows.iter()
        .filter(|r| row_key(r) < key)
        .max_by_key(|r| row_key(r))
        .cloned()
        .or_else(|| rows.first().cloned())
}

/// Move a selection by `delta` rows over the visible rows, **clamped** at
/// both ends (no wrap). A disappeared current selection is first repaired
/// via `resolve_selection`. From None: positive delta selects the first
/// row, negative the last (delta 0 counts as positive).
fn move_selection(rows: &[RowId], current: Option<&RowId>, delta: i32) -> Option<RowId> {
    if rows.is_empty() {
        return None;
    }
    let Some(current) = current else {
        return if delta < 0 {
            rows.last().cloned()
        } else {
            rows.first().cloned()
        };
    };
    let resolved = resolve_selection(rows, current)?;
    let idx = rows.iter().position(|r| r == &resolved)?;
    let target = (idx as i64 + delta as i64).clamp(0, rows.len() as i64 - 1);
    rows.get(target as usize).cloned()
}

/// Visible row identities for keyboard navigation. Stacked semantics:
/// navigation follows the **displayed** (filtered, when a tree filter
/// is active) rows — the same rows `left_sidebar` renders — so the
/// selection can never land on a row the user cannot see, and a
/// selection disappearing under a new filter is repaired against the
/// filtered rows by `resolve_selection`/`normalize_selection`.
fn current_visible_ids(app: &App) -> Vec<RowId> {
    displayed_tree_rows(app).iter().map(row_id).collect()
}

/// Pure core of `tree_keys_active` (factored for tests, like
/// `arrows_active`): tree keys are live only while the tree is the
/// inferred keyboard focus AND no other keyboard consumer is active —
/// the quick switcher (search_focused), the goto bar, the shortcuts
/// overlay, the editor context menu, zen mode (sidebar hidden), a
/// hidden left panel, or (stacked onto current main) the Ctrl+P
/// command palette, the find bar, or its replace row (Esc-ladder
/// steps above find; `replace_open` implies `find_open` today, both
/// are gated explicitly so the gate stays correct if that changes).
/// The settings overlay (Ctrl+,) is gated the same way: it is an
/// Esc-ladder consumer above find, so tree keys stay inert while it
/// is open even if the tree still holds inferred focus underneath.
#[allow(clippy::too_many_arguments)]
fn tree_keys_gate(
    tree_focused: bool,
    search_focused: bool,
    show_left: bool,
    zen: bool,
    goto_open: bool,
    show_shortcuts: bool,
    context_open: bool,
    palette_open: bool,
    replace_open: bool,
    find_open: bool,
    show_settings: bool,
) -> bool {
    tree_focused
        && !search_focused
        && show_left
        && !zen
        && !goto_open
        && !show_shortcuts
        && !context_open
        && !palette_open
        && !replace_open
        && !find_open
        && !show_settings
}

/// Gate for tree keys. Single place to extend when new overlays land
/// (they should add their `!overlay_open` here): subscription emits
/// unconditionally (existing pattern), update gates.
fn tree_keys_active(app: &App) -> bool {
    tree_keys_gate(
        app.tree_focused,
        app.search_focused,
        app.show_left,
        app.zen,
        app.goto_open,
        app.show_shortcuts,
        app.context_menu.is_some(),
        app.palette_open,
        app.replace_open,
        app.find_open,
        app.show_settings,
    )
}

/// Apply a TreeMove delta to the stored selection (caller gates).
fn apply_tree_move(app: &mut App, delta: i32) {
    let rows = current_visible_ids(app);
    if let Some(sel) = move_selection(&rows, app.tree_selected.as_ref(), delta) {
        app.tree_selected = Some(sel);
    }
}

/// Re-resolve the stored selection against current visibility (repairs
/// selections whose row disappeared, e.g. deleted/collapsed descendants).
fn normalize_selection(app: &mut App) {
    if let Some(wanted) = app.tree_selected.clone() {
        let rows = current_visible_ids(app);
        app.tree_selected = resolve_selection(&rows, &wanted);
    }
}

fn tree_right(app: &mut App) {
    let Some(sel) = app.tree_selected.clone() else {
        return;
    };
    match &sel {
        RowId::Folder(path) => {
            // While filtering, folders render expanded regardless of
            // the stored collapsed set: Right steps into the first
            // displayed child instead of first un-collapsing storage
            // (which would be a visible no-op).
            if !tree_filtering(app) && app.collapsed.contains(path) {
                app.collapsed.remove(path);
                normalize_selection(app);
            } else if let Some(row) = current_visible_ids(app)
                .windows(2)
                .find(|w| w[0] == sel && row_key(&w[1]).starts_with(&format!("{path}/")))
                .map(|w| w[1].clone())
            {
                // Open folder: step into its first visible child row.
                app.tree_selected = Some(row);
            }
        }
        RowId::File(_) => {}
    }
}

fn tree_left(app: &mut App) {
    let Some(sel) = app.tree_selected.clone() else {
        return;
    };
    match &sel {
        // While filtering the folder renders expanded, so Left steps
        // out to the parent instead of storing a collapse that would
        // not change the displayed rows.
        RowId::Folder(path) if !tree_filtering(app) && !app.collapsed.contains(path) => {
            app.collapsed.insert(path.clone());
            normalize_selection(app);
        }
        _ => {
            if let Some(parent) = parent_row(&sel) {
                app.tree_selected = Some(parent);
                normalize_selection(app);
            }
        }
    }
}

fn tree_activate(app: &mut App) {
    let Some(sel) = app.tree_selected.clone() else {
        return;
    };
    match sel {
        RowId::File(id) => {
            if open_note(app, &id) {
                clear_search(app);
                // Keyboard flow continues in the tree (editor clicks and
                // caret keys clear this via EditorAction inference).
                app.tree_focused = true;
            }
        }
        RowId::Folder(path) => {
            // While filtering the folder is already displayed expanded;
            // toggling stored collapse would be a visible no-op, so
            // Enter leaves the stored set untouched (mouse ToggleFolder
            // clicks keep their stored-toggle semantics).
            if !tree_filtering(app) && !app.collapsed.remove(&path) {
                app.collapsed.insert(path);
            }
            normalize_selection(app);
        }
    }
}

/// Calendar mini-view for the left sidebar, below the file tree:
/// month header (`<` / "December 2026" / `>`), Monday-first weekday
/// header, then the 6x7 `month_grid`. A day with a daily note gets the
/// accent-soft wash (`nav_button_style(true)` uses `ACCENT_SOFT` in
/// theme.rs); today additionally gets accent bold text. Clicking a day
/// opens-or-creates its root daily note. Cell sizing is deliberately
/// simple fixed padding — visual polish is a design-wiring follow-up.
fn calendar_view(app: &App) -> Element<'_, Message> {
    let grid = month_grid(app.cal_year, app.cal_month);
    let today = daily_date_of(&today_id());
    let mut cal = column![].spacing(SPACE_4).padding([SPACE_8, SPACE_12]);
    cal = cal.push(
        row![
            ghost_button("<", false, Some(Message::CalPrevMonth)),
            container(section_header(format!(
                "{} {}",
                month_name(app.cal_month),
                app.cal_year
            )))
            .width(Fill),
            ghost_button(">", false, Some(Message::CalNextMonth)),
        ]
        .spacing(SPACE_8)
        .align_y(Alignment::Center),
    );
    let mut weekday_row = row![].spacing(SPACE_4);
    for label in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"] {
        weekday_row = weekday_row.push(text(label).size(12).color(TEXT_MUTED).width(Fill));
    }
    cal = cal.push(weekday_row);
    for week in grid.chunks(7) {
        let mut week_row = row![].spacing(SPACE_4);
        for cell in week {
            match cell {
                None => {
                    week_row = week_row.push(text("").size(12).width(Fill));
                }
                Some(day) => {
                    let date = (app.cal_year, app.cal_month, *day);
                    let has_daily = app.daily_dates.contains(&date);
                    let is_today = today == Some(date);
                    let mut label = text(day.to_string()).size(12);
                    if is_today {
                        label = label.color(ACCENT).font(iced::Font {
                            weight: iced::font::Weight::Bold,
                            ..iced::Font::DEFAULT
                        });
                    }
                    week_row = week_row.push(
                        button(label)
                            .width(Fill)
                            .style(theme::nav_button_style(has_daily))
                            .padding([SPACE_4, SPACE_4])
                            .on_press(Message::OpenDate(format!(
                                "{:04}-{:02}-{:02}.md",
                                app.cal_year, app.cal_month, *day
                            ))),
                    );
                }
            }
        }
        cal = cal.push(week_row);
    }
    cal.into()
}

/// Sidebar TAGS section: every tag (alphabetical, per `all_tags`) with
/// its note count. Row labels mirror the right-inspector Tags rows
/// exactly — `format_tag_row` ("{tag} ({count})", bare tag, no `#`) so
/// clicks land in the existing exact-ID `tag_filter` dropdown flow via
/// the same `OpenTag(tag)` payload. Presentation differs from the
/// inspector only in layout: one line per row, hard-clipped at the row
/// edge with the tree-row pattern (`Wrapping::None` + `clip(true)`; no
/// manual char-level cut, no counter split/pinning — the count stays
/// inline in the same string). The caller hides this section entirely
/// when the vault has no tags.
fn tags_sidebar_view(app: &App) -> Element<'_, Message> {
    let (visible, hidden) = take_tag_rows(&app.all_tags_list, app.tags_expanded);
    let total = app.all_tags_list.len();
    let mut col = column![section_header("Tags")]
        .spacing(SPACE_4)
        .padding([SPACE_8, SPACE_12]);
    for (tag, count) in visible {
        // Same construction as `ghost_button` (nav style, compact
        // [SPACE_4, SPACE_8] padding kept for up-to-200-row lists),
        // plus the tree rows' one-line hard clip. Section rhythm is
        // unchanged: column spacing/padding above already match the
        // files/calendar sections in the same scroll column.
        col = col.push(
            button(
                ui_text(format_tag_row(tag, *count))
                    .size(13)
                    .width(Fill)
                    .wrapping(Wrapping::None),
            )
            .width(Fill)
            .clip(true)
            .style(theme::nav_button_style(false))
            .padding([SPACE_4, SPACE_8])
            .on_press(Message::OpenTag(tag.clone())),
        );
    }
    if app.tags_expanded && hidden > 0 {
        col = col.push(text(format!("+{hidden} more")).size(12).color(TEXT_MUTED));
    }
    if total > TAG_COLLAPSED_LIMIT {
        let label = if app.tags_expanded {
            "Show fewer".to_string()
        } else {
            format!("Show all ({total})")
        };
        col = col.push(
            ghost_button(label, false, Some(Message::ToggleTagsExpanded)).width(Fill),
        );
    }
    col.into()
}

fn left_sidebar(app: &App) -> Element<'_, Message> {
    // Tree filter: while the query is non-empty the collapsed set is
    // ignored for rendering (matches plus their ancestor folders show;
    // clearing the query restores collapsed behavior exactly — the
    // stored set is never mutated by filtering itself. Folder toggles
    // made while filtering do update `collapsed`, applied on clear).
    let filtering = tree_filtering(app);
    let rows = displayed_tree_rows(app);
    let match_count = if filtering {
        rows.iter()
            .filter(|r| matches!(r, TreeRow::File { .. }))
            .count()
    } else {
        0
    };

    // Tree row buttons below use padding [SPACE_8, SPACE_8]: one token
    // step airier vertically than the inspector note_button pattern
    // ([SPACE_4, SPACE_8], kept there for long lists). Tree, calendar
    // and tags share one Fill-height scrollable (assembled below), so
    // taller rows lengthen that scroll instead of squeezing fixed
    // sections — on short windows calendar/tags sit below the fold.
    let mut files_col = column![].spacing(SPACE_4).padding([SPACE_8, SPACE_12]);
    if filtering && match_count == 0 {
        files_col = files_col.push(text("No files match").size(13).color(TEXT_MUTED));
    }
    for row in rows {
        match row {
            TreeRow::Folder { path, depth } => {
                let chevron = if !filtering && app.collapsed.contains(&path) {
                    ICON_CHEVRON_RIGHT
                } else {
                    ICON_CHEVRON_DOWN
                };
                // Indent string unchanged; the "v"/">" characters are
                // replaced by the chevron icon.
                // One-line labels (audit L2): iced 0.14 Text has no
                // ellipsis mode, but Wrapping::None + clip(true) below
                // keeps long names on a single line, clipped at the
                // row edge -- no manual char-level cut of the string.
                let label = format!("{}{}", "  ".repeat(depth), file_label(&path));
                let selected =
                    app.tree_selected.as_ref() == Some(&RowId::Folder(path.clone()));
                files_col = files_col.push(
                    button(
                        row![
                            icon(chevron, TEXT_MUTED),
                            icon(ICON_FOLDER, TEXT_MUTED),
                            ui_text(label).size(13).width(Fill).wrapping(Wrapping::None),
                        ]
                        .align_y(Alignment::Center)
                        .spacing(SPACE_4),
                    )
                    .width(Fill)
                    .clip(true)
                    .style(theme::nav_button_style(selected))
                    .padding([SPACE_8, SPACE_8])
                    .on_press(Message::ToggleFolder(path)),
                );
            }
            TreeRow::File { id, depth } => {
                // Open-note highlight and keyboard selection share the
                // accent bar/tint below (MVP: indistinguishable, by
                // design — the theme-design row keeps its fill style
                // false and shows selection via the bar).
                let selected = app.current_id.as_deref() == Some(id.as_str())
                    || app.tree_selected.as_ref() == Some(&RowId::File(id.clone()));
                let label = format!("{}{}", "  ".repeat(depth), file_label(&id));
                let tint = if selected { TEXT_PRIMARY } else { TEXT_MUTED };
                // Selected file row only: 3px accent bar instead of
                // the full ACCENT_SOFT fill (style(false) below). The
                // bar slot is always reserved (transparent when
                // unselected) so row labels don't shift on selection.
                let bar = container("").width(3).height(Fill).style(move |_| {
                    if selected {
                        theme::selection_bar_style()
                    } else {
                        container::Style::default()
                    }
                });
                files_col = files_col.push(
                    button(
                        row![
                            bar,
                            icon(ICON_FILE_TEXT, tint),
                            ui_text(label).size(13).color(tint).width(Fill).wrapping(Wrapping::None),
                        ]
                        .align_y(Alignment::Center)
                        .spacing(SPACE_4),
                    )
                    .width(Fill)
                    .clip(true)
                    .style(theme::nav_button_style(false))
                    .padding([SPACE_8, SPACE_8])
                    .on_press(Message::OpenTreeFile(id)),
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
        // Section rhythm SPACE_8 inside the dropdown (same as the
        // inspector/home section columns); row padding stays compact
        // [SPACE_4, SPACE_8]. The spacer before "In text" below gives
        // that header a SPACE_8+SPACE_8 lead-in (stats_col pattern).
        let mut dropdown = column![section_header("Results")]
            .spacing(SPACE_8)
            .padding([0.0, SPACE_12]);
        let mut divider_shown = false;
        for (i, item) in app.search_results.iter().enumerate() {
            let selected = i == app.palette.selected();
            match item {
                DropdownItem::Note(id) => {
                    let label = file_label(id);
                    let label = if label == *id {
                        label
                    } else {
                        format!("{label} ({id})")
                    };
                    dropdown = dropdown.push(
                        button(
                            ui_text(label)
                                .size(13)
                                .width(Fill)
                                .wrapping(Wrapping::None),
                        )
                        .width(Fill)
                        .clip(true)
                        .style(theme::nav_button_style(selected))
                        .padding([SPACE_4, SPACE_8])
                        .on_press(Message::OpenFile(id.clone())),
                    );
                }
                DropdownItem::Hit(hit) => {
                    if !divider_shown {
                        // Spacer before the sub-header: lead-in is
                        // column spacing SPACE_8 + this SPACE_8 = 16,
                        // vs 8 between rows (stats_col pattern).
                        dropdown = dropdown.push(container("").height(SPACE_8));
                        dropdown = dropdown
                            .push(section_header("In text"));
                        divider_shown = true;
                    }
                    let meta = format!("{} · line {}", file_label(&hit.id), hit.line_no);
                    // Snippet is pre-bounded by switcher (trimmed line,
                    // max 160 chars). Tree-row hard-clip pattern:
                    // Wrapping::None + clip(true) keeps snippet/meta
                    // on one line, clipped at the row edge -- no
                    // manual char-level cut of either string.
                    dropdown = dropdown.push(
                        button(
                            column![
                                ui_text(hit.snippet.clone())
                                    .size(13)
                                    .width(Fill)
                                    .wrapping(Wrapping::None),
                                ui_text(meta)
                                    .size(12)
                                    .color(TEXT_MUTED)
                                    .width(Fill)
                                    .wrapping(Wrapping::None),
                            ]
                            .spacing(SPACE_4),
                        )
                        .width(Fill)
                        .clip(true)
                        .style(theme::nav_button_style(selected))
                        .padding([SPACE_4, SPACE_8])
                        .on_press(Message::OpenHit(hit.clone())),
                    );
                }
            }
        }
        parts = parts.push(dropdown);
    }

    // Tree filter input (+ clear × and match count while filtering).
    // Typing goes to this widget by focus; TreeFilterChanged releases
    // tree/switcher focus (see that arm) — clicking a filtered row
    // re-focuses the tree for keyboard navigation over these rows.
    let mut filter_row = row![
        text_input("Filter files…", &app.tree_filter)
            .style(theme::search_style)
            .padding([SPACE_4, SPACE_8])
            .width(Fill)
            .on_input(Message::TreeFilterChanged),
    ]
    .spacing(SPACE_8);
    if !app.tree_filter.is_empty() {
        filter_row = filter_row.push(ghost_button(
            "×",
            false,
            Some(Message::TreeFilterChanged(String::new())),
        ));
        filter_row = filter_row
            .push(text(format!("{match_count} matches")).size(12).color(TEXT_MUTED));
    }
    parts = parts.push(filter_row.padding([0.0, SPACE_12]));

    let has_current = app.current_id.is_some();
    // One scroll column for tree + calendar + tags (UI screenshot
    // audit L1): the scrollable is Fill (the only flexible part of
    // `parts`), its content column is Shrink so sections pack from
    // the top at natural height on tall windows and calendar/tags
    // move below the fold on short ones instead of squeezing the
    // tree. Dropdown, filter, Files header and Rename/Delete stay
    // pinned in `parts`. Tag browser hidden entirely when the vault
    // has no tags (unlike the inspector Tags placeholder): an empty
    // vault sidebar should not spend scroll length on it.
    let mut scroll_col = iced::widget::Column::new()
        .spacing(SPACE_8)
        .height(Shrink)
        .push(Element::from(files_col));
    scroll_col = scroll_col.push(calendar_view(app));
    if !app.all_tags_list.is_empty() {
        scroll_col = scroll_col.push(tags_sidebar_view(app));
    }
    parts = parts
        .push(
            row![
                section_header("Files"),
                text("").width(Fill),
                icon_ghost_button("", ICON_PLUS, false, Some(Message::CreateNote)),
                // Text-only for now; calendar.svg icon is a design-pass follow-up.
                ghost_button("Today", false, Some(Message::OpenToday)),
            ]
            .align_y(Alignment::Center)
            .spacing(SPACE_8)
            .padding([SPACE_8, SPACE_12]),
        )
        .push(
            scrollable(scroll_col)
                .height(Fill)
                .style(theme::scrollbar_style),
        );
    parts = parts.push(
            row![
                icon_ghost_button(
                    "Rename",
                    ICON_PENCIL,
                    false,
                    has_current.then_some(Message::RenameCurrent)
                ),
                icon_ghost_button(
                    "Delete",
                    ICON_TRASH,
                    false,
                    has_current.then_some(Message::DeleteCurrent)
                ),
            ]
            .spacing(SPACE_8)
            .padding([SPACE_8, SPACE_12]),
        );

    container(parts)
        .width(LEFT_WIDTH)
        .height(Fill)
        .style(theme::panel_themed)
        .into()
}

/// Dashboard row button: note stem on the left, optional muted trailing
/// text (parent path for recents, `(count)` for most-linked) on the right.
fn home_note_button<'a>(id: &str, trailing: &str) -> iced::widget::Button<'a, Message> {
    let label = row![text(stats_stem(id)).size(13).color(TEXT_PRIMARY).width(Fill)];
    let label = if trailing.is_empty() {
        label
    } else {
        label.push(text(trailing.to_string()).size(12).color(TEXT_MUTED))
    };
    button(label)
        .width(Fill)
        .style(theme::nav_button_style(false))
        .padding([SPACE_4, SPACE_8])
        .on_press(Message::OpenFile(id.to_string()))
}

/// Home dashboard shown in the center pane when no note is open
/// (`app.current_id.is_none()` — e.g. right after deleting the open
/// note; startup auto-opens the first note when the vault has one).
/// Pure view over existing state: no new App fields. Editor/preview/
/// graph bodies are untouched while a note is open.
fn home_dashboard(app: &App) -> Element<'_, Message> {
    let vault_name = app
        .vault_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "vault".to_string());

    let header = column![
        text("Home").size(SPACE_24).color(TEXT_PRIMARY),
        text(vault_name).size(13).color(TEXT_MUTED),
    ]
    .spacing(SPACE_8);
    // Section rhythm: SPACE_24 between sections, SPACE_8 inside each
    // section column below (same as the inspector body) — set here once
    // instead of overriding at the scrollable call site.
    let mut col = column![header].spacing(SPACE_24);

    // Recents (in-memory RecentNotes, most-recent first). Deleted notes
    // drop out because rows are filtered to the current scan (`files`).
    let mut recents_col = column![section_header("Recent")].spacing(SPACE_8);
    let recents: Vec<String> = recent_labels(&app.recent.list(), 5)
        .into_iter()
        .filter(|id| app.files.contains(id))
        .collect();
    if recents.is_empty() {
        recents_col = recents_col.push(text("None yet — notes you open will show up here").size(13).color(TEXT_MUTED));
    } else {
        for id in &recents {
            let parent = match id.rfind('/') {
                Some(i) => &id[..i],
                None => "",
            };
            recents_col = recents_col.push(home_note_button(id, parent));
        }
    }
    col = col.push(recents_col);

    // Most linked + orphans from the reindex-cached stats (hidden when
    // no stats are available yet).
    if let Some(s) = &app.vault_stats {
        let mut linked_col = column![section_header("Most linked")].spacing(SPACE_8);
        if s.most_linked.is_empty() {
            linked_col = linked_col.push(text("None yet — link notes together with [[…]]").size(13).color(TEXT_MUTED));
        } else {
            for (id, count) in s.most_linked.iter().take(5) {
                linked_col = linked_col.push(home_note_button(id, &format!("({count})")));
            }
        }
        col = col.push(linked_col);

        let mut orphans_col =
            column![section_header(format!("Orphans: {}", s.orphan_notes.len()))]
                .spacing(SPACE_8);
        let shown = s.orphan_notes.len().min(3);
        for id in s.orphan_notes.iter().take(3) {
            orphans_col = orphans_col.push(home_note_button(id, ""));
        }
        if let Some(more) = orphan_more_label(s.orphan_notes.len(), shown) {
            orphans_col = orphans_col.push(text(more).size(13).color(TEXT_MUTED));
        }
        col = col.push(orphans_col);
    }

    // Quick actions. "Today" dispatches Message::OpenToday from the
    // daily-note patch — that patch must be applied BEFORE this one
    // (this copy intentionally does not define the variant/handler).
    // Text button only; a calendar icon is design-wiring's separate job.
    let actions = column![
        section_header("Quick actions"),
        row![
            ghost_button("Today", false, Some(Message::OpenToday)),
            ghost_button("New note", false, Some(Message::CreateNote)),
        ]
        .spacing(SPACE_8),
        text("Ctrl+O to search — type to filter, arrows + Enter to open")
            .size(13)
            .color(TEXT_MUTED),
    ]
    .spacing(SPACE_8);
    col = col.push(actions);

    container(
        container(scrollable(col).height(Fill).style(theme::scrollbar_style))
            .padding(SPACE_24)
            .width(Fill)
            .max_width(TEXT_COLUMN_MAX_WIDTH)
            .height(Fill),
    )
    .width(Fill)
    .height(Fill)
    .align_x(Alignment::Center)
    .style(theme::panel_themed)
    .into()
}

fn center_pane(app: &App) -> Element<'_, Message> {
    pane_grid(&app.panes, |_pane, _state, _maximized| {
        let title = app
            .current_id
            .clone()
            .unwrap_or_else(|| "No note open".to_string());
        let mut buttons = row![
            icon_ghost_button(
                "Editor",
                ICON_CODE_BRACKETS,
                app.center == CenterMode::Editor,
                Some(Message::ShowEditor)
            ),
            icon_ghost_button(
                "Preview",
                ICON_EYE,
                app.center == CenterMode::Preview,
                Some(Message::TogglePreview)
            ),
            icon_ghost_button(
                "Graph",
                ICON_GRAPH,
                app.center == CenterMode::Graph,
                Some(Message::ShowGraph)
            ),
            ghost_button("Paste image", false, Some(Message::PasteImageRequest)),
        ]
        .spacing(SPACE_8);
        if app.center == CenterMode::Graph {
            // Scope toggle, visible only in Graph mode. Local is
            // disabled (on_press_maybe None) with no note to center on.
            let scope = effective_scope(app.graph_scope, app.current_id.is_some());
            // Graph-only buttons form two sub-rows (scope, then
            // export) so the modes row above keeps its SPACE_8 rhythm
            // in every mode. A SPACE_8 spacer between children of
            // `buttons` widens the inter-group gap to 8+8+8=24px (the
            // outer row's spacing on either side of the spacer) vs
            // 8px within a group — the same spacer idiom as the stats
            // column's container("").height(SPACE_8). Sub-rows use
            // align_y(Center), matching the title_bar row below, so
            // the header stays aligned as in Editor/Preview.
            let scope_buttons = row![
                icon_ghost_button(
                    "Global",
                    ICON_FOLDER,
                    scope == GraphScope::Global,
                    Some(Message::SetGraphScope(GraphScope::Global)),
                ),
                icon_ghost_button(
                    "Local",
                    ICON_FILE_TEXT,
                    scope == GraphScope::Local,
                    app.current_id
                        .is_some()
                        .then_some(Message::SetGraphScope(GraphScope::Local)),
                ),
            ]
            .spacing(SPACE_8)
            .align_y(Alignment::Center);
            // No download/export icon asset exists in assets/icons/
            // (file-text is already the Local-scope/sidebar note icon,
            // and graph would duplicate the neighbour), so text-only
            // ghost_button: it shares the neighbours'
            // theme::nav_button_style + padding. Disabled
            // (on_press_maybe None) until a graph exists.
            let enabled = graph_export_enabled(
                app.graph_data.is_some(),
                app.graph_layout.is_some(),
                !app.files.is_empty(),
            );
            let export_buttons = row![
                ghost_button(
                    "Export SVG",
                    false,
                    enabled.then_some(Message::ExportGraphSvg),
                ),
                ghost_button(
                    "Export PNG",
                    false,
                    enabled.then_some(Message::ExportGraphPng),
                ),
            ]
            .spacing(SPACE_8)
            .align_y(Alignment::Center);
            buttons = buttons
                .push(container("").width(SPACE_8))
                .push(scope_buttons)
                .push(container("").width(SPACE_8))
                .push(export_buttons);
        }
        let title_bar = pane_grid::TitleBar::new(
            row![ui_text(title).size(14).color(TEXT_PRIMARY).width(Fill), buttons]
                .spacing(SPACE_16)
                .align_y(Alignment::Center)
                .padding([SPACE_8, SPACE_24]),
        );

        // No note open (deleted current note, or an empty vault):
        // show the Home dashboard instead of an empty editor/preview.
        let body: Element<'_, Message> = if app.current_id.is_none() {
            home_dashboard(app)
        } else {
            match app.center {
            CenterMode::Graph => match (&app.graph_data, &app.graph_layout) {
                (Some(data), Some(layout)) => graph_adapter::graph_canvas(
                    data,
                    layout,
                    &app.graph_degrees,
                    app.graph_viewport,
                ),
                _ => ui_text("No graph yet — add notes and link them with [[…]]")
                    .size(14)
                    .color(TEXT_MUTED)
                    .into(),
            },
            CenterMode::Preview => {
                if app.current_id.is_none() {
                    ui_text("Open a note from Files to preview it")
                        .size(14)
                        .color(TEXT_MUTED)
                        .into()
                } else {
                    container(
                        container(
                            scrollable(preview_view_linked(
                                &app.preview_blocks,
                                Message::OpenPreviewLink,
                            ))
                            .height(Fill)
                            .style(theme::scrollbar_style),
                        )
                        .padding(SPACE_24)
                        .width(Fill)
                        .max_width(TEXT_COLUMN_MAX_WIDTH)
                        .height(Fill),
                    )
                    .width(Fill)
                    .height(Fill)
                    .align_x(Alignment::Center)
                    .style(theme::panel_themed)
                    .into()
                }
            }
            CenterMode::Editor => {
                // MouseArea wraps (never replaces) the editor: it updates
                // the child first and only sees events the editor did not
                // capture, so text selection/drag/clicks are unaffected.
                // Right-presses are ignored by the editor, so they reach
                // on_right_press here. Anchors are editor-relative.
                // (a11y .id/.style lines preserved from the landed tree.)
                let editor = mouse_area(
                    text_editor(&app.content)
                        .id(EDITOR_ID)
                        .placeholder("Start writing in markdown…")
                        .on_action(Message::EditorAction)
                        .highlight_with::<MarkdownHighlighter>(
                            MarkdownSettings {
                                query: if app.find_open && !app.find_query.is_empty() {
                                    Some(app.find_query.clone())
                                } else {
                                    None
                                },
                                unresolved: std::collections::HashSet::new(),
                                // Word-at-cursor occurrence highlight (Editor
                                // mode only — this settings site exists only in
                                // the Editor branch; Preview is unaffected).
                                // Active alongside find: the editor-preview
                                // overlay composes word hits under search hits.
                                highlight_word: cursor_highlight_word(app),
                            },
                            to_format,
                        )
                        .style(theme::editor_style)
                        .size(app.editor_font_size)
                        .height(Fill),
                )
                .on_move(|pos| Message::EditorMouseMoved(pos))
                .on_right_press(Message::EditorContextMenuRequest);
                let base: Element<'_, Message> = container(
                    container(editor)
                        .padding(SPACE_24)
                        .width(Fill)
                        .max_width(TEXT_COLUMN_MAX_WIDTH)
                        .height(Fill),
                )
                .width(Fill)
                .height(Fill)
                .align_x(Alignment::Center)
                .style(theme::panel_themed)
                .into();
                match app.context_menu {
                    Some(anchor) => {
                        // The editor-relative anchor now starts at the
                        // centered column, not the pane edge: shift it
                        // by the column offset (from the same pane-size
                        // estimate the clamp below already uses) so the
                        // menu still opens at the cursor. Zero on panes
                        // narrower than the column, i.e. unchanged there.
                        let pos = match editor_available_size(app) {
                            Some(available) => {
                                let offset_x =
                                    ((available.0 - TEXT_COLUMN_MAX_WIDTH) / 2.0).max(0.0);
                                let anchor = Point::new(anchor.x + offset_x, anchor.y);
                                clamp_position(anchor, available, CONTEXT_MENU_SIZE)
                            }
                            None => anchor,
                        };
                        stack![
                            base,
                            container(context_menu_card(app))
                                .width(Fill)
                                .height(Fill)
                                .padding([pos.y, pos.x]),
                        ]
                        .into()
                    }
                    None => base,
                }
            }
            }
        };

        let body = if app.goto_open {
            column![body, goto_bar(app)].height(Fill).into()
        } else {
            body
        };

        // Find bar: bottom row of the center pane, under whichever body
        // (editor/preview/graph, incl. goto wrap) is showing; jumps
        // switch to Editor.
        let body: Element<'_, Message> = if app.find_open {
            column![body, find_bar(app)].height(Fill).into()
        } else {
            body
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

/// Bottom-of-centre-pane goto-line bar (Ctrl+G), mirroring the find-bar
/// pattern: text input (Enter submits), Jump/Close buttons. Invalid input
/// is reported via the shared status field and the bar stays open.
fn goto_bar(app: &App) -> Element<'_, Message> {
    container(
        row![
            text("Go to line").size(13).color(TEXT_MUTED),
            text_input("Go to line…", &app.goto_query)
                .id(GOTO_ID)
                .on_input(Message::GotoChanged)
                .on_submit(Message::GotoSubmit)
                .style(theme::search_style)
                .padding([SPACE_4, SPACE_12])
                .width(Fill),
            ghost_button("Jump", false, Some(Message::GotoSubmit)),
            ghost_button("Close", false, Some(Message::ToggleGoto)),
        ]
        .align_y(Alignment::Center)
        .spacing(SPACE_12)
        .padding([SPACE_8, SPACE_12]),
    )
    .width(Fill)
    .style(|_| theme::panel(SURFACE_SIDEBAR))
    .into()
}

/// Bottom-of-centre-pane find bar (Ctrl+F), mirroring the goto bar:
/// find input (Enter submits as FindNext), match count label (or
/// "No matches"), Prev/Next/Close buttons. Enter in the input
/// submits as FindNext (`on_submit`); Shift+Enter goes to FindPrev via
/// the keyboard subscription; Escape closes via ClearSearch precedence.
/// When `replace_open` (Ctrl+H), a second row appears underneath:
/// replacement input + Replace / Replace All buttons (Enter there
/// submits ReplaceCurrent).
fn find_bar(app: &App) -> Element<'_, Message> {
    let total = app.find_matches.len();
    let label = if app.find_query.is_empty() {
        String::new()
    } else if total == 0 {
        "No matches".to_string()
    } else {
        format!("{}/{}", app.find_index + 1, total)
    };
    // Layout: rows are width(Fill) so the Fill inputs absorb pane
    // width (counter/buttons keep intrinsic size and stay inside the
    // pane on narrow windows); ghost buttons use the compact
    // [SPACE_4, SPACE_4] padding (search clear button) to pay for
    // the SPACE_12 bar inset borrowed from goto_bar.
    let main_row = row![
        text_input("Find in note…", &app.find_query)
            .id(FIND_ID)
            .on_input(Message::FindChanged)
            .on_submit(Message::FindNext)
            .style(theme::search_style)
            .padding([SPACE_4, SPACE_12])
            .width(Fill),
        text(label).size(13).color(TEXT_MUTED),
        ghost_button("Prev", false, Some(Message::FindPrev)).padding([SPACE_4, SPACE_4]),
        ghost_button("Next", false, Some(Message::FindNext)).padding([SPACE_4, SPACE_4]),
        ghost_button("Close", false, Some(Message::FindClose)).padding([SPACE_4, SPACE_4]),
    ]
    .align_y(Alignment::Center)
    .width(Fill)
    .spacing(SPACE_8);
    if app.replace_open {
        let has_match = !app.find_matches.is_empty();
        column![
            main_row,
            row![
                text_input("Replace with…", &app.replace_query)
                    .id(REPLACE_ID)
                    .on_input(Message::ReplaceChanged)
                    .on_submit(Message::ReplaceCurrent)
                    .style(theme::search_style)
                    .padding([SPACE_4, SPACE_12])
                    .width(Fill),
                ghost_button(
                    "Replace",
                    false,
                    has_match.then_some(Message::ReplaceCurrent)
                )
                .padding([SPACE_4, SPACE_4]),
                ghost_button(
                    "Replace All",
                    false,
                    has_match.then_some(Message::ReplaceAll)
                )
                .padding([SPACE_4, SPACE_4]),
            ]
            .align_y(Alignment::Center)
            .width(Fill)
            .spacing(SPACE_8),
        ]
        .width(Fill)
        .spacing(SPACE_4)
        .padding([SPACE_4, SPACE_12])
        .into()
    } else {
        main_row.padding([SPACE_4, SPACE_12]).into()
    }
}

fn section_header(title: impl Into<String>) -> Element<'static, Message> {
    ui_text(title.into().to_uppercase())
        .size(12)
        .color(TEXT_MUTED)
        .font(iced::Font {
            weight: iced::font::Weight::Bold,
            ..iced::Font::DEFAULT
        })
        .into()
}

fn note_button<'a>(id: &str, selected: bool) -> iced::widget::Button<'a, Message> {
    button(ui_text(file_label(id)).size(13).width(Fill))
        .width(Fill)
        .style(theme::nav_button_style(selected))
        .padding([SPACE_4, SPACE_8])
        .on_press(Message::OpenFile(id.to_string()))
}

/// Like `note_button`, but with a caller-provided label (stats lists
/// show the note stem plus a count). Click opens the note.
fn stats_note_button<'a>(id: &str, label: String) -> iced::widget::Button<'a, Message> {
    button(ui_text(label).size(13).width(Fill))
        .width(Fill)
        .style(theme::nav_button_style(false))
        .padding([SPACE_4, SPACE_8])
        .on_press(Message::OpenFile(id.to_string()))
}

/// (shown, hidden) split of an unlinked-mentions list under a display
/// cap: `shown` rows render, `hidden` collapse into one "+N more" row.
/// wave4-cluster6 unlinked-panel zone (own zone).
fn visible_unlinked(list: &[String], cap: usize) -> (usize, usize) {
    let shown = list.len().min(cap);
    (shown, list.len() - shown)
}

/// Shared filter+sort header row for the Backlinks and Outgoing links
/// inspector sections: section title + 120px filter input + sort-cycle
/// button (dispatches the shared `CycleBacklinkSort`).
fn filter_sort_header<'a>(
    title: &str,
    filter: &str,
    sort: BacklinkSort,
    on_input: fn(String) -> Message,
) -> Element<'a, Message> {
    row![
        section_header(title),
        text_input("Filter…", filter)
            .style(theme::search_style)
            .padding([SPACE_4, SPACE_8])
            .width(120.0)
            .on_input(on_input),
        ghost_button(backlink_sort_label(sort), false, Some(Message::CycleBacklinkSort)),
    ]
    .spacing(SPACE_8)
    .align_y(Alignment::Center)
    .into()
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

    // Backlinks are computed from the index on the fly (no stored list
    // to refresh), enriched with scan modified times, then filtered/
    // sorted purely. The filter row only renders when the unfiltered
    // list is non-empty; the sort mode persists across notes.
    let backlink_items: Vec<(String, Option<SystemTime>)> = backlinks
        .iter()
        .map(|id| (id.clone(), app.file_modified.get(id).copied()))
        .collect();
    let filtered_backlinks =
        filter_backlinks(&backlink_items, &app.backlink_filter, app.backlink_sort);

    // Outgoing links: same view-computed enrichment + shared pure
    // filter/sort (separate filter text, shared sort mode).
    let outgoing_items: Vec<(String, Option<SystemTime>)> = outgoing
        .iter()
        .map(|id| (id.clone(), app.file_modified.get(id).copied()))
        .collect();
    let filtered_outgoing =
        filter_sort_ids(&outgoing_items, &app.outgoing_filter, app.backlink_sort);

    let mut back_col = column![].spacing(SPACE_8);
    if current.is_none() {
        back_col = back_col.push(section_header("Backlinks"));
        back_col = back_col.push(ui_text("Open a note from Files to see its backlinks").size(13).color(TEXT_MUTED));
    } else if backlinks.is_empty() {
        back_col = back_col.push(section_header("Backlinks"));
        back_col = back_col.push(ui_text("None yet — link to this note from another note with [[…]]").size(13).color(TEXT_MUTED));
    } else {
        back_col = back_col.push(filter_sort_header(
            "Backlinks",
            &app.backlink_filter,
            app.backlink_sort,
            Message::BacklinkFilterChanged,
        ));
        if filtered_backlinks.is_empty() {
            back_col = back_col.push(ui_text("No matches").size(13).color(TEXT_MUTED));
        } else {
            for id in filtered_backlinks.iter().take(30) {
                back_col = back_col.push(note_button(id, false));
            }
            if filtered_backlinks.len() > 30 {
                back_col = back_col.push(
                    ui_text(format!("+{} more", filtered_backlinks.len() - 30))
                        .size(13)
                        .color(TEXT_MUTED),
                );
            }
        }
    }

    // wave4-cluster6 unlinked-panel zone (own zone): Unlinked mentions
    // (plain mentions without a link). Decision: section is HIDDEN when
    // empty to reduce inspector noise (unlike Backlinks, which always
    // renders its empty state). Rows reuse note_button/OpenFile exactly
    // like backlinks; the "+N more" row has no expand in MVP.
    let mut unlinked_col = column![section_header("Unlinked mentions")].spacing(SPACE_8);
    let (shown, hidden) = visible_unlinked(&app.current_unlinked, UNLINKED_MAX_SHOWN);
    for id in &app.current_unlinked[..shown] {
        unlinked_col = unlinked_col.push(note_button(id, false));
    }
    if hidden > 0 {
        unlinked_col =
            unlinked_col.push(ui_text(format!("+{hidden} more")).size(12).color(TEXT_MUTED));
    }

    let mut out_col = column![].spacing(SPACE_8);
    if current.is_none() {
        out_col = out_col.push(section_header("Outgoing links"));
        out_col =
            out_col.push(ui_text("Open a note from Files to see its links").size(13).color(TEXT_MUTED));
    } else if outgoing.is_empty() {
        out_col = out_col.push(section_header("Outgoing links"));
        out_col = out_col.push(ui_text("None yet — link to another note with [[…]]").size(13).color(TEXT_MUTED));
    } else {
        out_col = out_col.push(filter_sort_header(
            "Outgoing links",
            &app.outgoing_filter,
            app.backlink_sort,
            Message::OutgoingFilterChanged,
        ));
        if filtered_outgoing.is_empty() {
            out_col = out_col.push(ui_text("No matches").size(13).color(TEXT_MUTED));
        } else {
            for id in filtered_outgoing.iter().take(30) {
                out_col = out_col.push(note_button(id, false));
            }
            if filtered_outgoing.len() > 30 {
                out_col = out_col.push(
                    ui_text(format!("+{} more", filtered_outgoing.len() - 30))
                        .size(13)
                        .color(TEXT_MUTED),
                );
            }
        }
    }

    // Vault-wide unresolved dashboard (hidden when there are
    // none). Placed after Outgoing links; final inspector order
    // is settled by the integrator once the other inspector
    // section patches (stats/trash/unlinked/...) land.
    let mut unresolved_col =
        column![section_header(format!("Unresolved ({})", app.unresolved_total))]
            .spacing(SPACE_8);
    for (source, target) in app.unresolved_links.iter().take(UNRESOLVED_DISPLAY_CAP) {
        unresolved_col = unresolved_col.push(
            column![
                note_button(source, false),
                text(format!("[[{target}]]")).size(12).color(TEXT_MUTED),
            ]
            .spacing(SPACE_4),
        );
    }
    if app.unresolved_total > UNRESOLVED_DISPLAY_CAP {
        unresolved_col = unresolved_col.push(
            text(format!(
                "+{} more",
                app.unresolved_total - UNRESOLVED_DISPLAY_CAP
            ))
            .size(12)
            .color(TEXT_MUTED),
        );
    }

    let mut tags_col = column![section_header("Tags")].spacing(SPACE_8);
    let all_tags = app.index.all_tags();
    if all_tags.is_empty() {
        tags_col = tags_col.push(ui_text("None yet — add a #tag in any note").size(13).color(TEXT_MUTED));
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

    // Trash section (hidden entirely when empty — see show_trash).
    let mut trash_col = column![section_header(format!("Trash ({})", app.trash_entries.len()))]
        .spacing(SPACE_8);
    for id in &app.trash_entries {
        let (stem, parent) = trash_label(id);
        let mut labels = column![ui_text(stem).size(13).color(TEXT_PRIMARY)];
        if !parent.is_empty() {
            labels = labels.push(ui_text(parent).size(11).color(TEXT_MUTED));
        }
        trash_col = trash_col.push(
            row![
                labels.width(Fill),
                ghost_button("Restore", false, Some(Message::RestoreTrash(id.clone()))),
                ghost_button("Erase", false, Some(Message::EraseTrash(id.clone()))),
            ]
            .spacing(SPACE_4),
        );
    }

    let mut outline_col = column![section_header("Outline")].spacing(SPACE_8);
    if current.is_none() {
        outline_col =
            outline_col.push(ui_text("Open a note from Files to see its outline").size(13).color(TEXT_MUTED));
    } else if app.current_heading_infos.is_empty() {
        outline_col = outline_col.push(ui_text("None yet — start a heading with # in this note").size(13).color(TEXT_MUTED));
    } else {
        for info in &app.current_heading_infos {
            // Indent by ATX level: (level-1)*8px on top of the base
            // horizontal padding, via the button's padding.
            let indent = SPACE_8 * f32::from(info.level.saturating_sub(1));
            outline_col = outline_col.push(
                button(
                    ui_text(format!("- {}", info.title))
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

    // Properties (read-only section, from `current_parsed` retained by
    // refresh_derived). Hidden entirely when no note is open or the note
    // declares no tags/aliases/word-goal (`has_props`). Tags are the
    // parser's merged frontmatter+inline list — the parser does not
    // retain the two sources separately.
    let props_visible = current.is_some()
        && app
            .current_parsed
            .as_ref()
            .is_some_and(|p| has_props(&p.tags, &p.aliases, p.word_goal));
    let mut props_col = column![section_header("Properties")].spacing(SPACE_8);
    if props_visible {
        if let Some(parsed) = app.current_parsed.as_ref() {
            if !parsed.tags.is_empty() {
                props_col = props_col.push(ui_text("Tags").size(12).color(TEXT_MUTED));
                for tag in &parsed.tags {
                    // Dispatch convention matches the Tags section/stats
                    // rows: OpenTag with the bare tag (no '#'); the '#'
                    // here is display only.
                    props_col = props_col.push(
                        ghost_button(
                            format!("#{tag}"),
                            false,
                            Some(Message::OpenTag(tag.clone())),
                        )
                        .width(Fill),
                    );
                }
            }
            if !parsed.aliases.is_empty() {
                props_col = props_col.push(ui_text("Aliases").size(12).color(TEXT_MUTED));
                for alias in &parsed.aliases {
                    // Plain muted text by decision: an alias is neither a
                    // tag (OpenTag would wrongly apply the tag filter) nor
                    // a title (SearchChanged would yank focus to the
                    // switcher for a lookup aliases don't participate in).
                    props_col =
                        props_col.push(ui_text(alias.clone()).size(13).color(TEXT_MUTED));
                }
            }
            if let Some(line) = props_word_line(app.current_word_count, parsed.word_goal) {
                props_col = props_col.push(ui_text(line).size(13).color(TEXT_PRIMARY));
            }
            // File row: path only. NoteInfo.modified is not retained in
            // App state (reindex keeps ids only), and view() must not
            // add stat calls — mtime display is a follow-up.
            props_col = props_col.push(
                ui_text(current.clone().unwrap_or_default())
                    .size(12)
                    .color(TEXT_MUTED),
            );
        }
    }

    // Vault stats (cached at reindex time; see `vault_stats` field).
    let mut stats_col = column![section_header("Stats")].spacing(SPACE_8);
    match &app.vault_stats {
        None => {
            stats_col =
                stats_col.push(text("No stats yet — they'll appear once notes are indexed").size(13).color(TEXT_MUTED));
        }
        Some(s) if s.notes == 0 => {
            stats_col =
                stats_col.push(text("No notes yet — stats will appear once you add one").size(13).color(TEXT_MUTED));
        }
        Some(s) => {
            stats_col =
                stats_col.push(text(stats_headline(s)).size(13).color(TEXT_MUTED));
            // Spacer before each Stats sub-header: lead-in is column
            // spacing SPACE_8 + this SPACE_8 = 16, vs 8 between rows.
            stats_col = stats_col.push(container("").height(SPACE_8));
            stats_col = stats_col.push(section_header("Most linked"));
            if s.most_linked.is_empty() {
                stats_col =
                    stats_col.push(text("None yet — link notes together with [[…]]").size(13).color(TEXT_MUTED));
            } else {
                for (id, count) in s.most_linked.iter().take(5) {
                    stats_col = stats_col.push(stats_note_button(
                        id,
                        format!("{} ({count})", stats_stem(id)),
                    ));
                }
            }
            stats_col = stats_col.push(container("").height(SPACE_8));
            stats_col = stats_col.push(section_header("Top tags"));
            if s.most_tagged.is_empty() {
                stats_col =
                    stats_col.push(text("None yet — add a #tag in any note").size(13).color(TEXT_MUTED));
            } else {
                for (tag, count) in s.most_tagged.iter().take(5) {
                    stats_col = stats_col.push(
                        ghost_button(
                            format!("{tag} ({count})"),
                            false,
                            Some(Message::OpenTag(tag.clone())),
                        )
                        .width(Fill),
                    );
                }
            }
            stats_col = stats_col.push(container("").height(SPACE_8));
            stats_col =
                stats_col.push(section_header(format!("Orphans: {}", s.orphan_notes.len())));
            let shown = s.orphan_notes.len().min(3);
            for id in s.orphan_notes.iter().take(3) {
                stats_col = stats_col.push(stats_note_button(id, stats_stem(id)));
            }
            if let Some(more) = orphan_more_label(s.orphan_notes.len(), shown) {
                stats_col = stats_col.push(text(more).size(13).color(TEXT_MUTED));
            }
        }
    }

    // The scrollable fills the panel height; this column keeps its
    // natural height (Shrink, from the ui-inspector patch) so sections
    // pack from the top instead of stretching over dead space below
    // the last section (UI_AUDIT R1). Section rhythm: SPACE_24 between
    // sections vs SPACE_8 inside a section (the section columns above),
    // so section headers read as boundaries; longer lists still scroll.
    let mut body_col = iced::widget::Column::new()
        .spacing(SPACE_24)
        .padding(SPACE_12)
        .height(Shrink)
        .push(Element::from(back_col));
    // wave4-cluster6 unlinked-panel zone (own zone): hidden when empty.
    if !app.current_unlinked.is_empty() {
        body_col = body_col.push(Element::from(unlinked_col));
    }
    body_col = body_col.push(Element::from(out_col));
    if app.unresolved_total > 0 {
        body_col = body_col.push(Element::from(unresolved_col));
    }
    // Inspector order: Backlinks -> Unlinked mentions (if any) ->
    // Outgoing -> Unresolved (if any) -> Tags -> Trash (if any) ->
    // Outline -> Properties (if any) -> Stats -> Snapshots (if any).
    let mut body_col = body_col.push(Element::from(tags_col));
    // Trash section (hidden entirely when empty — see show_trash).
    if show_trash(app.trash_entries.len()) {
        body_col = body_col.push(Element::from(trash_col));
    }
    body_col = body_col.push(Element::from(outline_col));
    if props_visible {
        body_col = body_col.push(Element::from(props_col));
    }
    body_col = body_col.push(Element::from(stats_col));
    // Snapshots section is hidden entirely when there are none (chosen over
    // an empty-state line: most vaults have no snapshots yet, and the
    // inspector should not grow a permanent dead section). Newest first.
    if !app.snapshots.is_empty() {
        let mut snap_col = column![section_header(format!(
            "Snapshots ({})",
            app.snapshots.len()
        ))]
        .spacing(SPACE_8);
        for name in app.snapshots.iter().rev() {
            snap_col = snap_col.push(
                row![
                    ui_text(snapshot_label(name))
                        .size(13)
                        .color(TEXT_MUTED)
                        .width(Fill),
                    ghost_button(
                        "Restore",
                        false,
                        Some(Message::RestoreSnapshot(name.clone())),
                    ),
                ]
                .spacing(SPACE_8)
                .align_y(Alignment::Center),
            );
        }
        body_col = body_col.push(Element::from(snap_col));
    }
    let body = scrollable(body_col)
        .height(Fill)
        .style(theme::scrollbar_style);

    container(body)
        .width(RIGHT_WIDTH)
        .height(Fill)
        .style(theme::panel_themed)
        .into()
}

/// 1-based `(line, char_column)` for the status bar from a 0-based line
/// and a **byte** column (iced `Position.column` is a byte offset):
/// char column = chars before the clamped byte column + 1. The byte
/// column is clamped to the line length, then walked down to a char
/// boundary. A tab counts as ONE character (char column, not visual
/// width — same convention as most editors' column counters). Empty
/// line → column 1.
fn display_line_col(
    cursor_line0: usize,
    cursor_byte_col: usize,
    line_text: &str,
) -> (usize, usize) {
    let mut end = cursor_byte_col.min(line_text.len());
    while end > 0 && !line_text.is_char_boundary(end) {
        end -= 1;
    }
    let col1 = line_text[..end].chars().count() + 1;
    (cursor_line0 + 1, col1)
}

/// Status segment label, e.g. `"Ln 25, Col 7"` (house style matches the
/// neighbouring `"N notes"` / `"N words"` segments).
fn line_col_label(line1: usize, col1: usize) -> String {
    format!("Ln {line1}, Col {col1}")
}

/// `(chars, words)` of a selection. Words use `split_whitespace` — the
/// exact semantics of the status bar's whole-note word count, so the two
/// counts stay comparable. Chars are Unicode scalar values.
fn selection_stats(selected: &str) -> (usize, usize) {
    (
        selected.chars().count(),
        selected.split_whitespace().count(),
    )
}

/// `"Sel {chars} chars · {words} words"` with singular forms for 1
/// (`"Sel 1 char · 1 word"`); None for an empty selection string.
/// Whitespace-only selections still label (chars > 0, words == 0): the
/// user did select something, and 0 words is the honest count.
fn selection_label(selected: &str) -> Option<String> {
    if selected.is_empty() {
        return None;
    }
    let (chars, words) = selection_stats(selected);
    let char_word = if chars == 1 { "char" } else { "chars" };
    let word_word = if words == 1 { "word" } else { "words" };
    Some(format!("Sel {chars} {char_word} · {words} {word_word}"))
}

/// Status-bar word-count segment. Without a goal this is exactly the
/// historical `"{words} words"`; with one it reads `"{words} / {goal}
/// words"`, plus ` · goal reached` once `words >= goal`. Pure; tested.
fn word_goal_label(words: usize, goal: Option<u32>) -> String {
    match goal {
        None => format!("{words} words"),
        Some(goal) if (words as u64) >= u64::from(goal) => {
            format!("{words} / {goal} words · goal reached")
        }
        Some(goal) => format!("{words} / {goal} words"),
    }
}

fn status_bar(app: &App) -> Element<'_, Message> {
    let vault_name = app
        .vault_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| app.vault_path.display().to_string());
    // Cached in `refresh_derived` (PERF.md finding (d)): no
    // whole-document clone+scan per view. The `current_id` guard
    // keeps the historic "0 words with no note open" display even
    // if the cache were somehow stale.
    let words = if app.current_id.is_some() {
        app.word_count
    } else {
        0
    };
    // Ln/Col computed per render from the live cursor (cheap: line()
    // is O(line)). NOT stored
    // via refresh_derived: pure caret moves don't change text, so that
    // funnel never re-runs for them and a stored label would go stale.
    // Shown in Preview mode too (Content/cursor unchanged by the toggle);
    // with no note open, dashes (mirrors the always-present words segment,
    // but 1/1 would falsely claim a caret position).
    let ln_col = if app.current_id.is_some() {
        let pos = app.content.cursor().position;
        let line_text = app
            .content
            .line(pos.line)
            .map(|l| l.text.into_owned())
            .unwrap_or_default();
        let (line1, col1) = display_line_col(pos.line, pos.column, &line_text);
        line_col_label(line1, col1)
    } else {
        "Ln —, Col —".to_string()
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

    // Selection stats segment: Editor mode only (in Preview the segment
    // hides even though the Content selection persists underneath).
    // Hidden entirely when nothing is selected.
    let sel_label = if app.current_id.is_some() && app.center == CenterMode::Editor {
        app.content.selection().and_then(|s| selection_label(&s))
    } else {
        None
    };

    let mut bar = row![
        ui_text(vault_name).size(12).color(TEXT_MUTED),
        // Backup button (no keyboard shortcut in MVP — Ctrl+B /
        // Ctrl+Shift+B are taken by the panel toggles). `ghost_button`
        // on this base is the theme-styled helper (`ui_text` +
        // `theme::nav_button_style`), matching the Shortcuts button
        // at the other end of this bar.
        ghost_button("Backup ZIP", false, Some(Message::BackupZip)),
        ui_text(format!("{} notes", app.files.len()))
            .size(12)
            .color(TEXT_MUTED),
        ui_text(word_goal_label(words, app.current_goal))
            .size(12)
            .color(TEXT_MUTED),
        ui_text(ln_col).size(12).color(TEXT_MUTED),
    ];
    if let Some(sel) = sel_label {
        bar = bar.push(ui_text(sel).size(12).color(TEXT_MUTED));
    }
    let bar = bar
        .push(ui_text(state_text).size(12).color(state_color))
        .push(ui_text(app.status.clone())
            .size(12)
            .color(TEXT_MUTED)
            .width(Fill))
        .push(ghost_button(
            "Snapshot",
            false,
            if app.vault.is_some() {
                Some(Message::TakeSnapshot)
            } else {
                None
            },
        ))
        .push(ui_text("local vault").size(12).color(TEXT_MUTED))
        .push(
            button(ui_text("Shortcuts").size(12))
                .style(theme::nav_button_style(false))
                .padding([SPACE_4, SPACE_8])
                .on_press(Message::ToggleShortcuts),
        );
    container(
        bar.spacing(SPACE_16)
            .padding([SPACE_4, SPACE_16])
            .height(28)
            .align_y(Alignment::Center),
    )
    .width(Fill)
    .style(|_| theme::panel(SURFACE_SIDEBAR))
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
        // {{time}} is local now (LOCAL_DATE.md): expected value is
        // derived from `local_hms` itself so this stays deterministic
        // on any runner TZ, under the same lock the TZ-flipping test
        // holds. `local_hms` correctness is asserted separately below;
        // here we verify token plumbing (90061s = 1 day + 01:01:01 UTC).
        let _guard = tz_test_lock();
        let (th, tm, ts) = local_hms(90_061);
        let out = apply_template_vars(
            "# {{date}}\nTime {{time}} — {{title}}",
            "2026-12-10.md",
            "2026-12-10",
            90_061,
        );
        assert_eq!(
            out,
            format!("# 2026-12-10\nTime {th:02}:{tm:02}:{ts:02} — 2026-12-10")
        );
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
        // Local {{time}} (see template_substitutes_all_three_vars note).
        let _guard = tz_test_lock();
        let (th, tm, ts) = local_hms(3_661);
        let out = apply_template_vars(
            "{{date}} {{date}} {{time}} {{time}} {{title}}{{title}}",
            "2026-01-05.md",
            "2026-01-05",
            3_661, // 01:01:01 UTC; local time-of-day varies by runner TZ
        );
        assert_eq!(
            out,
            format!(
                "2026-01-05 2026-01-05 {th:02}:{tm:02}:{ts:02} {th:02}:{tm:02}:{ts:02} 2026-01-052026-01-05"
            )
        );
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

    // -- local date (LOCAL_DATE.md) ----------------------------------------
    //
    // UTC fallback is pure and asserted unconditionally. Unix local
    // conversion is asserted only by steering the process TZ to fixed
    // POSIX offsets (UTC0 / EST5 — POSIX TZ specs need no tzdata files)
    // inside ONE test fn that holds `TZ_TEST_LOCK` for its whole
    // duration and restores the original TZ afterwards. Tests that read
    // local time (the two template tests above) take the same lock so
    // they cannot race the TZ flip. `env::set_var` is a safe fn in
    // edition 2021 (this crate); glibc/macOS `localtime_r` re-reads TZ,
    // and we additionally call `tzset()` after each change to force a
    // reload on libcs that cache it.

    static TZ_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn tz_test_lock() -> std::sync::MutexGuard<'static, ()> {
        TZ_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn utc_fallback_known_values() {
        // 1796868000 = 2026-12-10T02:00:00Z (20797 days + 7200s; same
        // day as the `ymd_from_days` table case above).
        assert_eq!(utc_ymd(1_796_868_000), (2026, 12, 10));
        assert_eq!(utc_ymd(0), (1970, 1, 1));
        assert_eq!(utc_hms(1_796_868_000), (2, 0, 0));
        assert_eq!(hms_from_secs(1_796_868_000), (2, 0, 0));
    }

    #[cfg(unix)]
    fn set_tz_for_test(tz: &str) {
        env::set_var("TZ", tz);
        extern "C" {
            fn tzset();
        }
        // SAFETY: `tzset` takes no arguments and touches only libc's
        // global TZ state, which this test owns via `TZ_TEST_LOCK`.
        unsafe { tzset() };
    }

    #[test]
    #[cfg(unix)]
    fn today_local_unix_tz_env_serial() {
        let _guard = tz_test_lock();
        let original = env::var_os("TZ");
        let secs = 1_796_868_000; // 2026-12-10T02:00:00Z
        set_tz_for_test("UTC0");
        assert_eq!(today_ymd_local(secs), (2026, 12, 10));
        assert_eq!(local_hms(secs), (2, 0, 0));
        set_tz_for_test("EST5"); // POSIX fixed UTC-5: 2026-12-09 21:00 local
        assert_eq!(today_ymd_local(secs), (2026, 12, 9));
        assert_eq!(local_hms(secs), (21, 0, 0));
        // Restore + reload so no later test observes the flipped TZ.
        match &original {
            Some(v) => env::set_var("TZ", v),
            None => env::remove_var("TZ"),
        }
        extern "C" {
            fn tzset();
        }
        // SAFETY: as in `set_tz_for_test`; lock still held.
        unsafe { tzset() };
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

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn reuse_when_mtime_and_len_match() {
        assert!(should_reuse(at(10), 42, at(10), 42));
    }

    #[test]
    fn miss_when_len_differs_at_same_mtime() {
        assert!(!should_reuse(at(10), 42, at(10), 43));
    }

    #[test]
    fn miss_when_mtime_differs_at_same_len() {
        assert!(!should_reuse(at(10), 42, at(11), 42));
    }

    #[test]
    fn parse_goto_line_table() {
        // (input, total_lines, expected 0-based index)
        let cases: &[(&str, usize, Option<usize>)] = &[
            ("1", 120, Some(0)),
            ("120", 120, Some(119)),
            ("9999", 120, Some(119)), // clamps to last line
            ("0", 120, Some(0)),      // decided: 0 clamps to line 1
            (" 42 ", 120, Some(41)),  // whitespace trimmed
            ("1", 1, Some(0)),
            ("2", 1, Some(0)), // clamps to the only line
            ("", 120, None),
            ("   ", 120, None),
            ("abc", 120, None),
            ("-3", 120, None),
            ("1.5", 120, None),
            ("12a", 120, None),
            ("99999999999999999999", 120, Some(119)), // saturates, no overflow
            ("5", 0, None),                           // empty document
        ];
        for (input, total, expected) in cases {
            assert_eq!(
                parse_goto_line(input, *total),
                *expected,
                "input={input:?} total={total}"
            );
        }
    }

    #[test]
    fn goto_prefill_is_one_based() {
        assert_eq!(goto_prefill(0), "1");
        assert_eq!(goto_prefill(41), "42");
        assert_eq!(goto_prefill(119), "120");
    }

    #[test]
    fn goto_graph_chord_plain_and_shift() {
        // Plain Ctrl+G (no shift) = goto-line; Ctrl+Shift+G = graph.
        assert_eq!(goto_graph_chord(false, true), Some(GotoGraphChord::Goto));
        assert_eq!(goto_graph_chord(true, true), Some(GotoGraphChord::Graph));
    }

    #[test]
    fn goto_graph_chord_other_keys_none() {
        assert_eq!(goto_graph_chord(false, false), None);
        assert_eq!(goto_graph_chord(true, false), None);
    }

    // -- link at cursor (consolidated from link-at-cursor.patch's
    //    separate EOF module into this single tests module) --
    #[test]
    fn wikilink_plain_and_boundaries() {
        let line = "See [[My Note]] end";
        let start = line.find("[[").unwrap();
        let end = start + "[[My Note]]".len();
        assert_eq!(link_at(line, start), Some("My Note".to_string()));
        assert_eq!(link_at(line, start + 5), Some("My Note".to_string()));
        assert_eq!(link_at(line, end - 1), Some("My Note".to_string()));
        // Just outside on either side: no match.
        assert_eq!(link_at(line, start - 1), None);
        assert_eq!(link_at(line, end), None);
        assert_eq!(link_at(line, 0), None);
    }

    #[test]
    fn wikilink_alias_and_heading_parts_resolve_to_target() {
        let line = "[[My Note|the note]]";
        let alias_col = line.find("the").unwrap();
        assert_eq!(link_at(line, alias_col), Some("My Note".to_string()));
        let line = "[[Note#Section]]";
        let heading_col = line.find("Section").unwrap();
        // Fragment stripped (RawLink semantics); resolve() would strip
        // it too, but link_at returns the note part only.
        assert_eq!(link_at(line, heading_col), Some("Note".to_string()));
        assert_eq!(link_at(line, 2), Some("Note".to_string()));
    }

    #[test]
    fn markdown_link_and_boundaries() {
        let line = "see [docs](folder/note.md#Sec) end";
        let start = line.find('[').unwrap();
        let end = line.find(')').unwrap() + 1;
        assert_eq!(link_at(line, start), Some("folder/note.md".to_string()));
        assert_eq!(link_at(line, line.find("docs").unwrap()), Some("folder/note.md".to_string()));
        assert_eq!(link_at(line, end - 1), Some("folder/note.md".to_string()));
        assert_eq!(link_at(line, end), None);
        assert_eq!(link_at(line, start - 1), None);
    }

    #[test]
    fn embeds_are_openable() {
        // Decision (documented on link_at): embeds count as links.
        assert_eq!(link_at("![[Note]]", 0), Some("Note".to_string()));
        assert_eq!(link_at("![[Note]]", 3), Some("Note".to_string()));
        assert_eq!(
            link_at("![alt](pic.png)", 3),
            Some("pic.png".to_string())
        );
    }

    #[test]
    fn empty_targets_yield_none() {
        // [[#Heading]] self-link: jump-to-heading is outline behaviour,
        // not link opening (documented on link_at).
        assert_eq!(link_at("[[#Heading]]", 3), None);
        assert_eq!(link_at("[[#Heading]]", 0), None);
        assert_eq!(link_at("[x]()", 1), None);
        assert_eq!(link_at("[x]()", 3), None);
    }

    #[test]
    fn unicode_before_link_uses_byte_columns() {
        let line = "café [[我的 Note]] fin";
        let start = line.find("[[").unwrap();
        assert_eq!(link_at(line, start), Some("我的 Note".to_string()));
        // Byte column landing inside the multibyte 'é' clamps down to
        // its boundary (before the link) and does not match.
        let inside_e = line.find('é').unwrap() + 1;
        assert_eq!(link_at(line, inside_e), None);
        // Column past the end clamps to len and matches nothing.
        assert_eq!(link_at(line, usize::MAX), None);
    }

    #[test]
    fn inline_code_spans_never_match() {
        let line = "`[[Code]]` [[Real]]";
        let code_col = line.find("Code").unwrap();
        assert_eq!(link_at(line, code_col), None);
        let real_col = line.find("Real").unwrap();
        assert_eq!(link_at(line, real_col), Some("Real".to_string()));
        // Unmatched backtick: rest of line is code.
        assert_eq!(link_at("` [[Note]]", 4), None);
    }

    #[test]
    fn multiple_links_pick_the_one_under_cursor() {
        let line = "[[Alpha]] mid [[Beta]] tail";
        assert_eq!(
            link_at(line, line.find("Alpha").unwrap()),
            Some("Alpha".to_string())
        );
        assert_eq!(
            link_at(line, line.find("Beta").unwrap()),
            Some("Beta".to_string())
        );
        assert_eq!(link_at(line, line.find("mid").unwrap()), None);
    }

    #[test]
    fn fence_detection_for_cursor_lines() {
        let lines = ["```", "[[inside]]", "```", "[[outside]]"];
        assert!(line_in_fence(&lines, 0)); // delimiter line itself
        assert!(line_in_fence(&lines, 1));
        assert!(!line_in_fence(&lines, 3));
        let lines = ["~~~", "x", "~~~", "y"];
        assert!(line_in_fence(&lines, 1));
        assert!(!line_in_fence(&lines, 3));
    }

    #[test]
    fn ctrl_click_should_open_only_for_ctrl_press() {
        // Ctrl+click (fresh press with tracked Ctrl) opens the link.
        assert!(ctrl_click_should_open(true, true));
        // Plain click never opens: stock caret placement/selection.
        assert!(!ctrl_click_should_open(false, true));
        // Ctrl held but not a fresh Click (drag/edit/scroll): no open.
        assert!(!ctrl_click_should_open(true, false));
        assert!(!ctrl_click_should_open(false, false));
    }

    // -- session restore (consolidated from session-restore.patch's
    //    separate EOF module into this single tests module) --
    #[test]
    fn session_roundtrip_incl_unicode_and_spaces() {
        let data = SessionData {
            vault: Some(PathBuf::from("/home/üser/我的 Notes")),
            note: Some("folder/我的 note.md".to_string()),
            // Already in serialized (sorted) order: 'a' < '资'.
            collapsed: vec!["a/b".to_string(), "资料".to_string()],
            tabs: vec![
                "folder/我的 note.md".to_string(),
                "other.md".to_string(),
            ],
            active_tab: Some(0),
        };
        assert_eq!(parse_session(&serialize_session(&data)), data);
    }

    #[test]
    fn session_missing_keys_default_and_empty_values_ignored() {
        assert_eq!(parse_session(""), SessionData::default());
        assert_eq!(parse_session("unknown=1\n\n"), SessionData::default());
        // Empty values never override / set anything.
        let parsed = parse_session("vault=\nnote=\ncollapsed=\n");
        assert_eq!(parsed, SessionData::default());
    }

    #[test]
    fn session_corrupt_lines_ignored_and_last_wins() {
        let text = "garbage without equals\n\
                    =orphan\n\
                    vault=/first\n\
                    unknown=value\n\
                    note=first.md\n\
                    vault=/second\n\
                    note\n\
                    note=second.md\n\
                    collapsed=d1\n\
                    collapsed=d2\n\
                    collapsed=d1\n";
        let parsed = parse_session(text);
        assert_eq!(parsed.vault, Some(PathBuf::from("/second")));
        assert_eq!(parsed.note.as_deref(), Some("second.md"));
        // Deduped, first-seen order preserved on parse.
        assert_eq!(parsed.collapsed, vec!["d1".to_string(), "d2".to_string()]);
    }

    #[test]
    fn session_parse_tolerates_crlf() {
        let parsed = parse_session("vault=/tmp/v\r\nnote=a.md\r\ncollapsed=f\r\n");
        assert_eq!(parsed.vault, Some(PathBuf::from("/tmp/v")));
        assert_eq!(parsed.note.as_deref(), Some("a.md"));
        assert_eq!(parsed.collapsed, vec!["f".to_string()]);
    }

    #[test]
    fn session_serialize_sorts_collapsed_and_strips_newlines() {
        let data = SessionData {
            vault: Some(PathBuf::from("/tmp/a\nnote=evil")),
            note: Some("x.md".to_string()),
            collapsed: vec!["z".to_string(), "a".to_string(), "z".to_string()],
            ..Default::default()
        };
        let text = serialize_session(&data);
        // Sorted + deduped collapsed lines.
        assert!(text.contains("collapsed=a\ncollapsed=z\n"));
        // An embedded newline in a value cannot forge extra keys: the
        // value is flattened onto the vault line and parse stays sane.
        let parsed = parse_session(&text);
        assert_eq!(parsed.vault, Some(PathBuf::from("/tmp/anote=evil")));
        assert_eq!(parsed.note.as_deref(), Some("x.md"));
        assert_eq!(parsed.collapsed, vec!["a".to_string(), "z".to_string()]);
    }

    #[test]
    fn choose_vault_precedence() {
        let explicit = PathBuf::from("/explicit");
        let session = PathBuf::from("/session");
        let default = PathBuf::from("/default");
        // Explicit always wins.
        assert_eq!(
            choose_vault(Some(explicit.clone()), Some(session.clone()), default.clone()),
            explicit
        );
        assert_eq!(choose_vault(Some(explicit.clone()), None, default.clone()), explicit);
        // Session wins over default when there is no explicit path.
        assert_eq!(choose_vault(None, Some(session.clone()), default.clone()), session);
        // Default is the fallback.
        assert_eq!(choose_vault(None, None, default.clone()), default);
    }

    // -- session same-vault gating ---------------------------------------
    //
    // Nonexistent paths on purpose: `canonicalize` fails, so these
    // exercise the `lexical_absolute` fallback with no filesystem
    // access (and no tempdir cleanup, per the existing pure-test style
    // in this module). The shared nonexistent prefix keeps
    // canonicalize failing on any machine.

    #[test]
    fn session_gate_applies_requires_present_same_vault() {
        let resolved = Path::new("/rustanium-gating-nonexistent/vault");
        // No recorded vault: never applies.
        assert!(!session_applies(None, resolved));
        // Same vault: applies.
        assert!(session_applies(Some(resolved), resolved));
        // Different vault (the qa-live3 cross-copy leak): not applies.
        assert!(!session_applies(
            Some(Path::new("/rustanium-gating-nonexistent/other-vault")),
            resolved
        ));
    }

    #[test]
    fn session_gate_same_vault_path_lexical_trailing_slash_and_dot_segments() {
        let resolved = Path::new("/rustanium-gating-nonexistent/vault");
        assert!(same_vault_path(
            Some(Path::new("/rustanium-gating-nonexistent/vault/")),
            resolved
        ));
        assert!(same_vault_path(
            Some(Path::new("/rustanium-gating-nonexistent/./vault")),
            resolved
        ));
        // Lexical `..` in the fallback (canonicalize fails here).
        assert!(same_vault_path(
            Some(Path::new("/rustanium-gating-nonexistent/other/../vault")),
            resolved
        ));
        // None never matches.
        assert!(!same_vault_path(None, resolved));
    }

    #[test]
    fn session_gate_same_vault_path_case_sensitive_on_linux() {
        // Component equality is exact (no case folding): on Linux
        // `Vault` and `vault` are different directories.
        if cfg!(target_os = "linux") {
            assert!(!same_vault_path(
                Some(Path::new("/rustanium-gating-nonexistent/Vault")),
                Path::new("/rustanium-gating-nonexistent/vault")
            ));
        }
    }

    #[test]
    fn session_gate_apply_collapsed_restore_intersects_with_existing_folders() {
        let scan_ids: Vec<NoteId> = vec![
            "a/b/c.md".to_string(),
            "a/top.md".to_string(),
            "Welcome.md".to_string(),
        ];
        let saved: HashSet<String> = ["a".to_string(), "a/b".to_string(), "missing".to_string()]
            .into_iter()
            .collect();
        // Nested folder kept, missing folder dropped.
        assert_eq!(
            apply_collapsed_restore(&saved, &scan_ids),
            ["a".to_string(), "a/b".to_string()].into_iter().collect()
        );
        // Root-level files create no phantom folders.
        let phantom: HashSet<String> = ["Welcome.md".to_string(), "".to_string()]
            .into_iter()
            .collect();
        assert!(apply_collapsed_restore(&phantom, &scan_ids).is_empty());
        // Empty saved set / empty scan stay empty.
        assert!(apply_collapsed_restore(&HashSet::new(), &scan_ids).is_empty());
        assert!(apply_collapsed_restore(&saved, &[]).is_empty());
    }

    #[test]
    fn session_gate_blocks_collapsed_and_note_from_other_vault() {
        // The new() restore decision, factored to the gate: a session
        // saved by vault A must contribute neither collapsed folders
        // nor an open note to vault B, even when B contains a folder
        // and a note with the same names.
        let resolved_b = Path::new("/rustanium-gating-nonexistent/vault-b");
        let saved_collapsed: HashSet<String> = ["Meetings".to_string()].into_iter().collect();
        let scan_b: Vec<NoteId> = vec!["Meetings/Weekly.md".to_string()];
        let applies = session_applies(
            Some(Path::new("/rustanium-gating-nonexistent/vault-a")),
            resolved_b,
        );
        assert!(!applies);
        let restored = if applies {
            apply_collapsed_restore(&saved_collapsed, &scan_b)
        } else {
            HashSet::new()
        };
        assert!(restored.is_empty());
        // Same-vault session: both are restored (note still requires
        // scan membership, as in new()).
        let applies_a = session_applies(Some(resolved_b), resolved_b);
        assert!(applies_a);
        assert_eq!(
            apply_collapsed_restore(&saved_collapsed, &scan_b),
            saved_collapsed
        );
        assert!(scan_b.iter().any(|id| id == "Meetings/Weekly.md"));
    }

    // -- tabs stage-1 (pure helpers + session tab= lines; ported from
    //    tabs-v2-patch / session-tabs-patch test bodies) -------------------
    //
    // Handlers (open/activate/close/poll/restore) are GUI-only here and
    // need the manual QA in REPORT.md; only the pure index arithmetic
    // and the session format are covered below.

    #[test]
    fn tab_index_after_close_empty_and_sole_tab() {
        assert_eq!(tab_index_after_close(0, 0, 0), None);
        assert_eq!(tab_index_after_close(1, 0, 0), None);
    }

    #[test]
    fn tab_index_after_close_active_last() {
        // Closing the active last tab activates the previous one.
        assert_eq!(tab_index_after_close(3, 2, 2), Some(1));
        assert_eq!(tab_index_after_close(2, 1, 1), Some(0));
    }

    #[test]
    fn tab_index_after_close_active_middle() {
        // Closing the active middle tab activates the next tab, which
        // slides into the same index.
        assert_eq!(tab_index_after_close(3, 1, 1), Some(1));
        assert_eq!(tab_index_after_close(5, 2, 2), Some(2));
    }

    #[test]
    fn tab_index_after_close_before_active_shifts() {
        // Closing a tab before the active one shifts active down by 1.
        assert_eq!(tab_index_after_close(3, 0, 2), Some(1));
        assert_eq!(tab_index_after_close(4, 1, 3), Some(2));
    }

    #[test]
    fn tab_index_after_close_after_active_unchanged() {
        assert_eq!(tab_index_after_close(3, 2, 0), Some(0));
        assert_eq!(tab_index_after_close(4, 3, 1), Some(1));
    }

    #[test]
    fn tab_activate_next_prev_wrap_and_empty() {
        assert_eq!(activate_next(0, 0), None);
        assert_eq!(activate_prev(0, 0), None);
        assert_eq!(activate_next(3, 0), Some(1));
        assert_eq!(activate_next(3, 2), Some(0)); // wraps forward
        assert_eq!(activate_prev(3, 0), Some(2)); // wraps backward
        assert_eq!(activate_prev(3, 2), Some(1));
        assert_eq!(activate_next(1, 0), Some(0)); // single tab: stays
        assert_eq!(activate_prev(1, 0), Some(0));
    }

    #[test]
    fn session_tabs_roundtrip() {
        let data = SessionData {
            vault: Some(PathBuf::from("/vaults/main")),
            note: Some("folder/b.md".to_string()),
            collapsed: vec!["folder".to_string()],
            tabs: vec![
                "a.md".to_string(),
                "folder/b.md".to_string(),
                "c.md".to_string(),
            ],
            active_tab: Some(1),
        };
        let text = serialize_session(&data);
        // note= mirrors the active tab (downgrade compat), tab= lines in
        // tab order, active_tab= index present.
        assert!(text.contains("note=folder/b.md\n"), "text={text:?}");
        assert!(text.contains("tab=folder/b.md\n"), "text={text:?}");
        assert!(text.contains("active_tab=1\n"), "text={text:?}");
        assert_eq!(parse_session(&text), data);
    }

    #[test]
    fn session_legacy_note_only_parses_as_single_tab() {
        let data = parse_session("vault=/v\nnote=only.md\ncollapsed=f\n");
        assert!(data.tabs.is_empty());
        assert_eq!(data.active_tab, None);
        assert_eq!(session_tab_ids(&data), vec!["only.md".to_string()]);
        // When tab= lines exist they win over note=.
        let data =
            parse_session("note=only.md\ntab=a.md\ntab=b.md\nactive_tab=0\n");
        assert_eq!(
            session_tab_ids(&data),
            vec!["a.md".to_string(), "b.md".to_string()]
        );
    }

    #[test]
    fn clamp_active_tab_bounds() {
        assert_eq!(clamp_active_tab(Some(0), 3), Some(0));
        assert_eq!(clamp_active_tab(Some(2), 3), Some(2));
        assert_eq!(clamp_active_tab(Some(9), 3), Some(2)); // out of range -> last
        assert_eq!(clamp_active_tab(None, 3), Some(2)); // absent -> last
        assert_eq!(clamp_active_tab(Some(0), 0), None);
        assert_eq!(clamp_active_tab(None, 0), None);
    }

    #[test]
    fn restorable_tabs_filters_missing_and_dedupes() {
        let ids = vec![
            "a.md".to_string(),
            "gone.md".to_string(),
            "a.md".to_string(),
            "c.md".to_string(),
        ];
        let kept = restorable_tabs(&ids, |id| id == "a.md" || id == "c.md");
        assert_eq!(kept, vec!["a.md".to_string(), "c.md".to_string()]);
        assert!(restorable_tabs(&ids, |_| false).is_empty());
    }

    // -- tabs stage-2: pure TabState model (no App, no GUI) ----------------

    #[test]
    fn tab_state_from_text_is_clean_with_empty_derived_fields() {
        let tab = TabState::from_text("a.md".to_string(), "# Hi\nbody");
        assert_eq!(tab.id, "a.md");
        assert_eq!(tab.content.text(), "# Hi\nbody");
        assert!(!tab.dirty);
        assert!(!tab.external_changed);
        assert_eq!(tab.last_edit, None);
        assert_eq!(tab.last_saved_text, "# Hi\nbody");
        assert!(tab.preview_blocks.is_empty());
        assert!(tab.current_headings.is_empty());
        assert!(tab.current_heading_infos.is_empty());
        assert!(tab.current_unlinked.is_empty());
        assert_eq!(tab.unlinked_for, None);
    }

    #[test]
    fn tab_state_valid_for_disk_only_when_unchanged() {
        let tab = TabState::from_text("a.md".to_string(), "body");
        assert!(tab.valid_for_disk("body"));
        assert!(!tab.valid_for_disk("body edited elsewhere"));
        assert!(!tab.valid_for_disk(""));
    }

    #[test]
    fn tab_state_mark_saved_clears_flags_and_updates_disk_text() {
        let mut tab = TabState::from_text("a.md".to_string(), "body");
        tab.dirty = true;
        tab.external_changed = true;
        tab.last_edit = Some(Instant::now());
        tab.mark_saved("saved body".to_string());
        assert!(!tab.dirty);
        assert!(!tab.external_changed);
        assert_eq!(tab.last_edit, None);
        assert_eq!(tab.last_saved_text, "saved body");
        assert!(tab.valid_for_disk("saved body"));
        assert!(!tab.valid_for_disk("body"));
    }

    #[test]
    fn tab_state_retarget_renames_and_clears_unlinked_owner() {
        let mut tab = TabState::from_text("old.md".to_string(), "body");
        tab.unlinked_for = Some("old.md".to_string());
        tab.retarget("new.md".to_string());
        assert_eq!(tab.id, "new.md");
        // Cache key named the old owner: cleared so activation
        // recomputes unlinked mentions for the new id.
        assert_eq!(tab.unlinked_for, None);
        assert!(tab.valid_for_disk("body"));
    }

    // -- editor font zoom ----------------------------------------------------
    //
    // Pure logic only. The Ctrl+=/- subscription arms and the `.size()`
    // render effect need the GUI (manual QA; see EDITOR_ZOOM.md).

    #[test]
    fn zoom_in_steps_and_clamps_at_max() {
        assert_eq!(zoom_in(16.0), 17.0);
        assert_eq!(zoom_in(10.0), 11.0);
        assert_eq!(zoom_in(31.0), 32.0);
        assert_eq!(zoom_in(32.0), EDITOR_FONT_MAX); // stays at the bound
        assert_eq!(zoom_in(100.0), EDITOR_FONT_MAX);
    }

    #[test]
    fn zoom_out_steps_and_clamps_at_min() {
        assert_eq!(zoom_out(16.0), 15.0);
        assert_eq!(zoom_out(32.0), 31.0);
        assert_eq!(zoom_out(11.0), 10.0);
        assert_eq!(zoom_out(10.0), EDITOR_FONT_MIN); // stays at the bound
        assert_eq!(zoom_out(0.0), EDITOR_FONT_MIN);
    }

    #[test]
    fn zoom_snaps_fractional_sizes_to_integers() {
        // State invariant is whole-number sizes; helpers snap any
        // fractional input to the next whole step in their direction.
        assert_eq!(zoom_in(16.5), 17.0);
        assert_eq!(zoom_in(16.9), 17.0);
        assert_eq!(zoom_in(31.9), 32.0);
        assert_eq!(zoom_out(16.5), 16.0);
        assert_eq!(zoom_out(16.1), 16.0);
        assert_eq!(zoom_out(10.1), 10.0);
        // in/out are inverses on whole sizes.
        assert_eq!(zoom_out(zoom_in(16.0)), 16.0);
        assert_eq!(zoom_in(zoom_out(16.0)), 16.0);
    }

    #[test]
    fn zoom_reset_is_the_iced_default_size() {
        // The copy previously set no .size(): iced renderer default 16.
        assert_eq!(zoom_reset(), 16.0);
    }

    #[test]
    fn zoom_percent_rounds_relative_to_default() {
        let cases = [
            (10.0, 63),  // 62.5 rounds half away from zero (f32::round)
            (11.0, 69),  // 68.75
            (12.0, 75),
            (13.0, 81),  // 81.25
            (14.0, 88),  // 87.5
            (15.0, 94),  // 93.75
            (16.0, 100), // default
            (17.0, 106), // 106.25
            (18.0, 113), // 112.5
            (20.0, 125),
            (24.0, 150),
            (32.0, 200),
        ];
        for (size, expected) in cases {
            assert_eq!(zoom_percent(size), expected, "size={size}");
        }
    }

    #[test]
    fn zoom_action_requires_control() {
        assert_eq!(zoom_action_for(false, Some("="), ZoomPhysical::Equal), None);
        assert_eq!(
            zoom_action_for(false, Some("+"), ZoomPhysical::NumpadAdd),
            None
        );
        assert_eq!(zoom_action_for(false, Some("0"), ZoomPhysical::Digit0), None);
        assert_eq!(zoom_action_for(false, None, ZoomPhysical::NumpadSubtract), None);
    }

    #[test]
    fn zoom_action_character_layer() {
        let cases = [
            ("=", ZoomAction::In),
            ("+", ZoomAction::In), // shifted US Equal / numpad logical
            ("-", ZoomAction::Out),
            ("_", ZoomAction::Out), // shifted US Minus
            ("0", ZoomAction::Reset),
            (")", ZoomAction::Reset), // shifted US Digit0
        ];
        for (c, expected) in cases {
            assert_eq!(
                zoom_action_for(true, Some(c), ZoomPhysical::Other),
                Some(expected),
                "char={c}"
            );
        }
        // Ordinary letters never zoom (existing Ctrl+B/E/O/S/D arms own them).
        assert_eq!(zoom_action_for(true, Some("b"), ZoomPhysical::Other), None);
        assert_eq!(zoom_action_for(true, Some("="), ZoomPhysical::Other), Some(ZoomAction::In));
    }

    #[test]
    fn zoom_action_physical_fallback_and_numpad() {
        // Layouts where the logical character differs (or is absent):
        // the physical position decides.
        assert_eq!(
            zoom_action_for(true, Some("dead-key"), ZoomPhysical::Equal),
            Some(ZoomAction::In)
        );
        assert_eq!(
            zoom_action_for(true, None, ZoomPhysical::Minus),
            Some(ZoomAction::Out)
        );
        assert_eq!(
            zoom_action_for(true, None, ZoomPhysical::Digit0),
            Some(ZoomAction::Reset)
        );
        // Numpad forms (physical Code only; Named has no such variants).
        assert_eq!(
            zoom_action_for(true, None, ZoomPhysical::NumpadAdd),
            Some(ZoomAction::In)
        );
        assert_eq!(
            zoom_action_for(true, None, ZoomPhysical::NumpadSubtract),
            Some(ZoomAction::Out)
        );
        assert_eq!(
            zoom_action_for(true, None, ZoomPhysical::Numpad0),
            Some(ZoomAction::Reset)
        );
        assert_eq!(
            zoom_action_for(true, None, ZoomPhysical::NumpadEqual),
            Some(ZoomAction::In)
        );
        assert_eq!(zoom_action_for(true, None, ZoomPhysical::Other), None);
        // Character layer wins over a mismatching physical code.
        assert_eq!(
            zoom_action_for(true, Some("0"), ZoomPhysical::Equal),
            Some(ZoomAction::Reset)
        );
    }

    #[test]
    fn display_line_col_basic_and_empty() {
        assert_eq!(display_line_col(0, 0, "hello"), (1, 1));
        assert_eq!(display_line_col(24, 5, "hello world"), (25, 6));
        assert_eq!(display_line_col(3, 0, ""), (4, 1)); // empty line -> col 1
        assert_eq!(display_line_col(0, 99, "abc"), (1, 4)); // clamped to len
    }

    #[test]
    fn display_line_col_unicode_and_emoji() {
        // "a😀b": bytes a=0, 😀=1..5, b=5. Byte col after emoji = 5.
        assert_eq!(display_line_col(0, 5, "a😀b"), (1, 3));
        assert_eq!(display_line_col(0, 6, "a😀b"), (1, 4));
        // Mid-emoji byte col walks down to the previous boundary.
        assert_eq!(display_line_col(0, 3, "a😀b"), (1, 2));
        // CJK: each char is 3 bytes; byte col 6 = after 好.
        assert_eq!(display_line_col(0, 6, "你好x"), (1, 3));
        // "héllo": é = bytes 1..3; col 2 is mid-char -> clamps to 1.
        assert_eq!(display_line_col(0, 2, "héllo"), (1, 2));
        assert_eq!(display_line_col(0, 3, "héllo"), (1, 3));
    }

    #[test]
    fn display_line_col_tab_counts_as_one_char() {
        // Documented convention: char column, not visual width.
        assert_eq!(display_line_col(0, 1, "\tx"), (1, 2));
        assert_eq!(display_line_col(0, 2, "\tx"), (1, 3));
    }

    #[test]
    fn line_col_label_format() {
        assert_eq!(line_col_label(25, 7), "Ln 25, Col 7");
        assert_eq!(line_col_label(1, 1), "Ln 1, Col 1");
    }

    // -- save flush on blur (consolidated into single mod tests) --
    #[test]
    fn should_flush_truth_table() {
        // Flush only a dirty, open note with no external change pending.
        assert!(should_flush(true, true, false));
        assert!(!should_flush(false, true, false)); // clean: no-op
        assert!(!should_flush(true, false, false)); // nothing open
        assert!(!should_flush(true, true, true)); // external guard wins
        assert!(!should_flush(false, false, true));
    }

    #[test]
    fn flush_message_only_for_unfocused() {
        // Unfocused (alt-tab / click-away) is the blur-flush trigger.
        assert!(matches!(
            flush_message_for_window(&iced::window::Event::Unfocused),
            Some(Message::FlushSave)
        ));
        // Everything else maps to nothing — including CloseRequested,
        // which under the default exit_on_close_request=true never
        // reaches subscriptions anyway (iced_winit bypass; pinned here
        // so a future exit_on_close_request(false) change must revisit).
        assert!(flush_message_for_window(&iced::window::Event::Focused).is_none());
        assert!(flush_message_for_window(&iced::window::Event::CloseRequested).is_none());
        assert!(flush_message_for_window(&iced::window::Event::Closed).is_none());
    }

    #[test]
    fn window_flush_message_adapter() {
        assert!(matches!(
            window_flush_message(
                iced::event::Event::Window(iced::window::Event::Unfocused),
                iced::event::Status::Ignored,
                iced::window::Id::unique(),
            ),
            Some(Message::FlushSave)
        ));
        assert!(window_flush_message(
            iced::event::Event::Window(iced::window::Event::Focused),
            iced::event::Status::Ignored,
            iced::window::Id::unique(),
        )
        .is_none());
    }

    // -- shortcuts help (consolidated into single mod tests) --
    #[test]
    fn shortcuts_table_non_empty_unique_sorted() {
        assert!(!SHORTCUTS.is_empty());
        let mut seen = HashSet::new();
        for (key, _) in SHORTCUTS {
            assert!(seen.insert(*key), "duplicate shortcut key: {key}");
        }
        assert!(
            SHORTCUTS.windows(2).all(|w| w[0].0 < w[1].0),
            "SHORTCUTS must be sorted by key"
        );
    }

    // -- context menu (consolidated into single mod tests) --
    #[test]
    fn context_actions_gate_on_selection() {
        assert_eq!(context_actions_enabled(true), (true, true));
        assert_eq!(context_actions_enabled(false), (false, false));
    }

    #[test]
    fn clamp_position_inside_bounds_unchanged() {
        let p = clamp_position(Point::new(100.0, 50.0), (800.0, 600.0), (180.0, 120.0));
        assert_eq!(p, Point::new(100.0, 50.0));
    }

    #[test]
    fn clamp_position_pulls_back_from_far_edges() {
        let p = clamp_position(Point::new(790.0, 590.0), (800.0, 600.0), (180.0, 120.0));
        assert_eq!(p, Point::new(620.0, 480.0));
    }

    #[test]
    fn clamp_position_never_negative() {
        // Available smaller than the menu: pin to the origin.
        let p = clamp_position(Point::new(50.0, 50.0), (100.0, 80.0), (180.0, 120.0));
        assert_eq!(p, Point::new(0.0, 0.0));
        let p = clamp_position(Point::new(-10.0, -5.0), (800.0, 600.0), (180.0, 120.0));
        assert_eq!(p, Point::new(0.0, 0.0));
    }

    #[test]
    fn days_from_ymd_known_dates() {
        assert_eq!(days_from_ymd(1970, 1, 1), 0);
        assert_eq!(days_from_ymd(1969, 12, 31), -1);
        assert_eq!(days_from_ymd(2000, 2, 29), 11_016); // 2000 is a leap year
        assert_eq!(days_from_ymd(2024, 2, 29), 19_782); // leap day
        assert_eq!(days_from_ymd(2026, 12, 1), 20_788);
        assert_eq!(days_from_ymd(2026, 12, 10), 20_797); // audit date
        assert_eq!(days_from_ymd(1900, 2, 28), -25_509);
    }

    #[test]
    fn days_from_ymd_roundtrips_ymd_from_days() {
        let dates = [
            (1970, 1, 1),
            (1969, 12, 31),
            (1900, 3, 1),
            (2000, 2, 29),
            (2024, 2, 29),
            (2026, 12, 10),
        ];
        for date in dates {
            assert_eq!(
                ymd_from_days(days_from_ymd(date.0, date.1, date.2)),
                date,
                "date={date:?}"
            );
        }
        for days in [-25_509, -1, 0, 11_016, 20_797] {
            let (y, m, d) = ymd_from_days(days);
            assert_eq!(days_from_ymd(y, m, d), days, "days={days}");
        }
    }

    #[test]
    fn weekday_from_days_epoch_and_negatives() {
        // 0 = Sunday; 1970-01-01 (day 0) was a Thursday.
        assert_eq!(weekday_from_days(0), 4); // Thu 1970-01-01
        assert_eq!(weekday_from_days(-1), 3); // Wed 1969-12-31
        assert_eq!(weekday_from_days(-4), 0); // Sun 1969-12-28
        assert_eq!(weekday_from_days(-5), 6); // Sat 1969-12-27
        // 2026-12-01 is a Tuesday; 2026-12-10 is a Thursday.
        assert_eq!(weekday_from_days(days_from_ymd(2026, 12, 1)), 2);
        assert_eq!(weekday_from_days(days_from_ymd(2026, 12, 10)), 4);
    }

    #[test]
    fn month_grid_december_2026_monday_first() {
        // 2026-12-01 is a Tuesday, so Monday-first has exactly one
        // leading blank: day 1 sits at cell index 1.
        let grid = month_grid(2026, 12);
        assert_eq!(grid.len(), 42);
        assert_eq!(grid[0], None);
        assert_eq!(grid[1], Some(1));
        assert_eq!(grid[7], Some(7));
        assert_eq!(grid[31], Some(31));
        assert_eq!(grid[32], None);
        assert_eq!(grid.iter().filter(|c| c.is_some()).count(), 31);
    }

    #[test]
    fn month_grid_february_leap_vs_century() {
        // 2024 is a leap year (29 days); 2100 is not (28 days).
        let feb2024 = month_grid(2024, 2);
        assert_eq!(feb2024.len(), 42);
        assert_eq!(feb2024.iter().filter(|c| c.is_some()).count(), 29);
        assert!(feb2024.contains(&Some(29)));
        // 2024-02-01 was a Thursday: Monday-first offset 3.
        assert_eq!(feb2024[3], Some(1));

        let feb2100 = month_grid(2100, 2);
        assert_eq!(feb2100.len(), 42);
        assert_eq!(feb2100.iter().filter(|c| c.is_some()).count(), 28);
        assert!(!feb2100.contains(&Some(29)));
        // 2100-02-01 is a Monday: Monday-first offset 0.
        assert_eq!(feb2100[0], Some(1));
    }

    #[test]
    fn month_grid_always_42_cells() {
        for (year, month) in [
            (2026, 1),
            (2026, 12),
            (2024, 2),
            (2100, 2),
            (1970, 1),
            (1999, 6),
            (2000, 2),
        ] {
            assert_eq!(month_grid(year, month).len(), 42, "{year}-{month}");
        }
        // Out-of-range month: still 42 cells, all blank.
        let invalid = month_grid(2026, 13);
        assert_eq!(invalid.len(), 42);
        assert!(invalid.iter().all(|c| c.is_none()));
    }

    #[test]
    fn next_prev_month_rollovers() {
        assert_eq!(next_month(2026, 12), (2027, 1));
        assert_eq!(prev_month(2026, 1), (2025, 12));
        assert_eq!(next_month(2026, 6), (2026, 7));
        assert_eq!(prev_month(2026, 6), (2026, 5));
        assert_eq!(next_month(2026, 1), (2026, 2));
        assert_eq!(prev_month(2026, 12), (2026, 11));
        for (y, m) in [(2026, 12), (2026, 1), (2024, 2)] {
            assert_eq!(prev_month(next_month(y, m).0, next_month(y, m).1), (y, m));
            assert_eq!(next_month(prev_month(y, m).0, prev_month(y, m).1), (y, m));
        }
    }

    #[test]
    fn daily_date_of_valid_root_and_nested() {
        assert_eq!(daily_date_of("2026-12-10.md"), Some((2026, 12, 10)));
        assert_eq!(daily_date_of("2024-02-29.md"), Some((2024, 2, 29)));
        // Decision: basename anywhere in the vault counts.
        assert_eq!(
            daily_date_of("journal/2026-12-10.md"),
            Some((2026, 12, 10))
        );
        assert_eq!(
            daily_date_of("daily/2024/2000-02-29.md"),
            Some((2000, 2, 29))
        );
    }

    #[test]
    fn daily_date_of_rejects_invalid() {
        for id in [
            "2026-13-40.md",     // month and day out of range
            "2026-02-30.md",     // impossible day (round-trip check)
            "2100-02-29.md",     // 2100 is not a leap year
            "2023-02-29.md",     // not a leap year
            "2026-00-10.md",     // month 0
            "2026-12-00.md",     // day 0
            "2026-1-1.md",       // not 4-2-2 digits
            "2026-12-1.md",      // short day
            "026-12-10.md",      // short year
            "12026-12-10.md",    // long year
            "Meeting Notes.md",  // ordinary note name
            "2026-12-10.txt",    // wrong extension
            "2026-12-10.MD",     // extension is case-sensitive
            "2026-12-10.md.bak", // trailing suffix
            "2026/12/10.md",     // slashes: basename is not a date
            "journal/notes.md",  // nested non-daily
            "",
        ] {
            assert_eq!(daily_date_of(id), None, "id={id}");
        }
    }

    fn sample_stats() -> VaultStats {
        VaultStats {
            notes: 27,
            total_links: 58,
            unresolved_links: 4,
            distinct_tags: 16,
            ..VaultStats::default()
        }
    }

    #[test]
    fn stats_headline_format() {
        assert_eq!(
            stats_headline(&sample_stats()),
            "Notes 27 · Links 58 · Unresolved 4 · Tags 16"
        );
        assert_eq!(
            stats_headline(&VaultStats::default()),
            "Notes 0 · Links 0 · Unresolved 0 · Tags 0"
        );
    }

    #[test]
    fn stats_stem_strips_dirs_and_md() {
        assert_eq!(stats_stem("a/b/Home.md"), "Home");
        assert_eq!(stats_stem("Welcome.md"), "Welcome");
        assert_eq!(stats_stem("noext"), "noext");
        assert_eq!(stats_stem("folder/Orphan.md"), "Orphan");
    }

    #[test]
    fn orphan_more_label_cases() {
        assert_eq!(orphan_more_label(5, 3), Some("+2 more".to_string()));
        assert_eq!(orphan_more_label(4, 3), Some("+1 more".to_string()));
        assert_eq!(orphan_more_label(3, 3), None);
        assert_eq!(orphan_more_label(0, 0), None);
        assert_eq!(orphan_more_label(2, 3), None);
        assert_eq!(orphan_more_label(1, 0), Some("+1 more".to_string()));
    }

    // -- vault_stats: app-side composition (Index -> cached VaultStats ->
    // panel helpers). Core Index::stats semantics are pinned in
    // markdown-index; the tests above use hand-built VaultStats. These
    // pin the data the inspector/home actually render (.take(5) lists,
    // orphan "+N more") derived from a real index.

    #[test]
    fn vault_stats_cached_from_index_headline_and_lists() {
        // fixture_index: A links [[B]] (resolved) + [[Missing]], B links
        // [[Missing]]/[[Ghost]], C links [[A]] (resolved); no tags.
        let stats = fixture_index().stats();
        assert_eq!(
            stats_headline(&stats),
            "Notes 3 · Links 2 · Unresolved 3 · Tags 0"
        );
        // A and B each have one backlink; tie breaks by id ascending.
        assert_eq!(
            stats.most_linked,
            vec![("A.md".to_string(), 1), ("B.md".to_string(), 1)]
        );
        assert!(stats.most_tagged.is_empty());
        assert!(stats.orphan_notes.is_empty());
    }

    #[test]
    fn vault_stats_orphans_drive_more_label() {
        let mut index = Index::default();
        index.upsert(&"a.md".to_string(), &parse_note("[[b]] #t1"));
        index.upsert(&"b.md".to_string(), &parse_note("#t1"));
        for id in ["o1.md", "o2.md", "o3.md", "o4.md"] {
            index.upsert(&id.to_string(), &parse_note(""));
        }
        let stats = index.stats();
        assert_eq!(
            stats_headline(&stats),
            "Notes 6 · Links 1 · Unresolved 0 · Tags 1"
        );
        assert_eq!(stats.most_linked, vec![("b.md".to_string(), 1)]);
        assert_eq!(stats.most_tagged, vec![("t1".to_string(), 2)]);
        // Only o1..o4 have no resolved edges in either direction.
        assert_eq!(
            stats.orphan_notes,
            vec![
                "o1.md".to_string(),
                "o2.md".to_string(),
                "o3.md".to_string(),
                "o4.md".to_string()
            ]
        );
        // Same shown/+more math as the inspector and home sections.
        let shown = stats.orphan_notes.len().min(3);
        assert_eq!(
            orphan_more_label(stats.orphan_notes.len(), shown),
            Some("+1 more".to_string())
        );
        assert_eq!(stats_stem(&stats.orphan_notes[0]), "o1");
    }

    #[test]
    fn selection_stats_counts_chars_and_words() {
        assert_eq!(selection_stats("hello world"), (11, 2));
        assert_eq!(selection_stats(""), (0, 0));
        assert_eq!(selection_stats("   "), (3, 0));
        // split_whitespace semantics == whole-note word count semantics.
        assert_eq!(selection_stats("  spaced   out  "), (16, 2));
        assert_eq!(selection_stats("one\ntwo\nthree"), (13, 3));
        // Chars are scalar values: emoji counts once.
        assert_eq!(selection_stats("a😀 b"), (4, 2));
    }

    #[test]
    fn selection_label_pluralization_and_empty() {
        assert_eq!(selection_label(""), None);
        assert_eq!(
            selection_label("x").as_deref(),
            Some("Sel 1 char · 1 word")
        );
        assert_eq!(
            selection_label("hello world").as_deref(),
            Some("Sel 11 chars · 2 words")
        );
        // Whitespace-only still labels: something WAS selected.
        assert_eq!(
            selection_label("   ").as_deref(),
            Some("Sel 3 chars · 0 words")
        );
    }

    // -- perf follow-up (wave4): preview gate, word-count cache,
    // editor-action clone skip, graph layout reuse. Predicates are
    // factored out of `refresh_derived`/`update`/`build_graph` for
    // testability (house style); the wiring itself is covered by
    // code inspection against the call sites named in each helper.

    #[test]
    fn should_render_preview_only_in_preview_mode() {
        assert!(!should_render_preview(CenterMode::Editor));
        assert!(should_render_preview(CenterMode::Preview));
        assert!(!should_render_preview(CenterMode::Graph));
    }

    #[test]
    fn count_words_uses_split_whitespace_semantics() {
        assert_eq!(count_words(""), 0);
        assert_eq!(count_words("   \n\t "), 0);
        assert_eq!(count_words("word"), 1);
        assert_eq!(count_words("a  b\n c"), 3);
    }

    #[test]
    fn action_may_change_text_only_for_edit_actions() {
        // Non-edit actions never mutate the buffer: the handler
        // must skip its before/after text() clones for these.
        assert!(!action_may_change_text(&text_editor::Action::Move(
            text_editor::Motion::Right
        )));
        assert!(!action_may_change_text(&text_editor::Action::Select(
            text_editor::Motion::WordRight
        )));
        assert!(!action_may_change_text(&text_editor::Action::SelectWord));
        assert!(!action_may_change_text(&text_editor::Action::SelectLine));
        assert!(!action_may_change_text(&text_editor::Action::SelectAll));
        assert!(!action_may_change_text(&text_editor::Action::Scroll {
            lines: 3
        }));
        // Every Edit variant can change text (even if a given one
        // turns out to be a no-op, detected by the clone-compare).
        assert!(action_may_change_text(&text_editor::Action::Edit(
            text_editor::Edit::Insert('x')
        )));
        assert!(action_may_change_text(&text_editor::Action::Edit(
            text_editor::Edit::Enter
        )));
        assert!(action_may_change_text(&text_editor::Action::Edit(
            text_editor::Edit::Backspace
        )));
        assert!(action_may_change_text(&text_editor::Action::Edit(
            text_editor::Edit::Delete
        )));
        assert!(action_may_change_text(&text_editor::Action::Edit(
            text_editor::Edit::Indent
        )));
        assert!(action_may_change_text(&text_editor::Action::Edit(
            text_editor::Edit::Unindent
        )));
        assert!(action_may_change_text(&text_editor::Action::Edit(
            text_editor::Edit::Paste(Arc::new("x".to_string()))
        )));
    }

    #[test]
    fn graph_ids_match_requires_same_ids_in_same_order() {
        let data = GraphData::new(
            vec![
                GraphNode::new("a.md", "A"),
                GraphNode::new("folder/b.md", "B"),
            ],
            vec![],
        );
        // Same ids/order, different edges: reuse is exactly this case.
        let same = GraphData::new(
            vec![
                GraphNode::new("a.md", "A"),
                GraphNode::new("folder/b.md", "B"),
            ],
            vec![(0, 1)],
        );
        let reversed = GraphData::new(
            vec![
                GraphNode::new("folder/b.md", "B"),
                GraphNode::new("a.md", "A"),
            ],
            vec![],
        );
        let subset = GraphData::new(vec![GraphNode::new("a.md", "A")], vec![]);
        let empty = GraphData::default();
        assert!(graph_ids_match(Some(&data), &same));
        assert!(!graph_ids_match(Some(&data), &reversed));
        assert!(!graph_ids_match(Some(&data), &subset));
        assert!(!graph_ids_match(None, &same));
        assert!(graph_ids_match(Some(&GraphData::default()), &empty));
        // Local-graph rebase pin: a Global graph (files order:
        // [a.md, folder/b.md]) must not reuse its layout for a
        // Local node list with a different sequence (center-first
        // `reversed`, or the smaller `subset` above), while a
        // Local->Local rebuild with the identical sequence may.
        assert!(graph_ids_match(Some(&reversed), &reversed));
    }

    #[test]
    fn recent_labels_dedupes_preserving_order_and_cap() {
        let recents = vec![
            "b.md".to_string(),
            "a.md".to_string(),
            "b.md".to_string(),
            "c.md".to_string(),
            "a.md".to_string(),
        ];
        assert_eq!(recent_labels(&recents, 2), ["b.md", "a.md"]);
        assert_eq!(recent_labels(&recents, 10), ["b.md", "a.md", "c.md"]);
        assert_eq!(recent_labels(&recents, 5), ["b.md", "a.md", "c.md"]);
    }

    #[test]
    fn recent_labels_empty_and_zero_cap() {
        assert!(recent_labels(&[], 5).is_empty());
        assert!(recent_labels(&["a.md".to_string()], 0).is_empty());
    }

    // -- sidebar tag browser ---------------------------------------------------
    //
    // Pure row logic only. The OpenTag click flow (exact-ID dropdown) is
    // the pre-existing inspector behaviour, exercised by manual QA.

    fn tags(n: usize) -> Vec<(String, usize)> {
        (0..n).map(|i| (format!("tag{i:03}"), i + 1)).collect()
    }

    #[test]
    fn format_tag_row_matches_inspector_label() {
        assert_eq!(format_tag_row("rustanium", 6), "rustanium (6)");
        assert_eq!(format_tag_row("orphan", 1), "orphan (1)");
        assert_eq!(format_tag_row("a/b-tag", 42), "a/b-tag (42)");
        // Count 0 never comes from all_tags (see helper docs); the
        // formatter itself is total and renders it plainly.
        assert_eq!(format_tag_row("zero", 0), "zero (0)");
    }

    #[test]
    fn tag_row_limit_collapsed_and_expanded() {
        assert_eq!(TAG_COLLAPSED_LIMIT, 12);
        assert_eq!(TAG_EXPANDED_LIMIT, 200);
        assert_eq!(tag_row_limit(false), 12);
        assert_eq!(tag_row_limit(true), 200);
    }

    #[test]
    fn take_tag_rows_under_both_caps() {
        let few = tags(5);
        let (visible, hidden) = take_tag_rows(&few, false);
        assert_eq!(visible.len(), 5);
        assert_eq!(hidden, 0);
        assert_eq!(visible, few.as_slice());
        let (visible, hidden) = take_tag_rows(&few, true);
        assert_eq!(visible.len(), 5);
        assert_eq!(hidden, 0);
        // Empty vault: no rows, nothing hidden (section stays hidden).
        let none: Vec<(String, usize)> = Vec::new();
        let (visible, hidden) = take_tag_rows(&none, false);
        assert!(visible.is_empty());
        assert_eq!(hidden, 0);
    }

    #[test]
    fn take_tag_rows_over_collapsed_cap() {
        let many = tags(30);
        let (visible, hidden) = take_tag_rows(&many, false);
        assert_eq!(visible.len(), TAG_COLLAPSED_LIMIT);
        assert_eq!(hidden, 18);
        // Order preserved (all_tags alphabetical order, never re-sorted).
        assert_eq!(visible[0].0, "tag000");
        assert_eq!(visible[11].0, "tag011");
        // Expanded shows all 30 (under the 200 render cap).
        let (visible, hidden) = take_tag_rows(&many, true);
        assert_eq!(visible.len(), 30);
        assert_eq!(hidden, 0);
    }

    #[test]
    fn take_tag_rows_over_expanded_cap() {
        let lots = tags(250);
        let (visible, hidden) = take_tag_rows(&lots, true);
        assert_eq!(visible.len(), TAG_EXPANDED_LIMIT);
        assert_eq!(hidden, 50); // rendered as the muted "+50 more" line
        assert_eq!(visible[199].0, "tag199");
        let (visible, hidden) = take_tag_rows(&lots, false);
        assert_eq!(visible.len(), TAG_COLLAPSED_LIMIT);
        assert_eq!(hidden, 238);
    }

    #[test]
    fn take_tag_rows_exact_cap_boundaries() {
        let at_collapsed = tags(12);
        let (visible, hidden) = take_tag_rows(&at_collapsed, false);
        assert_eq!(visible.len(), 12);
        assert_eq!(hidden, 0); // no "Show all" button at exactly 12
        let at_expanded = tags(200);
        let (visible, hidden) = take_tag_rows(&at_expanded, true);
        assert_eq!(visible.len(), 200);
        assert_eq!(hidden, 0); // no "+N more" line at exactly 200
    }

    // -- cluster5 test helpers (consolidated; from the original
    // unresolved-dashboard / content-search patches, whose separate
    // test mods the combined patch flattened without their helpers) --
    fn fixture_index() -> Index {
        // A links [[Missing]] (broken) and [[B]] (resolves);
        // B links [[Missing]] and [[Ghost]] (both broken);
        // C is clean (links [[A]], resolves).
        let mut index = Index::default();
        for (id, text) in [
            ("A.md", "# A\nSee [[Missing]] and [[B]].\n"),
            ("B.md", "# B\n[[Missing]] then [[Ghost]].\n"),
            ("C.md", "# C\nClean link to [[A]].\n"),
        ] {
            let parsed = parse_note(text);
            index.upsert(&id.to_string(), &parsed);
        }
        index
    }

    fn hit(id: &str, line_no: usize, snippet: &str) -> SearchHit {
        SearchHit {
            id: id.to_string(),
            line_no,
            snippet: snippet.to_string(),
        }
    }

    fn note(id: &str) -> DropdownItem {
        DropdownItem::Note(id.to_string())
    }

    // -- unresolved dashboard (consolidated into single mod tests) --
    #[test]
    fn collect_unresolved_exact_rows_in_id_order() {
        let index = fixture_index();
        let ids = vec!["A.md".to_string(), "B.md".to_string(), "C.md".to_string()];
        let (rows, total) = collect_unresolved(&index, &ids, UNRESOLVED_CAP);
        // No dedupe across notes: [[Missing]] appears once per
        // linking note; within-note order is first-appearance.
        assert_eq!(
            rows,
            vec![
                ("A.md".to_string(), "Missing".to_string()),
                ("B.md".to_string(), "Missing".to_string()),
                ("B.md".to_string(), "Ghost".to_string()),
            ]
        );
        assert_eq!(total, 3);
    }

    #[test]
    fn collect_unresolved_cap_truncates_rows_not_total() {
        let index = fixture_index();
        let ids = vec!["A.md".to_string(), "B.md".to_string(), "C.md".to_string()];
        let (rows, total) = collect_unresolved(&index, &ids, 2);
        // Cap stops storage mid-B, but the total stays exact.
        assert_eq!(
            rows,
            vec![
                ("A.md".to_string(), "Missing".to_string()),
                ("B.md".to_string(), "Missing".to_string()),
            ]
        );
        assert_eq!(total, 3);
        let (rows0, total0) = collect_unresolved(&index, &ids, 0);
        assert!(rows0.is_empty());
        assert_eq!(total0, 3);
    }

    #[test]
    fn collect_unresolved_empty_and_unknown_ids() {
        let index = Index::default();
        let (rows, total) = collect_unresolved(&index, &[], UNRESOLVED_CAP);
        assert!(rows.is_empty());
        assert_eq!(total, 0);
        // Unknown ids resolve to no unresolved rows (index API).
        let (rows, total) =
            collect_unresolved(&index, &["Nope.md".to_string()], UNRESOLVED_CAP);
        assert!(rows.is_empty());
        assert_eq!(total, 0);
    }

    #[test]
    fn unresolved_caps_are_sane() {
        assert_eq!(UNRESOLVED_CAP, 200);
        assert_eq!(UNRESOLVED_DISPLAY_CAP, 20);
    }

    // -- list continuation (consolidated into single mod tests) --
    #[test]
    fn bullet_variants_preserve_marker_and_indent() {
        assert_eq!(continuation_prefix("- item").as_deref(), Some("- "));
        assert_eq!(continuation_prefix("* item").as_deref(), Some("* "));
        assert_eq!(continuation_prefix("+ item").as_deref(), Some("+ "));
        assert_eq!(continuation_prefix("  - nested").as_deref(), Some("  - "));
        assert_eq!(continuation_prefix("\t* tabbed").as_deref(), Some("\t* "));
    }

    #[test]
    fn ordered_increment_preserves_delimiter() {
        assert_eq!(continuation_prefix("1. first").as_deref(), Some("2. "));
        assert_eq!(continuation_prefix("9. ninth").as_deref(), Some("10. "));
        assert_eq!(continuation_prefix("3) third").as_deref(), Some("4) "));
        assert_eq!(continuation_prefix("  99. deep").as_deref(), Some("  100. "));
    }

    #[test]
    fn task_next_is_always_unchecked() {
        assert_eq!(continuation_prefix("- [ ] todo").as_deref(), Some("- [ ] "));
        assert_eq!(continuation_prefix("- [x] done").as_deref(), Some("- [ ] "));
        assert_eq!(continuation_prefix("- [X] done").as_deref(), Some("- [ ] "));
        assert_eq!(continuation_prefix("  * [x] done").as_deref(), Some("  * [ ] "));
    }

    #[test]
    fn non_list_lines_have_no_continuation() {
        for line in [
            "hello world",
            "",
            "   ",
            "-nospace",
            "1.nospace",
            "1)nospace",
            "> - quoted",
            "# heading",
        ] {
            assert_eq!(continuation_prefix(line), None, "line {line:?}");
        }
        // Digits + '.' + space is an ordered marker by shape, whatever the
        // digits mean in prose.
        assert_eq!(continuation_prefix("2026. year").as_deref(), Some("2027. "));
    }

    #[test]
    fn empty_list_item_detection() {
        assert_eq!(empty_list_item("-"), Some((0, 1)));
        assert_eq!(empty_list_item("- "), Some((0, 1)));
        assert_eq!(empty_list_item("  - [ ]  "), Some((2, 7)));
        assert_eq!(empty_list_item("- [x]"), Some((0, 5)));
        assert_eq!(empty_list_item("12. "), Some((0, 3)));
        assert_eq!(empty_list_item("- item"), None);
        assert_eq!(empty_list_item("- [ ] todo"), None);
        assert_eq!(empty_list_item("plain"), None);
        assert_eq!(empty_list_item(""), None);
        assert_eq!(empty_list_item("   "), None);
        // Parse-level, continuation_prefix still yields a prefix for a bare
        // marker; empty-exit precedence lives in should_continue/wiring.
        assert_eq!(continuation_prefix("-").as_deref(), Some("- "));
    }

    #[test]
    fn should_continue_only_at_end_of_nonempty_item() {
        assert_eq!(should_continue("- item", 6).as_deref(), Some("- "));
        assert_eq!(should_continue("- item", 3), None); // mid-line split
        assert_eq!(should_continue("- item  ", 8).as_deref(), Some("- ")); // trailing ws, cursor at end
        assert_eq!(should_continue("- item  ", 6).as_deref(), Some("- ")); // cursor at content end
        assert_eq!(should_continue("- [ ] a", 7).as_deref(), Some("- [ ] "));
        assert_eq!(should_continue("9. ninth", 8).as_deref(), Some("10. "));
        assert_eq!(should_continue("-", 1), None); // empty item -> exit path
        assert_eq!(should_continue("- ", 2), None); // empty item -> exit path
        assert_eq!(should_continue("- [ ]", 5), None); // empty task -> exit
        assert_eq!(should_continue("plain", 5), None);
        assert_eq!(should_continue("- item", 99), None); // col past end
    }

    #[test]
    fn should_continue_unicode_boundary_safe() {
        // "- café": bytes '-'0 ' '1 'c'2 'a'3 'f'4, é = bytes 5..7, len 7.
        assert_eq!(should_continue("- café", 7).as_deref(), Some("- "));
        assert_eq!(should_continue("- café", 6), None); // inside é: no panic
        assert_eq!(should_continue("- café", 5), None); // mid-line
    }

    // -- zen mode (consolidated into single mod tests) --
    #[test]
    fn zen_hides_all_chrome_regardless_of_panel_flags() {
        // (topbar, left, right, status) all hidden in zen, whatever the
        // underlying panel flags say.
        assert_eq!(zen_visibility(true, true, true), (false, false, false, false));
        assert_eq!(zen_visibility(true, true, false), (false, false, false, false));
        assert_eq!(zen_visibility(true, false, true), (false, false, false, false));
        assert_eq!(zen_visibility(true, false, false), (false, false, false, false));
    }

    #[test]
    fn zen_off_mirrors_panel_flags() {
        // Topbar + status always visible; sidebars mirror their flags.
        assert_eq!(zen_visibility(false, true, true), (true, true, true, true));
        assert_eq!(zen_visibility(false, true, false), (true, true, false, true));
        assert_eq!(zen_visibility(false, false, true), (true, false, true, true));
        assert_eq!(zen_visibility(false, false, false), (true, false, false, true));
    }
    #[test]
    fn merge_orders_titles_first_and_caps_both() {
        let out = merge_results(
            vec!["a.md".into(), "b.md".into(), "c.md".into()],
            vec![
                hit("x.md", 1, "one"),
                hit("y.md", 2, "two"),
                hit("z.md", 3, "three"),
            ],
            2,
            2,
        );
        assert_eq!(
            out,
            vec![
                note("a.md"),
                note("b.md"),
                DropdownItem::Hit(hit("x.md", 1, "one")),
                DropdownItem::Hit(hit("y.md", 2, "two")),
            ]
        );
    }

    #[test]
    fn merge_keeps_hit_for_title_note() {
        // Snippet value: a note may appear as a title row AND as a hit row.
        let out = merge_results(vec!["a.md".into()], vec![hit("a.md", 3, "needle")], 8, 8);
        assert_eq!(
            out,
            vec![note("a.md"), DropdownItem::Hit(hit("a.md", 3, "needle"))]
        );
    }

    #[test]
    fn merge_dedupes_same_id_and_line_first_wins() {
        let out = merge_results(
            vec![],
            vec![
                hit("a.md", 3, "first"),
                hit("a.md", 3, "second"),
                hit("a.md", 4, "other"),
            ],
            8,
            8,
        );
        assert_eq!(
            out,
            vec![
                DropdownItem::Hit(hit("a.md", 3, "first")),
                DropdownItem::Hit(hit("a.md", 4, "other")),
            ]
        );
    }

    #[test]
    fn merge_empty_and_hits_only() {
        assert!(merge_results(vec![], vec![], 8, 8).is_empty());
        let out = merge_results(vec![], vec![hit("a.md", 1, "x")], 8, 8);
        assert_eq!(out, vec![DropdownItem::Hit(hit("a.md", 1, "x"))]);
    }

    #[test]
    fn merge_zero_caps() {
        // Caps honored even at zero (defensive; production callers pass 8/8).
        assert!(merge_results(vec!["a.md".into()], vec![hit("a.md", 1, "x")], 0, 0).is_empty());
    }

    // -- vault ZIP backup helpers -------------------------------------------
    //
    // Pure naming/manifest/destination logic only. Archive byte validity
    // (zip crate round-trip) and the handler's file IO are not covered
    // here — manual QA via `unzip -l` after integrator build.

    #[test]
    fn backup_zip_entry_name_is_identity() {
        assert_eq!(zip_entry_name("folder/Only Note.md"), "folder/Only Note.md");
        assert_eq!(zip_entry_name("Emoji 🚀 Launch.md"), "Emoji 🚀 Launch.md");
        assert_eq!(zip_entry_name("日本語 ノート.md"), "日本語 ノート.md");
        assert_eq!(zip_entry_name("a/b/c.md"), "a/b/c.md");
    }

    #[test]
    fn backup_zip_manifest_and_stem_known_timestamp() {
        // 1_796_864_461 = 2026-12-10 01:01:01 UTC (day 20797 + 3661s).
        let secs = 1_796_864_461;
        assert_eq!(
            manifest_text("MyVault", 3, secs),
            "Rustanium vault backup\ncreated: 2026-12-10 01:01:01 UTC\nvault: MyVault\nnotes: 3\n"
        );
        assert_eq!(
            backup_zip_stem("MyVault", secs),
            "rustanium-backup-MyVault-20261210-010101"
        );
        // Epoch corner.
        assert_eq!(
            manifest_text("v", 0, 0),
            "Rustanium vault backup\ncreated: 1970-01-01 00:00:00 UTC\nvault: v\nnotes: 0\n"
        );
    }

    #[test]
    fn backup_zip_unique_path_free_suffix_and_exhausted() {
        let parent = Path::new("/tmp/parent");
        let stem = "rustanium-backup-vault-20261210-010101";
        let taken: HashSet<PathBuf> = HashSet::new();
        assert_eq!(
            unique_zip_path(parent, stem, |p| taken.contains(p)),
            Some(parent.join(format!("{stem}.zip")))
        );
        let mut taken: HashSet<PathBuf> = HashSet::new();
        taken.insert(parent.join(format!("{stem}.zip")));
        assert_eq!(
            unique_zip_path(parent, stem, |p| taken.contains(p)),
            Some(parent.join(format!("{stem} 2.zip")))
        );
        for n in 2..=100u32 {
            taken.insert(parent.join(format!("{stem} {n}.zip")));
        }
        assert_eq!(unique_zip_path(parent, stem, |p| taken.contains(p)), None);
    }

    #[test]
    fn backup_zip_parent_of_root_cases() {
        assert_eq!(
            parent_of_root(Path::new("/home/user/Documents/MyVault")),
            Some(PathBuf::from("/home/user/Documents"))
        );
        assert_eq!(parent_of_root(Path::new("/")), None);
        assert_eq!(
            parent_of_root(Path::new("/MyVault")),
            Some(PathBuf::from("/"))
        );
    }

    #[test]
    fn create_allowed_debounce_window() {
        let t0 = Instant::now();
        // No create accepted yet: always allowed.
        assert!(create_allowed(None, t0));
        // Inside the 500ms window: rejected (100ms and 499ms).
        assert!(!create_allowed(Some(t0), t0 + Duration::from_millis(100)));
        assert!(!create_allowed(Some(t0), t0 + Duration::from_millis(499)));
        // Boundary (exactly 500ms) and well past it: allowed.
        assert!(create_allowed(Some(t0), t0 + Duration::from_millis(500)));
        assert!(create_allowed(Some(t0), t0 + Duration::from_secs(2)));
    }

    // -- search-hit jump target -------------------------------------------
    //
    // Pure clamp logic only; `jump_to_hit_line`/`open_hit` themselves
    // need the GUI/editor (manual QA, see SEARCH_HIT_JUMP.md).

    #[test]
    fn jump_target_line_zero_and_one_map_to_first_line() {
        assert_eq!(jump_target_line(0, 10), 0); // defensive: 0 treated as 1
        assert_eq!(jump_target_line(1, 10), 0);
    }

    #[test]
    fn jump_target_line_mid_document() {
        assert_eq!(jump_target_line(5, 10), 4);
        assert_eq!(jump_target_line(10, 10), 9);
    }

    #[test]
    fn jump_target_line_beyond_end_clamps_to_last() {
        assert_eq!(jump_target_line(11, 10), 9);
        assert_eq!(jump_target_line(9999, 10), 9);
    }

    #[test]
    fn jump_target_line_zero_total_is_zero() {
        assert_eq!(jump_target_line(0, 0), 0);
        assert_eq!(jump_target_line(1, 0), 0);
        assert_eq!(jump_target_line(42, 0), 0);
    }

    // -- unlinked panel (wave4-cluster6 port of d57e393; own zone) --
    #[test]
    fn visible_unlinked_caps_and_counts() {
        let list: Vec<String> = (0..25).map(|i| format!("n{i}.md")).collect();
        // Inspector cap pinned at 5 (audit R1): 20 rows pushed the
        // sections below Unlinked mentions under the fold.
        assert_eq!(UNLINKED_MAX_SHOWN, 5);
        assert_eq!(visible_unlinked(&list, UNLINKED_MAX_SHOWN), (5, 20));
        assert_eq!(visible_unlinked(&list, 20), (20, 5));
        assert_eq!(visible_unlinked(&list, 25), (25, 0));
        assert_eq!(visible_unlinked(&list, 100), (25, 0));
    }

    #[test]
    fn visible_unlinked_empty_and_zero_cap() {
        assert_eq!(visible_unlinked(&[], 20), (0, 0));
        assert_eq!(visible_unlinked(&["a.md".to_string()], 0), (0, 1));
    }

    // -- find in note (consolidated into single mod tests) --
    fn pos(line: usize, byte_col: usize) -> MatchPos {
        MatchPos { line, byte_col }
    }

    #[test]
    fn find_basic_positions_across_lines() {
        let text = "foo\nBar foo\nFOO foo";
        assert_eq!(
            find_in_text(text, "foo"),
            vec![pos(0, 0), pos(1, 4), pos(2, 0), pos(2, 4)]
        );
    }

    #[test]
    fn find_is_ascii_insensitive_but_non_ascii_exact() {
        // Same limitation as the highlighter overlay (shared semantics):
        // ASCII letters fold, non-ASCII must match byte-for-byte.
        let text = "café CAFÉ Cafe";
        // Query "CAFÉ" folds to "cafÉ": hits only the É word (byte 6).
        assert_eq!(find_in_text(text, "CAFÉ"), vec![pos(0, 6)]);
        // Query "cafe" hits only the ASCII word at byte 12.
        assert_eq!(find_in_text(text, "cafe"), vec![pos(0, 12)]);
    }

    #[test]
    fn find_byte_col_is_in_original_text_bytes() {
        // "café" = 3 ASCII bytes + 2-byte é, so "foo" starts at byte 5.
        assert_eq!(find_in_text("caféfoo", "foo"), vec![pos(0, 5)]);
    }

    #[test]
    fn find_empty_query_and_no_match() {
        assert!(find_in_text("foo foo", "").is_empty());
        assert!(find_in_text("foo", "bar").is_empty());
        assert!(find_in_text("foo", "a much longer query").is_empty());
        assert!(find_in_text("", "foo").is_empty());
    }

    #[test]
    fn find_non_overlapping_left_to_right() {
        assert_eq!(find_in_text("aaaa", "aa"), vec![pos(0, 0), pos(0, 2)]);
    }

    #[test]
    fn find_handles_crlf_line_endings() {
        // lines() strips the \r; byte cols are within-line offsets.
        assert_eq!(
            find_in_text("a foo\r\nfoo bar", "foo"),
            vec![pos(0, 2), pos(1, 0)]
        );
    }

    // -- word-at-cursor highlight (consolidated into single mod tests) --
    #[test]
    fn word_at_mid_word_and_edges() {
        assert_eq!(word_at("hello world", 3).as_deref(), Some("hello"));
        assert_eq!(word_at("hello world", 0).as_deref(), Some("hello"));
        assert_eq!(word_at("say hello", 9).as_deref(), Some("hello")); // at end
        assert_eq!(word_at("say hello", 99).as_deref(), Some("hello")); // clamped
        assert_eq!(word_at("hello world", 6).as_deref(), Some("world"));
    }

    #[test]
    fn word_at_caret_after_word_counts_but_space_punct_do_not() {
        // Caret immediately after a word (byte col on the following
        // space/punctuation boundary right after the last word char).
        assert_eq!(word_at("hello world", 5).as_deref(), Some("hello"));
        assert_eq!(word_at("hello, world", 5).as_deref(), Some("hello"));
        // Caret on a space whose previous char is not a word char.
        assert_eq!(word_at("hello  world", 6), None);
        assert_eq!(word_at("hello, world", 6), None);
        assert_eq!(word_at("- item", 1), None); // on the space after '-'
        assert_eq!(word_at("", 0), None);
    }

    #[test]
    fn word_at_underscore_digits_and_unicode() {
        assert_eq!(word_at("snake_case", 3).as_deref(), Some("snake_case"));
        assert_eq!(word_at("abc123 rest", 4).as_deref(), Some("abc123"));
        // é is alphanumeric (2 bytes, cols 2..4 in "café"): caret at its
        // start anchors inside the word.
        assert_eq!(word_at("café-au-lait", 2).as_deref(), Some("café"));
        // Emoji is not a word char: neighbours resolve independently.
        assert_eq!(word_at("x😀y", 5).as_deref(), Some("y"));
        assert_eq!(word_at("x😀y", 0).as_deref(), Some("x"));
    }

    #[test]
    fn word_at_mid_char_byte_col_clamps_down() {
        // "héllo": é = bytes 1..3. Caret at byte 2 (mid-é) clamps to 1,
        // whose char is the word char é -> the whole word.
        assert_eq!(word_at("héllo", 2).as_deref(), Some("héllo"));
    }

    // -- replace in note (Ctrl+H; befbf5d tests, consolidated into the
    // single `mod tests` — no new module or helpers duplicated) --
    #[test]
    fn replace_first_replaces_only_first_match() {
        assert_eq!(
            replace_first("foo bar foo", "foo", "baz"),
            Some("baz bar foo".to_string())
        );
        assert_eq!(replace_first("foo", "bar", "baz"), None);
    }

    #[test]
    fn replace_all_replaces_every_match_and_counts() {
        assert_eq!(
            replace_all("foo bar foo", "foo", "baz"),
            (2, "baz bar baz".to_string())
        );
        assert_eq!(replace_all("foo", "bar", "baz"), (0, "foo".to_string()));
    }

    #[test]
    fn replace_empty_query_is_noop() {
        assert_eq!(replace_first("foo", "", "baz"), None);
        assert_eq!(replace_all("foo", "", "baz"), (0, "foo".to_string()));
    }

    #[test]
    fn replace_overlap_semantics_match_find() {
        // Non-overlapping on the ORIGINAL text; replacements are
        // never rescanned, so this terminates with a defined result.
        assert_eq!(replace_all("aaaa", "aa", "a"), (2, "aa".to_string()));
        assert_eq!(replace_all("a a", "a", "aa"), (2, "aa aa".to_string()));
    }

    #[test]
    fn replace_is_ascii_case_insensitive_like_find() {
        // Matched substrings in the original case are replaced by
        // the replacement verbatim.
        assert_eq!(
            replace_all("Foo FOO foo", "foo", "x"),
            (3, "x x x".to_string())
        );
    }

    #[test]
    fn replace_handles_unicode_text_and_multiline() {
        // ASCII query in text with multibyte chars before the match:
        // absolute offsets must stay on char boundaries.
        assert_eq!(
            replace_all("café Foo café", "foo", "x"),
            (1, "café x café".to_string())
        );
        assert_eq!(
            replace_all("a\nFoo\nb foo", "foo", "bar"),
            (2, "a\nbar\nb bar".to_string())
        );
        // CRLF line endings survive replacement byte-for-byte.
        assert_eq!(
            replace_all("Foo\r\nfoo", "foo", "x"),
            (2, "x\r\nx".to_string())
        );
    }

    // -- command palette (consolidated into single mod tests) ---------------

    #[test]
    fn palette_commands_integrity_all_entries_map() {
        assert_eq!(COMMANDS.len(), 10);
        let mut seen = HashSet::new();
        for command in COMMANDS {
            assert!(seen.insert(command.id), "duplicate id {}", command.id);
            assert!(
                command_message(command.id).is_some(),
                "command {} must map to a message",
                command.id
            );
        }
    }

    #[test]
    fn palette_command_message_mapping_specific() {
        assert!(matches!(command_message("toggle-left"), Some(Message::ToggleLeft)));
        assert!(matches!(command_message("toggle-right"), Some(Message::ToggleRight)));
        assert!(matches!(command_message("show-editor"), Some(Message::ShowEditor)));
        assert!(matches!(command_message("toggle-preview"), Some(Message::TogglePreview)));
        assert!(matches!(command_message("show-graph"), Some(Message::ShowGraph)));
        assert!(matches!(command_message("create-note"), Some(Message::CreateNote)));
        assert!(matches!(command_message("focus-search"), Some(Message::FocusSearch)));
        assert!(matches!(command_message("rename-note"), Some(Message::RenameCurrent)));
        assert!(matches!(command_message("delete-note"), Some(Message::DeleteCurrent)));
        assert!(matches!(command_message("save-now"), Some(Message::SaveNow)));
    }

    #[test]
    fn palette_command_message_unknown_id_none() {
        assert!(command_message("").is_none());
        assert!(command_message("nope").is_none());
        // `save-now` is a real entry (see the mapping test); near-miss
        // ids still miss (matching is by exact id).
        assert!(command_message("save").is_none());
    }

    #[test]
    fn palette_rank_integration() {
        let candidates = palette_candidates();
        assert_eq!(candidates.len(), COMMANDS.len());
        // Empty query: input order, all commands, score 0 (rank contract).
        let all = rank("", &candidates);
        assert_eq!(all.len(), COMMANDS.len());
        assert!(all.iter().all(|s| s.score == 0));
        assert_eq!(all[0].item.id, "toggle-left");
        // Title match ranks first.
        let graph = rank("graph", &candidates);
        assert_eq!(graph[0].item.id, "show-graph");
        // Keyword-only match (path slot) is found via the keywords.
        let kw = rank("untitled", &candidates);
        assert_eq!(kw.len(), 1);
        assert_eq!(kw[0].item.id, "create-note");
        assert!(rank("zzzzqq", &candidates).is_empty());
    }
    // -- backlinks filter/sort (wave4 outgoing-filter prerequisite port) --
    // Reuses the existing `at(secs) -> SystemTime` helper above (wrapped
    // in `Some(..)` here); do not redefine it in this module.
    fn sample_items() -> Vec<(String, Option<SystemTime>)> {
        vec![
            ("Projects/Alpha.md".to_string(), Some(at(30))),
            ("Ada.md".to_string(), Some(at(10))),
            ("projects/Beta Note.md".to_string(), Some(at(20))),
            ("Zebra.md".to_string(), None),
        ]
    }

    #[test]
    fn filter_by_stem_and_empty_query() {
        // Empty query keeps everything (sorted NameAsc here).
        assert_eq!(
            filter_backlinks(&sample_items(), "", BacklinkSort::NameAsc),
            vec![
                "Ada.md".to_string(),
                "Projects/Alpha.md".to_string(),
                "projects/Beta Note.md".to_string(),
                "Zebra.md".to_string(),
            ]
        );
        // Stem substring.
        assert_eq!(
            filter_backlinks(&sample_items(), "alpha", BacklinkSort::NameAsc),
            vec!["Projects/Alpha.md".to_string()]
        );
    }

    #[test]
    fn filter_by_folder_segment_case_insensitive() {
        // Query matches the folder segment of the full id path.
        assert_eq!(
            filter_backlinks(&sample_items(), "proj", BacklinkSort::NameAsc),
            vec![
                "Projects/Alpha.md".to_string(),
                "projects/Beta Note.md".to_string(),
            ]
        );
        // Case-insensitive against stem and path.
        assert_eq!(
            filter_backlinks(&sample_items(), "ADA", BacklinkSort::NameAsc),
            vec!["Ada.md".to_string()]
        );
        assert_eq!(
            filter_backlinks(&sample_items(), "ZEBRA", BacklinkSort::NameAsc),
            vec!["Zebra.md".to_string()]
        );
        // No match -> empty (view renders "No matches").
        assert!(filter_backlinks(&sample_items(), "nope", BacklinkSort::NameAsc).is_empty());
        // Whitespace-only query behaves like empty.
        assert_eq!(
            filter_backlinks(&sample_items(), "  ", BacklinkSort::NameAsc).len(),
            4
        );
    }

    #[test]
    fn sort_orders_name_and_recent() {
        // NameDesc reverses the stem order (id-asc ties unaffected here).
        assert_eq!(
            filter_backlinks(&sample_items(), "", BacklinkSort::NameDesc),
            vec![
                "Zebra.md".to_string(),
                "projects/Beta Note.md".to_string(),
                "Projects/Alpha.md".to_string(),
                "Ada.md".to_string(),
            ]
        );
        // RecentlyModified: newest first, unknown (None) last.
        assert_eq!(
            filter_backlinks(&sample_items(), "", BacklinkSort::RecentlyModified),
            vec![
                "Projects/Alpha.md".to_string(), // t=30
                "projects/Beta Note.md".to_string(), // t=20
                "Ada.md".to_string(),            // t=10
                "Zebra.md".to_string(),          // None -> last
            ]
        );
    }

    #[test]
    fn sort_recent_tie_breaks_by_id_and_none_group() {
        let items = vec![
            ("b.md".to_string(), Some(at(5))),
            ("a.md".to_string(), Some(at(5))),
            ("d.md".to_string(), None),
            ("c.md".to_string(), None),
        ];
        assert_eq!(
            filter_backlinks(&items, "", BacklinkSort::RecentlyModified),
            vec![
                "a.md".to_string(),
                "b.md".to_string(),
                "c.md".to_string(),
                "d.md".to_string(),
            ]
        );
    }

    #[test]
    fn sort_cycle_and_labels() {
        assert_eq!(BacklinkSort::default(), BacklinkSort::NameAsc);
        assert_eq!(BacklinkSort::NameAsc.next(), BacklinkSort::NameDesc);
        assert_eq!(BacklinkSort::NameDesc.next(), BacklinkSort::RecentlyModified);
        assert_eq!(BacklinkSort::RecentlyModified.next(), BacklinkSort::NameAsc);
        assert_eq!(backlink_sort_label(BacklinkSort::NameAsc), "A→Z");
        assert_eq!(backlink_sort_label(BacklinkSort::NameDesc), "Z→A");
        assert_eq!(backlink_sort_label(BacklinkSort::RecentlyModified), "Recent");
    }

    // -- outgoing links filter/sort (shared core, own filter text) --
    #[test]
    fn outgoing_filter_folder_segment() {
        // Outgoing ids of a hub note: folder-segment query matches the
        // path prefix; stem query matches the file name.
        let items = vec![
            ("Projects/Rustanium.md".to_string(), None),
            ("People/Ada.md".to_string(), None),
            ("Projects/Roadmap.md".to_string(), None),
        ];
        assert_eq!(
            filter_sort_ids(&items, "projects/", BacklinkSort::NameAsc),
            vec![
                "Projects/Roadmap.md".to_string(),
                "Projects/Rustanium.md".to_string()
            ]
        );
        assert_eq!(
            filter_sort_ids(&items, "ada", BacklinkSort::NameAsc),
            vec!["People/Ada.md".to_string()]
        );
        assert!(filter_sort_ids(&items, "zzzqqq", BacklinkSort::NameAsc).is_empty());
    }

    #[test]
    fn outgoing_sort_recent_uses_shared_mode() {
        let items = vec![
            ("People/Ada.md".to_string(), Some(at(10))),
            ("Zebra.md".to_string(), None),
            ("Projects/Rustanium.md".to_string(), Some(at(30))),
        ];
        assert_eq!(
            filter_sort_ids(&items, "", BacklinkSort::RecentlyModified),
            vec![
                "Projects/Rustanium.md".to_string(),
                "People/Ada.md".to_string(),
                "Zebra.md".to_string()
            ]
        );
    }

    #[test]
    fn filter_backlinks_wrapper_matches_shared_core() {
        let items = vec![
            ("Projects/Rustanium.md".to_string(), Some(at(30))),
            ("Projects/Roadmap.md".to_string(), Some(at(20))),
            ("People/Ada.md".to_string(), None),
        ];
        for sort in [
            BacklinkSort::NameAsc,
            BacklinkSort::NameDesc,
            BacklinkSort::RecentlyModified,
        ] {
            assert_eq!(
                filter_backlinks(&items, "proj", sort),
                filter_sort_ids(&items, "proj", sort),
                "{sort:?}"
            );
        }
    }

    // -- local graph scope (consolidated into single mod tests) --

    #[test]
    fn local_graph_scope_toggled_flips_both_ways() {
        assert_eq!(toggled(GraphScope::Global), GraphScope::Local);
        assert_eq!(toggled(GraphScope::Local), GraphScope::Global);
        assert_eq!(toggled(toggled(GraphScope::Global)), GraphScope::Global);
    }

    #[test]
    fn local_graph_effective_scope_falls_back_to_global_without_current() {
        assert_eq!(effective_scope(GraphScope::Local, false), GraphScope::Global);
        assert_eq!(effective_scope(GraphScope::Local, true), GraphScope::Local);
        assert_eq!(effective_scope(GraphScope::Global, false), GraphScope::Global);
        assert_eq!(effective_scope(GraphScope::Global, true), GraphScope::Global);
    }

    // -- properties panel helpers ------------------------------------------
    //
    // Pure visibility/word-line logic only; inspector rendering and the
    // refresh_derived retention wiring are GUI-only (manual QA).

    #[test]
    fn properties_has_props_any_source_shows_section() {
        let none: Vec<String> = Vec::new();
        let tag = vec!["health".to_string()];
        let alias = vec!["Wellness".to_string()];
        assert!(!has_props(&none, &none, None));
        assert!(has_props(&tag, &none, None));
        assert!(has_props(&none, &alias, None));
        assert!(has_props(&none, &none, Some(500)));
        assert!(has_props(&tag, &alias, Some(500)));
    }

    #[test]
    fn properties_word_line_delegates_to_word_goal_label() {
        assert_eq!(props_word_line(320, None), None);
        assert_eq!(
            props_word_line(320, Some(500)),
            Some("320 / 500 words".to_string())
        );
        assert_eq!(
            props_word_line(500, Some(500)),
            Some("500 / 500 words · goal reached".to_string())
        );
    }

    #[test]
    fn properties_word_goal_label_without_and_over_goal() {
        // Direct branches props_word_line never reaches (it only calls
        // word_goal_label with Some(goal)): no goal, and over-goal.
        assert_eq!(word_goal_label(12, None), "12 words");
        assert_eq!(word_goal_label(0, None), "0 words");
        assert_eq!(
            word_goal_label(650, Some(500)),
            "650 / 500 words · goal reached"
        );
    }

    // -- word goal status-bar label -----------------------------------------

    #[test]
    fn word_goal_label_without_goal_is_plain_word_count() {
        assert_eq!(word_goal_label(12, None), "12 words");
        assert_eq!(word_goal_label(0, None), "0 words");
    }

    #[test]
    fn word_goal_label_under_goal_shows_progress() {
        assert_eq!(word_goal_label(320, Some(500)), "320 / 500 words");
    }

    #[test]
    fn word_goal_label_at_goal_is_reached() {
        assert_eq!(
            word_goal_label(500, Some(500)),
            "500 / 500 words · goal reached"
        );
    }

    #[test]
    fn word_goal_label_over_goal_is_reached() {
        assert_eq!(
            word_goal_label(650, Some(500)),
            "650 / 500 words · goal reached"
        );
    }

    // -- tree filter (consolidated into single mod tests) -------------------

    #[test]
    fn file_matches_stem_folder_case_and_unicode() {
        assert!(file_matches("People/Ada.md", "ada"));
        assert!(file_matches("Projects/Rustanium.md", "projects/"));
        assert!(file_matches("People/Ada.md", "ADA"));
        assert!(file_matches("Заметки/Пример.md", "ПРИМЕР"));
        assert!(file_matches("Home.md", ""));
        assert!(file_matches("Home.md", "   "));
        assert!(!file_matches("People/Ada.md", "grace"));
    }

    #[test]
    fn filter_visible_ids_empty_query_is_all() {
        let files = vec!["Home.md".to_string(), "People/Ada.md".to_string()];
        assert_eq!(filter_visible_ids(&files, ""), files);
        assert_eq!(filter_visible_ids(&files, "   "), files);
    }

    #[test]
    fn filter_visible_ids_includes_ancestors_once() {
        let files = vec![
            "Home.md".to_string(),
            "People/Ada.md".to_string(),
            "People/Grace.md".to_string(),
            "Projects/Rustanium.md".to_string(),
        ];
        assert_eq!(
            filter_visible_ids(&files, "ada"),
            vec!["People".to_string(), "People/Ada.md".to_string()]
        );
        assert_eq!(
            filter_visible_ids(&files, "people/"),
            vec![
                "People".to_string(),
                "People/Ada.md".to_string(),
                "People/Grace.md".to_string()
            ]
        );
    }

    #[test]
    fn filter_visible_ids_no_match_and_root_match() {
        let files = vec!["Home.md".to_string(), "a/b/c.md".to_string()];
        assert!(filter_visible_ids(&files, "zzzqqq").is_empty());
        assert_eq!(
            filter_visible_ids(&files, "home"),
            vec!["Home.md".to_string()]
        );
    }

    #[test]
    fn visible_rows_filtered_expands_match_ancestors() {
        // Render-layer composition used by left_sidebar: match subset
        // flattened with an empty collapsed set emits ancestor folders.
        let files = vec![
            "a/b/deep/c.md".to_string(),
            "a/b/other.md".to_string(),
            "z.md".to_string(),
        ];
        let visible = filter_visible_ids(&files, "deep");
        let subset: Vec<String> = visible
            .into_iter()
            .filter(|id| files.contains(id))
            .collect();
        assert_eq!(subset, vec!["a/b/deep/c.md".to_string()]);
        let rows = visible_rows(&subset, &HashSet::new());
        assert!(rows
            .iter()
            .any(|r| matches!(r, TreeRow::Folder { path, depth: 0 } if path == "a")));
        assert!(rows
            .iter()
            .any(|r| matches!(r, TreeRow::Folder { path, depth: 1 } if path == "a/b")));
        assert!(rows
            .iter()
            .any(|r| matches!(r, TreeRow::Folder { path, depth: 2 } if path == "a/b/deep")));
        assert!(rows
            .iter()
            .any(|r| matches!(r, TreeRow::File { id, depth: 3 } if id == "a/b/deep/c.md")));
    }

    // -- tree keyboard navigation (consolidated into single mod tests) --
    // Pure helpers only; update/subscription wiring needs a GUI+vault
    // (manual QA). Helper names are tree_-prefixed to avoid colliding
    // with the other consolidated sections above.

    fn tree_fixture_files() -> Vec<String> {
        ["a.md", "folder/b.md", "folder/deep/c.md", "z.md"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    fn tree_row_ids_of(rows: &[TreeRow]) -> Vec<RowId> {
        rows.iter().map(row_id).collect()
    }

    fn tree_three_rows() -> Vec<RowId> {
        vec![
            RowId::File("a.md".to_string()),
            RowId::Folder("folder".to_string()),
            RowId::File("z.md".to_string()),
        ]
    }

    #[test]
    fn tree_visible_rows_order_mirrors_rendering() {
        // Globally sorted files; folder rows interleaved by first
        // encounter (NOT folders-first), depths = segment nesting.
        let rows = visible_rows(&tree_fixture_files(), &HashSet::new());
        assert_eq!(
            tree_row_ids_of(&rows),
            [
                RowId::File("a.md".to_string()),
                RowId::Folder("folder".to_string()),
                RowId::File("folder/b.md".to_string()),
                RowId::Folder("folder/deep".to_string()),
                RowId::File("folder/deep/c.md".to_string()),
                RowId::File("z.md".to_string()),
            ]
        );
        let depths: Vec<usize> = rows
            .iter()
            .map(|r| match r {
                TreeRow::Folder { depth, .. } | TreeRow::File { depth, .. } => *depth,
            })
            .collect();
        assert_eq!(depths, [0, 0, 1, 1, 2, 0]);
    }

    #[test]
    fn tree_visible_rows_collapsed_hides_descendants() {
        let collapsed: HashSet<String> = ["folder".to_string()].into_iter().collect();
        let rows = visible_rows(&tree_fixture_files(), &collapsed);
        assert_eq!(
            tree_row_ids_of(&rows),
            [
                RowId::File("a.md".to_string()),
                RowId::Folder("folder".to_string()),
                RowId::File("z.md".to_string()),
            ]
        );

        let collapsed: HashSet<String> = ["folder/deep".to_string()].into_iter().collect();
        let rows = visible_rows(&tree_fixture_files(), &collapsed);
        assert_eq!(
            tree_row_ids_of(&rows),
            [
                RowId::File("a.md".to_string()),
                RowId::Folder("folder".to_string()),
                RowId::File("folder/b.md".to_string()),
                RowId::Folder("folder/deep".to_string()),
                RowId::File("z.md".to_string()),
            ]
        );
    }

    #[test]
    fn tree_move_clamps_at_ends_without_wrapping() {
        let rows = tree_three_rows();
        assert_eq!(
            move_selection(&rows, Some(&RowId::File("a.md".into())), -1),
            Some(RowId::File("a.md".into()))
        );
        assert_eq!(
            move_selection(&rows, Some(&RowId::File("z.md".into())), 1),
            Some(RowId::File("z.md".into()))
        );
        assert_eq!(
            move_selection(&rows, Some(&RowId::Folder("folder".into())), 1),
            Some(RowId::File("z.md".into()))
        );
        // Extreme deltas (Home/End encoding) clamp to first/last.
        assert_eq!(
            move_selection(&rows, Some(&RowId::Folder("folder".into())), i32::MIN),
            Some(RowId::File("a.md".into()))
        );
        assert_eq!(
            move_selection(&rows, Some(&RowId::Folder("folder".into())), i32::MAX),
            Some(RowId::File("z.md".into()))
        );
    }

    #[test]
    fn tree_move_from_none_selects_by_direction() {
        let rows = tree_three_rows();
        assert_eq!(move_selection(&rows, None, 1), Some(rows[0].clone()));
        assert_eq!(move_selection(&rows, None, 0), Some(rows[0].clone()));
        assert_eq!(move_selection(&rows, None, -1), Some(rows[2].clone()));
    }

    #[test]
    fn tree_move_empty_and_single_row() {
        assert_eq!(move_selection(&[], None, 1), None);
        assert_eq!(
            move_selection(&[], Some(&RowId::File("a.md".into())), 1),
            None
        );
        let one = vec![RowId::File("only.md".to_string())];
        assert_eq!(
            move_selection(&one, Some(&RowId::File("only.md".into())), 1),
            Some(RowId::File("only.md".into()))
        );
    }

    #[test]
    fn tree_parent_row_walks_up_folders() {
        assert_eq!(
            parent_row(&RowId::File("a/b/c.md".into())),
            Some(RowId::Folder("a/b".into()))
        );
        assert_eq!(
            parent_row(&RowId::Folder("a/b".into())),
            Some(RowId::Folder("a".into()))
        );
        assert_eq!(parent_row(&RowId::File("top.md".into())), None);
        assert_eq!(parent_row(&RowId::Folder("top".into())), None);
    }

    #[test]
    fn tree_resolve_selection_exact_ancestor_and_preceding() {
        let rows = tree_three_rows();
        // Exact match wins.
        assert_eq!(
            resolve_selection(&rows, &RowId::Folder("folder".into())),
            Some(RowId::Folder("folder".into()))
        );
        // Inside a collapsed folder: nearest visible ancestor.
        assert_eq!(
            resolve_selection(&rows, &RowId::File("folder/deep/c.md".into())),
            Some(RowId::Folder("folder".into()))
        );
        // No ancestor present: last row sorting before the wanted key.
        let flat = vec![
            RowId::File("a.md".to_string()),
            RowId::File("z.md".to_string()),
        ];
        assert_eq!(
            resolve_selection(&flat, &RowId::File("m.md".into())),
            Some(RowId::File("a.md".into()))
        );
        // Before every row: falls back to the first row. Empty: None.
        assert_eq!(
            resolve_selection(&flat, &RowId::File("0.md".into())),
            Some(RowId::File("a.md".into()))
        );
        assert_eq!(resolve_selection(&[], &RowId::File("a.md".into())), None);
    }

    #[test]
    fn tree_move_with_disappeared_selection_resolves_then_moves() {
        // Selection was a file inside "folder", which is now collapsed:
        // resolve lands on the folder row, then +1 steps past it.
        let rows = tree_three_rows();
        assert_eq!(
            move_selection(&rows, Some(&RowId::File("folder/b.md".into())), 1),
            Some(RowId::File("z.md".into()))
        );
        assert_eq!(
            move_selection(&rows, Some(&RowId::File("folder/b.md".into())), -1),
            Some(RowId::File("a.md".into()))
        );
    }

    #[test]
    fn tree_keys_gate_blocks_other_keyboard_consumers() {
        // (tree_focused, search_focused, show_left, zen, goto_open,
        //  show_shortcuts, context_open, palette_open, replace_open,
        //  find_open, show_settings)
        assert!(tree_keys_gate(true, false, true, false, false, false, false, false, false, false, false));
        // Not tree-focused, or left panel hidden: inert.
        assert!(!tree_keys_gate(false, false, true, false, false, false, false, false, false, false, false));
        assert!(!tree_keys_gate(true, false, false, false, false, false, false, false, false, false, false));
        // Each competing keyboard consumer blocks the tree.
        assert!(!tree_keys_gate(true, true, true, false, false, false, false, false, false, false, false));
        assert!(!tree_keys_gate(true, false, true, true, false, false, false, false, false, false, false));
        assert!(!tree_keys_gate(true, false, true, false, true, false, false, false, false, false, false));
        assert!(!tree_keys_gate(true, false, true, false, false, true, false, false, false, false, false));
        assert!(!tree_keys_gate(true, false, true, false, false, false, true, false, false, false, false));
        // Stacked onto current main: Ctrl+P palette, replace row and
        // find bar are Esc-ladder keyboard consumers too.
        assert!(!tree_keys_gate(true, false, true, false, false, false, false, true, false, false, false));
        assert!(!tree_keys_gate(true, false, true, false, false, false, false, false, true, false, false));
        assert!(!tree_keys_gate(true, false, true, false, false, false, false, false, false, true, false));
        // Settings overlay (Ctrl+,) stacked on main: also blocks.
        assert!(!tree_keys_gate(true, false, true, false, false, false, false, false, false, false, true));
    }

    // -- tree stack: keyboard navigation follows filtered rows ----------
    #[test]
    fn tree_navigation_follows_filtered_rows() {
        let files = tree_fixture_files();
        // Stored collapsed hides "folder" descendants unfiltered…
        let collapsed: HashSet<String> = ["folder".to_string()].into_iter().collect();
        let plain = tree_row_ids_of(&displayed_rows(&files, &collapsed, ""));
        assert_eq!(
            plain,
            [
                RowId::File("a.md".to_string()),
                RowId::Folder("folder".to_string()),
                RowId::File("z.md".to_string()),
            ]
        );
        // …but an active filter displays (and navigates) only matches
        // plus ancestors, ignoring the stored collapsed set.
        let filtered =
            tree_row_ids_of(&displayed_rows(&files, &collapsed, "deep"));
        assert_eq!(
            filtered,
            [
                RowId::Folder("folder".to_string()),
                RowId::Folder("folder/deep".to_string()),
                RowId::File("folder/deep/c.md".to_string()),
            ]
        );
        // Down from the first filtered row steps within the filter…
        assert_eq!(
            move_selection(
                &filtered,
                Some(&RowId::Folder("folder".to_string())),
                1
            ),
            Some(RowId::Folder("folder/deep".to_string()))
        );
        // …clamps at the last filtered row…
        assert_eq!(
            move_selection(
                &filtered,
                Some(&RowId::File("folder/deep/c.md".to_string())),
                1
            ),
            Some(RowId::File("folder/deep/c.md".to_string()))
        );
        // …and a selection filtered out by the new query resolves to
        // its nearest displayed ancestor, then moves from there.
        assert_eq!(
            resolve_selection(&filtered, &RowId::File("folder/b.md".to_string())),
            Some(RowId::Folder("folder".to_string()))
        );
        assert_eq!(
            move_selection(
                &filtered,
                Some(&RowId::File("folder/b.md".to_string())),
                1
            ),
            Some(RowId::Folder("folder/deep".to_string()))
        );
        // No matches: no navigable rows.
        assert!(displayed_rows(&files, &collapsed, "zzzqqq").is_empty());
        assert_eq!(move_selection(&[], None, 1), None);
    }

    // -- snapshots (consolidated into single mod tests) --
    #[test]
    fn snapshot_label_formats_timestamp_and_drops_seconds() {
        assert_eq!(snapshot_label("20261210-143022"), "2026-12-10 14:30");
        assert_eq!(snapshot_label("19700101-000000"), "1970-01-01 00:00");
    }

    #[test]
    fn snapshot_label_keeps_collision_suffix() {
        assert_eq!(snapshot_label("20261210-143022-2"), "2026-12-10 14:30-2");
        assert_eq!(snapshot_label("20261210-143022-12"), "2026-12-10 14:30-12");
    }

    #[test]
    fn snapshot_label_passes_malformed_names_through() {
        for bad in [
            "",
            "foo",
            "20261210",
            "20261210-1430",
            "20261210_143022",
            "2026121x-143022",
            "20261210-143022-x",
            "20261210-143022-",
            "-2",
            "2026-12-10 14:30",
        ] {
            assert_eq!(snapshot_label(bad), bad, "name {bad:?}");
        }
    }

    // -- trash panel (consolidated into single mod tests) --
    #[test]
    fn trash_label_root_files() {
        assert_eq!(trash_label("note.md"), ("note".to_string(), String::new()));
        assert_eq!(
            trash_label("note (2).md"),
            ("note (2)".to_string(), String::new())
        );
    }

    #[test]
    fn trash_label_nested_and_uniquified() {
        assert_eq!(
            trash_label("Projects/Rustanium (2).md"),
            ("Rustanium (2)".to_string(), "Projects".to_string())
        );
        assert_eq!(
            trash_label("a/b/c.MD"),
            ("c".to_string(), "a/b".to_string())
        );
    }

    #[test]
    fn trash_label_without_extension() {
        assert_eq!(trash_label("plain"), ("plain".to_string(), String::new()));
        assert_eq!(
            trash_label("x/plain"),
            ("plain".to_string(), "x".to_string())
        );
        assert_eq!(
            trash_label(".hidden.md"),
            (".hidden".to_string(), String::new())
        );
    }

    #[test]
    fn show_trash_hides_section_when_empty() {
        assert!(!show_trash(0));
        assert!(show_trash(1));
        assert!(show_trash(5));
    }

    // -- settings Stage 0 (canonical path + unified whole-file writer;
    //    consolidated into this single tests module) --
    #[test]
    fn settings_stage0_path_shares_session_dir() {
        // Canonical path = `session_path()` with only the file name
        // swapped: same state dir on every OS (Windows/macOS included),
        // never a second resolver that could split settings across files.
        assert_eq!(
            settings_path(),
            session_path().with_file_name("settings.txt")
        );
        assert_eq!(settings_path().parent(), session_path().parent());
        assert_eq!(
            settings_path().file_name(),
            Some(std::ffi::OsStr::new("settings.txt"))
        );
    }

    #[test]
    fn settings_stage0_parse_tolerant_unknown_preserved_last_wins() {
        let text = "garbage without equals\n\
                    =orphan\n\
                    theme=light\n\
                    accent=amber\n\
                    theme=dark\n\
                    empty=\n\
                    spaced = violet \n\
                    future.key=some value\n";
        let parsed = parse_settings(text);
        // Last valid value wins, mirroring parse_session / chain parsers.
        assert_eq!(parsed.get("theme").map(|v| v.as_str()), Some("dark"));
        // Unknown-to-this-stage keys are preserved, not dropped: they
        // must survive a load->save roundtrip by another key's owner.
        assert_eq!(parsed.get("accent").map(|v| v.as_str()), Some("amber"));
        assert_eq!(
            parsed.get("future.key").map(|v| v.as_str()),
            Some("some value")
        );
        // Key/value ends are trimmed; interior spaces are kept.
        assert_eq!(parsed.get("spaced").map(|v| v.as_str()), Some("violet"));
        assert!(!parsed.contains_key("empty"));
        assert!(!parsed.contains_key(""));
        assert_eq!(parse_settings(""), SettingsData::new());
        // CRLF line endings parse like LF.
        let crlf = parse_settings("theme=light\r\naccent=teal\r\n");
        assert_eq!(crlf.get("theme").map(|v| v.as_str()), Some("light"));
        assert_eq!(crlf.get("accent").map(|v| v.as_str()), Some("teal"));
    }

    #[test]
    fn settings_stage0_serialize_roundtrip_sorted_and_clean() {
        let mut data = SettingsData::new();
        data.insert("theme".to_string(), "light".to_string());
        data.insert("accent".to_string(), "amber".to_string());
        data.insert("bind.toggle_settings".to_string(), "ctrl+comma".to_string());
        // Sorted by key (BTreeMap): deterministic whole-file output.
        assert_eq!(
            serialize_settings(&data),
            "accent=amber\nbind.toggle_settings=ctrl+comma\ntheme=light\n"
        );
        assert_eq!(parse_settings(&serialize_settings(&data)), data);
        // CR/LF in a value cannot forge a new key; entries with an
        // empty key/value or '=' in the key are dropped on serialize.
        let mut dirty = SettingsData::new();
        dirty.insert("theme".to_string(), "dark\naccent=violet".to_string());
        dirty.insert("".to_string(), "x".to_string());
        dirty.insert("a=b".to_string(), "x".to_string());
        dirty.insert("empty".to_string(), " \n".to_string());
        let parsed = parse_settings(&serialize_settings(&dirty));
        assert_eq!(parsed.len(), 1);
        assert_eq!(
            parsed.get("theme").map(|v| v.as_str()),
            Some("darkaccent=violet")
        );
    }

    #[test]
    fn settings_stage0_write_read_roundtrip_whole_file_no_temp_left() {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "rustanium-settings-stage0-test-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        // Parent dir does not exist yet: the write must create it.
        let path = dir.join("settings.txt");

        let mut data = SettingsData::new();
        data.insert("theme".to_string(), "light".to_string());
        data.insert("accent".to_string(), "teal".to_string());
        write_settings_to(&path, &data).expect("write settings");
        assert_eq!(read_settings_from(&path), data);

        // Whole-file rewrite with one key changed keeps the other key:
        // the chain/accent single-key-writer clobber scenario, via the
        // load -> mutate -> save-the-whole-map contract.
        let mut updated = read_settings_from(&path);
        updated.insert("accent".to_string(), "amber".to_string());
        write_settings_to(&path, &updated).expect("rewrite settings");
        let reread = read_settings_from(&path);
        assert_eq!(reread, updated);
        assert_eq!(reread.get("theme").map(|v| v.as_str()), Some("light"));

        // Missing file reads as an empty map (callers apply defaults).
        assert_eq!(
            read_settings_from(&dir.join("missing.txt")),
            SettingsData::new()
        );

        // The atomic write leaves no temp files behind.
        let leftovers: Vec<String> = std::fs::read_dir(&dir)
            .expect("read temp dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".settings-tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left behind: {leftovers:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- settings overlay theme persistence on the Stage 0 writer
    //    (consolidated into single mod tests; adapted from the chain's
    //    `settings_theme_*` tests, whose single-key parse/serialize/
    //    save helpers were replaced by the Stage 0 whole-map writer) --
    #[test]
    fn settings_theme_parse_serialize_roundtrip() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let mut data = SettingsData::new();
            data.insert("theme".to_string(), mode.to_str().to_string());
            let text = serialize_settings(&data);
            assert_eq!(text, format!("theme={}\n", mode.to_str()));
            assert_eq!(theme_mode_from_settings(&parse_settings(&text)), mode);
        }
    }

    #[test]
    fn settings_theme_parse_tolerant() {
        // Absent/invalid -> Dark; last valid `theme` line wins; an
        // unknown key is ignored by the theme reader (it stays in the
        // Stage 0 map — see the settings_stage0_* tests).
        let mode_of = |text: &str| theme_mode_from_settings(&parse_settings(text));
        assert_eq!(mode_of(""), ThemeMode::Dark);
        assert_eq!(mode_of("garbage line\nfoo=bar\n"), ThemeMode::Dark);
        assert_eq!(mode_of("theme=solarized\n"), ThemeMode::Dark);
        assert_eq!(mode_of("theme = light \n"), ThemeMode::Light);
        // Last valid theme line wins.
        assert_eq!(mode_of("theme=light\ntheme=dark\n"), ThemeMode::Dark);
        // Case-insensitive value (ThemeMode::from_str).
        assert_eq!(mode_of("theme=LIGHT\n"), ThemeMode::Light);
    }

    #[test]
    fn settings_theme_temp_file_roundtrip() {
        let unique = format!(
            "rustanium-settings-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        let path = dir.join("settings.txt");
        let result = (|| -> std::io::Result<()> {
            // The exact SetThemeMode save contract (load -> mutate
            // `theme` -> save the whole file) through the Stage 0
            // writer: a pre-existing unrelated key must survive the
            // rewrite (the chain's single-key writer clobbered it).
            let mut data = SettingsData::new();
            data.insert("accent".to_string(), "amber".to_string());
            write_settings_to(&path, &data)?;
            for mode in [ThemeMode::Light, ThemeMode::Dark] {
                let mut data = read_settings_from(&path);
                data.insert("theme".to_string(), mode.to_str().to_string());
                write_settings_to(&path, &data)?;
                let reread = read_settings_from(&path);
                assert_eq!(theme_mode_from_settings(&reread), mode);
                assert_eq!(reread.get("accent").map(|v| v.as_str()), Some("amber"));
            }
            Ok(())
        })();
        let _ = std::fs::remove_dir_all(&dir);
        result.expect("temp settings roundtrip");
    }

    #[test]
    fn settings_state_dir_display_cases() {
        assert_eq!(
            state_dir_display(Some(Path::new(
                "/home/u/.local/state/rustanium/settings.txt"
            ))),
            "/home/u/.local/state/rustanium"
        );
        assert_eq!(state_dir_display(None), "—");
        assert_eq!(state_dir_display(Some(Path::new("settings.txt"))), "");
    }

    #[test]
    fn settings_storage_format_size_boundaries() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1024), "1.0 KB");
        // Documented quirk (matches vault-size rules): just under 1 MiB
        // rounds to 1024.0 KB at one decimal instead of promoting to MB.
        assert_eq!(format_size(1_048_575), "1024.0 KB");
        assert_eq!(format_size(1_048_576), "1.0 MB");
        assert_eq!(format_size(1_572_864), "1.5 MB");
    }

    #[test]
    fn settings_storage_size_line_composition() {
        assert_eq!(storage_size_line(Some(0)), "Vault size: 0 B");
        assert_eq!(storage_size_line(Some(2048)), "Vault size: 2.0 KB");
        assert_eq!(storage_size_line(None), "Vault size: unavailable");
    }
}

#[cfg(test)]
mod focus_tests {
    use super::*;

    #[test]
    fn arrows_active_truth_table() {
        // Only (focused, non-empty query) navigates; every other
        // combination is inert (existing quick-switcher policy).
        assert!(arrows_active(true, true));
        assert!(!arrows_active(true, false));
        assert!(!arrows_active(false, true));
        assert!(!arrows_active(false, false));
    }

    #[test]
    fn reconcile_focus_query_result_wins() {
        let mut flag = false;
        reconcile_focus(&mut flag, true);
        assert!(flag);
        // Idempotent: a duplicate/late answer changes nothing.
        reconcile_focus(&mut flag, true);
        assert!(flag);
        reconcile_focus(&mut flag, false);
        assert!(!flag);
        reconcile_focus(&mut flag, false);
        assert!(!flag);
    }

}

#[cfg(test)]
mod single_instance_tests {
    use super::*;

    fn own_pid() -> i32 {
        std::process::id() as i32
    }

    fn temp_lock_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "rustanium-si-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp lock dir");
        dir
    }

    fn held_guard(outcome: AcquireOutcome) -> SingleInstanceGuard {
        match outcome {
            AcquireOutcome::Held(guard) => guard,
            other => panic!("expected Held, got {other:?}"),
        }
    }

    #[test]
    fn parse_lock_pid_valid_garbage_empty() {
        assert_eq!(parse_lock_pid("pid=1234\nstarted=1\nvault=x\n"), Some(1234));
        assert_eq!(parse_lock_pid("started=1\npid=42\n"), Some(42));
        assert_eq!(parse_lock_pid("pid=7\r\n"), Some(7));
        assert_eq!(parse_lock_pid("pid= 99 \n"), Some(99));
        assert_eq!(parse_lock_pid("pid=abc\n"), None);
        assert_eq!(parse_lock_pid("garbage\n"), None);
        assert_eq!(parse_lock_pid(""), None);
        assert_eq!(parse_lock_pid("pid=-5\n"), None);
        assert_eq!(parse_lock_pid("pid=0\n"), None);
        // Corrupt pid line is skipped; a later parseable one wins.
        assert_eq!(parse_lock_pid("pid=abc\npid=5\n"), Some(5));
    }

    #[test]
    fn lock_decision_table() {
        // No file -> Fresh, regardless of the other inputs.
        assert_eq!(lock_decision(false, None, false, 0), LockDecision::Fresh);
        assert_eq!(
            lock_decision(false, Some(1), true, 999_999),
            LockDecision::Fresh
        );
        // Alive + young -> Contended (boundary: exactly 7d still contended).
        assert_eq!(
            lock_decision(true, Some(1), true, 0),
            LockDecision::Contended
        );
        assert_eq!(
            lock_decision(true, Some(1), true, LOCK_STALE_AFTER_SECS),
            LockDecision::Contended
        );
        // Dead pid -> Reclaim.
        assert_eq!(
            lock_decision(true, Some(1), false, 0),
            LockDecision::Reclaim
        );
        // Unparseable existing lock -> Reclaim.
        assert_eq!(
            lock_decision(true, None, true, 0),
            LockDecision::Reclaim
        );
        assert_eq!(
            lock_decision(true, None, false, 0),
            LockDecision::Reclaim
        );
        // Alive but older than 7 days -> Reclaim (pid-reuse escape).
        assert_eq!(
            lock_decision(true, Some(1), true, LOCK_STALE_AFTER_SECS + 1),
            LockDecision::Reclaim
        );
    }

    #[test]
    fn multi_instance_allowed_only_exact_one() {
        assert!(multi_instance_allowed(Some("1")));
        assert!(multi_instance_allowed(Some(" 1 ")));
        assert!(!multi_instance_allowed(Some("0")));
        assert!(!multi_instance_allowed(Some("")));
        assert!(!multi_instance_allowed(Some("true")));
        assert!(!multi_instance_allowed(Some("10")));
        assert!(!multi_instance_allowed(None));
    }

    #[test]
    fn first_acquire_holds_and_writes_lock_lines() {
        let dir = temp_lock_dir("first");
        let guard = held_guard(acquire_at_with(&dir, |_| true));
        let lock = dir.join("rustanium.lock");
        let text = std::fs::read_to_string(&lock).expect("lock file readable");
        assert_eq!(parse_lock_pid(&text), Some(own_pid()));
        assert!(text.lines().any(|l| l.starts_with("started=")));
        assert!(text.lines().any(|l| l.starts_with("vault=")));
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_acquire_with_alive_pid_is_contended() {
        let dir = temp_lock_dir("contended");
        let guard = held_guard(acquire_at_with(&dir, |_| true));
        match acquire_at_with(&dir, |_| true) {
            AcquireOutcome::Contended { pid } => {
                assert_eq!(pid, Some(own_pid()));
            }
            other => panic!("expected Contended, got {other:?}"),
        }
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dead_pid_lock_is_reclaimed_and_now_holds_own_pid() {
        let dir = temp_lock_dir("dead-reclaim");
        let lock = dir.join("rustanium.lock");
        std::fs::write(&lock, "pid=424242\nstarted=1\nvault=old\n").expect("write stale lock");
        let guard = held_guard(acquire_at_with(&dir, |_| false));
        let text = std::fs::read_to_string(&lock).expect("lock file readable");
        assert_eq!(parse_lock_pid(&text), Some(own_pid()));
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unparseable_lock_is_reclaimed() {
        let dir = temp_lock_dir("unparseable-reclaim");
        let lock = dir.join("rustanium.lock");
        std::fs::write(&lock, "garbage\n").expect("write garbage lock");
        // Alive closure is irrelevant: there is no pid to probe.
        let guard = held_guard(acquire_at_with(&dir, |_| true));
        let text = std::fs::read_to_string(&lock).expect("lock file readable");
        assert_eq!(parse_lock_pid(&text), Some(own_pid()));
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn drop_removes_own_lock() {
        let dir = temp_lock_dir("drop-own");
        let lock = dir.join("rustanium.lock");
        let guard = held_guard(acquire_at_with(&dir, |_| true));
        assert!(lock.exists());
        drop(guard);
        assert!(!lock.exists(), "Drop must remove own lock");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn drop_does_not_remove_successors_lock() {
        let dir = temp_lock_dir("drop-successor");
        let lock = dir.join("rustanium.lock");
        let guard = held_guard(acquire_at_with(&dir, |_| true));
        // Simulate a successor reclaiming after our crash: the file now
        // names a different pid, so our late Drop must leave it alone.
        std::fs::write(&lock, "pid=424242\nstarted=2\nvault=new\n")
            .expect("overwrite lock as successor");
        drop(guard);
        assert!(lock.exists(), "successor lock must survive our Drop");
        let text = std::fs::read_to_string(&lock).expect("lock file readable");
        assert_eq!(parse_lock_pid(&text), Some(424242));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod graph_export_tests {
    use super::{graph_export_enabled, unique_export_id};
    use std::collections::HashSet;

    fn taken(names: &[&str]) -> HashSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn export_id_free_name_passes_through() {
        let set = taken(&[]);
        assert_eq!(
            unique_export_id("graph-export.svg", |n| set.contains(n)),
            Some("graph-export.svg".to_string())
        );
    }

    #[test]
    fn export_id_suffixes_from_two() {
        let set = taken(&["graph-export.svg"]);
        assert_eq!(
            unique_export_id("graph-export.svg", |n| set.contains(n)),
            Some("graph-export 2.svg".to_string())
        );
        let set = taken(&["graph-export.svg", "graph-export 2.svg"]);
        assert_eq!(
            unique_export_id("graph-export.svg", |n| set.contains(n)),
            Some("graph-export 3.svg".to_string())
        );
    }

    #[test]
    fn export_id_reaches_100_then_exhausts() {
        let mut names: HashSet<String> = taken(&["graph-export.svg"]);
        for n in 2..100u32 {
            names.insert(format!("graph-export {n}.svg"));
        }
        // Base + 2..=99 taken: 100 is the last free candidate.
        assert_eq!(
            unique_export_id("graph-export.svg", |n| names.contains(n)),
            Some("graph-export 100.svg".to_string())
        );
        names.insert("graph-export 100.svg".to_string());
        // All 100 candidates taken: exhaustion sentinel.
        assert_eq!(
            unique_export_id("graph-export.svg", |n| names.contains(n)),
            None
        );
    }

    #[test]
    fn export_id_without_extension_suffixes_bare_stem() {
        let set = taken(&["graph-export"]);
        assert_eq!(
            unique_export_id("graph-export", |n| set.contains(n)),
            Some("graph-export 2".to_string())
        );
    }

    #[test]
    fn graph_export_enabled_truth_table() {
        // Enabled only with a built graph in a non-empty vault; every
        // missing piece leaves both export buttons inert.
        assert!(graph_export_enabled(true, true, true));
        assert!(!graph_export_enabled(false, true, true));
        assert!(!graph_export_enabled(true, false, true));
        assert!(!graph_export_enabled(true, true, false));
        assert!(!graph_export_enabled(false, false, false));
    }
}

#[cfg(test)]
mod clipboard_paste_tests {
    use super::*;

    #[test]
    fn timestamp_id_formats_utc() {
        assert_eq!(timestamp_id(0), "19700101-000000");
        assert_eq!(timestamp_id(86_400), "19700102-000000");
        assert_eq!(timestamp_id(1_700_000_000), "20231114-221320");
        assert_eq!(timestamp_id(1_796_906_096), "20261210-123456");
    }

    #[test]
    fn embed_wikilink_format() {
        assert_eq!(
            embed_wikilink("assets/paste-20261210-123456.png"),
            "![[assets/paste-20261210-123456.png]]"
        );
    }

    #[test]
    fn encode_png_rgba_rejects_wrong_byte_count() {
        // 2x2 RGBA needs exactly 16 bytes; the encoder would panic on a
        // mismatch, so the helper must refuse first.
        assert!(encode_png_rgba(2, 2, &[0u8; 15]).is_none());
        assert!(encode_png_rgba(2, 2, &[0u8; 17]).is_none());
    }

    #[test]
    fn encode_png_rgba_produces_png_signature() {
        let png = encode_png_rgba(1, 1, &[255, 0, 0, 255]).expect("1x1 red encodes");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn paste_image_gating_matrix() {
        use CenterMode::*;
        assert!(paste_image_allowed(Editor, true, false));
        assert!(!paste_image_allowed(Preview, true, false));
        assert!(!paste_image_allowed(Graph, true, false));
        assert!(!paste_image_allowed(Editor, false, false));
        assert!(!paste_image_allowed(Editor, true, true));
    }
}
