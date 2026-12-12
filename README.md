# Rustanium

Rustanium is a notes app for a folder of Markdown files. Point it at a folder
and it opens the notes in that folder: file tree on the left, editor in the
middle, links and tags on the right. Notes stay as `.md` files on disk. There
is no separate database of notes.

## Features

- A folder of `.md` files as a vault, with a collapsible file tree
- Markdown editor with syntax highlighting, and a preview mode (`Ctrl+E`)
- Wikilinks: backlinks, outgoing links, unresolved links, tags, and a heading
  outline in the right panel
- Quick switcher (`Ctrl+O`) with filename search and full text search
- Graph pane showing links between notes, with pan, zoom, and drag
- Autosave. Edits are written to disk as atomic file replacements
- Home screen, calendar, daily notes, stats panel, and a zen mode

## Build and run

```sh
cargo run -p app -- /path/to/vault
```

The binary produced by the `app` package is named `rustanium`. The system
packages needed to build are listed in `.github/workflows/ci.yml`.

## Choosing a vault

The vault folder comes from the first command line argument, or from the
`RUSTANIUM_VAULT` environment variable, or from the vault recorded in the
app session if it still exists, or defaults to `~/Documents/RustaniumVault`.
When the app creates a brand-new vault directory, it adds `Welcome.md` and
`Getting Started.md`; existing folders and files are not overwritten.

## Guides

- [User guide](docs/USER_GUIDE.md)
- [Opening an existing folder, including an Obsidian vault](docs/MIGRATION_GUIDE.md)
- [Syncing a vault between machines](docs/SYNC_GUIDE.md) — there is no
  built-in sync; the vault folder is synced with external tools
- [Platform support matrix](docs/SUPPORT_MATRIX.md) — Linux x86_64 is the only CI-verified platform

## Status

In development. CI runs on every push to `main` and uploads a Linux binary
artifact from the build.
