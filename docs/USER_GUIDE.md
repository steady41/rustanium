# Rustanium User Guide

Rustanium is a local notes app. This guide explains how to get the app,
which folder it opens, and how to write, find, and organize notes day to
day.

Two companion guides cover the topics that do not belong in an everyday
guide:

- [Syncing a Rustanium vault between machines](SYNC_GUIDE.md) — there is
  no built-in sync; the vault folder is synced with external tools.
- [Opening an existing folder, including an Obsidian vault](MIGRATION_GUIDE.md)
  — what carries over from an existing folder and what does not.

Chapters 6 and 7 below summarize those guides; the linked guides are the
full step-by-step versions.

## Contents

1. What Rustanium is — and is not
2. Install & first run
3. Everyday use
4. Organizing notes
5. Reading view & export
6. Sync & backup (summary)
7. Migrating from Obsidian (summary)
8. Troubleshooting
9. Roadmap (honest list of what is not here yet)

## 1. What Rustanium is — and is not

**Rustanium is:**

- A desktop app for writing notes as plain text files (`.md` files,
  the same format used by many note apps).
- A window onto **one folder** of notes, called a *vault*. Your notes
  are that folder's files. There is no separate database of your notes:
  if you can see the files in your file manager, you can read them
  anywhere.
- A reader of links between notes, tags, and headings, with panels
  that show those connections while you write.

**Rustanium is not:**

- Not an Obsidian clone. It opens the same kind of plain folder, but
  it does not run Obsidian plugins, themes, or settings, and it does
  not write an `.obsidian` folder of its own.
- No account, no cloud, no server. Your notes never leave your
  computers unless *you* set up syncing or backup (Chapter 6).
- No mobile app yet, and no built-in sync yet. Chapter 6 shows how to
  sync the folder yourself with an existing tool.

Your session state (the vault and note that reopen, and which folders
were collapsed), log files, and the single-instance lock live outside
the vault, separately on each computer. Only the vault folder needs
syncing or backing up.

## 2. Install & first run

### Get the app

- **Linux (for now):** CI builds upload a `rustanium-linux-x64` binary
  artifact on every push to `main` (see `.github/workflows/ci.yml`).
  There is no releases-page download yet. Put the `rustanium` binary
  somewhere you can run it, e.g. `~/.local/bin/`. You can also build
  and run from source with `cargo run -p app -- /path/to/vault`.
- **macOS / Windows:** no ready-made download yet — see the roadmap
  in Chapter 9.

### First run — which folder opens?

Rustanium needs to know which folder is your vault. It checks, in
this order:

1. A folder path given on the command line:
   `rustanium ~/Documents/MyVault`
2. The `RUSTANIUM_VAULT` environment setting, if set:
   `RUSTANIUM_VAULT="$HOME/Documents/MyVault" rustanium`
3. The vault you used last time, restored from the app's session
   file (only if that folder still exists)
4. The default folder: `~/Documents/RustaniumVault`

There is no "choose a folder" picker screen yet. To open a different
vault, quit Rustanium and start it again with option 1 or 2 pointing
at the other folder.

### What reopens on the next start

Rustanium remembers the last vault, the note you had open, and the
folders you had collapsed, and restores them next time. This is kept
per computer in a session file outside the vault (Chapter 8), so it is
not synced between machines. An explicit command-line path or
`RUSTANIUM_VAULT` always wins over the remembered vault. The remembered
open note and collapsed folders are restored only when the remembered
vault is the same folder you are opening now. If there is no remembered
note to reopen, the app opens `Welcome.md` if present, otherwise the
first note in the vault.

### Sample notes ("seeding")

- If Rustanium **creates** the vault folder itself (it did not exist
  before), it adds two sample notes, `Welcome.md` and
  `Getting Started.md`, and opens `Welcome.md`. Each is written only
  if missing, so re-runs never overwrite your edits. Delete them any
  time; they will not come back on their own.
- If the folder **already existed** — including a folder you made
  yourself, copied from another computer, or used in another app —
  Rustanium adds nothing. Your folder stays exactly as it was, and if
  it is empty the app simply opens empty (with the Home dashboard,
  Chapter 3).

### One instance at a time

Only one Rustanium process runs at a time. Starting a second copy
prints `Rustanium is already running (pid N)` to the terminal, writes
a line to the log, and exits before opening a window. The lock file
(`rustanium.lock`) sits next to `session.txt` in the app state
directory (Chapter 8) and is released when the app quits. Power users
who deliberately want a second copy can set
`RUSTANIUM_ALLOW_MULTI_INSTANCE=1` — but two copies editing the same
vault can conflict, so treat that as an escape hatch, not a workflow.

### Second machine note

On a second computer, point Rustanium at the synced copy of your
vault (Chapter 6) using the command-line path or `RUSTANIUM_VAULT`
above, instead of relying on the remembered vault or the default
folder. The synced folder may live at a different path on each
machine; that is fine. Sessions are per machine and are not synced.

## 3. Everyday use

### The file tree (left panel)

- The left panel lists your notes as folders and files, matching the
  folders inside your vault. Click a folder name to collapse or open
  it; click a note to open it.
- `Ctrl+B` shows or hides this panel.
- Opening a note from anywhere (file tree, switcher, backlinks, a
  link in preview) expands the folders that contain it, so its row is
  visible in the tree.
- The `+` button creates a new note (`Untitled.md`, or the next free
  `Untitled` name if that is taken) and opens it. `Ctrl+N` does the
  same from the keyboard. Rapid repeats within half a second are
  ignored, so a double-click does not create two notes.
- The **rename** button renames the open note to
  `"<name> renamed.md"`. This is a placeholder behavior: there is no
  dialog asking for a new name yet. If that target name is already
  taken, nothing changes and the status bar tells you. Links to the
  note in other notes are updated automatically when the rename
  succeeds. (Renaming the file yourself outside the app also works,
  but links to it are *not* updated then.)
- The **delete** button deletes the open note **with no confirmation
  question**. It is recoverable: the note is moved into a hidden
  `.trash` folder inside the vault, at the same relative path. There
  is no Trash screen in Rustanium yet to restore it, but you can move
  the file back from your file manager (Chapter 8). A synced or
  backed-up copy (Chapter 6) is still the safer net.
- Folders are created outside the app: make a folder in your file
  manager (or have your sync tool deliver one) and Rustanium picks
  it up within about half a second. There is no "new folder" or
  "move note" button yet.
- **Home dashboard:** when no note is open (for example right after
  deleting the open note, or in an empty vault), the center pane shows
  Home instead of the editor: vault name, recent notes (up to 5),
  most-linked notes (up to 5, with counts), orphan notes (count plus
  up to 3), and Today / New note buttons.

### Editing and saving

- The center editor shows plain markdown text with colored
  highlighting. What you type is the file content — including
  frontmatter lines at the top of a note (Chapter 4).
- **Autosave:** when you stop typing, Rustanium saves the open note
  to disk after a short pause (about 0.6 seconds). It also saves the
  note before you switch to another note, and when the window loses
  focus (alt-tab, click-away). Each save replaces the file in one
  step, so a note file is never left half-written.
- **Right-click in the editor** for Cut / Copy / Paste / Select All.
  Cut and Copy are greyed out when nothing is selected; Paste is
  always available.
- **Editor text size:** `Ctrl+=` (or `Ctrl++`) makes the editor text
  bigger, `Ctrl+-` smaller, `Ctrl+0` resets it. Numpad `+`/`-`/`0`
  work too. The status bar shows the new percentage
  (`editor font 125%`). The size lasts for the current run only; it
  is not remembered after quitting.
- **List continuation:** pressing `Enter` at the end of a list item
  continues the list with the same marker — numbered lists increment,
  task items start unchecked. Pressing `Enter` on an empty list item
  exits the list. `Enter` in the middle of a line is a plain newline
  as usual.
- **Word highlight:** in the editor, other occurrences of the word
  under the cursor are tinted (words of one character are ignored).
  This composes with find-in-note highlighting.
- **Status bar words you may see:**
  - *saved* — your latest text is on disk.
  - *unsaved changes* (highlighted) — you have typed but the short
    wait has not finished, or a save could not complete. Wait a
    moment, or press `Ctrl+S`.
  - *changed on disk* (highlighted) — the file changed outside the
    app (for example, sync brought a newer copy) while you had
    unsaved edits. Rustanium keeps *your* text and stops autosaving
    that note so it cannot overwrite the other copy by accident.
    Compare the two, then press `Ctrl+S` only if your version should
    win.
  - The bar also shows the vault name, note count, word count, the
    cursor position (`Ln 25, Col 7`), and — in Editor mode, while text
    is selected — a summary such as `Sel 42 chars · 7 words`.
- `Ctrl+S` saves the open note immediately, overwriting the disk
  version (this is the escape hatch for the message above).
- If the note changed on disk while you had **no** unsaved edits,
  Rustanium reloads it instead and says `reloaded <note> from disk`.

### Find in the open note (`Ctrl+F`)

- `Ctrl+F` toggles a find bar at the bottom of the note area. Type to
  search the **open note only**; matching is ASCII-case-insensitive
  (non-ASCII characters must match exactly). The bar shows
  `current/total`, or `No matches`.
- Typing jumps to the first match. `Enter` (or **Next**) goes to the
  next match and **Prev** to the previous one; both wrap around.
  Matches are highlighted in the editor.
- **Close** (or `Ctrl+F` again, or `Escape`) hides the bar; your query
  is kept for the next time you open it. There is no replace yet
  (Chapter 9).

### Go to line, open link, shortcuts panel

- `Ctrl+G` opens the go-to-line bar at the bottom of the note area,
  prefilled with the cursor's current line. Type a line number and
  press `Enter` (or the **Jump** button). Values past the end go to
  the last line; `0` counts as line 1. Invalid input keeps the bar
  open and reports in the status bar. `Ctrl+G` again (or **Close**)
  hides it.
- `Ctrl+.` opens the link under the editor cursor (wikilink,
  markdown link, or embed). It ignores links inside code blocks and
  reports "no link at cursor" or "unresolved link: ..." when there is
  nothing to open.
- `Ctrl+/` (or the **Shortcuts** button in the status bar) shows a
  shortcuts panel; `Esc` or `Ctrl+/` closes it. The panel lists a
  shorter subset than the full table at the end of this chapter.
  There is no keybinding editor yet.

### Reading view (preview)

- Press `Ctrl+E`, or use the **Editor** / **Preview** buttons above
  the note, to switch between editing text and a formatted reading
  view.
- Links in preview are clickable: clicking a note link opens that
  note. If the target cannot be resolved, the status bar says
  `unresolved link: ...`. Image destinations are treated as links too
  and are not drawn as pictures yet. See Chapter 5 for what preview
  renders well or poorly.

### The right-hand panel (inspector)

Press `Ctrl+Shift+B` to show or hide it. It has these sections, top to
bottom:

- **Backlinks** — notes that link to the open note. Click one to open
  it.
- **Unlinked mentions** — notes that mention the open note's name in
  plain text without linking to it. Shown only when there are any;
  at most 20 rows, then a `+N more` line.
- **Outgoing links** — notes the open note links to. Click to open.
- **Unresolved** — vault-wide list of link targets that match no note,
  shown only when there are any. The heading shows the exact total;
  the first 20 rows are displayed (source note plus the missing
  target). Click the source note to open it.
- **Tags** — every tag in the vault with a count. Click a tag to list
  exactly the notes that have that tag.
- **Outline** — the headings of the open note, indented by level.
  Click a heading to jump to it: Rustanium switches to Editor mode
  and moves the cursor to that heading's line.
- **Stats** — one-line summary (`Notes N · Links N · Unresolved N ·
  Tags N`), the top 5 most-linked notes, the top 5 tags (clickable
  like the Tags section), and the orphan-note count with up to 3
  examples.

### Finding notes: quick switcher and search

- Press `Ctrl+O` to jump to the search box at the top of the left
  panel. Start typing; results appear below the box in two groups.
  Use the up/down arrow keys to choose and `Enter` to open.
- **Title rows come first** (up to 8): fuzzy matching on note names
  and folder paths. With the search box empty, matches start with
  your most recently opened notes, then the rest of the vault.
- **"In text" rows follow** (up to 8 more): notes whose text contains
  your query, shown as a snippet of the matching line plus the note
  name and line number. Clicking a hit — or pressing `Enter` on it —
  opens the note **and moves the cursor to the matching line**.
  Different lines of the same note are separate rows.
- **Create on no match:** if nothing matches at all and you press
  `Enter`, Rustanium creates a new note named after what you typed
  (path separators are stripped) and opens it.
- Clicking a tag in either Tags list instead filters the dropdown to
  exactly the notes with that tag (title rows only, no text hits).
  Typing in the search box clears that filter; `Escape` clears the
  search.
- **Honest limits:** text search does not match frontmatter aliases
  (aliases affect links, backlinks, and the graph — Chapter 4), and
  notes larger than 512 KiB are skipped by text search (they are
  still indexed for links and tags, and their names still match).

### Graph view

- Use the **Graph** button above the note area (or `Ctrl+Shift+G`) to
  see all notes as dots connected by lines where notes link to each
  other. Drag to pan, scroll to zoom, and drag a dot to move it.
- Click a dot to open that note (the click must not turn into a drag:
  a short press-and-release opens, dragging still moves the dot).
- The graph rebuilds itself after notes change. Graph image export
  and a local-graph view are not in the app yet (Chapter 9).

### Daily notes and the calendar

- The **Today** button (left panel, next to `+`) or `Ctrl+Shift+D`
  opens today's daily note, creating it if needed. The file is named
  `YYYY-MM-DD.md` in the vault root. The date is your **local** date,
  with a UTC fallback only where no local date source exists.
- If a note whose file name is that date already exists anywhere in
  the vault (for example `journal/2026-12-10.md`), that note is
  opened instead of creating a second one.
- The calendar under the file tree shows one month at a time. Use
  `<` and `>` to change months; click a day to open or create that
  day's note. Days that already have a daily note are highlighted,
  and today is shown in bold.
- New daily notes use `Templates/Daily.md` if that file exists. Three
  placeholders are replaced: `{{date}}` (for example `2026-12-10`),
  `{{title}}` (the same date text) and `{{time}}` (`HH:MM:SS`, local
  time). Other `{{...}}` text is left alone. Without a template the
  note starts empty.
- Honest limits: the daily-note folder and template path are fixed
  (`YYYY-MM-DD.md` in the root, `Templates/Daily.md`); there are no
  settings for them yet.
- While the search box is active, `Ctrl+Shift+D` and the Today button
  stay out of the way (the status bar explains; press `Esc` first).
  Clicking a calendar day is ordinary mouse navigation and is not
  blocked.

### Zen mode

- `Ctrl+Shift+.` hides the top bar, both sidebars, and the status bar,
  leaving only the center pane. Your panel toggle states are kept
  underneath and come back when you leave zen.
- Leave zen with `Ctrl+Shift+.` again or `Escape` (unless the quick
  search is active — then `Escape` clears the search first).

### Keyboard shortcuts

| Keys | What it does |
|---|---|
| `Ctrl+B` | Show/hide the file panel |
| `Ctrl+Shift+B` | Show/hide the right-hand panel |
| `Ctrl+E` | Switch between Editor and Preview |
| `Ctrl+O` | Focus the search box |
| `Ctrl+N` | Create a new note and open it |
| `Ctrl+F` | Open/close the find-in-note bar |
| `Ctrl+S` | Save the open note now |
| `Ctrl+G` | Open/close the go-to-line bar |
| `Ctrl+Shift+G` | Open/close the graph |
| `Ctrl+Shift+D` | Open (or create) today's daily note |
| `Ctrl+.` | Open the link under the cursor |
| `Ctrl+Shift+.` | Toggle zen mode |
| `Ctrl+=` / `Ctrl++` / `Ctrl+-` / `Ctrl+0` | Editor text bigger / smaller / reset |
| `Ctrl+/` | Show/hide the in-app shortcuts panel |
| ↑ / ↓, then `Enter` | Choose a result in the search dropdown |
| `Enter` / **Prev** / **Next** (find bar) | Next / previous match in the open note |
| `Escape` | Close the shortcuts panel, go-to-line bar, or find bar, leave zen, close the context menu, or clear the search — in that order |
| Right-click in the editor | Cut / Copy / Paste / Select All menu |

The in-app panel (`Ctrl+/`) currently lists a shorter subset of these
bindings; the table above is the full set the app handles.

## 4. Organizing notes

### Links between notes

- **Wikilinks:** write `[[Project Plan]]` to link to the note named
  "Project Plan". `[[Project Plan|the plan]]` shows the text "the
  plan" while linking to that note. Links appear in the outgoing and
  backlinks panels and in the graph.
- **Heading links:** `[[Project Plan#Next steps]]` names a heading
  inside a note, and `[[#Next steps]]` names a heading in the same
  note. These link targets are recognized; opening such a note from a
  panel or from preview opens the note at the top, because jumping to
  the exact heading from a link is not wired up yet. (The outline in
  the right panel *can* jump to headings of the note that is already
  open — Chapter 3.)
- **Ordinary markdown links** such as `[the plan](Project Plan.md)`
  or `[the plan](Folder/Project Plan.md)` are also recognized as
  note-to-note links in the panels and graph.
- Links inside code blocks are ignored, so examples in code do not
  create surprise connections.

### Tags

- **Inline:** write `#inbox` or `#project/active` anywhere in the
  note. A tag must start at the beginning of a line or right after
  whitespace, and start with a letter or `_`; a `#` inside a word
  does not count.
- **Frontmatter:** a `tags:` list at the very top of the note also
  counts (see below). Tag matching ignores capitalization.
- The Tags panel counts tags across the vault; click a tag to list
  its notes. The left sidebar has its own Tags section below the
  calendar (hidden entirely when the vault has no tags): the first
  12 tags alphabetically, with **Show all** expanding to at most 200
  rows (**Show fewer** collapses it back). Clicking a tag there
  filters the search the same way.

### Frontmatter (the block at the top of a note)

If a note begins with a `---` block, Rustanium leaves those lines in
the file untouched when saving — they are simply part of your note
text, and they are not scanned for links or tags themselves. A few
keys are *read* for organizing:

- `tags:` — inline list (`tags: [a, b]`), a comma or space list, or a
  dash list under the key.
- `aliases:` (or `alias:`) — alternate names for the note, including
  a plain value with spaces (`aliases: Rustanium App`). A link
  like `[[Rusty]]` resolves to the note that declares
  `aliases: [Rusty]`, even if its file has a different name. Alias
  matching ignores capitalization. Note: searching by alias in the
  quick switcher does not work yet; aliases affect links, backlinks,
  and the graph.
- `goal:` / `wordgoal:` — an integer word-count goal is parsed, but
  the app does not display word-goal progress yet (Chapter 9).

Other frontmatter keys are preserved in the file but are not shown
as a properties panel.

### Folders

Your vault's folders are your organization. Notes can live in
nested folders; the file tree mirrors that structure. There is no
create-folder or move-note button in the app yet — use your file
manager or sync tool, and Rustanium notices within about half a
second.

### Attachments and embeds

- Files you place in the vault folder (images, PDFs, and so on) stay
  on disk and sync along with your notes. Rustanium's file tree lists
  only `.md` notes, so attachments do not clutter the list.
- Preview does not display images yet: an image or an embed such as
  `![[picture.png]]` shows as link-like text in preview, not as a
  picture. The attachment file itself is not harmed.

## 5. Reading view & export

Preview (`Ctrl+E`) renders headings, paragraphs, lists, quotes,
code blocks, bold/italic, strikethrough, and horizontal rules.

Known limits, honestly stated:

- **Tables** are not rendered as tables; their text shows as
  ordinary paragraphs.
- **Callouts** (Obsidian-style `> [!note]` boxes) are not drawn as
  boxes; the text still reads as a quote.
- **Checklists** (`- [ ] ...`) show as text lines. There are no
  clickable checkboxes in preview; tick items by editing the text.
- **Images and embeds** are not shown as pictures (Chapter 4).
- Raw HTML in a note is dropped in preview, and footnotes and nested
  lists render in a flattened form.
- Links are clickable now, but image destinations are only opened as
  links (and usually report `unresolved link:`), never drawn as
  images.

**Export:** HTML export is not available in the app yet (roadmap,
Chapter 9). For now, your notes are plain `.md` files, so any other
markdown tool can convert or publish them.

## 6. Sync & backup

Rustanium has no built-in sync on purpose. Syncing *the folder* with
an existing tool is simpler and keeps you in control. The full
step-by-step guide — Syncthing setup, folder types, conflict copies,
the Git alternative, and a verification checklist — is
[SYNC_GUIDE.md](SYNC_GUIDE.md). The essentials:

- **Sync exactly your vault folder** — not your whole home folder or
  `Documents`. Session state, logs, and the instance lock live
  outside the vault on each machine and are *not* meant to sync.
- While Rustanium is running, it watches the vault: a clean open note
  reloads by itself when the file changes on disk; a note with
  unsaved edits is protected instead (*changed on disk*, Chapter 3).
- If the same note is edited on two machines before they sync, expect
  a conflict copy (`*.sync-conflict-*.md`) or Git conflict markers —
  resolve by hand promptly; there is no automatic merge.
- Deletes move notes into `.trash/` **inside** the vault, so your
  sync/backup tool carries those copies along too.

## 7. Migrating from Obsidian

You can open an existing Obsidian vault folder directly — there is no
import step. The full guide, with a feature-by-feature table, is
[MIGRATION_GUIDE.md](MIGRATION_GUIDE.md). The essentials:

1. **Copy the folder first.** Work on a copy until you have checked
   the result. Keep the original untouched.
2. **Open the copy** by starting Rustanium with that folder as its
   path (Chapter 2). There is no picker screen yet.
3. **Nothing is added to your folder**, and no settings folder is
   written. The `.obsidian` folder in your copy is simply ignored by
   Rustanium (it stays on disk, untouched, ready for Obsidian to pick
   back up); the scan also skips other dot-folders such as `.git`,
   `.trash`, and `.snapshots`. Pre-existing folders are never seeded
   with sample notes.

Plain markdown carries over well: notes and folders, wikilinks and
ordinary markdown links, inline and frontmatter tags, frontmatter
text, and `aliases:` names (Chapter 4). Obsidian plugins and their
custom syntax, themes and settings, daily-note settings, and the
features in Chapter 9 do not carry over.

## 8. Troubleshooting

### The app won't open my vault

- Check the path: it must be a **folder**, spelled as it is on disk.
  Start the app with the explicit path so there is no guessing:
  `rustanium "/path/to/my/vault"`.
- If you normally rely on `RUSTANIUM_VAULT`, check it is actually set
  in the shell that launched the app (Chapter 2).
- An **empty folder opens empty** — that is expected; no sample
  notes are added to a folder that already existed. Press `+` to
  create your first note; the Home dashboard shows in the empty pane.
- If the terminal says `Rustanium is already running (pid N)`, a copy
  is already open — switch to that window instead of launching again
  (Chapter 2).
- If opening still fails, read the log file below and send it with
  your bug report.

### A note isn't updating

- Rustanium checks the folder about every half second. Wait a few
  seconds after an external edit or after sync finishes on the other
  machine.
- If you are **mid-edit** on that note, Rustanium deliberately keeps
  your text, pauses autosave, and shows *changed on disk* in the
  status bar. Finish, compare, and then decide (Chapter 3).
- If you had no unsaved edits, the note is reloaded from disk
  automatically.
- If the note you want is not in the file tree at all, confirm the
  file really is a `.md` file inside the vault folder and that sync
  has finished copying it.

### Text search can't find words in a note

- Title search always applies. Text ("In text") search skips notes
  larger than 512 KiB, and it does not match frontmatter aliases
  (Chapter 3). For words inside the open note, use find-in-note
  (`Ctrl+F`) — it has no size limit of this kind.

### I deleted a note — can I get it back?

Yes, usually — delete moves the note to a hidden trash folder instead
of erasing it:

- Look inside `<your vault>/.trash/` with your file manager. The note
  keeps its original relative path (for example
  `.trash/folder/Ideas.md`). Repeated deletes of the same name get a
  ` (2)`, ` (3)`… suffix before `.md`.
- Move the file back to its original place in the vault (or anywhere
  inside it). Rustanium notices within about half a second.
- There is no restore button inside Rustanium yet, and the `.trash`
  folder is hidden from the app's note list on purpose.
- Also check your Syncthing/Git history or another backed-up copy,
  and Syncthing `.sync-conflict-…` files (Chapter 6).

### Where are the log and session files?

Rustanium writes a plain-text log (no note contents are ever logged):

| System | Location |
|---|---|
| Linux | `$XDG_STATE_HOME/rustanium/rustanium.log`, or `~/.local/state/rustanium/rustanium.log` |
| macOS | `~/Library/Logs/Rustanium/rustanium.log` |
| Windows | `%LOCALAPPDATA%\Rustanium\logs\rustanium.log` |

Set `RUSTANIUM_LOG` to override the location. When the log grows
past about 1 MB, the previous part is kept as `rustanium.log.old`.
Crashes and panics are written there too.

The session file sits in the same state area: `session.txt` instead
of `rustanium.log` (`$XDG_STATE_HOME/rustanium/session.txt` on Linux,
`~/Library/Application Support/Rustanium/session.txt` on macOS,
`%LOCALAPPDATA%\Rustanium\session.txt` on Windows); the
single-instance lock `rustanium.lock` is next to it. Deleting
`session.txt` just resets which vault and note reopen next time.

### What do the status bar messages mean?

- *saved* — latest text is on disk.
- *unsaved changes* — still waiting to autosave, or a save failed;
  wait a moment or press `Ctrl+S`.
- *changed on disk* — the file changed elsewhere while you had
  unsaved edits; your edits are safe, autosave for that note is
  paused. Press `Ctrl+S` only to make your version win.
- *reloaded <note> from disk* — the file changed elsewhere while you
  had no unsaved edits, so the disk version replaced the view.
- Errors (for example a rename whose target name is taken) appear
  in the status bar and in the log; the file on disk is unchanged.

### Still stuck?

Report the problem with the log file attached. Say what you clicked,
what you expected, and what happened. The log shows the app version,
your system, the vault folder *name* (never its full path), and any
error or crash detail — it does not contain your note text, so it is
safe to share when asking for help.

## 9. Roadmap (honest list of what is not here yet)

> **Not in Rustanium yet:**
>
> **Search, commands & writing tools**
> - Replace in the open note (find-in-note `Ctrl+F` exists; replacing
>   does not).
> - A word-count goal display (the indexer reads `goal:`/`wordgoal:`;
>   the app shows no progress UI).
> - Command palette (`Ctrl+P`) for running actions — `Ctrl+O` only
>   jumps between notes.
> - Tabs, typewriter mode, and spellcheck.
> - Broken-link highlighting in the editor (unresolved links are
>   listed in the inspector instead).
>
> **Preview & export**
> - Images and embeds displayed in preview.
> - HTML export from the app.
> - Graph SVG/PNG export buttons and a local-graph view.
>
> **Panels & organization**
> - Backlinks/outgoing filters.
> - A properties panel for frontmatter.
> - File-tree filter and keyboard navigation in the tree.
> - A template picker for new notes (only the fixed daily template
>   exists).
>
> **Safety**
> - A Trash screen to restore deleted notes (delete already moves
>   them to `.trash/`, but restoring is manual).
> - Snapshot controls and zip backup/restore.
>
> **Settings, look & platform**
> - A settings screen (nothing is configurable in the app yet;
>   editor zoom is per-run only).
> - Live preview / WYSIWYG editing — editing and preview are
>   separate modes (`Ctrl+E`).
> - A new visual theme/design pass (one built-in dark theme).
> - A vault-picker screen; create-folder and move-note buttons;
>   rename/delete dialogs.
> - Built-in sync between machines, and a mobile app.
>
> If a feature is in this box, this guide will not claim it works —
> check here before relying on it.
