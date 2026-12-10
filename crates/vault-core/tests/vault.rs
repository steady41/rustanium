use std::fs;
use std::io;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime};

use vault_core::{watch, Vault, VaultEvent, SNAPSHOT_KEEP};

fn vault_with_note(dir: &Path, rel: &str, content: &str) -> Vault {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, content).unwrap();
    Vault::open(dir).unwrap()
}

fn ids(notes: &[vault_core::NoteInfo]) -> Vec<&str> {
    notes.iter().map(|n| n.id.as_str()).collect()
}

fn wait_for(rx: &Receiver<VaultEvent>, expected: &VaultEvent, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        match rx.recv_timeout(remaining) {
            Ok(event) => {
                if &event == expected {
                    return true;
                }
            }
            Err(_) => return false,
        }
    }
}

#[test]
fn scan_finds_nested_notes_and_skips_hidden_and_non_md() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for rel in [
        "a.md",
        "folder/b.md",
        "folder/deep/c.MD",
        "folder/skip.txt",
        ".obsidian/config.md",
        ".git/hooks/x.md",
        ".hidden/secret.md",
        "node_modules/pkg/readme.md",
        "folder/node_modules/y.md",
    ] {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "x").unwrap();
    }

    let vault = Vault::open(root).unwrap();
    let notes = vault.scan().unwrap();

    assert_eq!(ids(&notes), ["a.md", "folder/b.md", "folder/deep/c.MD"]);
    assert_eq!(notes[0].title, "a");
    assert_eq!(notes[1].title, "b");
    assert_eq!(notes[2].title, "c");
    assert!(notes.iter().all(|n| n.modified > SystemTime::UNIX_EPOCH));
}

#[test]
fn open_rejects_missing_and_file_roots() {
    let dir = tempfile::tempdir().unwrap();
    assert!(Vault::open(&dir.path().join("nope")).is_err());

    let file = dir.path().join("file.md");
    fs::write(&file, "x").unwrap();
    let err = Vault::open(&file).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn save_load_roundtrip_creates_parent_dirs_and_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(dir.path()).unwrap();

    vault.save(&"new/deep/note.md".to_string(), "# Hello\n").unwrap();
    assert_eq!(vault.load(&"new/deep/note.md".to_string()).unwrap(), "# Hello\n");

    // Atomic overwrite of an existing note.
    vault.save(&"new/deep/note.md".to_string(), "second").unwrap();
    assert_eq!(vault.load(&"new/deep/note.md".to_string()).unwrap(), "second");

    // No temp files left behind.
    let leftovers: Vec<_> = fs::read_dir(dir.path().join("new/deep"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".vault-tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "temp files left behind: {leftovers:?}");

    let err = vault.load(&"missing.md".to_string()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
}

#[test]
fn traversal_ids_are_rejected_on_load_and_save() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_note(dir.path(), "ok.md", "ok");

    let absolute = dir.path().join("evil.md").to_string_lossy().into_owned();
    for bad in [
        "../evil.md".to_string(),
        "folder/../../evil.md".to_string(),
        "..\\evil.md".to_string(),
        "".to_string(),
        absolute,
    ] {
        let err = vault.load(&bad).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "load {bad:?}");
        let err = vault.save(&bad, "evil").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "save {bad:?}");
        let err = vault.create(&bad).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "create {bad:?}");
    }

    // Nothing was written outside the vault.
    assert!(!dir.path().parent().unwrap().join("evil.md").exists());
    assert!(!dir.path().join("evil.md").exists());
    assert_eq!(vault.load(&"ok.md".to_string()).unwrap(), "ok");
}

#[test]
fn create_refuses_to_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(dir.path()).unwrap();

    vault.create(&"notes/new.md".to_string()).unwrap();
    assert_eq!(vault.load(&"notes/new.md".to_string()).unwrap(), "");

    let err = vault.create(&"notes/new.md".to_string()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);

    vault.save(&"notes/new.md".to_string(), "keep me").unwrap();
    let err = vault.create(&"notes/new.md".to_string()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(vault.load(&"notes/new.md".to_string()).unwrap(), "keep me");
}

#[test]
fn watcher_reports_changed_created_and_removed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let vault = vault_with_note(&root, "note.md", "v1");
    let saver = vault.clone();

    let (tx, rx) = mpsc::channel();
    let _watcher = watch(vault, tx).unwrap();
    // Give the OS watcher a moment to settle before mutating files.
    std::thread::sleep(Duration::from_millis(300));

    // Direct modification of an existing file.
    fs::write(root.join("note.md"), "v2").unwrap();
    assert!(
        wait_for(&rx, &VaultEvent::Changed("note.md".to_string()), Duration::from_secs(5)),
        "expected Changed(note.md) after direct write"
    );

    // Modification through the atomic save (temp-file events are ignored;
    // the rename onto an existing note must surface as Changed, not Created).
    saver.save(&"note.md".to_string(), "v3").unwrap();
    assert!(
        wait_for(&rx, &VaultEvent::Changed("note.md".to_string()), Duration::from_secs(5)),
        "expected Changed(note.md) after vault.save"
    );

    // Creation, then removal.
    fs::write(root.join("new.md"), "brand new").unwrap();
    assert!(
        wait_for(&rx, &VaultEvent::Created("new.md".to_string()), Duration::from_secs(5)),
        "expected Created(new.md)"
    );

    fs::remove_file(root.join("new.md")).unwrap();
    assert!(
        wait_for(&rx, &VaultEvent::Removed("new.md".to_string()), Duration::from_secs(5)),
        "expected Removed(new.md)"
    );
}

#[test]
fn rename_moves_content_and_scan_uses_new_id() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_note(dir.path(), "old.md", "hello");

    // Target parent dirs are created as needed.
    vault
        .rename(&"old.md".to_string(), &"folder/new.md".to_string())
        .unwrap();

    assert_eq!(vault.load(&"folder/new.md".to_string()).unwrap(), "hello");
    let err = vault.load(&"old.md".to_string()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert_eq!(ids(&vault.scan().unwrap()), ["folder/new.md"]);
}

#[test]
fn rename_onto_existing_target_errors_and_leaves_both_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_note(dir.path(), "a.md", "A");
    fs::write(dir.path().join("b.md"), "B").unwrap();

    let err = vault.rename(&"a.md".to_string(), &"b.md".to_string()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);

    assert_eq!(vault.load(&"a.md".to_string()).unwrap(), "A");
    assert_eq!(vault.load(&"b.md".to_string()).unwrap(), "B");
    assert_eq!(ids(&vault.scan().unwrap()), ["a.md", "b.md"]);
}

#[test]
fn rename_onto_itself_is_noop_ok() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_note(dir.path(), "a.md", "still here");

    vault.rename(&"a.md".to_string(), &"a.md".to_string()).unwrap();
    // Same resolved path via a `./` segment is also a no-op Ok.
    vault.rename(&"a.md".to_string(), &"./a.md".to_string()).unwrap();

    assert_eq!(vault.load(&"a.md".to_string()).unwrap(), "still here");
    assert_eq!(ids(&vault.scan().unwrap()), ["a.md"]);
}

#[test]
fn rename_with_traversal_ids_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_note(dir.path(), "ok.md", "ok");

    for (src, dst) in [
        ("../evil.md", "x.md"),
        ("ok.md", "../evil.md"),
        ("ok.md", "folder/../../evil.md"),
    ] {
        let err = vault.rename(&src.to_string(), &dst.to_string()).unwrap_err();
        assert_eq!(
            err.kind(),
            io::ErrorKind::InvalidInput,
            "rename {src:?} -> {dst:?}"
        );
    }

    assert_eq!(vault.load(&"ok.md".to_string()).unwrap(), "ok");
    assert!(!dir.path().parent().unwrap().join("evil.md").exists());
    assert!(!dir.path().join("evil.md").exists());
}

#[test]
fn rename_missing_source_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(dir.path()).unwrap();

    let err = vault
        .rename(&"missing.md".to_string(), &"new.md".to_string())
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert!(vault.scan().unwrap().is_empty());
}

#[test]
fn delete_removes_file_and_missing_delete_errors() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_note(dir.path(), "gone.md", "bye");
    fs::write(dir.path().join("kept.md"), "stay").unwrap();

    vault.delete(&"gone.md".to_string()).unwrap();
    assert_eq!(ids(&vault.scan().unwrap()), ["kept.md"]);
    let err = vault.load(&"gone.md".to_string()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);

    let err = vault.delete(&"gone.md".to_string()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    let err = vault.delete(&"missing.md".to_string()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
}

#[test]
fn create_unique_numbers_untitled_notes() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(dir.path()).unwrap();

    assert_eq!(
        vault.create_unique(&"Untitled.md".to_string()).unwrap(),
        "Untitled.md"
    );
    assert_eq!(
        vault.create_unique(&"Untitled.md".to_string()).unwrap(),
        "Untitled 2.md"
    );
    assert_eq!(
        vault.create_unique(&"Untitled.md".to_string()).unwrap(),
        "Untitled 3.md"
    );

    for id in ["Untitled.md", "Untitled 2.md", "Untitled 3.md"] {
        assert_eq!(vault.load(&id.to_string()).unwrap(), "");
    }
    assert_eq!(
        ids(&vault.scan().unwrap()),
        ["Untitled 2.md", "Untitled 3.md", "Untitled.md"]
    );
}

#[test]
fn create_unique_in_subfolder_creates_dirs_and_returns_slash_path() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(dir.path()).unwrap();

    let first = vault
        .create_unique(&"notes/deep/Untitled.md".to_string())
        .unwrap();
    assert_eq!(first, "notes/deep/Untitled.md");
    assert!(first.contains('/'));

    let second = vault
        .create_unique(&"notes/deep/Untitled.md".to_string())
        .unwrap();
    assert_eq!(second, "notes/deep/Untitled 2.md");
    assert_eq!(vault.load(&second).unwrap(), "");
}

#[test]
fn create_unique_without_md_extension_appends_at_end() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(dir.path()).unwrap();

    assert_eq!(vault.create_unique(&"plain".to_string()).unwrap(), "plain");
    assert_eq!(
        vault.create_unique(&"plain".to_string()).unwrap(),
        "plain 2"
    );
}

// -- Symlink containment (security fix): a symlinked dir/file inside the
// vault must not let vault operations escape the vault root. Unix-only
// because the tests create real symlinks. --

#[cfg(unix)]
fn assert_invalid_input<T: std::fmt::Debug>(result: io::Result<T>) {
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
}

#[test]
#[cfg(unix)]
fn symlinked_dir_escape_is_rejected_and_external_file_untouched() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let vault = vault_with_note(&root, "ok.md", "ok");

    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("evil.md"), "outside-original").unwrap();
    symlink(outside.path(), root.join("link")).unwrap();

    // Load through the symlinked dir.
    assert_invalid_input(vault.load(&"link/evil.md".to_string()));
    // Save over an existing external file, and save a new external file
    // (nearest-existing-ancestor check) — neither must touch the outside dir.
    assert_invalid_input(vault.save(&"link/evil.md".to_string(), "hacked"));
    assert_invalid_input(vault.save(&"link/new.md".to_string(), "hacked"));
    assert!(!outside.path().join("new.md").exists());
    // Create through the symlinked dir.
    assert_invalid_input(vault.create(&"link/created.md".to_string()));
    assert!(!outside.path().join("created.md").exists());
    // Delete through the symlinked dir.
    assert_invalid_input(vault.delete(&"link/evil.md".to_string()));
    // Rename out of the symlinked dir, and into it.
    assert_invalid_input(vault.rename(&"link/evil.md".to_string(), &"moved.md".to_string()));
    assert_invalid_input(vault.rename(&"ok.md".to_string(), &"link/moved.md".to_string()));

    // The external file and the untouched in-vault note are unchanged.
    assert_eq!(
        fs::read_to_string(outside.path().join("evil.md")).unwrap(),
        "outside-original"
    );
    assert!(!outside.path().join("moved.md").exists());
    assert_eq!(vault.load(&"ok.md".to_string()).unwrap(), "ok");
}

#[test]
#[cfg(unix)]
fn symlinked_file_to_outside_is_rejected_on_load_save_and_delete() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let vault = vault_with_note(&root, "ok.md", "ok");

    let outside = tempfile::tempdir().unwrap();
    let outside_file = outside.path().join("secret.md");
    fs::write(&outside_file, "outside-original").unwrap();
    // Behavior change (security fix): symlinked files pointing outside the
    // vault were previously loadable; they are now rejected like any other
    // escape. The link itself is left in place.
    symlink(&outside_file, root.join("linked.md")).unwrap();

    assert_invalid_input(vault.load(&"linked.md".to_string()));
    assert_invalid_input(vault.save(&"linked.md".to_string(), "hacked"));
    assert_invalid_input(vault.delete(&"linked.md".to_string()));

    assert_eq!(fs::read_to_string(&outside_file).unwrap(), "outside-original");
    assert!(fs::symlink_metadata(root.join("linked.md")).is_ok());
}

#[test]
#[cfg(unix)]
fn symlinked_file_to_inside_vault_still_loads() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let vault = vault_with_note(&root, "real/target.md", "inside");

    symlink(root.join("real/target.md"), root.join("alias.md")).unwrap();

    assert_eq!(vault.load(&"alias.md".to_string()).unwrap(), "inside");
    // scan() is unchanged by the fix: symlinked .md files are still listed.
    assert!(ids(&vault.scan().unwrap()).contains(&"alias.md"));
}

#[test]
fn save_into_new_subdirs_inside_vault_still_works() {
    // Ancestor logic: none of `brand/new/deep` exists yet, so containment is
    // proven from the vault root and the save proceeds normally.
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(dir.path()).unwrap();

    vault
        .save(&"brand/new/deep/note.md".to_string(), "nested")
        .unwrap();

    assert_eq!(vault.load(&"brand/new/deep/note.md".to_string()).unwrap(), "nested");
    assert!(dir.path().join("brand/new/deep/note.md").exists());
}

// -- Trash-based delete/restore ----------------------------------------------

#[test]
fn delete_moves_to_trash_and_scan_and_load_exclude_it() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_note(dir.path(), "folder/note.md", "precious");

    vault.delete(&"folder/note.md".to_string()).unwrap();

    // Gone from the vault surface…
    assert!(vault.scan().unwrap().is_empty());
    let err = vault.load(&"folder/note.md".to_string()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    // …but intact under .trash/ at the same relative path.
    assert_eq!(
        fs::read_to_string(dir.path().join(".trash/folder/note.md")).unwrap(),
        "precious"
    );
    assert_eq!(vault.list_trash().unwrap(), ["folder/note.md"]);
}

#[test]
fn delete_same_id_twice_uniquifies_with_number_suffix() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_note(dir.path(), "note.md", "v1");

    vault.delete(&"note.md".to_string()).unwrap();
    vault.save(&"note.md".to_string(), "v2").unwrap();
    vault.delete(&"note.md".to_string()).unwrap();

    assert_eq!(vault.list_trash().unwrap(), ["note (2).md", "note.md"]);
    assert_eq!(fs::read_to_string(dir.path().join(".trash/note.md")).unwrap(), "v1");
    assert_eq!(
        fs::read_to_string(dir.path().join(".trash/note (2).md")).unwrap(),
        "v2"
    );
}

#[test]
fn restore_roundtrip_restores_content_and_scan() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_note(dir.path(), "folder/note.md", "back again");

    vault.delete(&"folder/note.md".to_string()).unwrap();
    let restored = vault.restore(&"folder/note.md".to_string()).unwrap();

    assert_eq!(restored, "folder/note.md");
    assert_eq!(vault.load(&"folder/note.md".to_string()).unwrap(), "back again");
    assert_eq!(ids(&vault.scan().unwrap()), ["folder/note.md"]);
    assert!(vault.list_trash().unwrap().is_empty());
}

#[test]
fn restore_onto_existing_original_is_already_exists_and_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_note(dir.path(), "note.md", "old");

    vault.delete(&"note.md".to_string()).unwrap();
    vault.save(&"note.md".to_string(), "new").unwrap();

    let err = vault.restore(&"note.md".to_string()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(vault.load(&"note.md".to_string()).unwrap(), "new");
    // The trashed copy is still there, untouched.
    assert_eq!(vault.list_trash().unwrap(), ["note.md"]);
    assert_eq!(fs::read_to_string(dir.path().join(".trash/note.md")).unwrap(), "old");
}

#[test]
fn erase_removes_permanently_and_restore_after_erase_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_note(dir.path(), "note.md", "gone for good");

    vault.delete(&"note.md".to_string()).unwrap();
    vault.erase(&"note.md".to_string()).unwrap();

    assert!(!dir.path().join(".trash/note.md").exists());
    assert!(vault.list_trash().unwrap().is_empty());
    let err = vault.restore(&"note.md".to_string()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    let err = vault.erase(&"note.md".to_string()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
}

#[test]
fn list_trash_empty_when_missing_and_sorted_original_ids() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(dir.path()).unwrap();
    assert!(vault.list_trash().unwrap().is_empty());

    vault.save(&"b.md".to_string(), "b").unwrap();
    vault.save(&"a/x.md".to_string(), "x").unwrap();
    vault.save(&"z.MD".to_string(), "z").unwrap();
    vault.delete(&"b.md".to_string()).unwrap();
    vault.delete(&"a/x.md".to_string()).unwrap();
    vault.delete(&"z.MD".to_string()).unwrap();
    // Non-.md files under .trash are not listed.
    fs::write(dir.path().join(".trash/junk.txt"), "junk").unwrap();

    assert_eq!(vault.list_trash().unwrap(), ["a/x.md", "b.md", "z.MD"]);
}

#[test]
fn delete_missing_note_is_not_found_and_creates_no_trash() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(dir.path()).unwrap();

    let err = vault.delete(&"missing.md".to_string()).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    assert!(!dir.path().join(".trash").exists());
}

#[test]
fn traversal_ids_rejected_on_delete_restore_and_erase() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_note(dir.path(), "ok.md", "ok");

    for bad in ["../x.md", "a/../../x.md", "..\\x.md", ""] {
        let bad = bad.to_string();
        assert_eq!(
            vault.delete(&bad).unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
            "delete {bad:?}"
        );
        assert_eq!(
            vault.restore(&bad).unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
            "restore {bad:?}"
        );
        assert_eq!(
            vault.erase(&bad).unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
            "erase {bad:?}"
        );
    }

    assert_eq!(vault.load(&"ok.md".to_string()).unwrap(), "ok");
    assert!(!dir.path().parent().unwrap().join("x.md").exists());
}

#[test]
fn watcher_events_for_trash_paths_are_filtered() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let vault = vault_with_note(&root, "note.md", "v1");
    let deleter = vault.clone();

    let (tx, rx) = mpsc::channel();
    let _watcher = watch(vault, tx).unwrap();
    std::thread::sleep(Duration::from_millis(300));

    // Trashing the note still surfaces as Removed(original)…
    deleter.delete(&"note.md".to_string()).unwrap();
    assert!(
        wait_for(&rx, &VaultEvent::Removed("note.md".to_string()), Duration::from_secs(5)),
        "expected Removed(note.md) after trashing it"
    );

    // …and writing directly into .trash afterwards produces no events for
    // the .trash/… path. The Removed wait above synchronises us past the
    // trash move itself; the quiet window only has to outlast one
    // debounce cycle (~200 ms), so 800 ms is generous. (Timing-sensitive
    // by nature: on a heavily loaded CI box the OS event may simply
    // arrive after the window — the assertion is "no .trash event", and
    // the filter makes that hold regardless of arrival time.)
    fs::write(root.join(".trash/direct.md"), "sneaky").unwrap();
    let deadline = Instant::now() + Duration::from_millis(800);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(event) => {
                let id = match &event {
                    VaultEvent::Changed(id) | VaultEvent::Created(id) | VaultEvent::Removed(id) => id,
                };
                assert!(
                    id != ".trash" && !id.starts_with(".trash/"),
                    "unexpected trash event: {event:?}"
                );
            }
            Err(_) => break,
        }
    }
}

// -- Whole-vault snapshots (`.snapshots/<timestamp>/` copies of scan()): --

fn write_note(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, content).unwrap();
}

#[test]
fn snapshot_copies_three_notes_incl_nested_and_scan_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (rel, content) in [
        ("a.md", "A"),
        ("folder/b.md", "B"),
        ("folder/deep/c.md", "C"),
    ] {
        write_note(root, rel, content);
    }
    let vault = Vault::open(root).unwrap();
    assert!(vault.list_snapshots().unwrap().is_empty());

    let snap = vault.snapshot().unwrap();
    // "<YYYYMMDD>-<HHMMSS>" is 15 chars with one dash.
    assert_eq!(snap.len(), 15, "snapshot name {snap:?}");
    assert!(snap.starts_with("20"), "snapshot name {snap:?}");
    assert_eq!(snap.chars().filter(|c| *c == '-').count(), 1);

    // Snapshot copies live under the dot-directory, so scan() (which skips
    // dot-dirs) still lists exactly the originals — copies are invisible.
    assert_eq!(
        ids(&vault.scan().unwrap()),
        ["a.md", "folder/b.md", "folder/deep/c.md"]
    );

    for (rel, content) in [
        ("a.md", "A"),
        ("folder/b.md", "B"),
        ("folder/deep/c.md", "C"),
    ] {
        let copied = root.join(".snapshots").join(&snap).join(rel);
        assert_eq!(fs::read_to_string(&copied).unwrap(), content, "copy {rel}");
    }
    assert_eq!(vault.list_snapshots().unwrap(), vec![snap]);
}

#[test]
fn snapshot_of_empty_vault_restores_zero_files() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(dir.path()).unwrap();

    let snap = vault.snapshot().unwrap();
    assert_eq!(vault.list_snapshots().unwrap(), vec![snap.clone()]);
    assert_eq!(vault.restore_snapshot(&snap).unwrap(), 0);
}

#[test]
fn list_snapshots_sorted_dirs_only() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_note(root, "a.md", "A");
    // Created out of order on purpose; listing must sort ascending.
    for name in ["20260102-000000", "20260101-000000"] {
        fs::create_dir_all(root.join(".snapshots").join(name)).unwrap();
    }
    // A plain file inside .snapshots/ is not a snapshot (dirs only).
    fs::write(root.join(".snapshots/notes.txt"), "not a snapshot").unwrap();

    let vault = Vault::open(root).unwrap();
    assert_eq!(
        vault.list_snapshots().unwrap(),
        ["20260101-000000".to_string(), "20260102-000000".to_string()]
    );
    // The stray file does not disturb scan() either.
    assert_eq!(ids(&vault.scan().unwrap()), ["a.md"]);
}

#[test]
fn restore_overlays_modified_files_and_keeps_newer_extra_note() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_note(root, "a.md", "original-a");
    write_note(root, "folder/b.md", "original-b");
    let vault = vault_with_note(root, "a.md", "original-a");
    // vault_with_note reopened the vault; rewrite b to be sure of content.
    write_note(root, "folder/b.md", "original-b");

    let snap = vault.snapshot().unwrap();

    // Corrupt one snapshotted note and add a brand-newer note afterwards.
    vault.save(&"a.md".to_string(), "corrupted").unwrap();
    write_note(root, "extra.md", "added after snapshot");

    let restored = vault.restore_snapshot(&snap).unwrap();
    assert_eq!(restored, 2);

    // Overlay semantics pinned: snapshotted files are back to snapshot
    // content, and the note added since the snapshot is NOT deleted.
    assert_eq!(vault.load(&"a.md".to_string()).unwrap(), "original-a");
    assert_eq!(
        vault.load(&"folder/b.md".to_string()).unwrap(),
        "original-b"
    );
    assert_eq!(
        vault.load(&"extra.md".to_string()).unwrap(),
        "added after snapshot"
    );
    assert_eq!(
        ids(&vault.scan().unwrap()),
        ["a.md", "extra.md", "folder/b.md"]
    );

    // Restore is idempotent (snapshot itself untouched by restoring).
    assert_eq!(vault.restore_snapshot(&snap).unwrap(), 2);
}

#[test]
fn restore_rejects_invalid_snapshot_names_and_missing_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_note(dir.path(), "a.md", "A");
    vault.snapshot().unwrap();

    for bad in ["../evil", "..", "a/b", "a\\b", "", "/abs", "2026/../x", "."] {
        let err = vault.restore_snapshot(&bad.to_string()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "restore {bad:?}");
    }

    let err = vault
        .restore_snapshot(&"20260101-000000".to_string())
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
}

#[test]
fn snapshot_prunes_oldest_beyond_keep_limit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_note(root, "a.md", "A");
    // SNAPSHOT_KEEP + 1 pre-existing (empty) snapshot dirs, older by name
    // than anything snapshot() will create today; with the new snapshot
    // that is KEEP+2 total, so the 2 oldest must be pruned.
    let total_fake = SNAPSHOT_KEEP + 1;
    for i in 0..total_fake {
        fs::create_dir_all(root.join(".snapshots").join(format!("20260101-{i:06}"))).unwrap();
    }
    let vault = Vault::open(root).unwrap();

    vault.snapshot().unwrap();

    let listed = vault.list_snapshots().unwrap();
    assert_eq!(listed.len(), SNAPSHOT_KEEP);
    // Oldest two fake dirs pruned; the third fake is now the oldest kept.
    assert!(!root.join(".snapshots/20260101-000000").exists());
    assert!(!root.join(".snapshots/20260101-000001").exists());
    assert_eq!(listed[0], "20260101-000002");
}

#[test]
fn scan_reports_size_in_bytes_ascii_and_utf8() {
    let dir = tempfile::tempdir().unwrap();
    let vault = vault_with_note(dir.path(), "a.md", "hello");
    fs::write(dir.path().join("b.md"), "café").unwrap(); // é = 2 UTF-8 bytes

    let notes = vault.scan().unwrap();
    let size_of = |id: &str| notes.iter().find(|n| n.id == id).unwrap().size;
    assert_eq!(size_of("a.md"), 5);
    assert_eq!(size_of("b.md"), 5);
    assert_eq!(vault.total_bytes().unwrap(), 10);
}

#[test]
fn total_bytes_sums_nested_and_empty_vault_is_zero() {
    let dir = tempfile::tempdir().unwrap();
    let empty = Vault::open(dir.path()).unwrap();
    assert_eq!(empty.total_bytes().unwrap(), 0);

    let vault = vault_with_note(dir.path(), "sub/deep/x.md", "1234567");
    fs::write(dir.path().join("y.md"), "ab").unwrap();
    assert_eq!(vault.total_bytes().unwrap(), 9);
}

#[test]
fn total_bytes_missing_root_errors_like_scan() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("gone");
    fs::create_dir_all(&root).unwrap();
    let vault = Vault::open(&root).unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert!(vault.scan().is_err());
    assert!(vault.total_bytes().is_err());
}

// -- save_bytes_unique (clipboard paste attachments) ------------------------

#[test]
fn save_bytes_unique_roundtrip_preserves_binary_and_creates_parents() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(dir.path()).unwrap();
    let bytes: Vec<u8> = (0u8..=255).collect();

    let id = vault
        .save_bytes_unique(&"assets/deep/paste.png".to_string(), &bytes)
        .unwrap();

    assert_eq!(id, "assets/deep/paste.png");
    // vault-core has no load_bytes; read through the public root path.
    assert_eq!(fs::read(vault.root().join(&id)).unwrap(), bytes);
}

#[test]
fn save_bytes_unique_numbers_taken_names_without_overwriting() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(dir.path()).unwrap();

    let first = vault
        .save_bytes_unique(&"assets/paste.png".to_string(), b"first")
        .unwrap();
    let second = vault
        .save_bytes_unique(&"assets/paste.png".to_string(), b"second")
        .unwrap();
    let third = vault
        .save_bytes_unique(&"assets/paste.png".to_string(), b"third")
        .unwrap();

    assert_eq!(first, "assets/paste.png");
    assert_eq!(second, "assets/paste 1.png");
    assert_eq!(third, "assets/paste 2.png");
    // Earlier files are untouched (never overwritten).
    assert_eq!(fs::read(vault.root().join(&first)).unwrap(), b"first");
    assert_eq!(fs::read(vault.root().join(&second)).unwrap(), b"second");
    assert_eq!(fs::read(vault.root().join(&third)).unwrap(), b"third");
}

#[test]
fn save_bytes_unique_rejects_traversal_ids() {
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open(dir.path()).unwrap();
    let absolute = dir.path().join("evil.png").to_string_lossy().into_owned();

    for bad in [
        "../evil.png".to_string(),
        "assets/../../evil.png".to_string(),
        absolute,
    ] {
        let err = vault
            .save_bytes_unique(&bad, b"evil")
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "id {bad:?}");
    }

    assert!(!dir.path().parent().unwrap().join("evil.png").exists());
    assert!(!dir.path().join("evil.png").exists());
}
