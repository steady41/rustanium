Installing Rustanium on Linux
=============================

This tarball (rustanium-<version>-linux-x64.tar.gz) contains:

  bin/rustanium                                  the application binary
  usr/share/applications/rustanium.desktop       launcher entry (icon: rustanium)
  usr/share/icons/hicolor/<size>/apps/rustanium.png   app icons (one PNG per
                                                   size directory present)
  usr/share/icons/hicolor/scalable/apps/rustanium.svg scalable icon (when included)
  README-Linux.txt                               this file
  LICENSE                                        license text (when included;
                                                   may be absent - see packager)

The layout mirrors a /usr/local (or ~/.local) install prefix, so
installing is copying files - there is no package manager step and
nothing to compile.

Install (system-wide, needs sudo)
---------------------------------

  tar xzf rustanium-<version>-linux-x64.tar.gz
  cd rustanium-<version>-linux-x64
  sudo cp -a bin/rustanium /usr/local/bin/
  sudo cp -a usr/share/applications/rustanium.desktop /usr/local/share/applications/
  sudo cp -a usr/share/icons/hicolor/. /usr/local/share/icons/hicolor/
  # Refresh launcher/icon caches if the tools are installed (safe to skip):
  update-desktop-database /usr/local/share/applications 2>/dev/null || true
  gtk-update-icon-cache -f -t /usr/local/share/icons/hicolor 2>/dev/null || true
  rustanium   # add a vault path to open a specific folder: rustanium ~/Documents/MyVault

Install (per-user, no sudo)
---------------------------

  tar xzf rustanium-<version>-linux-x64.tar.gz
  cd rustanium-<version>-linux-x64
  mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor
  cp -a bin/rustanium ~/.local/bin/
  cp -a usr/share/applications/rustanium.desktop ~/.local/share/applications/
  cp -a usr/share/icons/hicolor/. ~/.local/share/icons/hicolor/
  update-desktop-database ~/.local/share/applications 2>/dev/null || true
  gtk-update-icon-cache -f -t ~/.local/share/icons/hicolor 2>/dev/null || true

Make sure ~/.local/bin is on your PATH (most desktop sessions add it
automatically). Per-user entries take precedence over system-wide ones
with the same name.

Uninstall
---------

System-wide:

  sudo rm -f /usr/local/bin/rustanium
  sudo rm -f /usr/local/share/applications/rustanium.desktop
  sudo rm -rf /usr/local/share/icons/hicolor/*/apps/rustanium.png \
              /usr/local/share/icons/hicolor/scalable/apps/rustanium.svg
  gtk-update-icon-cache -f -t /usr/local/share/icons/hicolor 2>/dev/null || true

Per-user: same commands with ~/.local instead of /usr/local, without sudo.

Uninstalling never touches your vaults - notes live in whatever folder
you chose as your vault (default ~/Documents/RustaniumVault), which this
tarball neither creates nor removes.

Notes
-----

- The .desktop entry's "Exec=rustanium %F" means file-manager
  "open with" passes the clicked path as the vault argument. Folder
  paths are the intended use; a dropped file is not specially handled.
- Runtime needs are the standard desktop libraries your session already
  provides (Wayland/X11, Vulkan/GL drivers, fonts). If the binary exits
  immediately with a shared-library error, install your distribution's
  graphics/Wayland runtime packages and try again.
- App settings and logs live outside the vault in your user state
  directory (on Linux typically ~/.local/state/rustanium/).
