<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Wispr Bro on Linux (Arch / Omarchy / Hyprland)

## Prerequisites (Arch / Omarchy)

Runtime packages:

```sh
sudo pacman -S --needed \
  gtk3 webkit2gtk-4.1 gtk-layer-shell libayatana-appindicator \
  alsa-lib openblas openssl-3 vulkan-icd-loader \
  wl-clipboard wtype
```

Build dependencies (when compiling from source):

```sh
sudo pacman -S --needed \
  rust bun cmake pkgconf vulkan-headers shaderc
```

> **Note on Netlib `blas` vs `openblas`:** If your system has Netlib `blas` + `cblas` instead of `openblas`, `libtranscribe.so.0.4` expects `cblas_sgemm` in `libblas.so.3` unless `LD_PRELOAD=/usr/lib/libcblas.so.3` is set (or `openblas` is installed).

## Building & Packaging

```sh
# 1. Install JS dependencies
bun install --frozen-lockfile

# 2. Build llama-server sidecar + Wispr Bro release binary
./scripts/wb-release/linux.sh --no-bundle

# Or build .deb / AppImage bundles (on Debian/Ubuntu or with linuxdeploy):
./scripts/wb-release/linux.sh --bundles deb,appimage
```

### Arch Linux (`makepkg`)

```sh
cd scripts/wb-release/arch
WB_REPO_ROOT="$(git rev-parse --show-toplevel)" makepkg -si
```

## Hyprland & Wayland Setup

### Global Shortcuts

On Wayland, `handy-keys` reads `/dev/input/event*` via `evdev`, which requires `input` group membership. You have two options:

1. **Hyprland keybinding (recommended, no extra permissions needed):**

   Add to `~/.config/hypr/bindings.conf` (or `hyprland.conf`):

   ```ini
   bind = SUPER SHIFT, D, exec, wispr-bro --toggle-transcription
   bind = SUPER SHIFT, Escape, exec, wispr-bro --cancel
   ```

   (`wispr-bro` uses `tauri-plugin-single-instance` to forward `--toggle-transcription` and `--cancel` to the running instance.)

2. **Built-in `handy-keys` listener:**

   ```sh
   sudo usermod -aG input "$USER"
   ```

   Then log out and back in.

### Recording Overlay

On Wayland, Wispr Bro uses Handy's `gtk-layer-shell` recording overlay (`overlay_style: "minimal"` or `"live"`), positioned at `Layer::Overlay` without taking keyboard focus.

### Text Insertion & Clipboard

On Wayland/Hyprland, paste uses `wl-copy` to write the transcript, `wtype` to send `Ctrl+V`, and `wl-copy` again to restore the previous clipboard contents.

## Known Limitations on Linux

- **Context awareness (`fork::context`)**: Active app, window title, URL, and caret inspection currently use macOS Accessibility (`AXUIElement`) and are skipped on Linux (`context: read no_access`).
- **Auto-updater**: Checks `latest.json` for `linux-x86_64`; updates will fail until Linux release assets are published.
- **Native Flow Bar (`fork::pill`)**: The AppKit `NSPanel` bar is macOS-only; Linux uses Handy's `gtk-layer-shell` / Tauri overlay instead.
- **Automatic iPhone sync (`fork::sync::auto`)**: Bonjour/mDNS local-network sync is macOS/iOS-only; file-based `.wisprbro` export/import works on Linux.
