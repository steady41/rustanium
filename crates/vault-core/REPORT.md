# vault-core — REPORT

Standalone library crate implementing the vault filesystem layer for a
plain-folder-of-Markdown notes app. No GUI, no async, no config.

## Files

| Path | What |
|---|---|
| `Cargo.toml` | `vault-core 0.1.0`, edition 2021. Dependencies: `notify = "9"` (only runtime dependency). Dev-dependency: `tempfile = "3"` (tests only). |
| `src/lib.rs` | The whole library (~430 lines): `Vault`, `NoteInfo`, `NoteId`, `VaultEvent`, `watch`, plus private helpers (traversal guard, scan walk, debounce/coalescing). |
| `tests/vault.rs` | Integration tests against the public API only (~185 lines). |
| `Cargo.lock` | Committed (pin notify 9.0.0 etc. for reproducible builds). |
| `REPORT.md` | This file. |

No other dependencies were needed: scanning is a hand-rolled `fs::read_dir`
recursion, atomic-save temp naming uses `std::process::id()` + an
`AtomicU64` counter, tests use `tempfile` (dev-only, as allowed).

## Cargo test result

```
$ cargo test
running 0 tests  (unit)          -> ok
running 6 tests  (tests/vault.rs) -> ok. 6 passed; 0 failed
running 0 tests  (doc-tests)     -> ok
```

6/6 integration tests pass:

- `scan_finds_nested_notes_and_skips_hidden_and_non_md`
- `open_rejects_missing_and_file_roots`
- `save_load_roundtrip_creates_parent_dirs_and_overwrites`
- `traversal_ids_are_rejected_on_load_and_save`
- `create_refuses_to_overwrite`
- `watcher_reports_changed_created_and_removed`

The watcher test was additionally run 5× standalone to check for flakiness:
5/5 passed (~1.1 s each). It waits with `recv_timeout` up to 5 s per expected
event and ignores unrelated/temp events.

## Public API (exact signatures, verbatim from `src/lib.rs`)

Type aliases used below: dependencies are imported at the top of `lib.rs`,
so `io` is `std::io`, `Path` is `std::path::Path`, `SystemTime` is
`std::time::SystemTime`. Signatures are semantically identical to the
contract's fully-qualified spellings.

```rust
pub type NoteId = String; // relative to vault root, forward slashes, e.g. "folder/note.md"

pub struct NoteInfo {
    pub id: NoteId,
    pub title: String,
    pub modified: SystemTime,
}
// derives: Debug, Clone, PartialEq, Eq

pub struct Vault { /* private */ root: PathBuf }
// derives: Debug, Clone

impl Vault {
    pub fn open(root: &Path) -> io::Result<Vault>
    pub fn root(&self) -> &Path
    pub fn scan(&self) -> io::Result<Vec<NoteInfo>>
    pub fn load(&self, id: &NoteId) -> io::Result<String>
    pub fn save(&self, id: &NoteId, content: &str) -> io::Result<()>
    pub fn create(&self, id: &NoteId) -> io::Result<()>
}

pub enum VaultEvent {
    Changed(NoteId),
    Created(NoteId),
    Removed(NoteId),
}
// derives: Debug, Clone, PartialEq, Eq

pub fn watch(
    vault: Vault,
    tx: Sender<VaultEvent>, // std::sync::mpsc::Sender<VaultEvent>
) -> Result<notify::RecommendedWatcher, notify::Error>
```

Deviations from the contract text (all type-identical, no name changes):

- `io::Result` / `&Path` instead of the fully-qualified spellings.
- `Vault` additionally derives `Clone` (useful to keep a handle for
  `save`/`load` after moving one into `watch`); `NoteInfo`/`VaultEvent`
  additionally derive `Debug`/`Clone`/`PartialEq`/`Eq`.
- No signature needed changing for lifetimes: `watch` takes `Vault` **by
  value** exactly as specified and consumes it (only the root path is used).
  Clone the `Vault` first if you still need it (it is `Clone`).

## Behavior notes

- `open`: `fs::metadata` error propagates (e.g. `NotFound`); a non-directory
  root is `InvalidInput`.
- `scan`: manual recursion; `.md` extension matched case-insensitively;
  dot-directories skipped entirely (covers `.obsidian`, `.git`),
  `node_modules` skipped at any depth; symlinked dirs not followed,
  symlinked files are included if `.md`. `title` = file stem only —
  **frontmatter parsing is not done** (another agent's job). Sorted by `id`.
  `modified` falls back to `UNIX_EPOCH` if metadata fails.
- Traversal guard (`load`/`save`/`create`/`rename`/`delete`/`create_unique`
  via private `resolve`): rejects
  empty ids, absolute ids (`/…`, `\…`, `C:…`, `RootDir`/`Prefix` components),
  and **any** `..` segment split on both `/` and `\` (so `a/../b.md` is
  rejected even though it would stay inside — deliberately strict), with
  `ErrorKind::InvalidInput`. `./note.md` is accepted (`CurDir` dropped).
- `save`: creates parent dirs, writes `"<name>.vault-tmp-<pid>-<n>"` in the
  target's directory (`create_new`, retrying with a fresh counter on
  collision), `sync_all`, then `rename` over the target; temp file removed
  on any error. `load`/`save`/`create` do not enforce a `.md` extension —
  only `scan`/`watch` filter on it.
- `create`: `create_new(true)` after creating parent dirs, so an existing
  file yields `AlreadyExists` and is never truncated.
- `watch`: registers a recursive `notify` watcher on the vault root, then a
  spawned thread collects events into a fixed 200 ms window from the first
  event, coalesces per note (Created+Changed → Created; later event wins
  otherwise), sorts by id, and forwards. Only `.md` paths are reported;
  `save` temp files (name contains `.vault-tmp-`) are ignored. A snapshot of
  known note ids taken at watch start makes a rename onto an existing note
  (e.g. atomic `save` overwrite) report `Changed`, and onto a new path
  report `Created`. Dropping the returned watcher closes the raw channel,
  flushes any pending window, and ends the thread (dropping `tx`).

## Integration notes for the workspace

- Add the crate as a path dependency
  (`vault-core = { path = "crates/vault-core" }` or wherever it lands) and
  `use vault_core::{Vault, NoteId, VaultEvent, watch};`. No other setup.
- MSRV assumption: edition 2021, uses `let…else` (Rust ≥ 1.65) and
  `ErrorKind::InvalidInput` etc. Built/tested with rustc 1.100.1 here.
- Watcher pattern for the app layer:

  ```rust
  let vault = Vault::open(root)?;
  let (tx, rx) = std::sync::mpsc::channel();
  let _watcher = watch(vault.clone(), tx)?; // keep _watcher alive!
  for event in rx { /* ... */ }
  ```

  The returned `notify::RecommendedWatcher` **must be kept alive** for
  events to flow; dropping it stops watching and closes `rx`.
- Frontmatter/title enrichment belongs above this crate: call `scan()` for
  ids/stems/mtimes, then `load()` per note as needed.
- `NoteId` is just `String`; app code that builds ids should always use
  `/`-joined relative paths (as produced by `scan` and watcher events).

## Known limits

- Symlinks inside the vault pointing outside it are not resolved by the
  traversal guard (the guard is purely lexical on the id). A hostile symlink
  in the vault could be read/written through; acceptable for a local app but
  worth knowing.
- Backslash is only treated as a separator for the `..` check; on Unix an id
  like `folder\note.md` resolves to a literal file of that name (no escape,
  just odd). Ids are specified to use forward slashes.
- Watcher known-id snapshot is taken just before registration, so a file
  created in the tiny gap between snapshot and inotify registration could be
  misclassified on its first event (Created vs Changed) or missed until the
  next change. Negligible in practice; a rescan-on-event app layer would
  paper over it.
- Renames are reported per notify semantics (`RenameMode::Both` = first path
  Removed, second Created-or-Changed); a rename *within* the vault therefore
  yields two events. Directory renames/deletes surface per-file events only
  insofar as the OS backend reports them.
- `save` is atomic w.r.t. readers on the same filesystem (temp in same dir),
  but power-loss durability beyond `sync_all` (e.g. directory fsync) is not
  attempted.
- Error kinds beyond the spec'd ones (`NotFound`, `AlreadyExists`,
  `InvalidInput`, permission errors) propagate from the OS as-is.

## Wave 2b additions

Added `rename`, `delete`, and `create_unique` to `Vault` (existing API and
the original 6 tests unchanged). Exact signatures (`io` = `std::io`, as
above):

```rust
pub fn rename(&self, id: &NoteId, new_id: &NoteId) -> io::Result<()>
pub fn delete(&self, id: &NoteId) -> io::Result<()>
pub fn create_unique(&self, want_id: &NoteId) -> io::Result<NoteId>
```

Behavior:

- `rename`: traversal guard on both ids via `resolve`; source existence is
  checked with `fs::metadata` first (`NotFound` propagates), then target
  existence via `symlink_metadata` (`AlreadyExists`, never overwrites),
  target parent dirs are created, then `fs::rename`. **Self-rename choice:
  renaming onto the same resolved path (e.g. `"a.md"` → `"./a.md"`) is a
  no-op returning `Ok(())`** — after the source-existence check, so a missing
  source renamed onto itself still yields `NotFound`.
- `delete`: traversal guard, then `fs::remove_file`; errors propagate.
- `create_unique`: resolves `want_id`, creates parent dirs, then tries
  `create_new` on the name itself, then `" 2"`, `" 3"`, … inserted before
  the `.md` extension (case-insensitive match, original extension case
  preserved) or appended at the end when there is no `.md` extension. At
  most 1000 candidates (unsuffixed + suffixes 2–1000), then `AlreadyExists`.
  Returns the actual `NoteId` built from the final relative path,
  slash-joined via the existing `relative_id` helper (so `./` in the input
  is normalized away). The created file is empty.

New tests appended to `tests/vault.rs` (9; 15 integration tests total):

- `rename_moves_content_and_scan_uses_new_id`
- `rename_onto_existing_target_errors_and_leaves_both_unchanged`
- `rename_onto_itself_is_noop_ok`
- `rename_with_traversal_ids_is_rejected`
- `rename_missing_source_is_not_found`
- `delete_removes_file_and_missing_delete_errors`
- `create_unique_numbers_untitled_notes` (`Untitled.md` → `Untitled 2.md` → `Untitled 3.md`)
- `create_unique_in_subfolder_creates_dirs_and_returns_slash_path`
- `create_unique_without_md_extension_appends_at_end`

Not run locally in this stage (laptop constraint: no cargo commands);
integrator/CI to run `cargo test`. Added limit: `rename`'s
check-then-rename is not atomic against a concurrent writer racing the same
target path (inherent to plain `fs::rename` on Unix).
