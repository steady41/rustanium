#!/usr/bin/env bash
# make-release-tarball.sh - assemble the Linux release tarball.
#
# The script only stages and archives an already-built binary; it never
# builds, signs, or notarizes anything.
#
# Usage:
#   ci/make-release-tarball.sh BINARY_PATH [VERSION] [OUT_DIR] \
#       [ICON_SRC_DIR] [DESKTOP_FILE] [LICENSE_FILE]
#
#   BINARY_PATH   required; existing executable (target/release/rustanium
#                 locally, or a downloaded CI artifact). Installed in the
#                 tarball as bin/rustanium regardless of its source name.
#   VERSION       default: version from crates/app/Cargo.toml (fallback
#                 0.1.0). A leading "v" is stripped.
#   OUT_DIR       default: <repo>/target/dist (under gitignored target/).
#   ICON_SRC_DIR  optional. Either layout works:
#                   - <size>/rustanium.png subdirs (16..512), optionally
#                     under a concept-a/ subdir (full render set), or
#                   - rustanium-<size>.png files (crates/app/assets layout).
#                 Default: first found of
#                   packaging/icons/png/concept-a, packaging/icons/png
#                     (full set, if the integrator commits it later),
#                   crates/app/assets (in-repo today: 128 + 512 only),
#                   legacy ../app-icon/png/concept-a, ../app-icon/png
#                     (relative to the repo root, for local prep bundles).
#                 Missing sizes are skipped with a warning; the run fails
#                 only if no icon at all is found. A scalable SVG next to
#                 the PNG tree (concept-a.svg / rustanium.svg) is copied
#                 when present and skipped with a warning otherwise.
#   DESKTOP_FILE  default: packaging/rustanium.desktop, then the legacy
#                 ../app-icon/rustanium.desktop next to the repo root.
#   LICENSE_FILE  optional, by positional argument (this is the explicit
#                 place for the license; no license text is invented here):
#                   - a path: must exist (hard error otherwise), copied in
#                     as LICENSE;
#                   - "none": skip explicitly;
#                   - omitted: auto-discover <repo>/LICENSE[.txt|.md];
#                     if none exists the tarball ships WITHOUT a LICENSE
#                     and a warning is printed. The maintainer picks the
#                     license before a public release; until then pass an
#                     explicit path or "none" - never a placeholder file.
#
# README-Linux.txt must sit beside this script (ci/README-Linux.txt);
# the two are committed together.
#
# Output: OUT_DIR/rustanium-<VERSION>-linux-x64.tar.gz containing
#   rustanium-<VERSION>-linux-x64/
#     bin/rustanium
#     usr/share/applications/rustanium.desktop
#     usr/share/icons/hicolor/<size>/apps/rustanium.png   (sizes present)
#     usr/share/icons/hicolor/scalable/apps/rustanium.svg (when found)
#     README-Linux.txt
#     LICENSE            (when configured/found, see above)
# The tarball's sha256 is printed to stdout; no sidecar file is written.
# No icon conversion happens here: PNG renders + SVG are copied as-is.

set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
REPO_ROOT=$(cd "$SCRIPT_DIR/.." && pwd -P)
BINARY=${1:-}
VERSION=${2:-}
OUT_DIR=${3:-}
ICON_SRC=${4:-}
DESKTOP_FILE=${5:-}
LICENSE_FILE=${6:-}

usage() {
    echo "usage: $0 BINARY_PATH [VERSION] [OUT_DIR] [ICON_SRC_DIR] [DESKTOP_FILE] [LICENSE_FILE]"
    echo "  LICENSE_FILE may be a path, 'none' (skip explicitly), or omitted (auto-discover repo-root LICENSE)"
}

fail() { echo "error: $*" >&2; exit 1; }
warn() { echo "warning: $*" >&2; }

case "${BINARY:-}" in
    -h|--help) usage; exit 0 ;;
esac

# --- validate inputs -----------------------------------------------------
[[ -n "$BINARY" ]] || { usage >&2; fail "BINARY_PATH is required"; }
[[ -f "$BINARY" ]] || fail "binary not found: $BINARY"
[[ -x "$BINARY" ]] || fail "binary is not executable: $BINARY (chmod +x it or pass the built target/release/rustanium)"
[[ -f "$SCRIPT_DIR/README-Linux.txt" ]] || fail "README-Linux.txt not found beside script ($SCRIPT_DIR/README-Linux.txt) - commit it together with this script"

if [[ -z "$VERSION" ]]; then
    VERSION=$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' \
        "$REPO_ROOT/crates/app/Cargo.toml" 2>/dev/null | head -n 1 || true)
    VERSION=${VERSION:-0.1.0}
fi
VERSION=${VERSION#v}
[[ "$VERSION" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ ]] \
    || fail "invalid VERSION: '$VERSION' (allowed: [A-Za-z0-9._-], must not start with a dot/dash)"

OUT_DIR=${OUT_DIR:-"$REPO_ROOT/target/dist"}
[[ "$OUT_DIR" != "/" && -n "$OUT_DIR" ]] || fail "refusing OUT_DIR='$OUT_DIR'"

# --- locate icons ----------------------------------------------------------
# ICON_MODE=pngdir: $ICON_PNG_DIR/<size>/rustanium.png
# ICON_MODE=assets: $ICON_ASSETS_DIR/rustanium-<size>.png
ICON_MODE=""
ICON_PNG_DIR=""
ICON_ASSETS_DIR=""
icon_note=""

resolve_pngdir() { # $1 = candidate dir containing <size>/rustanium.png (or concept-a/<size>/...)
    local cand=$1
    if [[ -f "$cand/concept-a/512/rustanium.png" ]]; then
        ICON_PNG_DIR="$cand/concept-a"
        ICON_MODE="pngdir"
        icon_note="$ICON_PNG_DIR (<size>/rustanium.png)"
        return 0
    fi
    if [[ -f "$cand/512/rustanium.png" ]]; then
        ICON_PNG_DIR=$cand
        ICON_MODE="pngdir"
        icon_note="$ICON_PNG_DIR (<size>/rustanium.png)"
        return 0
    fi
    return 1
}

resolve_assets() { # $1 = candidate dir containing rustanium-<size>.png
    if [[ -f "$1/rustanium-512.png" ]]; then
        ICON_ASSETS_DIR=$1
        ICON_MODE="assets"
        icon_note="$ICON_ASSETS_DIR (rustanium-<size>.png)"
        return 0
    fi
    return 1
}

if [[ -n "$ICON_SRC" ]]; then
    resolve_pngdir "$ICON_SRC" || resolve_assets "$ICON_SRC" \
        || fail "ICON_SRC_DIR '$ICON_SRC' has neither <size>/rustanium.png (16..512) nor rustanium-<size>.png layout"
else
    for cand in \
        "$REPO_ROOT/packaging/icons/png/concept-a" \
        "$REPO_ROOT/packaging/icons/png" \
        "$REPO_ROOT/packaging/icons" \
        "$REPO_ROOT/app-icon/png/concept-a" \
        "$REPO_ROOT/app-icon/png"; do
        if resolve_pngdir "$cand"; then break; fi
        ICON_MODE=""
    done
    if [[ -z "$ICON_MODE" ]]; then
        resolve_assets "$REPO_ROOT/crates/app/assets" \
            || resolve_assets "$REPO_ROOT/packaging/icons" \
            || fail "no icon source found (pass ICON_SRC_DIR, or commit packaging/icons/... renders; crates/app/assets is the in-repo default)"
    fi
fi

# Scalable SVG is a bonus: look near the icon tree, warn (never fail) if absent.
SVG_SRC=""
svg_candidates=(
    "$REPO_ROOT/packaging/icons/concept-a.svg"
    "$REPO_ROOT/packaging/icons/rustanium.svg"
    "$REPO_ROOT/packaging/rustanium.svg"
)
if [[ "$ICON_MODE" == "pngdir" ]]; then
    svg_candidates+=(
        "$ICON_PNG_DIR/../../concept-a.svg"
        "$ICON_PNG_DIR/../concept-a.svg"
        "$ICON_PNG_DIR/rustanium.svg"
    )
fi
svg_candidates+=(
    "$REPO_ROOT/app-icon/concept-a.svg"
    "$REPO_ROOT/../app-icon/concept-a.svg"
    "$PWD/app-icon/concept-a.svg"
)
for cand in "${svg_candidates[@]}"; do
    if [[ -f "$cand" ]]; then
        SVG_SRC=$cand
        break
    fi
done
if [[ -z "$SVG_SRC" ]]; then
    warn "no scalable SVG found near the icon source - tarball ships PNG icons only (optional)"
fi

# --- locate desktop entry ----------------------------------------------------
if [[ -z "$DESKTOP_FILE" ]]; then
    for cand in \
        "$REPO_ROOT/packaging/rustanium.desktop" \
        "$REPO_ROOT/app-icon/rustanium.desktop" \
        "$REPO_ROOT/../app-icon/rustanium.desktop" \
        "$PWD/app-icon/rustanium.desktop"; do
        if [[ -f "$cand" ]]; then
            DESKTOP_FILE=$cand
            break
        fi
    done
fi
[[ -n "$DESKTOP_FILE" && -f "$DESKTOP_FILE" ]] \
    || fail "rustanium.desktop not found (pass DESKTOP_FILE; default: packaging/rustanium.desktop)"

# --- locate license (never invented; see header) ----------------------------
LICENSE_SRC=""
license_note=""
if [[ "$LICENSE_FILE" == "none" ]]; then
    license_note="LICENSE: skipped explicitly ('none'); maintainer must choose a license before a public release"
elif [[ -n "$LICENSE_FILE" ]]; then
    [[ -f "$LICENSE_FILE" ]] || fail "LICENSE_FILE given but not found: $LICENSE_FILE (pass an existing file, 'none', or omit to auto-discover)"
    LICENSE_SRC=$LICENSE_FILE
    license_note="LICENSE: $LICENSE_SRC"
else
    for cand in \
        "$REPO_ROOT/LICENSE" \
        "$REPO_ROOT/LICENSE.txt" \
        "$REPO_ROOT/LICENSE.md" \
        "$PWD/LICENSE"; do
        if [[ -f "$cand" ]]; then
            LICENSE_SRC=$cand
            break
        fi
    done
    if [[ -n "$LICENSE_SRC" ]]; then
        license_note="LICENSE: $LICENSE_SRC (auto-discovered)"
    else
        warn "no LICENSE found and none given - tarball ships WITHOUT a license file; the maintainer chooses the license before a public release"
        license_note="LICENSE: not found, skipped (see warning above)"
    fi
fi

# --- stage -------------------------------------------------------------------
STAGE_NAME="rustanium-$VERSION-linux-x64"
mkdir -p "$OUT_DIR"
STAGE_DIR="$OUT_DIR/$STAGE_NAME"
case "$STAGE_DIR" in
    "$OUT_DIR"/*) ;;
    *) fail "internal error: stage dir '$STAGE_DIR' is not under OUT_DIR '$OUT_DIR'" ;;
esac
rm -rf "$STAGE_DIR"
mkdir -p "$STAGE_DIR/bin" \
         "$STAGE_DIR/usr/share/applications" \
         "$STAGE_DIR/usr/share/icons/hicolor"

cp "$BINARY" "$STAGE_DIR/bin/rustanium"
chmod +x "$STAGE_DIR/bin/rustanium"

cp "$DESKTOP_FILE" "$STAGE_DIR/usr/share/applications/rustanium.desktop"

icon_count=0
for size in 16 24 32 48 64 128 256 512; do
    icon_dest="$STAGE_DIR/usr/share/icons/hicolor/${size}x${size}/apps"
    if [[ "$ICON_MODE" == "pngdir" && -f "$ICON_PNG_DIR/$size/rustanium.png" ]]; then
        mkdir -p "$icon_dest"
        cp "$ICON_PNG_DIR/$size/rustanium.png" "$icon_dest/rustanium.png"
        icon_count=$((icon_count + 1))
    elif [[ "$ICON_MODE" == "assets" && -f "$ICON_ASSETS_DIR/rustanium-$size.png" ]]; then
        mkdir -p "$icon_dest"
        cp "$ICON_ASSETS_DIR/rustanium-$size.png" "$icon_dest/rustanium.png"
        icon_count=$((icon_count + 1))
    else
        warn "icon size ${size}x${size} not present in $icon_note - skipped (desktop scales the sizes that are present)"
    fi
done
[[ "$icon_count" -gt 0 ]] || fail "no icons copied from $icon_note"

if [[ -n "$SVG_SRC" ]]; then
    mkdir -p "$STAGE_DIR/usr/share/icons/hicolor/scalable/apps"
    cp "$SVG_SRC" "$STAGE_DIR/usr/share/icons/hicolor/scalable/apps/rustanium.svg"
fi

cp "$SCRIPT_DIR/README-Linux.txt" "$STAGE_DIR/README-Linux.txt"

if [[ -n "$LICENSE_SRC" ]]; then
    cp "$LICENSE_SRC" "$STAGE_DIR/LICENSE"
fi

# --- tar + report --------------------------------------------------------------
TARBALL="$OUT_DIR/$STAGE_NAME.tar.gz"
tar -czf "$TARBALL" -C "$OUT_DIR" "$STAGE_NAME"

echo "tarball: $TARBALL"
echo "size:    $(du -h "$TARBALL" | cut -f1)"
echo "sha256:  $(sha256sum "$TARBALL" | cut -d' ' -f1)"
echo "icons:   $icon_count PNG size(s) from $icon_note${SVG_SRC:+, plus scalable SVG: $SVG_SRC}"
echo "license: $license_note"
echo "contents:"
tar -tzf "$TARBALL"
