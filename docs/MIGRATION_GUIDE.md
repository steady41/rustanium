# Opening an existing folder in Rustanium (including an Obsidian vault)

Rustanium reads and writes a plain folder of `.md` files — the
same thing Obsidian does — so you can point it at an existing
Obsidian vault, or any other folder of markdown notes, with no
import or conversion step. This guide states what carries over,
what works differently, and what is not in the current build.

**Back up the vault folder first** (copy it, or commit it to Git)
before opening it in any new app, and try Rustanium on a copy for
the first sessions.

## How Rustanium opens a folder

There is no folder-picker UI in the current build. Choose the
vault, in precedence order:

```sh
cargo run -p app -- <path-to-your-vault>               # 1. command-line argument
RUSTANIUM_VAULT=<path-to-your-vault> cargo run -p app  # 2. environment variable
# 3. the vault recorded in the app session (session.txt),
#    if that directory still exists
# 4. default: ~/Documents/RustaniumVault
```

Opening an existing folder adds nothing to it. The sample
`Welcome.md` / `Getting Started.md` notes are seeded **only** when
the app itself creates a brand-new vault directory (each only if
missing, so re-runs never overwrite your edits). A pre-existing
directory — even an empty one — is never seeded. The first time
you edit a note, autosave writes that note back.

What you see: the folder tree on the left (nested folders from
the filesystem), the source-markdown editor in the middle, and on
the right, computed from your existing links, tags, and headings:
backlinks, outgoing links, unresolved links, tags, and an outline
— plus a graph view of the whole vault.

## What carries over

- **Folder structure and filenames**, including spaces and
  non-ASCII characters. Notes are identified by their
  vault-relative path; folders are just folders on disk.
- **Attachments** (images, PDFs, …) stay exactly where they are.
  The scan indexes only `.md` files (extension matched
  case-insensitively), recursively, skipping dot-directories and
  `node_modules`, so attachments never appear as notes and are
  not moved or modified.
- **Note text round-trips.** Notes load as UTF-8 text and saves
  write the full editor buffer back (atomically, via a temp file
  renamed over the original), so YAML frontmatter and all other
  content are preserved verbatim unless you edit them.
- **Wikilinks and markdown links** are parsed and indexed:
  `[[Note]]`, `[[Note|Alias]]`, `[[Note#Heading]]`, and
  `[text](Folder/Note.md)`. Resolution ignores the `#fragment`,
  then tries an exact path match, then a unique basename match,
  then a frontmatter `aliases:` entry (matched case-insensitively;
  an alias claimed by two notes does not resolve). External links
  and non-`.md` markdown targets are not indexed as notes.
- **Panels are computed from the files:** backlinks (linked
  mentions only), outgoing links (resolved links of the open
  note), a vault-wide **Unresolved** section (shown when there
  are unresolved targets; the first 20 rows are displayed with
  the exact total in the heading), a Tags panel (rows filter the
  search), and an outline whose heading rows jump to that line
  in the editor.
- **Graph:** a global graph built from all notes and their
  resolved links, with pan/zoom/drag; clicking a node opens the
  note.
- **Search (`Ctrl+O`):** fuzzy title/path matching, recent
  notes on an empty query, and full-text content hits appended
  after title matches (notes larger than 512 KiB are indexed for
  links/tags but their text is not retained for content search).
  Frontmatter aliases resolve links, but they are not used in
  title/path matching. An alias name can still surface as a
  content hit when that text appears in the retained note text
  (for example on the frontmatter `aliases:` line itself).
- **Daily notes:** the Today button and `Ctrl+Shift+D` open or
  create today's note, and clicking a sidebar calendar day opens
  or creates that day's note. A note is created as
  `YYYY-MM-DD.md` at the vault root only when no note with that
  date basename exists anywhere in the vault; an existing
  same-date note in a subfolder is opened instead of creating a
  root duplicate. If `Templates/Daily.md` exists, it is used with
  `{{date}}`, `{{time}}`, and `{{title}}` substituted; otherwise
  the note starts empty. The date is your **local** date, with a
  UTC fallback only where no local date source exists, and
  `{{time}}` is the local time; the folder and format for created
  daily notes are not configurable.

## What works differently or is not there

| Obsidian feature | Rustanium (current build) |
|---|---|
| Vault = plain folder of `.md` | Works |
| Source (raw markdown) editing | Works — this is the main editor (plain text editor with syntax highlighting) |
| Reading view | Works as a separate mode (`Ctrl+E`): headings, emphasis, code, lists, quotes, strikethrough. Resolved links are clickable and open the note; unresolved targets report `unresolved link: <target>` in the status bar |
| Live Preview (inline rendered editing) | Missing — raw syntax is always visible in the editor |
| Heading / block links `[[Note#Heading]]`, `[[Note#^id]]` | Partial — the fragment is ignored for resolution, so the link opens the note at the top; there is no jump to the heading or block from the link. (The outline panel's own rows do jump to a heading line.) |
| Embeds `![[image.png]]`, `![[Note]]` | Partial — in reading view an embed shows as `!` plus link text; no image rendering and no note transclusion. Files on disk are untouched |
| Tags (`#tag`, `#nested/tag`) | Works — `#tag` in note text and frontmatter `tags:` both feed the Tags panel. No `tag:` search operator |
| Backlinks | Linked mentions only, click to open. No unlinked-mentions panel in the app |
| Outgoing links | Resolved links of the open note. Unresolved targets appear in the vault-wide Unresolved section instead |
| Outline | Works — click a heading row to jump to its line. ATX headings only (see parser limits) |
| Graph view | Global graph; node click opens the note. No local graph, filters, or colour groups in the app |
| Quick switcher / search (`Ctrl+O`) | Works as above. Aliases are not used in title ranking; alias text can still appear in content hits |
| Command palette (`Ctrl+P`) | Missing in the current build |
| File explorer | Tree with collapse and auto-reveal of the open note; create-note, rename, and delete buttons. No create-folder UI, no move, sort, or dialogs. Rename always produces `<stem> renamed.md` (see below) |
| Folders | Works — nested folders from the filesystem; create folders on disk and notes inside them are picked up |
| Task lists `- [ ]` | Source text preserved and editable as text; reading view does not render interactive checkboxes |
| Tables | Missing in reading view — pipe tables show as plain paragraph text. Edit them in source view |
| Callouts `> [!note]` | Degraded — rendered as an ordinary blockquote showing the `[!note]` text |
| Comments `%%…%%`, highlights `==text==` | Degraded — not treated specially; visible as literal text in reading view instead of being hidden/highlighted |
| Footnotes | Missing in reading view |
| Frontmatter / Properties | Preserved verbatim on save. The indexer reads only simple `tags:`, `aliases:` (singular `alias:` also accepted), and word-goal (`goal:`/`wordgoal:`) keys; other fields are not indexed. A read-only Properties panel shows the open note's tags/aliases/word-goal; there is no properties editor |
| Daily notes | Works (MVP) — see above; local date (UTC fallback), fixed `Templates/Daily.md` template |
| Templates (general) | Partial — only the fixed daily-note template above; no template picker or insertion |
| Bookmarks, workspaces, custom hotkeys | Missing |
| Plugins | Not applicable — no plugin API; Obsidian plugins and their settings are ignored |
| Themes & CSS snippets | Not applicable — one built-in dark theme; `.obsidian/` theme/CSS files are not read |
| Canvas, Bases | Missing — those files are left untouched on disk but do not open as canvases or databases |
| Obsidian Sync | Missing by design — sync the folder with external tools instead (see `docs/SYNC_GUIDE.md`) |
| Obsidian Publish / HTML export | Missing — no hosted publishing and no HTML-export button in the app |
| Mobile app | Missing — desktop only in the current build |

Parser limits (best-effort by design): the link/tag/heading
indexer has no setext headings, no reference-style links
(`[t][r]`), no indented-code-block handling for link scanning,
and no HTML or escape handling. Links and tags inside fenced
code blocks and inline code are ignored. Notes still display
and edit normally in the editor; these limits affect the index,
panels, and graph.

## The `.obsidian` folder: leave it alone

Obsidian keeps per-vault configuration — settings, workspace
state, themes, plugins, CSS snippets — in `.obsidian/` inside
the vault. Rustanium **ignores it completely**: vault scans skip
all dot-directories (which covers `.obsidian` and `.git`), so
nothing in there appears in the tree, graph, or search, and
nothing in there is read or written. Rustanium's own session and
log live outside the vault in the app state directory (see the
sync guide).

Safe options: leave `.obsidian/` in place (recommended — Obsidian
picks its settings back up untouched when you return), or delete
it only if you are done with Obsidian on that vault; Rustanium
cannot restore Obsidian settings. If you sync or commit the whole
folder, `.obsidian/` travels along as ordinary files.

## Renaming and deleting

- **Rename inside Rustanium if you can.** The Rename button
  renames the open note to `<stem> renamed.md` in the same folder
  (it does not ask for a name; renaming again appends another
  ` renamed`, and it fails if the target already exists),
  rewrites wikilinks and markdown links to it across
  the vault, and reindexes. The rewrite matches vault-path and
  bare-stem written forms only, as plain text: links written
  with a leading `./` or `/` prefix resolve through the stripped
  matching but are not rewritten, and the same applies to
  `../`-prefixed forms, which resolve only through the
  unique-basename/alias
  fallback. A bare-stem link is also rewritten even when it was
  meant for a different note with the same stem in another
  folder. Frontmatter alias links are not rewritten. Renaming a
  file *outside* the app (file manager,
  Git) triggers no link rewriting: the app picks up the new
  file, and the old `[[Old Name]]` links now dangle — they show
  up in the Unresolved section until you fix them. After an
  external rename, grep the vault for the old name.
- **Deletions go to the vault's `.trash/` folder.** The Delete
  button moves the file to `.trash/<same relative path>` (with a
  ` (2)`, ` (3)`, … suffix inserted before `.md` if that trash
  path is already taken). It is hidden from the tree
  (dot-directory). When the trash is not empty, the inspector's
  Trash section lists each trashed note with **Restore** and
  **Erase** buttons: Restore moves the note back to its original
  path and opens it (it fails, without overwriting, if a note now
  exists at that path), and Erase permanently deletes the trashed
  file immediately, with no confirmation. Moving files in or out
  of `.trash/` on disk also works. This is another reason to keep
  real backups.

## Going back to Obsidian (or alternating)

Your vault never stops being a plain folder of markdown files
plus whatever attachments were already there, so going back is a
non-event:

- Obsidian reopens the same folder; Rustanium's edits are
  standard markdown, and frontmatter round-trips untouched.
- If Rustanium created the vault, the seeded `Welcome.md` /
  `Getting Started.md` are ordinary notes in Obsidian too.
- Obsidian's graph, tags, backlinks, and outline are computed
  from the files, so they reflect Rustanium's edits on next open.
- An existing `.obsidian/` folder was never modified by
  Rustanium, so your Obsidian workspace, themes, and plugins
  come back exactly as you left them.
- Alternating apps on the same folder works as long as only one
  app edits a given note at a time; Rustanium drains watcher
  events on a 500 ms poll (see the sync guide).

## FAQ

**Where are my Rustanium settings?**
There is no settings file for themes or preferences in the
current build (the theme is built in). The only persisted app
state is `session.txt` — last vault, open note, and collapsed
folders — plus `rustanium.log`, both outside the vault in the
app state directory (Linux `$XDG_STATE_HOME/rustanium/` or
`~/.local/state/rustanium/`; macOS
`~/Library/Application Support/Rustanium/`, logs in
`~/Library/Logs/Rustanium/`; Windows `%LOCALAPPDATA%\Rustanium\`,
logs in `%LOCALAPPDATA%\Rustanium\logs\`). `RUSTANIUM_LOG`
overrides the log path. Nothing is ever stored in `.obsidian/`
or read from it.

**Can I use Obsidian Sync with Rustanium?**
No. Sync the vault folder between machines with external tools
instead — see `docs/SYNC_GUIDE.md` (Syncthing recommended, Git
as the advanced alternative).

**Is there a mobile app?**
No. Rustanium is desktop-only in the current build. For phone
access today, the sync guide's read-only (Receive Only) Syncthing
mirror plus any markdown viewer is the practical setup.

**Will Rustanium change my Obsidian settings or themes?**
No. It never reads or writes `.obsidian/`, and the theme is
built in.
