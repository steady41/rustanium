//! Vault filesystem layer for a plain-folder-of-Markdown notes app.
//!
//! A vault is a folder of `.md` files. [`NoteId`]s are paths relative to the
//! vault root, joined with forward slashes. Notes can be renamed
//! ([`Vault::rename`], never overwriting), deleted ([`Vault::delete`]), or
//! created under the next free variant of a name ([`Vault::create_unique`]).

use std::collections::{HashMap, HashSet};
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

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteInfo {
    pub id: NoteId,
    pub title: String,
    pub modified: SystemTime,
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
                    let modified = fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    out.push(NoteInfo {
                        id,
                        title,
                        modified,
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

    /// Delete note `id`. Errors (e.g. `NotFound`) propagate.
    pub fn delete(&self, id: &NoteId) -> io::Result<()> {
        fs::remove_file(self.resolve(id)?)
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
