# Syncing a Rustanium vault between machines

Rustanium has **no built-in sync**: no account, no server, and no
client-side sync protocol in the app. A vault is a plain folder of
`.md` files, so you sync that folder with external tools — Syncthing
(recommended below) or Git. Obsidian Sync is not supported by
Rustanium; use the folder-level route instead.

## What to sync, what not to sync

| Sync this (inside the vault folder) | Do not sync (per machine, outside the vault) |
|---|---|
| Every `.md` note, in whatever subfolders you created | The app state directory: `session.txt` (last vault, open note, collapsed folders) and `rustanium.log` |
| Attachments you keep in the folder yourself (images, PDFs, …) — they travel as ordinary files | Log rotation files (`rustanium.log.old`) |
| The seeded `Welcome.md` / `Getting Started.md`, if the app created the vault — ordinary notes from then on | In-memory state that `session.txt` does not store: recent-notes list, graph layout |

State/log locations: Linux `$XDG_STATE_HOME/rustanium/`
(fallback `~/.local/state/rustanium/`), macOS
`~/Library/Application Support/Rustanium/` (logs in
`~/Library/Logs/Rustanium/`), Windows `%LOCALAPPDATA%\Rustanium\`
(logs in `%LOCALAPPDATA%\Rustanium\logs\`). The theme is a single
built-in dark theme in the current build, so there is no theme
setting to roam.

Sync exactly the vault folder — not your whole home directory or
`Documents` folder. Because the vault is just files, any folder-sync
or version-control tool works; there is nothing Rustanium-specific
to include or exclude, except the dot-folders noted below.

Inside the vault, dot-directories are skipped by the app's own
scan: `.trash/` (created by the app for deleted notes, see the
migration guide) and — if present from other tools — `.obsidian/`
and `.git/`. Folder-sync
tools still sync those as ordinary files. With Git you may want
`.trash/` in `.gitignore`; with Syncthing decide for yourself
whether deleted-note copies should roam.

## External changes while the app is running

The app watches the vault folder recursively and drains watcher
events on a 500 ms poll; when events arrived, it reindexes:

- If the open note changed on disk and your buffer is clean, the
  note reloads by itself.
- If your buffer is dirty, autosave pauses and the status bar shows
  `changed on disk - autosave paused, Ctrl+S to overwrite`. Your
  edits are not silently overwritten; `Ctrl+S` overwrites disk.
- New, renamed, and deleted files on disk are picked up by the
  rescan. Renaming or moving a file *outside* the app triggers no
  link rewriting (see "Renaming" in the migration guide).

Autosave writes each note after a 600 ms debounce following your
last keystroke, via a temporary file (name contains `.vault-tmp-`)
renamed over the note, so a note file is never half-written. The
status bar shows
`saved <note>` after a save.

## Recommended: Syncthing

Syncthing syncs folders directly between your own devices — no
cloud account, no server holding your notes.

1. Install Syncthing on both machines from
   **https://syncthing.net/downloads/** and start it there.
2. Pair the devices: on each side use *Add Remote Device* and enter
   the other machine's device ID (*Actions → Show ID*). Pairing must
   be mutual before the devices connect. Device IDs act like public
   keys; they do not need to be kept secret. Accept pairing only
   from devices you recognize.
3. On one machine, add your existing vault folder (*Add Folder*,
   set the path to the vault) and share it with the other device.
   Accept it on the second machine pointing at the vault folder
   *on that machine* — the path may differ there.
4. Wait for the initial sync to finish on both sides before editing.

Folder types (per device):

| Setup | Computers | Phone / backup device |
|---|---|---|
| Editing on both computers | **Send & Receive** on both | — |
| Read-only mirror | **Send & Receive** | **Receive Only**: changes flow down; local edits are not sent back |
| One reference copy | **Send & Receive** on the editing machine | **Send Only** on the reference machine |

There is no Rustanium mobile app. For a phone, use a **Receive
Only** folder plus any markdown viewer — read-mostly access.

### Ignore patterns

No ignore patterns are required for Rustanium notes. If you want
OS junk out of the way, put a `.stignore` file in the vault root
(Syncthing syntax: https://docs.syncthing.net/users/ignoring.html):

```text
// Rustanium vault: optional OS junk only.
(?d).DS_Store
(?d)Thumbs.db
(?d)desktop.ini
// Optional: leftover Rustanium autosave temp files, if you see them:
//*.vault-tmp-*
```

Do not add patterns for Syncthing's own temporary files — Syncthing
handles its own namespace. Patterns for `.obsidian/` only become
relevant if you also open the same folder in Obsidian.

### Conflict copies

If the same note is edited on two devices before syncing, Syncthing
keeps both versions: the loser becomes a file like
`Ideas.sync-conflict-20261210-143022-ABCDEF12.md`. Because the name
still ends in `.md`, Rustanium lists conflict copies in the file
tree as notes. Merge the good parts into the main note by hand,
then delete the conflict copy (deletion syncs everywhere). Do not
ignore conflict copies by default — an ignored copy may be the only
copy of one side's edits on that device.

## Alternative: Git

Git gives you history and explicit control, and works as a backup
alongside Syncthing. Nothing syncs until you commit and push.

```sh
cd <your-vault-folder>
git init
git add '*.md'
git commit -m "vault: initial snapshot"
```

Optional `.gitignore` (OS junk only, plus `.trash/` if you do not
want deleted-note copies in the repo):

```text
.DS_Store
Thumbs.db
desktop.ini
.trash/
```

For a remote you control, create a bare repo over SSH once
(`git init --bare ~/vault-backup.git` on the server), then in the
vault: `git remote add origin ssh://git@<your-server>/~/vault-backup.git`
and `git push -u origin main`. On the second machine,
`git clone <same-ssh-url> <vault-folder>` and open that folder as
your vault.

Day-to-day rhythm:

- Before editing on a machine: `git pull`.
- Edit in Rustanium, and wait for the status bar to show
  `saved <note>` before committing — committing inside the 600 ms
  autosave window captures the previous version, not your latest
  keystrokes.
- After a session: `git add -A && git commit -m "vault: …" &&
  git push`. Session-sized commits, not one per keystroke.
- Conflicts stop the pull/push with conflict markers inside the
  `.md` file. Merge by hand, delete the markers, commit the
  resolution.
- Renames: rename in Rustanium (rewrites links, see the migration
  guide), then commit/push all changed files together.

The Rustanium code repository must never contain vault data. If you
Git-sync a vault, use a separate, private remote, and check
`git remote -v` before your first push.

## Editing the same note on two machines

- Sync is file-level. There is no merge magic and no paragraph-level
  auto-merge: if two machines edit the same note before syncing,
  you get a Syncthing conflict copy or a Git conflict to resolve by
  hand.
- The dirty-buffer guard above covers one running app. It cannot
  reconcile two machines editing offline at the same time.
- Practical rule: finish editing and let sync/commit complete on
  one machine before editing the same note on another.

## Verification checklist

Do this once after setting up Syncthing or Git:

1. Edit a note on machine A, wait for the `saved` status and for
   sync to report the folder up to date (or push on A, pull on B).
   On B, the already-open clean note reloads by itself within a
   few seconds. If B's buffer is dirty, B shows the
   "changed on disk" flag instead of overwriting.
2. Create a new note on B; confirm it appears on A.
3. Rename a linked note on A with the app's rename button; sync or
   commit+push. On B, confirm the renamed file and the updated
   links in notes that pointed to it.
4. Optional conflict drill: edit the same note on A and B while
   disconnected, then reconnect. Expect a `.sync-conflict-…` copy
   (Syncthing) or Git conflict markers. Resolve and delete the
   loser copy.
5. Confirm no `.sync-conflict-…` files remain in the file tree.

## Security notes

- Syncthing pairing must be mutual; only accept devices you
  recognize. See https://docs.syncthing.net/users/security.html
  for the full model.
- Git over SSH: keep the private key on the machine only — never
  inside the vault folder or any repository.
- Vault repository ≠ code repository: keep vault data in a
  separate, private remote.
