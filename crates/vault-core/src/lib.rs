//! Vault filesystem layer for a plain-folder-of-Markdown notes app.
//!
//! A vault is a folder of `.md` files. [`NoteId`]s are paths relative to the
//! vault root, joined with forward slashes. Notes can be renamed
//! ([`Vault::rename`], never overwriting), deleted ([`Vault::delete`] — a
//! recoverable move into the vault-local `.trash/` directory, see
//! [`Vault::restore`]/[`Vault::erase`]/[`Vault::list_trash`]), or
//! created under the next free variant of a name ([`Vault::create_unique`]).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime};

use notify::event::{EventKind, ModifyKind, RenameMode};
use notify::{RecursiveMode, Watcher};

/// Path of a note relative to the vault root, forward slashes, e.g. `"folder/note.md"`.
pub type NoteId = String;

/// Suffix marker in the name of the temporary files [`Vault::save`] writes
/// before renaming them over their target. Such files are never `.md` files
/// and are additionally filtered out by name in the watcher.
const TEMP_SUFFIX_MARKER: &str = ".vault-tmp-";

/// Directory inside the vault root holding whole-vault snapshots created by
/// [`Vault::snapshot`]. Being a dot-directory, it is skipped by
/// [`Vault::scan`], so snapshot copies are invisible as notes.
const SNAPSHOTS_DIR: &str = ".snapshots";

/// Maximum number of snapshots kept in `.snapshots/`; [`Vault::snapshot`]
/// prunes the oldest beyond this many (best-effort, see its docs).
pub const SNAPSHOT_KEEP: usize = 20;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteInfo {
    pub id: NoteId,
    pub title: String,
    pub modified: SystemTime,
    /// File length in bytes, from the same `fs::metadata` call as
    /// `modified` in `scan` (0 when metadata fails). Sum via
    /// [`Vault::total_bytes`].
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct Vault {
    /// Vault root as given by the caller (returned by [`Vault::root`]).
    root: PathBuf,
    /// Canonicalized [`Vault::root`], used only for symlink containment
    /// checks in `resolve`. If canonicalization failed in `open` this
    /// falls back to the given root (see `open`).
    root_canonical: PathBuf,
}

fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn is_md(path: &Path) -> bool {
    path.extension()
        .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("md"))
        .unwrap_or(false)
}

/// Component-wise containment test: `path` equals `root` or lies beneath
/// it. (Component comparison, not string prefix, so `/vault-evil` is not
/// inside `/vault`.)
fn path_is_within(root: &Path, path: &Path) -> bool {
    let mut root_components = root.components();
    let mut path_components = path.components();
    loop {
        match (root_components.next(), path_components.next()) {
            (None, _) => return true,
            (Some(_), None) => return false,
            (Some(expected), Some(actual)) if expected == actual => {}
            _ => return false,
        }
    }
}

/// Build a [`NoteId`] from a path relative to `root` (forward slashes).
fn relative_id(root: &Path, path: &Path) -> Option<NoteId> {
    let rel = path.strip_prefix(root).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Break Unix seconds into `(year, month, day, hour, minute, second)` UTC.
///
/// Hand-rolled civil-from-days conversion (Howard Hinnant's algorithm):
/// shifting the epoch to 0000-03-01 makes leap day the last day of the
/// shifted year, so the 4/100/400 leap rules fall out of integer division.
fn ymd_hms_from_secs(secs: u64) -> (i32, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let day_secs = secs % 86_400;
    let hour = (day_secs / 3_600) as u32;
    let minute = ((day_secs % 3_600) / 60) as u32;
    let second = (day_secs % 60) as u32;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // day of era, [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // day of shifted year, [0, 365]
    let mp = (5 * doy + 2) / 153; // month index from March, [0, 11]
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32; // [1, 12]
    if month <= 2 {
        year += 1;
    }
    (year as i32, month, day, hour, minute, second)
}

/// Format Unix seconds (UTC) as a snapshot name base, e.g. `"20261210-143022"`.
fn fmt_timestamp(secs: u64) -> String {
    let (year, month, day, hour, minute, second) = ymd_hms_from_secs(secs);
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

/// `base` if free, otherwise `base-2`, `base-3`, ... (first free suffix).
fn unique_snapshot_name(existing: &BTreeSet<String>, base: String) -> String {
    if !existing.contains(&base) {
        return base;
    }
    let mut n = 2u64;
    loop {
        let candidate = format!("{base}-{n}");
        if !existing.contains(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// Names to delete so at most `keep` remain: sort ascending (snapshot names
/// are timestamps, so ascending = oldest first) and take everything past
/// the newest `keep`. Returns oldest-first; empty when already within limit.
fn select_prune(mut names: Vec<String>, keep: usize) -> Vec<String> {
    names.sort();
    if names.len() <= keep {
        return Vec::new();
    }
    names.drain(..names.len() - keep).collect()
}

/// A snapshot name must be a single path component: non-empty, no `/`, `\`,
/// or `..` anywhere (the `..` substring check also rejects `"a..b"`, which
/// generated timestamp names never contain), and not `"."`.
fn validate_snapshot_name(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name == "."
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
    {
        return Err(invalid_input("invalid snapshot name"));
    }
    Ok(())
}

/// Join a forward-slash relative id onto `base`, segment by segment.
fn push_relative(base: &Path, id: &NoteId) -> PathBuf {
    let mut path = base.to_path_buf();
    for segment in id.split('/') {
        if !segment.is_empty() && segment != "." {
            path.push(segment);
        }
    }
    path
}

/// Collect `.md` files under `dir` (relative to `root`) for restore,
/// mirroring `scan`'s walk: dot-directories and `node_modules` are skipped
/// (a real snapshot, copied from `scan`, never contains them anyway).
fn collect_snapshot_files(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(NoteId, PathBuf)>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "node_modules" {
                continue;
            }
            collect_snapshot_files(root, &path, out)?;
        } else if file_type.is_file() || (file_type.is_symlink() && path.is_file()) {
            if !is_md(&path) {
                continue;
            }
            if let Some(id) = relative_id(root, &path) {
                out.push((id, path));
            }
        }
    }
    Ok(())
}

impl Vault {
    /// Open the vault at `root`. Errors if `root` is missing or not a directory.
    ///
    /// Stores both the given root (returned by [`Vault::root`], used to build
    /// note paths) and its canonicalized form, which `resolve` uses to check
    /// that symlink targets still land inside the vault.
    pub fn open(root: &Path) -> io::Result<Vault> {
        let meta = fs::metadata(root)?;
        if !meta.is_dir() {
            return Err(invalid_input("vault root is not a directory"));
        }
        // `metadata` above succeeded, so canonicalize should too; fall back
        // to the given root rather than failing `open` if it somehow does not
        // (e.g. the root was removed concurrently), matching the watcher's
        // existing fallback in `watch`.
        let root_canonical = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        Ok(Vault {
            root: root.to_path_buf(),
            root_canonical,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Recursively scan for `.md` files (case-insensitive extension), skipping
    /// dot-directories (which covers `.obsidian` and `.git`) and directories
    /// named `node_modules`. `title` is the file stem; frontmatter parsing is
    /// not done here. Results are sorted by id.
    pub fn scan(&self) -> io::Result<Vec<NoteInfo>> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<NoteInfo>) -> io::Result<()> {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let path = entry.path();
                let file_type = entry.file_type()?;
                if file_type.is_dir() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with('.') || name == "node_modules" {
                        continue;
                    }
                    walk(root, &path, out)?;
                } else if file_type.is_file() || (file_type.is_symlink() && path.is_file()) {
                    if !is_md(&path) {
                        continue;
                    }
                    let Some(id) = relative_id(root, &path) else {
                        continue;
                    };
                    let title = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    // One metadata call feeds both fields (no second stat);
                    // on error, modified falls back to the epoch and size
                    // to 0, matching the previous fallback pattern.
                    let (modified, size) = match fs::metadata(&path) {
                        Ok(m) => (
                            m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                            m.len(),
                        ),
                        Err(_) => (SystemTime::UNIX_EPOCH, 0),
                    };
                    out.push(NoteInfo {
                        id,
                        title,
                        modified,
                        size,
                    });
                }
            }
            Ok(())
        }

        let mut notes = Vec::new();
        walk(&self.root, &self.root, &mut notes)?;
        notes.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(notes)
    }

    /// Total size in bytes of all scanned notes (sum of `NoteInfo::size`
    /// over `scan()`; `.md` vault files only).
    ///
    /// Cost: one full `scan()` (O(n) directory entries + metadata calls).
    /// Call it on panel-open/settings, not per frame; callers that already
    /// scan can sum the returned `size` fields themselves. Scan errors
    /// propagate exactly like `scan()`'s. The sum saturates at `u64::MAX`
    /// rather than overflowing.
    pub fn total_bytes(&self) -> io::Result<u64> {
        Ok(self
            .scan()?
            .iter()
            .fold(0u64, |acc, note| acc.saturating_add(note.size)))
    }

    /// Load the note `id` as UTF-8 text.
    pub fn load(&self, id: &NoteId) -> io::Result<String> {
        fs::read_to_string(self.resolve(id)?)
    }

    /// Atomically save `content` as note `id`: write a temp file in the same
    /// directory, then rename it over the target. Parent dirs are created.
    pub fn save(&self, id: &NoteId, content: &str) -> io::Result<()> {
        let target = self.resolve(id)?;
        let file_name = target
            .file_name()
            .ok_or_else(|| invalid_input("note id has no file name"))?
            .to_string_lossy()
            .into_owned();
        let parent = target
            .parent()
            .ok_or_else(|| invalid_input("note id has no parent directory"))?
            .to_path_buf();
        fs::create_dir_all(&parent)?;

        for _ in 0..16 {
            let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let tmp = parent.join(format!(
                "{}{}-{}-{}",
                file_name,
                TEMP_SUFFIX_MARKER,
                std::process::id(),
                counter
            ));
            let mut file = match OpenOptions::new().write(true).create_new(true).open(&tmp) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            };
            let result = file
                .write_all(content.as_bytes())
                .and_then(|()| file.sync_all());
            drop(file);
            if result.is_ok() {
                match fs::rename(&tmp, &target) {
                    Ok(()) => return Ok(()),
                    Err(e) => {
                        let _ = fs::remove_file(&tmp);
                        return Err(e);
                    }
                }
            }
            let _ = fs::remove_file(&tmp);
            return result;
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not allocate a unique temp file name",
        ))
    }

    /// Create an empty note `id` (and parent dirs) only if it does not exist.
    /// Returns `AlreadyExists` if it does.
    pub fn create(&self, id: &NoteId) -> io::Result<()> {
        let target = self.resolve(id)?;
        if target.file_name().is_none() {
            return Err(invalid_input("note id has no file name"));
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)?;
        Ok(())
    }

    /// Rename note `id` to `new_id`, creating the target's parent dirs.
    ///
    /// Both ids go through the traversal guard. The source must exist
    /// (`NotFound` propagates) and the target must not exist (`AlreadyExists`;
    /// an existing target is never overwritten). Renaming a file onto itself
    /// — the same resolved path, e.g. `"a.md"` to `"./a.md"` — is a no-op
    /// returning `Ok(())` (the source is still checked to exist first).
    pub fn rename(&self, id: &NoteId, new_id: &NoteId) -> io::Result<()> {
        let source = self.resolve(id)?;
        let target = self.resolve(new_id)?;
        if source.file_name().is_none() || target.file_name().is_none() {
            return Err(invalid_input("note id has no file name"));
        }
        // Propagates NotFound when the source does not exist.
        fs::metadata(&source)?;
        if source == target {
            return Ok(());
        }
        match fs::symlink_metadata(&target) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "target note already exists",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&source, &target)
    }

    /// Delete note `id` by moving it into the vault-local trash directory
    /// `.trash/` at the same relative path (e.g. `folder/note.md` becomes
    /// `.trash/folder/note.md`). This is recoverable: [`Vault::restore`]
    /// moves it back, [`Vault::erase`] removes it permanently. Trashed
    /// notes disappear from [`Vault::scan`] (dot-directories are skipped)
    /// and produce no watcher events for their `.trash/…` paths.
    ///
    /// If the trash destination already exists, the name is uniquified by
    /// inserting `" (n)"` (n = 2, 3, …) before the `.md` extension (or at
    /// the end without one), trying at most 1000 candidates before
    /// returning `AlreadyExists`; an existing trashed file is never
    /// overwritten. A missing source propagates `NotFound` (checked before
    /// anything is created).
    pub fn delete(&self, id: &NoteId) -> io::Result<()> {
        let source = self.resolve(id)?;
        let file_name = source
            .file_name()
            .ok_or_else(|| invalid_input("note id has no file name"))?
            .to_string_lossy()
            .into_owned();
        let meta = fs::metadata(&source)?;
        if !meta.is_file() {
            return Err(invalid_input("note id is not a file"));
        }
        // Trash destination from the resolved source's vault-relative
        // components (never the raw id string): `.trash/<rel path>`.
        let rel = source
            .strip_prefix(&self.root)
            .map_err(|_| invalid_input("note id escapes the vault root"))?
            .to_path_buf();
        let dest = self.root.join(".trash").join(&rel);
        let parent = dest
            .parent()
            .ok_or_else(|| invalid_input("note id has no parent directory"))?
            .to_path_buf();
        fs::create_dir_all(&parent)?;

        // (file stem, original-case extension) when the name ends in `.md`;
        // otherwise suffixes append to the whole file name (as create_unique).
        let md_parts = if is_md(&source) {
            let stem = source
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| file_name.clone());
            let ext = source
                .extension()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            Some((stem, ext))
        } else {
            None
        };

        for attempt in 0..1000 {
            let candidate = if attempt == 0 {
                dest.clone()
            } else {
                let n = attempt + 1;
                let name = match &md_parts {
                    Some((stem, ext)) => format!("{stem} ({n}).{ext}"),
                    None => format!("{file_name} ({n})"),
                };
                parent.join(name)
            };
            match fs::symlink_metadata(&candidate) {
                Ok(_) => continue,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            fs::rename(&source, &candidate)?;
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "trash destination exists after 1000 attempts",
        ))
    }

    /// Restore a trashed note to its original [`NoteId`].
    ///
    /// `trash_id` is the **original** note id the note had before deletion
    /// (not prefixed with `.trash/`), exactly as returned by
    /// [`Vault::list_trash`] — including any `" (n)"` uniquifier suffix a
    /// repeated delete added. The trashed file is located by resolving
    /// `".trash/<trash_id>"` through the same guard as normal ids
    /// (traversal rejected; symlink containment included on this base).
    ///
    /// If a note already exists at the original path, returns
    /// `AlreadyExists` and never overwrites it (rename the existing note
    /// away first, then restore). A missing trashed note propagates
    /// `NotFound`. Returns the restored [`NoteId`] (the original path).
    pub fn restore(&self, trash_id: &NoteId) -> io::Result<NoteId> {
        let source = self.resolve_trash(trash_id)?;
        // Propagates NotFound when the trashed note does not exist.
        fs::metadata(&source)?;
        let target = self.resolve(trash_id)?;
        match fs::symlink_metadata(&target) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "original note already exists",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&source, &target)?;
        relative_id(&self.root, &target)
            .ok_or_else(|| invalid_input("restored note is outside the vault root"))
    }

    /// Permanently erase a trashed note. `trash_id` is the original note
    /// id (see [`Vault::restore`]); a missing trashed note propagates
    /// `NotFound`.
    pub fn erase(&self, trash_id: &NoteId) -> io::Result<()> {
        fs::remove_file(self.resolve_trash(trash_id)?)
    }

    /// All trashed notes, as their **original** [`NoteId`]s (the `.trash/`
    /// prefix stripped, forward slashes), sorted. Only `.md` files
    /// (case-insensitive extension, as [`Vault::scan`]) are listed.
    /// A missing `.trash/` directory yields an empty vec, not an error.
    pub fn list_trash(&self) -> io::Result<Vec<NoteId>> {
        fn walk(trash_root: &Path, dir: &Path, out: &mut Vec<NoteId>) -> io::Result<()> {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let path = entry.path();
                let file_type = entry.file_type()?;
                if file_type.is_dir() {
                    walk(trash_root, &path, out)?;
                } else if file_type.is_file() || (file_type.is_symlink() && path.is_file()) {
                    if is_md(&path) {
                        if let Some(id) = relative_id(trash_root, &path) {
                            out.push(id);
                        }
                    }
                }
            }
            Ok(())
        }

        let trash_root = self.root.join(".trash");
        match fs::symlink_metadata(&trash_root) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
            Ok(_) => {}
        }
        let mut out = Vec::new();
        walk(&trash_root, &trash_root, &mut out)?;
        out.sort();
        Ok(out)
    }

    /// Resolve an original note id to its path under `.trash/`, reusing
    /// the normal lexical + containment guard by resolving the
    /// `.trash/`-prefixed id. `..` in `trash_id` is rejected there (the
    /// prefixed string still contains the `..` segment), and every
    /// component is `Normal`, so the result cannot escape the vault;
    /// a `.trash` symlink pointing outside is rejected by containment.
    fn resolve_trash(&self, trash_id: &NoteId) -> io::Result<PathBuf> {
        if trash_id.is_empty() {
            return Err(invalid_input("empty note id"));
        }
        self.resolve(&format!(".trash/{trash_id}"))
    }

    /// Path of the `.snapshots/` directory inside the vault root.
    fn snapshots_dir(&self) -> PathBuf {
        self.root.join(SNAPSHOTS_DIR)
    }

    /// Names of every entry (files and dirs) in `.snapshots/`, for collision
    /// avoidance when naming a new snapshot. Missing dir -> empty set.
    fn existing_snapshot_names(&self) -> io::Result<BTreeSet<String>> {
        let entries = match fs::read_dir(self.snapshots_dir()) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Ok(BTreeSet::new());
            }
            Err(err) => return Err(err),
        };
        let mut names = BTreeSet::new();
        for entry in entries {
            names.insert(entry?.file_name().to_string_lossy().into_owned());
        }
        Ok(names)
    }

    /// Copy every note in the vault — exactly the [`Vault::scan`] set, read
    /// as raw bytes via `resolve` — into a new immutable snapshot directory
    /// `<root>/.snapshots/<YYYYMMDD-HHMMSS>/` (UTC), preserving relative
    /// paths, then prune oldest snapshots beyond [`SNAPSHOT_KEEP`]. Returns
    /// the snapshot name, e.g. `"20261210-143022"` (`"20261210-143022-2"` if
    /// a snapshot was already taken in the same second).
    ///
    /// Snapshot files are written directly with `fs::write`, not via the
    /// atomic temp+rename of [`Vault::save`]: they are never edited in
    /// place afterwards, so per-file atomicity buys nothing. If any copy
    /// step fails, the partial snapshot directory is removed (best-effort)
    /// and the error propagates; pruning is best-effort the other way —
    /// prune failures are deliberately swallowed (a good snapshot must not
    /// be reported as failed because deleting an old one failed; the next
    /// snapshot retries the prune).
    pub fn snapshot(&self) -> io::Result<NoteId> {
        let secs = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?
            .as_secs();
        let name = unique_snapshot_name(&self.existing_snapshot_names()?, fmt_timestamp(secs));
        let snap_dir = self.snapshots_dir().join(&name);
        fs::create_dir_all(&snap_dir)?;

        let copy_result = (|| -> io::Result<()> {
            for note in self.scan()? {
                let bytes = fs::read(self.resolve(&note.id)?)?;
                let dest = push_relative(&snap_dir, &note.id);
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&dest, bytes)?;
            }
            Ok(())
        })();
        if let Err(err) = copy_result {
            let _ = fs::remove_dir_all(&snap_dir);
            return Err(err);
        }

        if let Ok(names) = self.list_snapshots() {
            for old in select_prune(names, SNAPSHOT_KEEP) {
                let _ = fs::remove_dir_all(self.snapshots_dir().join(&old));
            }
        }
        Ok(name)
    }

    /// Names of snapshots in `.snapshots/` (directories only), sorted
    /// ascending — i.e. oldest (or earliest-named) first. A missing
    /// `.snapshots/` directory yields an empty vec.
    pub fn list_snapshots(&self) -> io::Result<Vec<NoteId>> {
        let entries = match fs::read_dir(self.snapshots_dir()) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    /// Restore `snapshot` **over** the live vault: every `.md` file in the
    /// snapshot is copied back to its original relative path, creating
    /// parent dirs and overwriting current versions. Returns the number of
    /// files restored.
    ///
    /// **Destructive overlay, document loudly to callers:** current contents
    /// of notes present in the snapshot are overwritten (the caller/app must
    /// confirm with the user first), while notes added since the snapshot
    /// are *not* deleted — restore is an overlay, not a mirror, which is
    /// the safer default. Files are written directly (raw bytes, not
    /// [`Vault::save`]'s atomic rename and not lossy UTF-8): an interrupted
    /// restore leaves some files already restored, but the snapshot itself
    /// is untouched, so re-running restore is idempotent.
    ///
    /// `snapshot` must be a single path component (see
    /// `validate_snapshot_name`); it is then resolved under `.snapshots/`
    /// through the same `resolve` containment guard as note ids. A missing
    /// snapshot directory propagates `NotFound`.
    pub fn restore_snapshot(&self, snapshot: &NoteId) -> io::Result<usize> {
        validate_snapshot_name(snapshot)?;
        let src_dir = self.resolve(&format!("{SNAPSHOTS_DIR}/{snapshot}"))?;
        let mut files = Vec::new();
        collect_snapshot_files(&src_dir, &src_dir, &mut files)?;
        let mut restored = 0;
        for (id, source) in &files {
            let bytes = fs::read(source)?;
            let dest = self.resolve(id)?;
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&dest, bytes)?;
            restored += 1;
        }
        Ok(restored)
    }

    /// Create an empty note named like `want_id`, choosing a free variant if
    /// it is taken: try `want_id` itself, then `" 2"`, `" 3"`, ... inserted
    /// before the `.md` extension, or appended at the end when there is no
    /// `.md` extension. At most 1000 candidates are tried (the unsuffixed
    /// name plus suffixes 2–1000); if all are taken, `AlreadyExists` is
    /// returned. Parent dirs are created first. Returns the actual
    /// [`NoteId`] used, built from the final relative path with forward
    /// slashes.
    pub fn create_unique(&self, want_id: &NoteId) -> io::Result<NoteId> {
        let resolved = self.resolve(want_id)?;
        let file_name = resolved
            .file_name()
            .ok_or_else(|| invalid_input("note id has no file name"))?
            .to_string_lossy()
            .into_owned();
        let parent = resolved
            .parent()
            .ok_or_else(|| invalid_input("note id has no parent directory"))?
            .to_path_buf();
        fs::create_dir_all(&parent)?;

        // (file stem, original-case extension) when the name ends in `.md`;
        // otherwise suffixes append to the whole file name.
        let md_parts = if is_md(&resolved) {
            let stem = resolved
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| file_name.clone());
            let ext = resolved
                .extension()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            Some((stem, ext))
        } else {
            None
        };

        for attempt in 0..1000 {
            let candidate_name = if attempt == 0 {
                file_name.clone()
            } else {
                let n = attempt + 1;
                match &md_parts {
                    Some((stem, ext)) => format!("{stem} {n}.{ext}"),
                    None => format!("{file_name} {n}"),
                }
            };
            let candidate = parent.join(&candidate_name);
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(file) => {
                    drop(file);
                    return relative_id(&self.root, &candidate)
                        .ok_or_else(|| invalid_input("created note is outside the vault root"));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "no free note name within 1000 attempts",
        ))
    }

    /// Write `bytes` as a new binary file under `want_id`, choosing a free
    /// variant of the name if it is taken: try `want_id` itself, then
    /// `" 1"`, `" 2"`, … inserted before the extension (or appended when
    /// there is none), at most 1000 candidates. Parent dirs are created.
    /// Returns the actual [`NoteId`] used.
    ///
    /// This is the one binary-asset write API (there is deliberately no
    /// separate fixed-name `save_bytes`): attachment flows always want a
    /// fresh, non-overwriting file. `want_id` goes through the same
    /// traversal + symlink-containment guard as every other method.
    ///
    /// Atomicity: bytes are written (and `sync_all`ed) to a create-new temp
    /// file in the target directory (same pattern as [`Vault::save`]), then
    /// claimed with `hard_link` — link(2) fails with `AlreadyExists` rather
    /// than overwriting if a racer created the candidate meanwhile, in
    /// which case the next candidate is tried. The temp file is removed
    /// after linking. Requires hard links on the vault filesystem (same
    /// directory, so same fs); filesystems without them surface the OS
    /// error instead of silently overwriting.
    pub fn save_bytes_unique(&self, want_id: &NoteId, bytes: &[u8]) -> io::Result<NoteId> {
        let resolved = self.resolve(want_id)?;
        let file_name = resolved
            .file_name()
            .ok_or_else(|| invalid_input("note id has no file name"))?
            .to_string_lossy()
            .into_owned();
        let parent = resolved
            .parent()
            .ok_or_else(|| invalid_input("note id has no parent directory"))?
            .to_path_buf();
        fs::create_dir_all(&parent)?;

        let stem = resolved
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| file_name.clone());
        let extension = resolved
            .extension()
            .map(|ext| ext.to_string_lossy().into_owned());

        for attempt in 0..1000 {
            let candidate_name = if attempt == 0 {
                file_name.clone()
            } else {
                match &extension {
                    Some(ext) => format!("{stem} {attempt}.{ext}"),
                    None => format!("{file_name} {attempt}"),
                }
            };
            let candidate = parent.join(&candidate_name);
            match fs::symlink_metadata(&candidate) {
                Ok(_) => continue,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }

            // Write the temp file (duplicated from `save` on purpose: the
            // claim step below differs (hard_link vs rename-over), and
            // keeping `save` untouched avoids regressing its tested path).
            let mut tmp_ready: Option<PathBuf> = None;
            for _ in 0..16 {
                let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
                let tmp = parent.join(format!(
                    "{}{}-{}-{}",
                    candidate_name,
                    TEMP_SUFFIX_MARKER,
                    std::process::id(),
                    counter
                ));
                let mut file = match OpenOptions::new().write(true).create_new(true).open(&tmp) {
                    Ok(file) => file,
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e),
                };
                let result = file
                    .write_all(bytes)
                    .and_then(|()| file.sync_all());
                drop(file);
                if let Err(e) = result {
                    let _ = fs::remove_file(&tmp);
                    return Err(e);
                }
                tmp_ready = Some(tmp);
                break;
            }
            let Some(tmp) = tmp_ready else {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "could not allocate a unique temp file name",
                ));
            };

            // Atomically claim the candidate name without overwriting.
            match fs::hard_link(&tmp, &candidate) {
                Ok(()) => {
                    let _ = fs::remove_file(&tmp);
                    return relative_id(&self.root, &candidate)
                        .ok_or_else(|| invalid_input("created asset is outside the vault root"));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    let _ = fs::remove_file(&tmp);
                    continue;
                }
                Err(e) => {
                    let _ = fs::remove_file(&tmp);
                    return Err(e);
                }
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "no free asset name within 1000 attempts",
        ))
    }

    /// Resolve `id` to a path inside the vault, rejecting absolute ids and
    /// any `..` segment (split on both `/` and `\`), and rejecting ids whose
    /// canonical target escapes the vault root through a symlink (see
    /// `check_contained`). The returned path is the non-canonical candidate
    /// built from the given root, preserving pre-existing path semantics for
    /// contained paths.
    fn resolve(&self, id: &NoteId) -> io::Result<PathBuf> {
        if id.is_empty() {
            return Err(invalid_input("empty note id"));
        }
        if id.starts_with('/') || id.starts_with('\\') {
            return Err(invalid_input("absolute note id"));
        }
        let bytes = id.as_bytes();
        if bytes.len() >= 2 && bytes[1] == b':' {
            return Err(invalid_input("absolute note id"));
        }
        if id.split(['/', '\\']).any(|segment| segment == "..") {
            return Err(invalid_input("note id escapes the vault root"));
        }

        let mut resolved = self.root.clone();
        for component in Path::new(id).components() {
            match component {
                Component::Normal(os) => resolved.push(os),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(invalid_input("note id escapes the vault root"));
                }
            }
        }
        if resolved == self.root {
            return Err(invalid_input("empty note id"));
        }
        self.check_contained(&resolved)?;
        Ok(resolved)
    }

    /// Verify `candidate` (already lexically inside the vault) also stays
    /// inside after symlink resolution, compared components-wise against the
    /// canonical vault root.
    ///
    /// For an existing target the target itself is canonicalized — so a
    /// symlinked file/dir pointing outside is rejected, while one pointing
    /// elsewhere inside the vault is allowed. For a not-yet-existing target
    /// (save/create/rename-to into new subdirs) the nearest existing ancestor
    /// is canonicalized and the remaining segments re-joined, so creating
    /// `new/deep/note.md` in a plain vault still works, but creating through
    /// a symlinked subdir that points outside is rejected.
    ///
    /// A dangling symlink encountered while climbing to that ancestor cannot
    /// be verified (its target does not exist yet and a later `create_dir_all`
    /// could materialize it anywhere), so it is rejected as escaping. This is
    /// a deliberate behavior change: previously such ids reached the
    /// filesystem and typically failed with `NotFound` (load) or operated on
    /// the link itself (save/delete).
    fn check_contained(&self, candidate: &Path) -> io::Result<()> {
        let mut probe = candidate.to_path_buf();
        // Segments climbed past because they do not exist yet, kept in path
        // order (each newly climbed segment is inserted at the front).
        let mut suffix: Vec<PathBuf> = Vec::new();
        loop {
            match fs::canonicalize(&probe) {
                Ok(canonical) => {
                    let mut effective = canonical;
                    for segment in &suffix {
                        effective.push(segment);
                    }
                    if path_is_within(&self.root_canonical, &effective) {
                        return Ok(());
                    }
                    return Err(invalid_input("note id escapes the vault root"));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    // Fail closed on a dangling symlink: `canonicalize`
                    // cannot prove where it points, and it may not exist.
                    let is_dangling_symlink = fs::symlink_metadata(&probe)
                        .map(|meta| meta.file_type().is_symlink())
                        .unwrap_or(false);
                    if is_dangling_symlink {
                        return Err(invalid_input("note id escapes the vault root"));
                    }
                    let Some(name) = probe.file_name().map(|name| PathBuf::from(name)) else {
                        return Err(invalid_input("note id escapes the vault root"));
                    };
                    suffix.insert(0, name);
                    let Some(parent) = probe.parent() else {
                        return Err(invalid_input("note id escapes the vault root"));
                    };
                    probe = parent.to_path_buf();
                }
                Err(e) => return Err(e),
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultEvent {
    Changed(NoteId),
    Created(NoteId),
    Removed(NoteId),
}

impl VaultEvent {
    fn id(&self) -> &NoteId {
        match self {
            VaultEvent::Changed(id) | VaultEvent::Created(id) | VaultEvent::Removed(id) => id,
        }
    }
}

/// Watch `vault` recursively and send debounced [`VaultEvent`]s for `.md`
/// files to `tx`.
///
/// Consumes `vault` (only its root path is used) and returns the watcher;
/// dropping the watcher ends the internal debounce thread and drops `tx`.
/// Events are collected for ~200 ms and coalesced per note before sending.
/// Temp files written by [`Vault::save`] are ignored.
pub fn watch(
    vault: Vault,
    tx: Sender<VaultEvent>,
) -> Result<notify::RecommendedWatcher, notify::Error> {
    let root = vault.root().to_path_buf();
    // Snapshot of known notes, so a file appearing via rename is reported as
    // Created only if it is new and as Changed if it already existed
    // (e.g. overwritten by an atomic `save`).
    let mut known: HashSet<NoteId> = vault
        .scan()
        .map(|notes| notes.into_iter().map(|note| note.id).collect())
        .unwrap_or_default();

    let (raw_tx, raw_rx) = mpsc::channel::<notify::Event>();
    let mut watcher = notify::recommended_watcher(move |res: Result<notify::Event, notify::Error>| {
        if let Ok(event) = res {
            let _ = raw_tx.send(event);
        }
    })?;
    watcher.watch(&root, RecursiveMode::Recursive)?;

    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.clone());
    std::thread::spawn(move || {
        debounce_loop(root, canonical_root, raw_rx, tx, &mut known);
    });
    Ok(watcher)
}

/// Collect raw notify events for ~200 ms, coalesce them per note, then send.
fn debounce_loop(
    root: PathBuf,
    canonical_root: PathBuf,
    rx: Receiver<notify::Event>,
    tx: Sender<VaultEvent>,
    known: &mut HashSet<NoteId>,
) {
    loop {
        let first = match rx.recv() {
            Ok(event) => event,
            Err(_) => return,
        };
        let mut pending: HashMap<NoteId, VaultEvent> = HashMap::new();
        collect(&first, &root, &canonical_root, known, &mut pending);

        let deadline = Instant::now() + Duration::from_millis(200);
        let mut disconnected = false;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match rx.recv_timeout(remaining) {
                Ok(event) => collect(&event, &root, &canonical_root, known, &mut pending),
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }

        let mut events: Vec<VaultEvent> = pending.into_values().collect();
        events.sort_by(|a, b| a.id().cmp(b.id()));
        for event in events {
            if tx.send(event).is_err() {
                return;
            }
        }
        if disconnected {
            return;
        }
    }
}

fn collect(
    event: &notify::Event,
    root: &Path,
    canonical_root: &Path,
    known: &mut HashSet<NoteId>,
    pending: &mut HashMap<NoteId, VaultEvent>,
) {
    // A rename reports both paths in one event: [from, to].
    let rename_both = matches!(
        event.kind,
        EventKind::Modify(ModifyKind::Name(RenameMode::Both))
    ) && event.paths.len() >= 2;

    for (index, path) in event.paths.iter().enumerate() {
        if path
            .file_name()
            .map(|name| name.to_string_lossy().contains(TEMP_SUFFIX_MARKER))
            .unwrap_or(false)
        {
            continue;
        }
        if !is_md(path) {
            continue;
        }
        let Some(id) = relative_id(root, path)
            .or_else(|| relative_id(canonical_root, path))
            .or_else(|| {
                path.canonicalize()
                    .ok()
                    .and_then(|c| relative_id(canonical_root, &c))
            })
        else {
            continue;
        };
        // Internal trash moves surface only as their non-.trash side (the
        // Removed(original) on delete, the Created/Changed(original) on
        // restore); never emit events for .trash/… paths themselves.
        // (scan() already skips .trash as a dot-directory, and watch()'s
        // initial known-snapshot comes from scan(), so `known` agrees.)
        if id == ".trash" || id.starts_with(".trash/") {
            continue;
        }

        let vault_event = if rename_both {
            if index == 0 {
                known.remove(&id);
                VaultEvent::Removed(id)
            } else if known.contains(&id) {
                VaultEvent::Changed(id)
            } else {
                known.insert(id.clone());
                VaultEvent::Created(id)
            }
        } else {
            match classify(&event.kind, &id, known) {
                Some(event) => event,
                None => continue,
            }
        };
        insert_coalesced(pending, vault_event);
    }
}

fn classify(kind: &EventKind, id: &NoteId, known: &mut HashSet<NoteId>) -> Option<VaultEvent> {
    match kind {
        EventKind::Create(_) => Some(if known.contains(id) {
            VaultEvent::Changed(id.clone())
        } else {
            known.insert(id.clone());
            VaultEvent::Created(id.clone())
        }),
        EventKind::Remove(_) => {
            known.remove(id);
            Some(VaultEvent::Removed(id.clone()))
        }
        EventKind::Modify(ModifyKind::Name(mode)) => match mode {
            RenameMode::From => {
                known.remove(id);
                Some(VaultEvent::Removed(id.clone()))
            }
            RenameMode::To => Some(if known.contains(id) {
                VaultEvent::Changed(id.clone())
            } else {
                known.insert(id.clone());
                VaultEvent::Created(id.clone())
            }),
            RenameMode::Any | RenameMode::Other => {
                known.insert(id.clone());
                Some(VaultEvent::Changed(id.clone()))
            }
            RenameMode::Both => None, // handled by the caller, which knows path order
        },
        EventKind::Modify(_) => {
            known.insert(id.clone());
            Some(VaultEvent::Changed(id.clone()))
        }
        _ => None,
    }
}

/// Insert into the debounce window. A creation followed by a change within
/// the window stays a creation; anything else overwrites (so a removal wins
/// over an earlier change, and a re-creation wins over a removal).
fn insert_coalesced(pending: &mut HashMap<NoteId, VaultEvent>, event: VaultEvent) {
    let id = event.id().clone();
    if matches!(pending.get(&id), Some(VaultEvent::Created(_)))
        && matches!(event, VaultEvent::Changed(_))
    {
        return;
    }
    pending.insert(id, event);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_epoch_and_known_dates() {
        assert_eq!(ymd_hms_from_secs(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(fmt_timestamp(0), "19700101-000000");
        // 1796903520 = 2026-12-10 11:52:00 UTC (derived via
        // `python3 -c "import datetime; ..."` with tzinfo=timezone.utc).
        assert_eq!(ymd_hms_from_secs(1_796_903_520), (2026, 12, 10, 11, 52, 0));
        assert_eq!(fmt_timestamp(1_796_903_520), "20261210-115200");
    }

    #[test]
    fn timestamp_leap_year_rules() {
        // 1709210096 = 2024-02-29 12:34:56 UTC (leap year).
        assert_eq!(ymd_hms_from_secs(1_709_210_096), (2024, 2, 29, 12, 34, 56));
        assert_eq!(fmt_timestamp(1_709_210_096), "20240229-123456");
        // 951782400 = 2000-02-29 00:00:00 UTC (divisible by 400: leap).
        assert_eq!(fmt_timestamp(951_782_400), "20000229-000000");
        // 4107542400 = 2100-03-01 00:00:00 UTC (divisible by 100 only: the
        // day after a 28-day February must be Mar 1, not Feb 29).
        assert_eq!(ymd_hms_from_secs(4_107_542_400), (2100, 3, 1, 0, 0, 0));
        assert_eq!(fmt_timestamp(4_107_542_400), "21000301-000000");
    }

    #[test]
    fn unique_snapshot_name_appends_dash_numbers() {
        let existing: BTreeSet<String> = BTreeSet::new();
        assert_eq!(
            unique_snapshot_name(&existing, "20261210-115200".to_string()),
            "20261210-115200"
        );

        let existing: BTreeSet<String> = ["20261210-115200".to_string()].into_iter().collect();
        assert_eq!(
            unique_snapshot_name(&existing, "20261210-115200".to_string()),
            "20261210-115200-2"
        );

        let existing: BTreeSet<String> = [
            "20261210-115200".to_string(),
            "20261210-115200-2".to_string(),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            unique_snapshot_name(&existing, "20261210-115200".to_string()),
            "20261210-115200-3"
        );
    }

    #[test]
    fn select_prune_drops_oldest_beyond_keep() {
        // Unsorted input on purpose: selection sorts ascending first.
        let names = vec![
            "20260103-000000".to_string(),
            "20260101-000000".to_string(),
            "20260105-000000".to_string(),
            "20260102-000000".to_string(),
            "20260104-000000".to_string(),
        ];
        assert_eq!(
            select_prune(names.clone(), 2),
            [
                "20260101-000000".to_string(),
                "20260102-000000".to_string(),
                "20260103-000000".to_string(),
            ]
        );
        assert!(select_prune(names.clone(), 5).is_empty());
        assert!(select_prune(names.clone(), 99).is_empty());
        assert_eq!(select_prune(names.clone(), 0).len(), 5);
        assert!(select_prune(Vec::new(), 2).is_empty());
    }

    #[test]
    fn validate_snapshot_name_rejects_traversal() {
        assert!(validate_snapshot_name("20261210-115200").is_ok());
        assert!(validate_snapshot_name("20261210-115200-2").is_ok());
        for bad in ["", ".", "..", "../evil", "a/b", "a\\b", "/abs", "..\\evil"] {
            let err = validate_snapshot_name(bad).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "name {bad:?}");
        }
    }
}
