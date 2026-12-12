# markdown-index — REPORT

Standalone library crate (subagent C): parses one markdown note's text into
links/tags/headings and maintains an in-memory index over a vault.
No GUI, no file IO (caller feeds strings), no dependencies, no async/persistence.

## Files

| File | Contents |
|---|---|
| `Cargo.toml` | Package `markdown-index` 0.1.0, edition 2021, `[dependencies]` empty. |
| `src/lib.rs` | Whole crate (~850 lines incl. rustdoc + tests): parser + `Index`. |
| `REPORT.md` | This file. |

`Cargo.lock`/`target/` are cargo-generated. No other files, no deviation in
public names/signatures from the contract (see below); all interpretation
choices are listed under "Choices made where the contract was silent".

## Test summary

`cargo test`: **13 passed, 0 failed** (plus 0 doc-tests). `cargo clippy --all-targets`: clean.

| Required scenario | Test |
|---|---|
| Wikilink alias/heading/embed | `wikilink_alias_heading_embed` |
| Code fence + inline code exclusion | `code_fence_and_inline_code_excluded` |
| Tag vs heading disambiguation | `tag_vs_heading_disambiguation` (+ `cjk_tag`) |
| Frontmatter tags, inline `[a, b]` and dash list | `frontmatter_inline_and_dash_tags` |
| Index backlinks/outgoing, 3 linked notes | `index_outgoing_and_backlinks` |
| Update replaces old links (stale backlink gone) | `upsert_replaces_stale_links` |
| Remove cleans backlinks | `remove_cleans_backlinks` |
| Resolve: path, basename, `.md` optional, ambiguous → `None` | `resolve_path_basename_suffix_ambiguous` |
| Unresolved listing | `unresolved_listing` |
| (extra) Markdown-link inclusion/skip rules | `markdown_links_note_only` |
| (extra) Tag index case handling | `tags_index_case_insensitive` |
| (extra) Unicode ids/frontmatter keys (no panic) | `unicode_ids_and_frontmatter_keys_do_not_panic` |

## Public API (verbatim)

```rust
pub type NoteId = String; // "folder/note.md" style relative path

#[derive(Debug, Clone, PartialEq)]
pub struct RawLink {
    pub target: String,
    pub alias: Option<String>,
    pub heading: Option<String>,
    pub embed: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedNote {
    pub links: Vec<RawLink>,
    pub tags: Vec<String>,
    pub headings: Vec<String>,
    pub heading_infos: Vec<HeadingInfo>, // since 61e62d6, parallel to headings
}

pub fn parse_note(text: &str) -> ParsedNote

#[derive(Default)]
pub struct Index { /* private: BTreeSet<NoteId> ids + HashMap<NoteId, ParsedNote> */ }

impl Index {
    pub fn register(&mut self, id: &NoteId);
    pub fn contains(&self, id: &NoteId) -> bool;
    pub fn note_ids(&self) -> Vec<NoteId>; // sorted
    pub fn upsert(&mut self, id: &NoteId, parsed: &ParsedNote);
    pub fn remove(&mut self, id: &NoteId);
    pub fn outgoing(&self, id: &NoteId) -> Vec<NoteId>;
    pub fn backlinks(&self, id: &NoteId) -> Vec<NoteId>; // sorted, deduped
    pub fn all_tags(&self) -> Vec<(String, Vec<NoteId>)>; // sorted by tag
    pub fn notes_with_tag(&self, tag: &str) -> Vec<NoteId>;
    pub fn resolve(&self, from: &NoteId, target: &str) -> Option<NoteId>;
    pub fn unresolved(&self, id: &NoteId) -> Vec<String>;
}
```

No extra public items beyond the contract. `Index` deliberately has only the
contracted `Default` derive (no `Clone`/`Debug` — add in the workspace later
if wanted; fields are private so that is a one-line change internally).

## Parsing rules (as implemented)

- Wikilinks `[[T]]`, `[[T|A]]`, `[[T#H]]`, `[[T#H|A]]`; embeds `![[...]]`
  set `embed=true`. Target/alias/heading are trimmed; empty alias/heading → `None`.
- Markdown links `[text](path)`: `alias=text` (verbatim), fragment split into
  `heading`. Kept only if the note part ends `.md` (any case) **or has no
  extension** (`folder/note`, `note#H`). Skipped: any `scheme://` / `mailto:`-style
  scheme, pure anchors (`#H`), empty targets, and non-`.md` extensions
  (`pic.png`, `page.html`). `<target>` form supported; a `"title"` after the
  target is dropped. `![alt](x.md)` also parsed, with `embed=true`.
- Tags `#tag`, `#nested/tag`: `#` at line start or after whitespace; first char
  alphabetic (Unicode, incl. CJK) or `_`; then alphanumerics/`_`/`-`/`/`
  (trailing `/`/`-` trimmed). Case kept as written, de-duplicated
  case-insensitively within the note keeping the first form.
- ATX headings `#`–`######` + space/tab; titles in order, ATX closing `#`s
  stripped, empty headings skipped, plus parallel `HeadingInfo`
  (`title`, 1-based `line_no`, `level`) entries in `heading_infos`
  since `61e62d6`, used for outline click-to-jump (`390e5c0`).
- Frontmatter: only if line 1 is `---` and a closing `---`/`...` exists
  (unterminated ⇒ whole text treated as body). Only the `tags:` key is read:
  inline `[a, b]`, plain comma/space lists, and following dash items
  (simple quote/`#` stripping); all other keys ignored and end the dash list.
  Frontmatter tags come first, then body tags. The block is not body-scanned.
- Ignored regions: fenced blocks (trimmed line starting ```` ``` ```` or `~~~`
  toggles; unclosed fence ⇒ rest is code) and same-line inline code spans
  (matching backtick-run length; unmatched run ⇒ rest of line is code).

## Resolution rules chosen

`resolve(from, target)`:

1. Drop `|alias` and `#heading` parts; trim; strip leading `./` (repeatedly)
   and leading `/`; trailing `.md` (any case) optional. Case-sensitive.
2. Empty note part (`[[#Heading]]`) ⇒ `Some(from)` if `from` is registered.
3. Exact match against registered ids with `.md` stripped. If two ids differ
   only by the `.md` suffix, this is ambiguous ⇒ `None`.
4. Otherwise, last-segment (basename) match: exactly one ⇒ that id, else `None`
   (ambiguous basename ⇒ `None`, per contract). This fallback is lenient: it
   also applies to the last segment of a path-like target that missed step 3.
5. No relative-to-source-folder resolution (`../x` reaches the basename rule).

`register` makes an id resolvable without a parse; `upsert` also registers.

## Choices made where the contract was silent

- `outgoing`: **sorted, de-duplicated** (like `backlinks`); embeds included
  only when they resolve to a registered note.
- `backlinks`: includes the note itself if it links to itself.
- `unresolved`: raw `RawLink.target` strings, **de-duplicated, first-appearance
  order**; embed/asset targets (e.g. `image.png`) appear here — filter in the UI
  if unwanted.
- Tag index grouping is **case-insensitive**: `all_tags` display form is the
  first-seen casing in sorted-note-id order, sorted by lowercased tag;
  `notes_with_tag` is case-insensitive and accepts an optional leading `#`.
  (Change point if the workspace prefers exact casing: `all_tags`/`notes_with_tag`.)
- Internal representation: `BTreeSet` of ids + `HashMap<id, ParsedNote>`;
  every query is computed on demand from the stored parses, so `upsert`/
  `remove` cannot leave stale reverse links. Ids are matched as exact strings
  everywhere except inside `resolve`.

## Limits

Best-effort line scanner, by design: no indented code blocks, no multi-line
inline code, no reference links `[t][r]`, no setext headings, no HTML, no
escape handling (`\[`, `\|` in tables, …), no URL-decoding. Markdown-link
targets cannot contain `)` or nested brackets; wikilink targets cannot contain
`]]`. Frontmatter is not YAML (no nesting, anchors, multi-line values).
Any fence line toggles (``` vs `~~~` mismatch not tracked).

## Integration notes for the workspace

- Add as a path member: `markdown-index = { path = "crates/markdown-index" }`
  (or similar); nothing else needed — zero dependencies, edition 2021.
- Caller owns IO: read file → `parse_note(text)` → `index.upsert(&id, &parsed)`;
  on rename do `remove(old)` + `upsert`/`register(new)`; on delete `remove(id)`.
  Normalise vault-relative ids to `/` separators before registering.
- Cost: `resolve` scans registered ids, so `backlinks` is O(notes × links × ids).
  Fine for a notes-app vault; if profiling ever shows a problem, cache an
  adjacency map (representation is private, no API change needed).
- `Index` is a plain owned struct with no internal locking — synchronise in
  the app if shared across threads.

## Wave2b additions

Stage A additions only; no existing public API changed and no new
dependencies. (Verified by reading — no local cargo run this stage; CI runs
the suite. The two bullets above are superseded by the cache note below.)

### `rewrite_links`

```rust
pub fn rewrite_links(text: &str, old: &NoteId, new: &NoteId) -> String
```

Top-level free function next to `parse_note`, for applying a rename to note
text vault-wide (caller owns file IO: read → `rewrite_links` → write →
re-`parse_note`/re-`upsert`).

- Matches wikilinks `[[t]]`, `[[t|a]]`, `[[t#h]]`, `[[t#h|a]]`, embeds
  `![[...]]`, markdown links `[text](t)` / `[text](t#h)`, plus `![text](t)`
  markdown embeds (consistent with `parse_note`).
- Match test: strip a trailing `.md` (case-insensitive) from target and from
  `old`; equal to `old`-without-`.md` ⇒ path form, else equal to
  `old`'s basename/stem ⇒ stem form. Path form wins when both coincide
  (`old` at vault root). Matching is otherwise literal (no `./` or
  relative-folder normalisation, case-sensitive).
- Replacement keeps the matched style: path form ⇒ `new` without `.md`;
  stem form ⇒ `new`'s stem. Markdown links keep a `.md` suffix iff the
  original target had one (suffix case preserved as written); wikilink
  rewrites never carry `.md`. Only the target core is spliced — alias,
  heading, `!` prefix, link text, whitespace inside `[[ ... ]]`, and any
  markdown `"title"` are preserved byte-for-byte; non-matching text is
  byte-identical (line endings incl. `\r\n` and a missing final newline
  included), and `[[#Heading]]` self-links are untouched.
- Skips fenced code blocks and same-line inline code spans (same scanner
  regions as `parse_note`). Frontmatter is not treated specially.
- **Ambiguity (accepted MVP behaviour, also in the fn's rustdoc):** matching
  is purely textual with no vault to consult, so a stem link `[[old]]` is
  rewritten even if it actually pointed at a different folder's same-stem
  note.
- Empty `old`/`new` (after `.md` stripping) ⇒ input returned unchanged.

Tests: `rewrite_path_wikilink`, `rewrite_stem_wikilink_alias_and_heading_preserved`
(incl. spaced `[[ old | … ]]` and `[[#Self]]` untouched), `rewrite_embed_preserved`,
`rewrite_markdown_link_md_suffix_preserved` (path/stem × `.md`/no-suffix,
external URL untouched), `rewrite_nonmatching_untouched`,
`rewrite_skips_fence_and_inline_code`, `rewrite_rename_to_different_folder`
(path form → new path, stem form → new stem).

### Backlinks cache

`Index` gains one private field; no public API change:

```rust
backlinks_cache:
    std::cell::RefCell<Option<std::collections::HashMap<NoteId, Vec<NoteId>>>>
```

- `backlinks(id)` on a cache miss builds the full resolved adjacency in
  `build_backlinks` — for each registered note (those without a parse
  contribute nothing), resolve each of its links exactly once and accumulate
  target → sources in a `BTreeSet` (so each source list stays sorted and
  de-duplicated, identical results to the previous on-demand scan) — then
  stores it in the `RefCell` and answers from it. Cache hits are one hashmap
  lookup + clone of that note's source list. The read borrow is dropped
  before building, and `resolve` never touches the cache, so there is no
  re-entrancy/borrow conflict.
- Invalidation: `register`, `upsert`, and `remove` each set the cache to
  `None` via `get_mut()` (they already hold `&mut self`), so the next
  `backlinks` call rebuilds — stale results are impossible through the
  public API, no manual invalidation needed. (Idempotent re-`register` also
  invalidates; harmless.)
- Threading: the `RefCell` makes `Index` **`!Sync`** (still `Send` by
  ownership). Noted in the struct and crate rustdocs: keep an `Index` on one
  thread, or externally synchronise sharing. The crate never offered shared
  concurrent mutation; fields remain private.
- Cost now: one build O(notes × links × resolve-scan) per mutation epoch,
  then O(1)-ish per `backlinks` call. `outgoing`/`unresolved` unchanged
  (still resolve on demand per note).

Tests: existing backlink tests (`index_outgoing_and_backlinks`,
`upsert_replaces_stale_links`, `remove_cleans_backlinks`) are unchanged and
remain valid by construction (same adjacency, same sorted/deduped output).
New explicit regressions: `backlinks_cache_invalidated_on_upsert`
(A→B, backlinks(B)=[A] twice — second from cache — then A→C upserted;
backlinks(B)=∅ and backlinks(C)=[A]) and
`backlinks_cache_invalidated_on_register` (link unresolved until its target
is registered; registering flips backlinks(B) to [A]).

### Deviations

None from the Stage A spec. Interpretation notes: path-form precedence when
`old` is at the vault root (path == stem); markdown `.md`-suffix preservation
applied to stem matches as well as path matches; `![text](...)` embeds are
rewritten too; frontmatter is scanned like body text (only code regions are
skipped). Pre-existing 13 tests untouched.
