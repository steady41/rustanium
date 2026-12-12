# Wave 2B Stage A — app wiring report (integrator G)

Scope honored: only `crates/app/**` edited. No commit, no push, no
local cargo/rustc. Root `Cargo.toml`/`Cargo.lock` untouched (lock is
stale w.r.t. app's new path deps until stage-B CI regenerates it).
`src/theme.rs` and `src/main.rs` are unchanged from wave 2a; all
wiring is in `src/lib.rs` plus new `src/graph_adapter.rs`.

## What is wired

1. **Vault resolution** (`resolve_vault_path`): CLI arg 1, else
   `RUSTANIUM_VAULT`, else `~/Documents/RustaniumVault`. Dir created;
   `Welcome.md` + `Getting Started.md` seeded only-if-missing
   (Welcome links to Getting Started and back, `#welcome`/`#guide`
   tags) via direct `fs::write` before `Vault::open`.
2. **Index + polling**: `scan()` → ids sorted → `load` +
   `parse_note(text)` + `Index::upsert(id, &parsed)` (register-only
   on load error). `vault_core::watch` started at boot, watcher kept
   alive in App; subscription emits `PollVault` every 500 ms while a
   vault is open; update drains `try_recv`, and on any event does a
   full reindex + rescan. Current note: reloaded when not dirty;
   when dirty the local text is kept, `external_changed` set, status
   shows "changed on disk - kept your edits"; externally deleted
   current note is cleared. (Full-rebuild limit documented below.)
3. **File tree**: nested from sorted scan ids (folders = path
   segments, indent = depth, `v`/`>` markers), scrollable, folder
   click toggles collapse (`HashSet<String>` in App), file click
   opens. Selected = accent-soft token style.
4. **Editor**: `text_editor` with mandatory
   `.highlight_with::<MarkdownHighlighter>(MarkdownSettings, to_format)`
   turbofish; per-note `Content`; dirty set when the performed
   action actually changes the text; `AutosaveTick` every 200 ms
   while dirty, saving when `last_edit` is >600 ms old; dirty note
   saved before switching (switch aborts if that save fails).
5. **Create/rename/delete** (no dialogs, MVP): `+` button →
   `create_unique("Untitled.md")`, reindex, open. Rename button →
   `"<stem> renamed.md"` via `vault.rename` (refuses overwrite),
   then every other note `load` + `rewrite_links` + save-if-changed,
   reindex, selection follows. Delete button → `vault.delete`,
   reindex, current cleared if it was open. Buttons disabled
   (`on_press_maybe`) with no note open.
6. **Preview mode**: Ctrl+E and pane-header Editor/Preview buttons.
   `scrollable(preview_view_linked(&blocks, Message::OpenPreviewLink))`
   (no scrollable inside; links clickable since `2a0eba0`/`3674d20` —
   resolved targets open, unresolved report in the status line;
   the inert `preview_view` variant remains for styled-only
   callers). Deviation from the brief's "recomputed in
   view": blocks are cached in App state and recomputed on text
   change (edit/open/reload) because `preview_view_linked(&blocks, …)` borrows
   the slice into the returned `Element`, which cannot borrow a
   view-local temporary. Net effect is better (not per-frame).
7. **Right panel real data**: Backlinks (`index.backlinks`),
  Outgoing (`index.outgoing`) as open-on-click buttons; Tags
   (`index.all_tags` → `tag (count)`, click sets the top search
   query); Outline from the current note's headings (`HeadingInfo`
   rows — click jumps to the heading's line via `JumpToHeading`
   since `61e62d6`+`390e5c0`). Spec'd empty-state strings included.
8. **Quick switcher**: top search `on_input` → `switcher::rank` over
   scan candidates (max 8 stored); empty query → `RecentNotes` order
   first, then scan order. Dropdown renders at the top of the left
   sidebar; `PaletteState` tracks selection; ArrowUp/Down via the
   global keyboard subscription only when the search-active flag is
   set and the query is non-empty; Enter via the text_input's real
   `on_submit` (fires only when actually focused). `RecentNotes.touch`
   on every open.
9. **Graph center**: built on first open (and rebuilt after any
   reindex via `graph_dirty`): nodes = scan ids with filename-stem
   labels, edges = deduped `index.outgoing` pairs, `degrees()`
   cached. First-show fit via the adapter (below). `GraphEvent`
   handling mirrors E's demo update exactly: Tick ticks + pins the
   dragged node; DragNode converts screen→world via
   `Viewport::to_world`; Pan accumulates deltas vs the recorded
   absolute position; Zoom keeps the cursor's world point fixed,
   scale clamped [0.05, 8]. Subscription sends Tick every 16 ms
   only while graph mode is visible and the layout is unsettled.
   Node click opens the note since `41b3f85`: the canvas publishes
   `GraphEvent::OpenNode(idx)` on a click (press+release within
   `CLICK_THRESHOLD_PX` on the same node) and the app's
   `Message::Graph` arm opens that node in Editor mode.
10. **Status bar real**: vault folder name, note count, word count
    of the open note (`split_whitespace`), dirty/saved/changed-on-disk
    state (accent-colored when dirty/changed), last status message,
    and the literal text "local vault". Fake sample strings removed.
11. **Shortcuts**: Ctrl+B, Ctrl+Shift+B (unchanged), Ctrl+E preview
    toggle, Ctrl+O focus search via
    `iced::widget::operation::focus(SEARCH_ID)` (exists in 0.14;
    search input carries `.id(SEARCH_ID)`); since `36bd03f`,
    Ctrl+Shift+D (`OpenToday`) opens or creates today's daily note
    (`YYYY-MM-DD.md`, UTC; `Templates/Daily.md` template since
    `b458630`). Ctrl+P intentionally not implemented.
12. **Deps**: `crates/app/Cargo.toml` adds path deps `vault-core`,
    `markdown-index`, `editor-preview`, `graph-view`, `switcher`
    under `crates/`, keeping `iced.workspace = true`.

## Contract assumptions actually used (verified against landed code)

Sibling modules landed in-tree during stage A, so most signatures
below were read directly rather than assumed:

- vault-core: `Vault::open(&Path)`, `scan() -> Vec<NoteInfo{id,…}>`
  (ids mapped from `NoteInfo`), `load(&NoteId) -> String`,
  `save(&NoteId,&str)`, `rename`/`delete`/`create_unique` as
  briefed; `watch(Vault, Sender<VaultEvent>) ->
  Result<notify::RecommendedWatcher, notify::Error>` with
  `std::sync::mpsc` channel. **Assumption/adapter:** the watcher
  type is not re-exported by vault-core, so App stores it as
  `Box<dyn Any + Send>` to keep it alive without naming
  `notify::RecommendedWatcher` (no extra dep added). Stage B may
  swap to the named type + re-export if B prefers.
- markdown-index (C, confirmed): `parse_note(text:&str) ->
  ParsedNote` (no id arg), `Index::default()`,
  `upsert(&NoteId,&ParsedNote)`, `register`, `outgoing/backlinks ->
  Vec<NoteId>`, `all_tags() -> Vec<(String, Vec<NoteId>)>`,
  `ParsedNote.headings: Vec<String>` plus parallel
  `heading_infos: Vec<HeadingInfo>` (`title`, 1-based `line_no`,
  `level` since `61e62d6` → outline click jumps to that line since
  `390e5c0`), `rewrite_links(text,&old,&new) ->
  String` used exactly as briefed in rename. `Index` is `!Sync`
  (RefCell cache, still `Send`): it lives only in App state,
  touched on the update thread; reindex rebuilds it wholesale.
- editor-preview (D, confirmed): `preview_view<'a, Message>(
  blocks:&[PreviewBlock]) -> Element<'a, Message>` re-exported at
  crate root, returns a plain Fill-width Column(12) with no
  scrollable; its links are accent+underline and inert. Since
  `2a0eba0`, `preview_view_linked<'a, Message>(
  blocks:&[PreviewBlock], on_link: impl Fn(String) -> Message + Clone + 'a)
  -> Element<'a, Message>` attaches destinations as link payloads
  (`Rich::on_link_click`). The app consumes the linked variant
  inside its `scrollable` with `Message::OpenPreviewLink` (`3674d20`).
- graph-view (E, confirmed; supersedes the brief's `fit_bounds`
  guess): root re-exports `GraphCanvas`, `GraphEvent`, `Viewport`,
  `CanvasState`, `node_radius`. `GraphCanvas{data:&GraphData,
  layout:&ForceLayout, degrees:&[usize], viewport:Viewport}` built
  as a struct literal in `src/graph_adapter.rs`. `Program<Message>`
  requires `Message: From<GraphEvent>` — implemented in lib.rs
  (`Message::Graph`). All event positions are canvas-relative
  screen px; `Zoom.delta` is the canvas-clamped multiplicative
  factor; `Pan` is absolute (delta vs recorded last pos);
  `GraphEvent::OpenNode(idx)` (since `41b3f85`) is published on a
  node click (press+release within `CLICK_THRESHOLD_PX` on the same
  node, instead of `DragEnd`); the app opens that node in Editor
  mode. `Viewport::fit(positions,size)` is the associated fn (no
  `fit_bounds` free fn). Fit size assumption: adapter fits into an
  assumed 700×540 box +40/+30 margin, scale clamped [0.05, 8]
  (mirrors E demo's margin fit; real pane size unknown without a
  resize subscription — graph refits only on (re)build).
- switcher: `Candidate{id,title,path}`, `rank(&str,&[Candidate]) ->
  Vec<ScoredCandidate{item,…}>`, `PaletteState::{new,set_query(
  String,usize),move_up(usize),move_down(usize),selected()}`,
  `RecentNotes::{new,touch(impl Into<String>),list()->Vec<String>}`.
  `search_contents`/`SearchHit` exist per contract but are **not
  wired** this stage (item 8 specifies rank-based title switching;
  content search can join the dropdown later).

## Known MVP limits

- Polling reindex: 500 ms `PollVault` wakes + full rescan/reparse
  on any FS event batch (also fires on our own autosaves; reload
  guard prevents clobbering). Fine for small vaults; not
  incremental.
- Autosave: 600 ms debounce checked on 200 ms ticks; dirty +
  externally-changed keeps local text and only flags status (no
  merge/conflict UI). Rename aborts if the pre-rename save fails.
- No confirmation dialogs for create/rename/delete; rename target
  is always `"<stem> renamed.md"` (fails with status text if taken).
- Search focus is approximated: iced 0.14 `TextInput` has no
  `on_focus` builder, so the focused flag is set by Ctrl+O/typing
  and cleared on open/Escape; mouse-click focus without typing is
  untracked (arrows gated on flag + non-empty query). Enter uses
  the widget's real `on_submit`. Arrows/Escape go through the
  global keyboard subscription (`Ignored` events only) and may be
  swallowed when the editor captures them.
- Preview blocks/headings recomputed per text-changing keystroke
  (O(doc) parse+render per edit, cached between frames).
- Graph: node click opens the note since `41b3f85`
  (`GraphEvent::OpenNode` → app opens it in Editor); fit still uses
  an assumed pane size and never refits on resize; graph rebuilds
  from scratch after any vault reindex.
- Outline rows carry line numbers (`HeadingInfo.line_no` since
  `61e62d6`) and click-to-jump works since `390e5c0`
  (`JumpToHeading` moves the editor cursor to that line).
- Preview links are clickable in the app since `2a0eba0`+`3674d20`
  (`preview_view_linked`/`OpenPreviewLink`); only the older
  `preview_view` variant itself stays inert.
- Word count/status text update per frame from `content.text()`
  (allocates; MVP-acceptable).

## Stage-B integration checklist (for G, after orchestrator trigger)

1. Re-check sibling diffs in-tree (`git status`): confirm E/F/C/B/D
   final signatures still match the assumptions above; adapt only
   `src/graph_adapter.rs` + the `Message::Graph`/preview call sites
   if a REPORT differs.
2. Consider replacing the `Box<dyn Any + Send>` watcher holder with
   a re-exported `vault_core::RecommendedWatcher` if B adds one
   (then no adapter needed); otherwise keep as-is.
3. Commit all crates together (workspace Cargo.toml already lists
   all six members; root lock will be regenerated by CI and
   committed via the `workspace-cargo-lock` artifact route).
4. Push, watch CI (`cargo test --workspace`, `check --all-targets`,
   release build of `rustanium`), iterate ≤ the fix budget.
5. Update `WAVE2.md` with stage-B results; do not start wave-3
   features (content search in dropdown, graph node-open,
   click-to-jump outline) without a new order.
