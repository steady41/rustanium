# Linux packaging (tarball + `.desktop`)

This directory and `ci/` hold the release-packaging assets for Linux.
Nothing here builds, signs, or notarizes the app: the script only stages
an already-built binary into a tarball with a launcher entry, icons, and
the install README.

## Layout in the repo

| Path | What it is |
|---|---|
| `ci/make-release-tarball.sh` | Stages the tarball (see its header for every argument). |
| `ci/README-Linux.txt` | `README-Linux.txt` shipped inside the tarball (install/uninstall for end users). Must stay beside the script. |
| `packaging/rustanium.desktop` | Launcher entry (`Exec=rustanium %F`, `Icon=rustanium`, `StartupWMClass=rustanium`). |
| `packaging/README.md` | This file (packager-facing; not shipped in the tarball). |
| (icons, not committed here) | By default the script takes `crates/app/assets/rustanium-{128,512}.png` (already in the repo for the window icon). If full renders are committed later under `packaging/icons/png/concept-a/<size>/rustanium.png` (+ `packaging/icons/concept-a.svg`), the script prefers them automatically — no script change needed. |

## Tarball contents

```text
rustanium-<version>-linux-x64.tar.gz
└── rustanium-<version>-linux-x64/
    ├── bin/rustanium
    ├── usr/share/applications/rustanium.desktop
    ├── usr/share/icons/hicolor/<size>x<size>/apps/rustanium.png   (sizes present)
    ├── usr/share/icons/hicolor/scalable/apps/rustanium.svg        (when found)
    ├── README-Linux.txt
    └── LICENSE                                                    (when configured/found)
```

The layout mirrors a `/usr/local` (or `~/.local`) prefix, so end users
install by copying trees — see `ci/README-Linux.txt` inside the tarball.

## License — maintainer decision, not invented here

There is **no license file in the repo yet**, and this packaging does not
choose one. The script reserves the explicit place for it (6th positional
argument `LICENSE_FILE`):

- pass a path → hard error if missing, copied into the tarball as `LICENSE`;
- pass `none` → skip explicitly (warning printed);
- omit → auto-discover repo-root `LICENSE` / `LICENSE.txt` / `LICENSE.md`;
  if none exists the tarball ships without one (warning printed).

Pick the license at the repo root before a public release; until then the
tarball's "without LICENSE" state must be treated as pre-release only.

## Local use

```sh
cargo build --release -p app   # packaging itself never builds
bash -n ci/make-release-tarball.sh

# Defaults: version from crates/app/Cargo.toml, icons from
# crates/app/assets (128/512), desktop from packaging/,
# output target/dist/rustanium-<version>-linux-x64.tar.gz
ci/make-release-tarball.sh target/release/rustanium

# Explicit version / output dir (e.g. a CI workspace dir):
ci/make-release-tarball.sh /path/to/rustanium v0.1.0 dist

# Full icon set, if renders live outside the repo layout:
ci/make-release-tarball.sh target/release/rustanium 0.1.0 dist \
    /path/to/app-icon/png/concept-a

# Once the maintainer has chosen a license:
ci/make-release-tarball.sh target/release/rustanium 0.1.0 dist "" "" LICENSE
```

The script prints the tarball path, size, sha256 (stdout only — no
`.sha256` sidecar file; generate one in CI if the release page wants it),
the icon sizes copied, and `tar -tzf` contents. Missing icon sizes and a
missing scalable SVG are warnings, not failures; zero icons is a failure.

## CI wiring (integrator snippet — not applied by this change)

The tagged-release workflow (draft `.github/workflows/release.yml`, see
`RELEASE_PLAN.md`) still attaches the bare Linux binary. To ship the
tarball instead, add a `package-linux` job between `build` and `release`
and attach `dist/*.tar.gz`. The defaults above make the call short:

```yaml
  package-linux:
    name: Package Linux tarball
    needs: build
    if: startsWith(github.ref, 'refs/tags/v')
    runs-on: ubuntu-24.04
    permissions:
      contents: read
    steps:
      - uses: actions/checkout@v4
        with:
          persist-credentials: false
      - name: Download Linux binary artifact
        uses: actions/download-artifact@v4
        with:
          name: rustanium-linux-x64   # name from the release draft matrix
          path: linux-bin
      - name: Assemble Linux release tarball
        run: |
          bash ci/make-release-tarball.sh \
            linux-bin/rustanium-linux-x64 \
            "${GITHUB_REF_NAME}" \
            dist
          # After the maintainer picks a license, prefer failing loudly
          # when it is missing instead of shipping without it:
          #   ... "${GITHUB_REF_NAME}" dist "" "" LICENSE
      - name: Upload Linux tarball artifact
        uses: actions/upload-artifact@v4
        with:
          name: rustanium-linux-x64-tarball
          path: dist/*.tar.gz
          if-no-files-found: error
          retention-days: 7
```

Then point the `release` job at `rustanium-linux-x64-tarball` /
`release-assets/*.tar.gz` (as in `notes-wave1/release-os/linux-tarball/WORKFLOW_SNIPPET.md`).
That workflow change is a separate, maintainer-approved step — this
packaging change deliberately does not touch `.github/workflows/`.

## Known limits

- With the in-repo default icons only 128px and 512px ship; desktops
  scale them for smaller slots (panel/taskbar icons may look softer).
  Committing the full 16–512 render set under `packaging/icons/` (see
  above) fixes this without code changes.
- `Exec=rustanium %F`: `%F` passes dropped file paths, but the app takes
  a vault *folder* as `argv[1]`; folder drops are the intended use.
- `Categories=Office;Utility;` — `desktop-file-validate` exits 0 with a
  hint that two main categories may duplicate the menu entry. Kept as in
  the source draft; drop to one main category if duplication annoys.
- The tarball is not bit-for-bit reproducible (file mtimes/gzip header)
  and is not signed — both are integrator/maintainer decisions, out of
  scope here.
