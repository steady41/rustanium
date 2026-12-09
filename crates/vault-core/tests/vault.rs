use std::fs;
use std::io;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime};

use vault_core::{watch, Vault, VaultEvent};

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
