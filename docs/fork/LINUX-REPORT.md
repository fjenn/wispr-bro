# Wispr Bro Linux Port Report

Complete technical report of the Linux (Arch / Omarchy / Hyprland / Wayland-first, X11 fallback) port of `wispr-bro` on branch `linux-port`.

---

## 1. Executive Summary

`wispr-bro` now builds and runs natively on Linux while keeping all `#[cfg(target_os = "macos")]` paths intact and isolated. Platform-specific Linux and macOS integrations live cleanly behind `src-tauri/src/fork/platform/{mod.rs,macos.rs,linux.rs}`, preserving upstream Handy separation in the `fork/` layer.

Verified on the target hardware (Arch / Omarchy, Wayland, Hyprland, AMD Ryzen 5 7600X, Radeon RX 9060 XT):

- **Release binary & sidecar built natively:** `src-tauri/target/release/wispr-bro` (43 MB) and `src-tauri/target/wb-sidecar/llama-server-x86_64-unknown-linux-gnu` (17 MB, `llama.cpp` build `11624` / `af0579c78`).
- **Rust unit suite:** `cargo test --lib` passed (`1863 passed; 0 failed; 46 ignored`).
- **Frontend & repo quality gates:** `eslint`, `tsc --noEmit`, `bun run test:keyboard`, `bun run wb:check:translations`, `bun run wb:format:check` (`prettier` + `cargo fmt -- --check`), and `wb:guard:{identity,plumbing,hosts,bundle-hosts,telemetry,spdx,icons,tokens}` all passed.
- **Live 3-tier Linux Global Shortcuts (`Portal` -> `evdev` -> `X11` -> `Compositor CLI`):** Verified `ashpd` XDG `GlobalShortcuts` session creation, automatic host `.desktop` registration (`~/.local/share/applications/com.wisprbro.desktop.desktop`), live binding of `dictation_toggle` and `scratchpad_toggle` in `hyprctl globalshortcuts`, health status remaining `Healthy` without `input` group permissions (no "shortcut stopped responding" banner), and live portal dispatch triggering both Scratchpad and dictation (`22.48x` real-time).
- **Live Wayland/Hyprland execution:** Verified main window startup, PulseAudio microphone capture (`WH-CH520`, 48 kHz -> 16 kHz chunks), `parakeet-tdt-0.6b-v3-Q8_0.gguf` transcription on CPU (`transcribe-cpp`), `Silero VAD`, `gtk-layer-shell` floating overlay mapped at `Layer level 3 (overlay)` without stealing focus, active-window tracking (`in wispr-bro`), CLI trigger (`--toggle-transcription` / `--cancel`), Hyprland keybind (`SUPER + ALT + D`), clipboard save/restore + `wl-copy`/`wtype` paste, and `/proc/meminfo` memory budgeting for `llama-server` (`muesli-2b-v12-q4km`).

---

## 2. Modified and Created Files

### 2.1 New Linux Platform Layer & Backend Fixes (`src-tauri/`)

| File                                                                                  | Purpose / Change                                                                                                                                                                                                                                                                                                                                                                                                                |
| :------------------------------------------------------------------------------------ | :------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `src-tauri/Cargo.toml`                                                                | Added `ashpd = { version = "0.14", default-features = false, features = ["tokio", "global_shortcuts"] }` under `[target.'cfg(target_os = "linux")'.dependencies]`.                                                                                                                                                                                                                                                              |
| `src-tauri/src/fork/platform/mod.rs`                                                  | Platform facade exposing `frontmost_app()`, `paste_text()`, `overlay_supported()`, `shortcuts_mode()`, `linux_shortcuts_status()`, `rebind_linux_shortcuts()`, and shared `LinuxShortcutBackend` / `LinuxShortcutsStatus` types.                                                                                                                                                                                                |
| `src-tauri/src/fork/platform/macos.rs`                                                | Preserves existing macOS adapters (`NSWorkspace` frontmost app, default clipboard paste, `cgeventtap`).                                                                                                                                                                                                                                                                                                                         |
| `src-tauri/src/fork/platform/linux.rs`                                                | 3-tier Linux shortcut backend (`Portal` via `ashpd` `GlobalShortcuts` + host app registration -> `evdev` `/dev/input` -> `X11` -> `CompositorCli`), XDG trigger converter (`chord_to_xdg_trigger`), `Activated`/`Deactivated` stream dispatch to `TranscriptionCoordinator` & `scratchpad.open`, active-window detection (`hyprctl`/`swaymsg`/`xprop`), smart terminal paste (`Ctrl+Shift+V`), overlay check, and 8 unit tests. |
| `src-tauri/src/fork/mod.rs`                                                           | Exposed `pub mod platform;` and registered `fork_linux_shortcuts_status` / `fork_rebind_linux_shortcuts` in `fork_specta_builder!`.                                                                                                                                                                                                                                                                                             |
| `src-tauri/src/fork/commands/{hotkeys.rs,settings.rs}`                                | Added `fork_linux_shortcuts_status`, `fork_rebind_linux_shortcuts`, and runtime `shortcuts_mode` switching notification.                                                                                                                                                                                                                                                                                                        |
| `src-tauri/src/fork/shortcut/{mod.rs,health.rs}`                                      | Wired Linux 3-tier backend initialization, `probe_shortcut_health()`, and healthy shortcut state in `Portal` / `CompositorCli` modes so the "Stopped responding" banner is silenced.                                                                                                                                                                                                                                            |
| `src-tauri/src/fork/context/frontmost.rs`                                             | Wired `#[cfg(target_os = "linux")]` `frontmost()` to `crate::fork::platform::linux::frontmost_app()`, keeping macOS untouched.                                                                                                                                                                                                                                                                                                  |
| `src-tauri/src/fork/insert/mod.rs`                                                    | Routed default paste delivery through `crate::fork::platform::paste_text(&app, ...)` for Linux terminal awareness.                                                                                                                                                                                                                                                                                                              |
| `src-tauri/src/fork/sync/auto_types.rs`                                               | Extracted cross-platform sync types (`SyncRole`, `FoundDevice`, `PairedDevice`, `SyncPairing`, `AutoStatus`) so non-Apple targets compile cleanly without `Network.framework`.                                                                                                                                                                                                                                                  |
| `src-tauri/src/fork/sync/{mod.rs,auto.rs}`                                            | Exposed `auto_types` cleanly outside Apple targets.                                                                                                                                                                                                                                                                                                                                                                             |
| `src-tauri/src/fork/commands/sync.rs`                                                 | Added `#[cfg(not(any(target_os = "macos", target_os = "ios")))]` no-op stubs for the 7 `fork_sync_*` Tauri commands so Specta bindings stay consistent.                                                                                                                                                                                                                                                                         |
| `src-tauri/src/fork/sync/wire_tests.rs`                                               | Gated 2 Apple `Network.framework` tests behind `#[cfg(any(target_os = "macos", target_os = "ios"))]`.                                                                                                                                                                                                                                                                                                                           |
| `src-tauri/src/fork/llm/rs06.rs`                                                      | Gated `proc_pid_rusage` to `#[cfg(target_os = "macos")]` with a clean `None` stub on non-macOS targets.                                                                                                                                                                                                                                                                                                                         |
| `src-tauri/src/fork/llm/{memory.rs,catalog.rs}`                                       | Added `/proc/meminfo` memory availability reader (`read()`) on Linux and `Cpu::Linux` model catalog selection (`MUESLI_2B_V12`).                                                                                                                                                                                                                                                                                                |
| `src-tauri/src/fork/settings.rs`                                                      | Added `LinuxShortcutsMode` (`auto` \| `portal` \| `evdev` \| `compositor_cli`) and `ForkSettingUpdate::ShortcutsMode`, used `fallback_hotkeys()` on non-macOS defaults, and gated `HANDY_OVERLAY_REPLACED` to `cfg!(target_os = "macos")` so Linux retains Handy's `gtk-layer-shell` overlay.                                                                                                                                   |
| `src-tauri/src/fork/settings/tests.rs`, `src-tauri/src/fork/shortcut/tests/secure.rs` | Platform-adjusted hotkey expectation assertions so non-macOS test runs pass without breaking macOS assertions.                                                                                                                                                                                                                                                                                                                  |

### 2.2 Local Inference Sidecar & Packaging / CI

| File                                                     | Purpose / Change                                                                                                                                                                                                                                                              |
| :------------------------------------------------------- | :---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `ci/llama-server/build.sh`                               | Ported sidecar build script to Linux (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`) with `WB_LLAMA_VULKAN=auto\|on\|off`, `sha256sum`, `nproc`, and `ldd` checks.                                                                                                  |
| `scripts/wb-release/linux.sh`                            | Reproducible Linux build & bundling entrypoint supporting `--no-bundle` and Tauri Linux targets.                                                                                                                                                                              |
| `scripts/wb-release/arch/PKGBUILD` & `wispr-bro.desktop` | Arch Linux `PKGBUILD` and desktop entry (installing binary, `llama-server` sidecar, runtime libs, and `/usr/share/applications/com.wisprbro.desktop.desktop` for XDG portal app ID matching).                                                                                 |
| `flake.nix`                                              | Updated flake package to build `wispr-bro` using `tauri.fork.conf.json`, linking `pkgs.llama-cpp`'s `llama-server` sidecar, `openblas`, `wl-clipboard`, `wtype`, and `HANDY_DISABLE_UPDATER = 1` (keeping `handy` package alias for NixOS/Home Manager module compatibility). |
| `.github/workflows/wb-linux.yml`                         | Added Linux CI workflow building `llama-server`, running Rust checks/tests, frontend checks, and Tauri Linux build alongside existing macOS workflows.                                                                                                                        |

### 2.3 Frontend, Shortcuts, Translations & Docs (`src/`, `docs/`)

| File                                                                                 | Purpose / Change                                                                                                                                                                                                                                                                                                                            |
| :----------------------------------------------------------------------------------- | :------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `src/fork/bindings.ts`                                                               | Regenerated Specta TypeScript bindings including `LinuxShortcutsMode`, `LinuxShortcutsStatus`, `forkLinuxShortcutsStatus`, and `forkRebindLinuxShortcuts`.                                                                                                                                                                                  |
| `src/fork/settings/hotkeys/{model.ts,Capture.tsx,DictationKey.tsx,HotkeysPanel.tsx}` | Added `isLinuxPlatform()`, Linux modifier labels (`Ctrl`/`Alt`/`Super`/`Shift`), DOM `keydown`/`keyup` capture fallback, `forkRebindLinuxShortcuts()` calls on shortcut selection, compositor interactive picker trigger, `shortcuts_mode` selector UI, and 1-click copyable Hyprland/Sway/GNOME CLI command view in `compositor_cli` mode. |
| `src/fork/onboarding/ShortcutTest.tsx`, `src/fork/settings/FixShortcutSheet.tsx`     | Added Linux shortcut troubleshooting, `Compositor CLI` quick-switch action, and `wispr-bro --toggle-transcription` guidance.                                                                                                                                                                                                                |
| `src/fork/i18n.ts` & `src/i18n/locales/*/fork*.json`                                 | Added `linux.overrides` copy and synchronized all 25 locale translation bundles via `bun run wb:translate`.                                                                                                                                                                                                                                 |
| `docs/fork/LINUX.md`                                                                 | User setup, Hyprland binding, Wayland paste/portal, and Arch troubleshooting guide.                                                                                                                                                                                                                                                         |
| `docs/fork/LINUX-AUDIT.md`                                                           | Baseline Linux compatibility audit matrix mapping gaps to fixes.                                                                                                                                                                                                                                                                            |
| `docs/fork/LINUX-REPORT.md`                                                          | This completion report.                                                                                                                                                                                                                                                                                                                     |

---

## 3. Host Setup Applied Outside the Repo (Omarchy Test Environment)

- Created `/home/cid/.local/bin/wispr-bro` launcher wrapper exporting `LD_LIBRARY_PATH` (including `src-tauri/transcribe-libs`) and `LD_PRELOAD=/usr/lib/libcblas.so.3` (Arch splits CBLAS symbols out of `libblas.so.3`).
- Added Hyprland keybinding in `/home/cid/.config/hypr/bindings.lua` binding `SUPER + ALT + D` to `/home/cid/.local/bin/wispr-bro --toggle-transcription`.
- Set `"overlay_style": "minimal"` in `/home/cid/.local/share/com.wisprbro.desktop/settings_store.json`.
- Runtime-generated `~/.local/share/applications/com.wisprbro.desktop.desktop` on first launch so `xdg-desktop-portal` accepts `org.freedesktop.host.portal.Registry.Register("com.wisprbro.desktop")` for unpackaged local binaries.

---

## 4. Build, Test, and Guard Results

### Commands Run & Observed Outcomes

| Check / Command                                                                       | Scope                                                                                | Result                                                                    |
| :------------------------------------------------------------------------------------ | :----------------------------------------------------------------------------------- | :------------------------------------------------------------------------ |
| `cargo test --lib` (with OpenSSL 3 & `TRANSCRIBE_VULKAN=OFF`)                         | Full Rust library unit tests across all crates + 8 `fork::platform::linux::tests::*` | **Passed:** `1863 passed; 0 failed; 46 ignored`                           |
| `bun run lint` (`eslint src`)                                                         | All frontend TypeScript/React files                                                  | **Passed** (exit 0)                                                       |
| `npx tsc --noEmit`                                                                    | TypeScript typecheck                                                                 | **Passed** (exit 0)                                                       |
| `bun run test:keyboard`                                                               | Keyboard shortcut utility tests                                                      | **Passed** (all assertions passed)                                        |
| `bun run wb:check:translations`                                                       | 25 locales, 2360 keys, brand overrides                                               | **Passed** (exit 0)                                                       |
| `bun run wb:format:check` (`prettier` + `cargo fmt -- --check`)                       | Repo formatting                                                                      | **Passed** (exit 0)                                                       |
| `bun run wb:guard:{spdx,hosts,bundle-hosts,telemetry,identity,plumbing,icons,tokens}` | Fork licensing, host allowlist, bundle hosts, telemetry, identity/token checks       | **Passed** (exit 0)                                                       |
| `./scripts/wb-release/linux.sh --no-bundle`                                           | Full release build (Vite bundle + `llama-server` check + Cargo release binary)       | **Passed** (exit 0, built `src-tauri/target/release/wispr-bro` in 5m 06s) |

---

## 5. Runtime Verification (Live Hyprland / Wayland Session)

Verified against the rebuilt release binary `/home/cid/workspace/wispr-bro/src-tauri/target/release/wispr-bro --debug`:

1. **Startup & DB / Sidecar Init:** Main window ("Wispr Bro", `1040x720`) opened cleanly; SQLite history initialized at `/home/cid/.local/share/com.wisprbro.desktop/history.db`; `llama-server-x86_64-unknown-linux-gnu` verified executable; `llm` catalog selected `muesli-2b-v12-q4km` and checked `/proc/meminfo` (`MemTotal: 15473224 kB`, `MemAvailable: 3149808 kB`), safely skipping LLM cleanup when available RAM fell below threshold rather than OOMing.
2. **Global Shortcuts (3-Tier Backend):**
   - On launch (`shortcuts_mode: "auto"`), `wispr-bro` wrote `~/.local/share/applications/com.wisprbro.desktop.desktop`, registered `com.wisprbro.desktop` via `org.freedesktop.host.portal.Registry`, bound `dictation_toggle` and `scratchpad_toggle` through `org.freedesktop.portal.GlobalShortcuts` (`linux shortcuts: auto-selected Portal`), and reported **Healthy** shortcut status with zero "stopped responding" banners without `input` group membership.
   - `hyprctl globalshortcuts` confirmed both `com.wisprbro.desktop:dictation_toggle` and `com.wisprbro.desktop:scratchpad_toggle` registered cleanly in Hyprland.
   - Live portal dispatches (`hl.dsp.global("com.wisprbro.desktop:scratchpad_toggle")` and `hl.dsp.global("com.wisprbro.desktop:dictation_toggle")`) opened the Scratchpad window and ran a full dictation cycle (`5.70s` audio transcribed in `0.25s`, `22.48x real-time`, saved `history entry 4 (in wispr-bro)`, pasted via `wl-copy` + `wtype`).
   - Direct Hyprland CLI bind (`SUPER + ALT + D` -> `--toggle-transcription`) and `--cancel` IPC also remain verified.
3. **Overlay (`gtk-layer-shell`):** Confirmed live via `hyprctl layers` during active recording:
   - `Layer level 3 (overlay)` on `HDMI-A-1`, `xywh: 1853 828 283 50`, `namespace: gtk-layer-shell`, zero focus stealing.
4. **Audio Capture & Transcription:** PulseAudio stream opened on `WH-CH520` in `12 ms` / `172 ms` (`48000 Hz` -> `16000 Hz` chunks); `Silero VAD` initialized on CPU; `parakeet-tdt-0.6b-v3-Q8_0.gguf` loaded on `AMD Ryzen 5 7600X 6-Core Processor`, transcribing live takes at `21.92x`–`22.48x` real-time and pasting via `wl-copy` + `wtype` with clipboard preservation.

---

## 6. Installation & Hyprland Configuration Summary

1. **System dependencies (Arch Linux):**
   `webkit2gtk-4.1`, `gtk3`, `gtk-layer-shell`, `libayatana-appindicator`, `openssl-3`, `openblas` (or Netlib `cblas` + `LD_PRELOAD=/usr/lib/libcblas.so.3`), `wl-clipboard`, `wtype`, `vulkan-headers`, `shaderc`, `xdg-desktop-portal`, and a compositor portal (`xdg-desktop-portal-hyprland`, `xdg-desktop-portal-kde`, or `xdg-desktop-portal-gnome`).
2. **Wayland GlobalShortcuts Portal (default, no `input` group needed):**
   - `wispr-bro` auto-selects `portal` mode and registers `com.wisprbro.desktop:dictation_toggle` and `com.wisprbro.desktop:scratchpad_toggle`.
   - On Hyprland, bind them in `~/.config/hypr/hyprland.conf` or `bindings.lua` with `global` dispatcher (e.g. `bind = SUPER ALT, D, global, com.wisprbro.desktop:dictation_toggle` and `bind = SUPER ALT, S, global, com.wisprbro.desktop:scratchpad_toggle`), or use CLI `--toggle-transcription` in `compositor_cli` mode.
3. **Optional evdev power-user mode (modifier-only holds like Right Alt):**
   Add user to the `input` group (`sudo usermod -aG input "$USER"`) and re-login, or select `evdev` in Settings › Shortcuts › Linux shortcut backend.

---

## 7. Linux Build & Release Commands

```bash
# 1. Build local LLM sidecar (auto-detects Vulkan if vulkan/vulkan.h + glslc exist)
./ci/llama-server/build.sh --if-missing

# 2. Build Linux release binary cleanly (Arch host flags shown if OpenSSL 4 is default and vulkan-headers missing)
OPENSSL_LIB_DIR=/usr/lib/openssl-3 \
OPENSSL_INCLUDE_DIR=/usr/include/openssl-3 \
TRANSCRIBE_CMAKE_ARGS="-DTRANSCRIBE_VULKAN=OFF" \
./scripts/wb-release/linux.sh --no-bundle

# 3. Build Linux packages (AppImage / deb / rpm — omit --no-bundle)
./scripts/wb-release/linux.sh
```

---

## 8. Known Limitations & Scope Notes

- **Host-specific OpenSSL & CBLAS:** Arch testing hosts with OpenSSL 4.1 headers require `OPENSSL_LIB_DIR=/usr/lib/openssl-3` and `OPENSSL_INCLUDE_DIR=/usr/include/openssl-3` at compile time (`openssl-sys` constraint); systems without `openblas` need Netlib `libcblas.so.3` preloaded alongside `libtranscribe.so`.
- **Vulkan headers absent on test host:** `/usr/include/vulkan/vulkan.h` was not installed on the test machine, so local builds ran with `TRANSCRIBE_CMAKE_ARGS="-DTRANSCRIBE_VULKAN=OFF"` (CPU inference verified; CI, `flake.nix`, and `PKGBUILD` include `vulkan-headers` + `shaderc` for Vulkan builds).
- **Nix & Full Tauri Bundling (`AppImage`/`.deb`):** `flake.nix`, `PKGBUILD`, and `.github/workflows/wb-linux.yml` were added/updated and statically validated; full `nix build` and full `.deb`/AppImage container runs did not execute locally (`nix` is not installed on this host, and `--no-bundle` was used for the local release binary build).
- **Wayland Accessibility Context:** Deep caret/text-field reading via Accessibility (`fork/context/awareness`) remains gated (`Skip::NoAccess`) on Wayland, whereas focused window identification (`bundle_id`/`name`) works natively across Hyprland, Sway, and X11.
- **Apple-only Sync:** `fork_sync_*` commands depend on Apple `Network.framework` and intentionally expose no-op stubs on Linux.
