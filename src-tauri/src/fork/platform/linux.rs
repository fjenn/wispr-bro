// SPDX-License-Identifier: GPL-3.0-or-later
//! Linux platform integrations (Wayland/Hyprland/Sway-first, X11 fallback).
//!
//! Provides active-window detection for dictation context/history, smart
//! terminal paste (`Ctrl+Shift+V` instead of `Ctrl+V` when a terminal holds
//! focus), overlay capability checks, and shortcut mode reporting.

use crate::fork::context::frontmost::FrontApp;
use crate::fork::platform::{LinuxShortcutBackend, LinuxShortcutsStatus, PortalBoundShortcut};
use crate::fork::settings::{ForkSettingsHandle, HotkeyBinding, LinuxShortcutsMode};
use crate::settings::{ClipboardHandling, PasteMethod, ShortcutActivation};
use crate::transcription_coordinator::TranscriptionCoordinator;
use ashpd::desktop::global_shortcuts::{
    BindShortcutsOptions, ConfigureShortcutsOptions, GlobalShortcuts, NewShortcut,
};
use ashpd::desktop::{CreateSessionOptions, Session};
use enigo::{Direction, Enigo, Key, Keyboard, Settings as EnigoSettings};
use futures_util::StreamExt;
use log::{debug, info, warn};
use serde_json::Value;
use std::collections::BTreeMap;
use std::future::Future;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tokio::sync::{mpsc as tokio_mpsc, oneshot};

const KNOWN_TERMINAL_CLASSES: &[&str] = &[
    "alacritty",
    "blackbox",
    "contour",
    "cool-retro-term",
    "foot",
    "footclient",
    "ghostty",
    "gnome-terminal",
    "gnome-terminal-server",
    "guake",
    "hyper",
    "kgx",
    "kitty",
    "konsole",
    "lxterminal",
    "mate-terminal",
    "ptyxis",
    "rio",
    "rxvt",
    "rxvt-unicode",
    "sakura",
    "st",
    "st-256color",
    "tabby",
    "terminator",
    "terminology",
    "tilda",
    "tilix",
    "urxvt",
    "uxterm",
    "warp",
    "wezterm",
    "wezterm-gui",
    "xfce4-terminal",
    "xterm",
    "yakuake",
];

enum SavedClipboard {
    Text(String),
    Image {
        bytes: Vec<u8>,
        width: usize,
        height: usize,
    },
    Empty,
}

/// Detect the active window across Hyprland, Sway, and X11 (`xprop`).
pub fn frontmost_app() -> Option<FrontApp> {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        if let Some(app) = query_hyprland_frontmost() {
            return Some(app);
        }
    }
    if std::env::var_os("SWAYSOCK").is_some() {
        if let Some(app) = query_sway_frontmost() {
            return Some(app);
        }
    }
    if std::env::var_os("DISPLAY").is_some() {
        if let Some(app) = query_x11_frontmost() {
            return Some(app);
        }
    }
    None
}

fn query_hyprland_frontmost() -> Option<FrontApp> {
    let output = Command::new("hyprctl")
        .args(["activewindow", "-j"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let json = String::from_utf8_lossy(&output.stdout);
    parse_hyprland_activewindow(&json)
}

fn query_sway_frontmost() -> Option<FrontApp> {
    let output = Command::new("swaymsg")
        .args(["-t", "get_tree"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let json = String::from_utf8_lossy(&output.stdout);
    parse_sway_tree(&json)
}

fn query_x11_frontmost() -> Option<FrontApp> {
    let root = Command::new("xprop")
        .args(["-root", "_NET_ACTIVE_WINDOW"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !root.status.success() {
        return None;
    }
    let window_id = parse_xprop_active_window_id(&String::from_utf8_lossy(&root.stdout))?;
    let props = Command::new("xprop")
        .args(["-id", &window_id, "WM_CLASS", "_NET_WM_NAME", "WM_NAME"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !props.status.success() {
        return None;
    }
    parse_xprop_window_props(&String::from_utf8_lossy(&props.stdout))
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

/// Parse `hyprctl activewindow -j` JSON into a [`FrontApp`].
pub fn parse_hyprland_activewindow(json: &str) -> Option<FrontApp> {
    let value: Value = serde_json::from_str(json).ok()?;
    let class = non_empty(value.get("class").and_then(Value::as_str))
        .or_else(|| non_empty(value.get("initialClass").and_then(Value::as_str)));
    let title = non_empty(value.get("title").and_then(Value::as_str))
        .or_else(|| non_empty(value.get("initialTitle").and_then(Value::as_str)));
    if class.is_none() && title.is_none() {
        return None;
    }
    Some(FrontApp {
        bundle_id: class,
        name: title,
    })
}

/// Parse `swaymsg -t get_tree` JSON and return the focused node as a [`FrontApp`].
pub fn parse_sway_tree(json: &str) -> Option<FrontApp> {
    let value: Value = serde_json::from_str(json).ok()?;
    find_focused_sway_node(&value)
}

fn find_focused_sway_node(node: &Value) -> Option<FrontApp> {
    if node.get("focused").and_then(Value::as_bool) == Some(true) {
        let app_id = non_empty(node.get("app_id").and_then(Value::as_str)).or_else(|| {
            non_empty(
                node.get("window_properties")
                    .and_then(|wp| wp.get("class"))
                    .and_then(Value::as_str),
            )
        });
        let name = non_empty(node.get("name").and_then(Value::as_str));
        if app_id.is_some() || name.is_some() {
            return Some(FrontApp {
                bundle_id: app_id,
                name,
            });
        }
    }
    for key in ["nodes", "floating_nodes"] {
        if let Some(children) = node.get(key).and_then(Value::as_array) {
            for child in children {
                if let Some(found) = find_focused_sway_node(child) {
                    return Some(found);
                }
            }
        }
    }
    None
}

/// Extract the active X11 window ID from `xprop -root _NET_ACTIVE_WINDOW`.
pub fn parse_xprop_active_window_id(stdout: &str) -> Option<String> {
    let id = stdout.split('#').nth(1)?.trim();
    if id.is_empty() || id == "0x0" {
        return None;
    }
    Some(id.to_owned())
}

/// Extract `WM_CLASS` and `_NET_WM_NAME`/`WM_NAME` from `xprop -id <wid>`.
pub fn parse_xprop_window_props(stdout: &str) -> Option<FrontApp> {
    let mut class_name: Option<String> = None;
    let mut net_title: Option<String> = None;
    let mut legacy_title: Option<String> = None;

    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("WM_CLASS(") {
            if let Some(rhs) = rest.split_once('=').map(|(_, rhs)| rhs) {
                let parts: Vec<String> = rhs
                    .split(',')
                    .filter_map(|p| {
                        let s = p.trim().trim_matches('"');
                        (!s.is_empty()).then(|| s.to_owned())
                    })
                    .collect();
                class_name = parts.last().cloned().or_else(|| parts.first().cloned());
            }
        } else if let Some(rest) = trimmed.strip_prefix("_NET_WM_NAME(") {
            net_title = extract_xprop_quoted(rest);
        } else if let Some(rest) = trimmed.strip_prefix("WM_NAME(") {
            legacy_title = extract_xprop_quoted(rest);
        }
    }

    let name = net_title.or(legacy_title);
    if class_name.is_none() && name.is_none() {
        return None;
    }
    Some(FrontApp {
        bundle_id: class_name,
        name,
    })
}

fn extract_xprop_quoted(rest: &str) -> Option<String> {
    let rhs = rest.split_once('=')?.1.trim();
    non_empty(Some(rhs.trim_matches('"')))
}

/// Returns true if the focused window class / app_id belongs to a terminal emulator.
pub fn is_terminal_app(app: &FrontApp) -> bool {
    let Some(class) = app.bundle_id.as_deref() else {
        return false;
    };
    is_terminal_class(class)
}

/// Returns true if `class` matches a known Linux terminal class or reverse-DNS app_id.
pub fn is_terminal_class(class: &str) -> bool {
    let normalized = class.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    if KNOWN_TERMINAL_CLASSES.contains(&normalized.as_str()) {
        return true;
    }
    normalized
        .rsplit('.')
        .next()
        .is_some_and(|suffix| KNOWN_TERMINAL_CLASSES.contains(&suffix))
}

/// Paste `text` on Linux, automatically promoting `CtrlV` to `Ctrl+Shift+V` when a
/// terminal emulator has focus so Wayland/X11 terminals accept pasted dictation.
pub fn paste_text(app: &tauri::AppHandle, text: String) -> Result<(), String> {
    let settings = crate::settings::get_settings(app);
    if settings.paste_method == PasteMethod::CtrlV {
        if let Some(front) = frontmost_app() {
            if is_terminal_app(&front) {
                info!(
                    "linux paste: detected focused terminal ({:?}); using Ctrl+Shift+V",
                    front.bundle_id
                );
                return paste_terminal_ctrl_shift_v(
                    app,
                    &text,
                    settings.paste_delay_ms,
                    settings.paste_delay_after_ms,
                    settings.clipboard_handling,
                );
            }
        }
    }
    crate::utils::paste(text, app.clone())
}

fn paste_terminal_ctrl_shift_v(
    app: &tauri::AppHandle,
    text: &str,
    paste_delay_ms: u64,
    paste_delay_after_ms: u64,
    clipboard_handling: ClipboardHandling,
) -> Result<(), String> {
    let saved = save_clipboard(app);
    write_clipboard_text(app, text)?;
    std::thread::sleep(Duration::from_millis(paste_delay_ms.min(1000)));

    let send_result = send_ctrl_shift_v(app);

    if clipboard_handling == ClipboardHandling::DontModify {
        std::thread::sleep(Duration::from_millis(paste_delay_after_ms.min(1000)));
        match app.clipboard().read_text() {
            Ok(current) if current == text => {
                if let Err(err) = restore_clipboard(app, saved) {
                    warn!("linux paste: failed to restore clipboard: {err}");
                }
            }
            Ok(_) => {}
            Err(err) => {
                warn!("linux paste: cannot verify clipboard ownership before restore: {err}")
            }
        }
    }

    send_result
}

fn save_clipboard(app: &tauri::AppHandle) -> SavedClipboard {
    let clip = app.clipboard();
    if let Ok(text) = clip.read_text() {
        return SavedClipboard::Text(text);
    }
    if let Ok(image) = clip.read_image() {
        return SavedClipboard::Image {
            bytes: image.rgba().to_vec(),
            width: image.width() as usize,
            height: image.height() as usize,
        };
    }
    SavedClipboard::Empty
}

fn restore_clipboard(app: &tauri::AppHandle, saved: SavedClipboard) -> Result<(), String> {
    let clip = app.clipboard();
    match saved {
        SavedClipboard::Text(prev) => write_clipboard_text(app, &prev),
        SavedClipboard::Image {
            bytes,
            width,
            height,
        } => {
            let image = tauri::image::Image::new_owned(bytes, width as u32, height as u32);
            clip.write_image(&image)
                .map_err(|e| format!("failed to restore clipboard image: {e}"))
        }
        SavedClipboard::Empty => clip
            .clear()
            .map_err(|e| format!("failed to clear clipboard: {e}")),
    }
}

fn write_clipboard_text(app: &tauri::AppHandle, text: &str) -> Result<(), String> {
    if crate::utils::is_wayland() && command_exists("wl-copy") {
        if text.is_empty() {
            let status = Command::new("wl-copy")
                .arg("--clear")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map_err(|e| format!("failed to execute wl-copy --clear: {e}"))?;
            if status.success() {
                return Ok(());
            }
        } else {
            let mut child = Command::new("wl-copy")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("failed to execute wl-copy: {e}"))?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(text.as_bytes())
                    .map_err(|e| format!("failed to write to wl-copy stdin: {e}"))?;
            }
            let status = child
                .wait()
                .map_err(|e| format!("failed waiting for wl-copy: {e}"))?;
            if status.success() {
                return Ok(());
            }
        }
        warn!("linux paste: wl-copy failed, falling back to tauri clipboard");
    }

    app.clipboard()
        .write_text(text)
        .map_err(|e| format!("failed to write clipboard text: {e}"))
}

fn send_ctrl_shift_v(app: &tauri::AppHandle) -> Result<(), String> {
    if crate::utils::is_wayland() {
        if !crate::utils::is_gnome_wayland()
            && !crate::utils::is_kde_wayland()
            && command_exists("wtype")
            && run_wtype_ctrl_shift_v().is_ok()
        {
            debug!("linux paste: sent Ctrl+Shift+V via wtype");
            return Ok(());
        }
        if command_exists("dotool") && run_dotool_ctrl_shift_v().is_ok() {
            debug!("linux paste: sent Ctrl+Shift+V via dotool");
            return Ok(());
        }
        if command_exists("ydotool") && run_ydotool_ctrl_shift_v().is_ok() {
            debug!("linux paste: sent Ctrl+Shift+V via ydotool");
            return Ok(());
        }
    } else {
        if command_exists("xdotool") && run_xdotool_ctrl_shift_v().is_ok() {
            debug!("linux paste: sent Ctrl+Shift+V via xdotool");
            return Ok(());
        }
        if command_exists("ydotool") && run_ydotool_ctrl_shift_v().is_ok() {
            debug!("linux paste: sent Ctrl+Shift+V via ydotool");
            return Ok(());
        }
    }

    debug!("linux paste: falling back to enigo for Ctrl+Shift+V");
    send_ctrl_shift_v_enigo(app)
}

fn command_exists(bin: &str) -> bool {
    Command::new("which")
        .arg(bin)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn run_wtype_ctrl_shift_v() -> Result<(), String> {
    let output = Command::new("wtype")
        .args([
            "-M", "ctrl", "-M", "shift", "v", "-m", "shift", "-m", "ctrl",
        ])
        .output()
        .map_err(|e| format!("wtype spawn failed: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into_owned())
    }
}

fn run_dotool_ctrl_shift_v() -> Result<(), String> {
    let mut child = Command::new("dotool")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("dotool spawn failed: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(b"key ctrl+shift+v\n")
            .map_err(|e| format!("dotool stdin write failed: {e}"))?;
    }
    let status = child
        .wait()
        .map_err(|e| format!("dotool wait failed: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("dotool failed".into())
    }
}

fn run_ydotool_ctrl_shift_v() -> Result<(), String> {
    let use_symbolic = Command::new("ydotool")
        .args(["key", "--help"])
        .output()
        .map(|o| {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
            text.contains("ctrl+alt") || text.contains("separated by plus")
        })
        .unwrap_or(false);

    let args: &[&str] = if use_symbolic {
        &["key", "ctrl+shift+v"]
    } else {
        &["key", "29:1", "42:1", "47:1", "47:0", "42:0", "29:0"]
    };
    let output = Command::new("ydotool")
        .args(args)
        .output()
        .map_err(|e| format!("ydotool spawn failed: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into_owned())
    }
}

fn run_xdotool_ctrl_shift_v() -> Result<(), String> {
    let output = Command::new("xdotool")
        .args(["key", "--clearmodifiers", "ctrl+shift+v"])
        .output()
        .map_err(|e| format!("xdotool spawn failed: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into_owned())
    }
}

fn send_ctrl_shift_v_enigo(app: &tauri::AppHandle) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    app.run_on_main_thread(move || {
        let res = (|| -> Result<(), String> {
            let mut enigo = Enigo::new(&EnigoSettings::default())
                .map_err(|e| format!("enigo init failed: {e}"))?;
            enigo
                .key(Key::Control, Direction::Press)
                .map_err(|e| format!("enigo ctrl press: {e}"))?;
            enigo
                .key(Key::Shift, Direction::Press)
                .map_err(|e| format!("enigo shift press: {e}"))?;
            enigo
                .key(Key::Unicode('v'), Direction::Click)
                .map_err(|e| format!("enigo v click: {e}"))?;
            enigo
                .key(Key::Shift, Direction::Release)
                .map_err(|e| format!("enigo shift release: {e}"))?;
            enigo
                .key(Key::Control, Direction::Release)
                .map_err(|e| format!("enigo ctrl release: {e}"))?;
            Ok(())
        })();
        let _ = tx.send(res);
    })
    .map_err(|e| format!("failed to dispatch enigo paste on main thread: {e}"))?;
    rx.recv()
        .map_err(|e| format!("enigo main-thread response dropped: {e}"))?
}

/// Whether `gtk-layer-shell` overlay is enabled on Linux.
pub fn overlay_supported() -> bool {
    if std::env::var_os("HANDY_NO_GTK_LAYER_SHELL").is_some() {
        return false;
    }
    crate::utils::is_wayland() || std::env::var_os("DISPLAY").is_some()
}

/// Shortcut capture mechanism active in the current Linux session.
pub fn shortcuts_mode() -> &'static str {
    match active_backend() {
        LinuxShortcutBackend::Portal => "xdg-portal-global-shortcuts",
        LinuxShortcutBackend::Evdev => "evdev",
        LinuxShortcutBackend::X11 => "x11",
        LinuxShortcutBackend::CompositorCli => "compositor_cli",
    }
}

const PORTAL_DICTATION_ID: &str = "dictation_toggle";
const PORTAL_SCRATCHPAD_ID: &str = "scratchpad_toggle";

#[derive(Clone, Debug, Default)]
struct RuntimeShortcutState {
    mode: LinuxShortcutsMode,
    active_backend: LinuxShortcutBackend,
    portal_available: bool,
    portal_healthy: bool,
    evdev_healthy: bool,
    portal_shortcuts: Vec<PortalBoundShortcut>,
    last_dictation_trigger: Option<String>,
    last_scratchpad_trigger: Option<String>,
    error: Option<String>,
}

enum PortalCmd {
    Rebind {
        dictation: Option<String>,
        scratchpad: Option<String>,
        interactive: bool,
        reply: oneshot::Sender<Result<Vec<PortalBoundShortcut>, String>>,
    },
    Shutdown,
}

enum PortalBindFailure {
    Create(String),
    Bind(String),
}

fn portal_signal_matches_session(
    session: Option<&Session<GlobalShortcuts>>,
    signal_handle: &str,
) -> Result<bool, String> {
    let Some(session) = session else {
        return Ok(false);
    };
    let value = serde_json::to_value(session).map_err(|err| err.to_string())?;
    let path = value
        .as_str()
        .ok_or_else(|| "ashpd session did not serialize as an object path".to_string())?;
    Ok(path == signal_handle)
}

async fn wait_for_portal_operation<T, F>(
    future: F,
    cmd_rx: &mut tokio_mpsc::UnboundedReceiver<PortalCmd>,
) -> Option<T>
where
    F: Future<Output = T>,
{
    tokio::pin!(future);
    loop {
        tokio::select! {
            result = &mut future => return Some(result),
            cmd = cmd_rx.recv() => match cmd {
                Some(PortalCmd::Shutdown) | None => return None,
                Some(PortalCmd::Rebind { reply, .. }) => {
                    let _ = reply.send(Err("another portal shortcut update is in progress".into()));
                }
            }
        }
    }
}

async fn create_and_bind_portal_session(
    gs: &GlobalShortcuts,
    dictation: Option<String>,
    scratchpad: Option<String>,
    cmd_rx: &mut tokio_mpsc::UnboundedReceiver<PortalCmd>,
) -> Option<Result<(Session<GlobalShortcuts>, Vec<PortalBoundShortcut>), PortalBindFailure>> {
    let create = tokio::time::timeout(
        Duration::from_secs(3),
        gs.create_session(CreateSessionOptions::default()),
    );
    let Some(create_result) = wait_for_portal_operation(create, cmd_rx).await else {
        return None;
    };
    let session = match create_result {
        Ok(Ok(session)) => session,
        Ok(Err(err)) => {
            return Some(Err(PortalBindFailure::Create(format!(
                "create_session failed: {err}"
            ))))
        }
        Err(_) => {
            return Some(Err(PortalBindFailure::Create(
                "create_session timed out".into(),
            )))
        }
    };

    let shortcuts = build_portal_shortcuts(dictation.as_deref(), scratchpad.as_deref());
    let bind = tokio::time::timeout(Duration::from_secs(4), async {
        let request = gs
            .bind_shortcuts(&session, &shortcuts, None, BindShortcutsOptions::default())
            .await
            .map_err(|err| format!("bind_shortcuts failed: {err}"))?;
        request
            .response()
            .map(|response| convert_bound_shortcuts(&response))
            .map_err(|err| format!("bind response failed: {err}"))
    });
    let Some(bind_result) = wait_for_portal_operation(bind, cmd_rx).await else {
        let _ = session.close().await;
        return None;
    };

    let bound = match bind_result {
        Ok(Ok(bound))
            if bound
                .iter()
                .any(|shortcut| shortcut.id == PORTAL_DICTATION_ID) =>
        {
            bound
        }
        Ok(Ok(_)) => {
            let _ = session.close().await;
            return Some(Err(PortalBindFailure::Bind(
                "dictation shortcut was not confirmed by the portal".into(),
            )));
        }
        Ok(Err(err)) => {
            let _ = session.close().await;
            return Some(Err(PortalBindFailure::Bind(err)));
        }
        Err(_) => {
            let _ = session.close().await;
            return Some(Err(PortalBindFailure::Bind(
                "bind_shortcuts timed out before dictation was confirmed".into(),
            )));
        }
    };

    Some(Ok((session, bound)))
}

static SHORTCUT_STATE: OnceLock<Mutex<RuntimeShortcutState>> = OnceLock::new();
static PORTAL_TX: OnceLock<Mutex<Option<tokio_mpsc::UnboundedSender<PortalCmd>>>> = OnceLock::new();

fn state_lock() -> std::sync::MutexGuard<'static, RuntimeShortcutState> {
    SHORTCUT_STATE
        .get_or_init(|| Mutex::new(RuntimeShortcutState::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn portal_tx_lock() -> std::sync::MutexGuard<'static, Option<tokio_mpsc::UnboundedSender<PortalCmd>>>
{
    PORTAL_TX
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Active Linux shortcut backend currently driving global shortcuts.
pub fn active_backend() -> LinuxShortcutBackend {
    state_lock().active_backend
}

/// Update whether the evdev/X11 tap is currently running cleanly.
pub fn set_tap_healthy(ok: bool, err: Option<String>) {
    let mut s = state_lock();
    s.evdev_healthy = ok;
    if matches!(
        s.active_backend,
        LinuxShortcutBackend::Evdev | LinuxShortcutBackend::X11
    ) {
        s.error = if ok { None } else { err };
    }
}

/// Returns `true` when at least one `/dev/input/event*` node is readable.
pub fn can_read_dev_input() -> bool {
    let Ok(entries) = std::fs::read_dir("/dev/input") else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_str().is_some_and(|n| n.starts_with("event"))
            && std::fs::File::open(entry.path()).is_ok()
        {
            return true;
        }
    }
    false
}

/// Detect the active Linux compositor / desktop session for UI hints.
pub fn detect_compositor() -> &'static str {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        "hyprland"
    } else if std::env::var_os("SWAYSOCK").is_some() {
        "sway"
    } else if crate::utils::is_gnome_wayland() {
        "gnome"
    } else if crate::utils::is_kde_wayland() {
        "kde"
    } else if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        "wayland"
    } else if std::env::var_os("DISPLAY").is_some() {
        "x11"
    } else {
        "linux"
    }
}

/// Pure auto-selection resolver across the 3-tier Linux shortcut hierarchy:
/// XDG GlobalShortcuts Portal -> evdev (/dev/input) -> X11 -> Compositor CLI.
pub fn resolve_backend(
    mode: LinuxShortcutsMode,
    portal_ok: bool,
    evdev_ok: bool,
    has_wayland: bool,
    has_display: bool,
) -> LinuxShortcutBackend {
    match mode {
        LinuxShortcutsMode::Portal => LinuxShortcutBackend::Portal,
        LinuxShortcutsMode::Evdev => LinuxShortcutBackend::Evdev,
        LinuxShortcutsMode::CompositorCli => LinuxShortcutBackend::CompositorCli,
        LinuxShortcutsMode::Auto => {
            if portal_ok {
                LinuxShortcutBackend::Portal
            } else if evdev_ok {
                LinuxShortcutBackend::Evdev
            } else if has_display && !has_wayland {
                LinuxShortcutBackend::X11
            } else {
                LinuxShortcutBackend::CompositorCli
            }
        }
    }
}

/// Convert a Wispr Bro chord (`command+option+d`, `ctrl+option+space`) into
/// XDG GlobalShortcuts trigger syntax (`LOGO+ALT+d`, `CTRL+ALT+space`).
/// Returns `None` for `fn` or modifier-only chords that XDG portals do not bind.
pub fn chord_to_xdg_trigger(chord: &str) -> Option<String> {
    let mut has_super = false;
    let mut has_ctrl = false;
    let mut has_alt = false;
    let mut has_shift = false;
    let mut key: Option<String> = None;

    for raw in chord.split('+').map(str::trim).filter(|s| !s.is_empty()) {
        let bare = raw
            .to_ascii_lowercase()
            .trim_start_matches("left_")
            .trim_start_matches("right_")
            .trim_end_matches("_left")
            .trim_end_matches("_right")
            .to_string();
        match bare.as_str() {
            "fn" | "globe" | "dictation" | "voice" => return None,
            "command" | "cmd" | "super" | "meta" | "win" | "logo" => has_super = true,
            "ctrl" | "control" => has_ctrl = true,
            "option" | "opt" | "alt" => has_alt = true,
            "shift" => has_shift = true,
            other => {
                if key.is_some() {
                    return None;
                }
                key = xkb_key_name(other);
                key.as_ref()?;
            }
        }
    }

    let key_name = key?;
    let mut parts = Vec::new();
    if has_super {
        parts.push("LOGO");
    }
    if has_ctrl {
        parts.push("CTRL");
    }
    if has_alt {
        parts.push("ALT");
    }
    if has_shift {
        parts.push("SHIFT");
    }
    parts.push(&key_name);
    Some(parts.join("+"))
}

fn xkb_key_name(key: &str) -> Option<String> {
    let mapped = match key {
        "space" => "space",
        "return" | "enter" => "Return",
        "escape" | "esc" => "Escape",
        "tab" => "Tab",
        "backspace" => "BackSpace",
        "delete" | "del" => "Delete",
        "home" => "Home",
        "end" => "End",
        "pageup" | "page_up" => "Page_Up",
        "pagedown" | "page_down" => "Page_Down",
        "left" => "Left",
        "right" => "Right",
        "up" => "Up",
        "down" => "Down",
        "-" | "minus" => "minus",
        "=" | "equal" => "equal",
        "[" => "bracketleft",
        "]" => "bracketright",
        "\\" => "backslash",
        ";" => "semicolon",
        "'" => "apostrophe",
        "," => "comma",
        "." => "period",
        "/" => "slash",
        "`" => "grave",
        other
            if other.starts_with('f')
                && other[1..]
                    .parse::<u8>()
                    .is_ok_and(|n| (1..=24).contains(&n)) =>
        {
            return Some(format!("F{}", &other[1..]));
        }
        other if other.len() == 1 && other.chars().all(|c| c.is_ascii_alphanumeric()) => {
            return Some(other.to_ascii_lowercase());
        }
        _ => return None,
    };
    Some(mapped.to_owned())
}

/// Extract initial `(dictation_trigger, scratchpad_trigger)` from stored bindings.
pub fn extract_portal_triggers(
    hotkeys: &BTreeMap<String, Vec<HotkeyBinding>>,
) -> (Option<String>, Option<String>) {
    let dictation = hotkeys
        .get("dictate")
        .into_iter()
        .flatten()
        .chain(hotkeys.get("hands_free").into_iter().flatten())
        .find_map(|b| chord_to_xdg_trigger(&b.chord));
    let scratchpad = hotkeys
        .get("scratchpad.open")
        .into_iter()
        .flatten()
        .find_map(|b| chord_to_xdg_trigger(&b.chord));
    (dictation, scratchpad)
}

fn build_portal_shortcuts(dictation: Option<&str>, scratchpad: Option<&str>) -> Vec<NewShortcut> {
    vec![
        NewShortcut::new(PORTAL_DICTATION_ID, "Toggle or hold Wispr Bro dictation")
            .preferred_trigger(dictation),
        NewShortcut::new(PORTAL_SCRATCHPAD_ID, "Open or toggle Wispr Bro Scratchpad")
            .preferred_trigger(scratchpad),
    ]
}

fn convert_bound_shortcuts(
    resp: &ashpd::desktop::global_shortcuts::BindShortcuts,
) -> Vec<PortalBoundShortcut> {
    resp.shortcuts()
        .iter()
        .map(|s| PortalBoundShortcut {
            id: s.id().to_owned(),
            description: s.description().to_owned(),
            trigger_description: s.trigger_description().to_owned(),
        })
        .collect()
}

fn dispatch_portal_dictation<R: crate::fork::ForkRuntime>(app: &AppHandle<R>, is_pressed: bool) {
    debug!("linux portal: dictation_toggle pressed={is_pressed}");
    if crate::fork::shortcut::on_portal_dictation(is_pressed) {
        return;
    }
    let Some(coord) = app.try_state::<TranscriptionCoordinator>() else {
        warn!("linux portal: TranscriptionCoordinator not ready; dropped trigger");
        return;
    };
    let mode = R::handy_settings(app)
        .map(|s| s.0.shortcut_activation)
        .unwrap_or(ShortcutActivation::HoldOrToggle);
    coord.send_input(
        "transcribe",
        "portal:dictation_toggle",
        is_pressed,
        mode,
        Duration::from_millis(250),
    );
}

fn release_portal_dictation_press<R: crate::fork::ForkRuntime>(
    app: &AppHandle<R>,
    pressed: &mut bool,
) {
    if std::mem::replace(pressed, false) {
        dispatch_portal_dictation(app, false);
    }
}

fn dispatch_portal_scratchpad<R: crate::fork::ForkRuntime>(app: &AppHandle<R>) {
    debug!("linux portal: scratchpad_toggle activated");
    if !crate::fork::shortcut::registry().fire(crate::fork::scratchpad::OPEN_ACTION) {
        if let Err(err) = crate::fork::scratchpad::window::open_shortcut(app) {
            warn!("linux portal: scratchpad open failed: {err}");
        }
    }
}

fn stop_portal_session() {
    if let Some(tx) = portal_tx_lock().take() {
        let _ = tx.send(PortalCmd::Shutdown);
    }
    let mut s = state_lock();
    s.portal_healthy = false;
    s.portal_shortcuts.clear();
}

fn ensure_portal_desktop_entry(app_id: &str) {
    if app_id.is_empty() || app_id.contains('/') || app_id.contains("..") {
        return;
    }
    let filename = format!("{app_id}.desktop");
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share"))
        });

    let mut search_dirs = vec![
        std::path::PathBuf::from("/usr/share/applications"),
        std::path::PathBuf::from("/usr/local/share/applications"),
    ];
    if let Some(ref home_data) = data_home {
        search_dirs.insert(0, home_data.join("applications"));
    }
    if search_dirs.iter().any(|dir| dir.join(&filename).exists()) {
        return;
    }

    let Some(home_data) = data_home else {
        return;
    };
    let apps_dir = home_data.join("applications");
    if let Err(e) = std::fs::create_dir_all(&apps_dir) {
        debug!("linux portal: cannot create {}: {e}", apps_dir.display());
        return;
    }
    let exe = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "wispr-bro".into());
    let content = format!(
        "[Desktop Entry]\nType=Application\nName=Wispr Bro\nComment=Local, private speech-to-text dictation\nExec={}\nStartupWMClass=wispr-bro\nNoDisplay=true\n",
        quote_desktop_exec_arg(&exe)
    );
    let target = apps_dir.join(filename);
    if let Err(e) = std::fs::write(&target, content) {
        debug!("linux portal: cannot write {}: {e}", target.display());
    } else {
        info!(
            "linux portal: wrote desktop entry {} for host portal registration",
            target.display()
        );
    }
}

fn quote_desktop_exec_arg(arg: &str) -> String {
    let escaped = arg
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$")
        .replace('`', "\\`");
    format!("\"{escaped}\"")
}

fn start_portal_session<R: crate::fork::ForkRuntime>(
    app: AppHandle<R>,
    dictation: Option<String>,
    scratchpad: Option<String>,
) -> Result<Vec<PortalBoundShortcut>, String> {
    stop_portal_session();

    let (ready_tx, ready_rx) =
        std::sync::mpsc::sync_channel::<Result<Vec<PortalBoundShortcut>, String>>(1);
    let (cmd_tx, mut cmd_rx) = tokio_mpsc::unbounded_channel::<PortalCmd>();
    let (startup_cancel_tx, startup_cancel_rx) = oneshot::channel();
    let app_id = app.config().identifier.clone();
    ensure_portal_desktop_entry(&app_id);

    let thread_res = std::thread::Builder::new()
        .name("wb-xdg-portal-shortcuts".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(r) => r,
                Err(e) => {
                    let _ = ready_tx.send(Err(format!("failed to start tokio runtime: {e}")));
                    return;
                }
            };

            rt.block_on(async move {
                let mut startup_cancel_rx = startup_cancel_rx;
                if let Ok(parsed_id) = app_id.parse::<ashpd::AppID>() {
                    let registration = tokio::select! {
                        _ = &mut startup_cancel_rx => return,
                        result = tokio::time::timeout(
                            Duration::from_secs(2),
                            ashpd::register_host_app(parsed_id),
                        ) => result,
                    };
                    match registration {
                        Ok(Ok(())) => debug!("linux portal: registered host app {app_id}"),
                        Ok(Err(e)) => {
                            debug!("linux portal: register_host_app({app_id}) warning: {e}")
                        }
                        Err(_) => debug!("linux portal: register_host_app({app_id}) timed out"),
                    }
                }
                let gs_result = tokio::select! {
                    _ = &mut startup_cancel_rx => return,
                    result = tokio::time::timeout(
                        Duration::from_secs(3),
                        GlobalShortcuts::new(),
                    ) => result,
                };
                let gs = match gs_result {
                    Ok(Ok(g)) => g,
                    Ok(Err(e)) => {
                        let _ = ready_tx.send(Err(format!("GlobalShortcuts portal unavailable: {e}")));
                        return;
                    }
                    Err(_) => {
                        let _ = ready_tx.send(Err("GlobalShortcuts portal timed out".into()));
                        return;
                    }
                };

                let activated_result = tokio::select! {
                    _ = &mut startup_cancel_rx => return,
                    result = gs.receive_activated() => result,
                };
                let mut activated = match activated_result {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("GlobalShortcuts::receive_activated failed: {e}")));
                        return;
                    }
                };
                let deactivated_result = tokio::select! {
                    _ = &mut startup_cancel_rx => return,
                    result = gs.receive_deactivated() => result,
                };
                let mut deactivated = match deactivated_result {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("GlobalShortcuts::receive_deactivated failed: {e}")));
                        return;
                    }
                };
                let changed_result = tokio::select! {
                    _ = &mut startup_cancel_rx => return,
                    result = gs.receive_shortcuts_changed() => result,
                };
                let mut changed = changed_result.ok();

                let session_result = tokio::select! {
                    _ = &mut startup_cancel_rx => return,
                    result = tokio::time::timeout(
                        Duration::from_secs(3),
                        gs.create_session(CreateSessionOptions::default()),
                    ) => result,
                };
                let mut session: Option<Session<GlobalShortcuts>> = match session_result {
                    Ok(Ok(sess)) => Some(sess),
                    Ok(Err(e)) => {
                        let _ = ready_tx.send(Err(format!("GlobalShortcuts::create_session failed: {e}")));
                        return;
                    }
                    Err(_) => {
                        let _ = ready_tx.send(Err("GlobalShortcuts::create_session timed out".into()));
                        return;
                    }
                };

                let shortcuts =
                    build_portal_shortcuts(dictation.as_deref(), scratchpad.as_deref());
                let bind_res = if let Some(ref sess) = session {
                    let bind_result = tokio::select! {
                        _ = &mut startup_cancel_rx => {
                            if let Some(sess) = session.as_ref() {
                                let _ = sess.close().await;
                            }
                            return;
                        }
                        result = tokio::time::timeout(
                            Duration::from_secs(4),
                            gs.bind_shortcuts(
                                sess,
                                &shortcuts,
                                None,
                                BindShortcutsOptions::default(),
                            ),
                        ) => result,
                    };
                    match bind_result {
                        Ok(Ok(req)) => match req.response() {
                            Ok(resp) => {
                                let bound = convert_bound_shortcuts(&resp);
                                if bound
                                    .iter()
                                    .any(|shortcut| shortcut.id == PORTAL_DICTATION_ID)
                                {
                                    Ok(bound)
                                } else {
                                    Err("dictation shortcut was not confirmed by the portal".into())
                                }
                            }
                            Err(e) => Err(format!("GlobalShortcuts bind response failed: {e}")),
                        },
                        Ok(Err(e)) => Err(format!("GlobalShortcuts::bind_shortcuts failed: {e}")),
                        Err(_) => Err("GlobalShortcuts bind timed out before dictation was confirmed".into()),
                    }
                } else {
                    Err("no GlobalShortcuts session".into())
                };

                match bind_res {
                    Ok(bound) => {
                        if ready_tx.send(Ok(bound)).is_err() {
                            if let Some(sess) = session.take() {
                                let _ = sess.close().await;
                            }
                            return;
                        }
                    }
                    Err(e) => {
                        if let Some(sess) = session.take() {
                            let _ = sess.close().await;
                        }
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                }

                let mut portal_dictation_pressed = false;
                loop {
                    tokio::select! {
                        Some(ev) = activated.next() => {
                            match portal_signal_matches_session(
                                session.as_ref(),
                                ev.session_handle().as_str(),
                            ) {
                                Ok(true) => {}
                                Ok(false) => continue,
                                Err(err) => {
                                    warn!("linux portal: could not validate activated signal session: {err}");
                                    continue;
                                }
                            }
                            match ev.shortcut_id() {
                                PORTAL_DICTATION_ID => {
                                    portal_dictation_pressed = true;
                                    dispatch_portal_dictation(&app, true);
                                }
                                PORTAL_SCRATCHPAD_ID => dispatch_portal_scratchpad(&app),
                                other => debug!("linux portal: ignored unknown shortcut id {other}"),
                            }
                        }
                        Some(ev) = deactivated.next() => {
                            match portal_signal_matches_session(
                                session.as_ref(),
                                ev.session_handle().as_str(),
                            ) {
                                Ok(true) => {}
                                Ok(false) => continue,
                                Err(err) => {
                                    warn!("linux portal: could not validate deactivated signal session: {err}");
                                    continue;
                                }
                            }
                            if ev.shortcut_id() == PORTAL_DICTATION_ID {
                                portal_dictation_pressed = false;
                                dispatch_portal_dictation(&app, false);
                            }
                        }
                        Some(ev) = async {
                            match changed.as_mut() {
                                Some(stream) => stream.next().await,
                                None => std::future::pending().await,
                            }
                        } => {
                            match portal_signal_matches_session(
                                session.as_ref(),
                                ev.session_handle().as_str(),
                            ) {
                                Ok(true) => {}
                                Ok(false) => continue,
                                Err(err) => {
                                    warn!("linux portal: could not validate changed signal session: {err}");
                                    continue;
                                }
                            }
                            let updated: Vec<PortalBoundShortcut> = ev
                                .shortcuts()
                                .iter()
                                .map(|s| PortalBoundShortcut {
                                    id: s.id().to_owned(),
                                    description: s.description().to_owned(),
                                    trigger_description: s.trigger_description().to_owned(),
                                })
                                .collect();
                            let mut state = state_lock();
                            state.portal_healthy = updated
                                .iter()
                                .any(|shortcut| shortcut.id == PORTAL_DICTATION_ID);
                            state.portal_shortcuts = updated;
                        }
                        Some(cmd) = cmd_rx.recv() => {
                            match cmd {
                                PortalCmd::Shutdown => {
                                    release_portal_dictation_press(&app, &mut portal_dictation_pressed);
                                    if let Some(sess) = session.take() {
                                        let _ = sess.close().await;
                                    }
                                    break;
                                }
                                PortalCmd::Rebind { dictation, scratchpad, interactive, reply } => {
                                    if interactive && gs.version() >= 2 {
                                        if let Some(ref sess) = session {
                                            let configure = async {
                                                gs.configure_shortcuts(
                                                    sess,
                                                    None,
                                                    ConfigureShortcutsOptions::default(),
                                                )
                                                .await
                                                .map(|_| state_lock().portal_shortcuts.clone())
                                                .map_err(|e| format!("ConfigureShortcuts failed: {e}"))
                                            };
                                            match wait_for_portal_operation(configure, &mut cmd_rx).await {
                                                Some(res) => { let _ = reply.send(res); }
                                                None => {
                                                    let _ = reply.send(Err("portal shutdown cancelled shortcut configuration".into()));
                                                    release_portal_dictation_press(&app, &mut portal_dictation_pressed);
                                                    if let Some(sess) = session.take() {
                                                        let _ = sess.close().await;
                                                    }
                                                    break;
                                                }
                                            }
                                            continue;
                                        }
                                    }
                                    let (accepted_dictation, accepted_scratchpad) = {
                                        let state = state_lock();
                                        (
                                            state.last_dictation_trigger.clone(),
                                            state.last_scratchpad_trigger.clone(),
                                        )
                                    };
                                    let replacement = create_and_bind_portal_session(
                                        &gs,
                                        dictation.clone(),
                                        scratchpad.clone(),
                                        &mut cmd_rx,
                                    )
                                    .await;
                                    let replacement = match replacement {
                                        Some(result) => result,
                                        None => {
                                            let _ = reply.send(Err("portal shutdown cancelled shortcut binding".into()));
                                            release_portal_dictation_press(&app, &mut portal_dictation_pressed);
                                            if let Some(sess) = session.take() {
                                                let _ = sess.close().await;
                                            }
                                            break;
                                        }
                                    };

                                    match replacement {
                                        Ok((new_session, bound)) => {
                                            release_portal_dictation_press(&app, &mut portal_dictation_pressed);
                                            if let Some(old_session) = session.replace(new_session) {
                                                let _ = old_session.close().await;
                                            }
                                            let mut state = state_lock();
                                            state.portal_shortcuts = bound.clone();
                                            state.portal_healthy = true;
                                            state.last_dictation_trigger = dictation;
                                            state.last_scratchpad_trigger = scratchpad;
                                            state.error = None;
                                            let _ = reply.send(Ok(bound));
                                        }
                                        Err(failure) if session.is_some() => {
                                            let replacement_err = match failure {
                                                PortalBindFailure::Create(err)
                                                | PortalBindFailure::Bind(err) => err,
                                            };
                                            release_portal_dictation_press(&app, &mut portal_dictation_pressed);
                                            if let Some(old_session) = session.take() {
                                                let _ = old_session.close().await;
                                            }
                                            let retry = create_and_bind_portal_session(
                                                &gs,
                                                dictation.clone(),
                                                scratchpad.clone(),
                                                &mut cmd_rx,
                                            )
                                            .await;
                                            let retry = match retry {
                                                Some(result) => result,
                                                None => {
                                                    let _ = reply.send(Err("portal shutdown cancelled shortcut binding".into()));
                                                    break;
                                                }
                                            };
                                            match retry {
                                                Ok((new_session, bound)) => {
                                                    session = Some(new_session);
                                                    let mut state = state_lock();
                                                    state.portal_shortcuts = bound.clone();
                                                    state.portal_healthy = true;
                                                    state.last_dictation_trigger = dictation;
                                                    state.last_scratchpad_trigger = scratchpad;
                                                    state.error = None;
                                                    let _ = reply.send(Ok(bound));
                                                }
                                                Err(retry_failure) => {
                                                    let restore = create_and_bind_portal_session(
                                                        &gs,
                                                        accepted_dictation,
                                                        accepted_scratchpad,
                                                        &mut cmd_rx,
                                                    )
                                                    .await;
                                                    match restore {
                                                        Some(Ok((restored_session, bound))) => {
                                                            session = Some(restored_session);
                                                            let mut state = state_lock();
                                                            state.portal_shortcuts = bound;
                                                            state.portal_healthy = true;
                                                            state.error = Some(replacement_err.clone());
                                                            let _ = reply.send(Err(replacement_err));
                                                        }
                                                        Some(Err(restore_failure)) => {
                                                            let restore_err = match restore_failure {
                                                                PortalBindFailure::Create(err)
                                                                | PortalBindFailure::Bind(err) => err,
                                                            };
                                                            let error = format!(
                                                                "{replacement_err}; retry failed: {}; restoring previous shortcuts failed: {restore_err}",
                                                                match retry_failure {
                                                                    PortalBindFailure::Create(err)
                                                                    | PortalBindFailure::Bind(err) => err,
                                                                }
                                                            );
                                                            let mut state = state_lock();
                                                            state.portal_healthy = false;
                                                            state.portal_shortcuts.clear();
                                                            state.error = Some(error.clone());
                                                            let _ = reply.send(Err(error));
                                                        }
                                                        None => {
                                                            let _ = reply.send(Err("portal shutdown cancelled shortcut restoration".into()));
                                                            break;
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        Err(PortalBindFailure::Create(err))
                                        | Err(PortalBindFailure::Bind(err)) => {
                                            let _ = reply.send(Err(err));
                                        }
                                    }
                                }
                            }
                        }
                        else => break,
                    }
                }
                release_portal_dictation_press(&app, &mut portal_dictation_pressed);
                debug!("linux portal: GlobalShortcuts session loop exited");
            });
        });

    if let Err(e) = thread_res {
        return Err(format!("cannot spawn portal shortcut thread: {e}"));
    }

    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(bound)) => {
            *portal_tx_lock() = Some(cmd_tx);
            let mut s = state_lock();
            s.portal_available = true;
            s.portal_healthy = true;
            s.portal_shortcuts = bound.clone();
            s.error = None;
            info!(
                "linux portal: GlobalShortcuts ready ({} shortcut(s) bound)",
                bound.len()
            );
            Ok(bound)
        }
        Ok(Err(e)) => {
            let mut s = state_lock();
            s.portal_available = false;
            s.portal_healthy = false;
            Err(e)
        }
        Err(_) => {
            let _ = startup_cancel_tx.send(());
            let _ = cmd_tx.send(PortalCmd::Shutdown);
            let mut s = state_lock();
            s.portal_available = false;
            s.portal_healthy = false;
            Err("GlobalShortcuts startup timed out".into())
        }
    }
}

/// Initialize the 3-tier Linux shortcut backend according to `shortcuts_mode`.
/// Returns `Ok(true)` if handled by Portal or CompositorCli (no handy-keys tap needed),
/// `Ok(false)` if `Evdev`/`X11` should start `listener::start`, or `Err(msg)` if a
/// forced `Portal` backend failed.
pub fn init_shortcuts<R: crate::fork::ForkRuntime>(
    app: &AppHandle<R>,
    mode: LinuxShortcutsMode,
    hotkeys: &BTreeMap<String, Vec<HotkeyBinding>>,
) -> Result<LinuxShortcutBackend, String> {
    let (dictation, scratchpad) = extract_portal_triggers(hotkeys);
    let evdev_ok = can_read_dev_input();
    let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let has_display = std::env::var_os("DISPLAY").is_some();

    {
        let mut s = state_lock();
        s.mode = mode;
        s.last_dictation_trigger = dictation.clone();
        s.last_scratchpad_trigger = scratchpad.clone();
    }

    match mode {
        LinuxShortcutsMode::CompositorCli => {
            stop_portal_session();
            let mut s = state_lock();
            s.active_backend = LinuxShortcutBackend::CompositorCli;
            s.error = None;
            info!("linux shortcuts: using compositor_cli mode (health banner silenced)");
            Ok(LinuxShortcutBackend::CompositorCli)
        }
        LinuxShortcutsMode::Portal => {
            match start_portal_session(app.clone(), dictation, scratchpad) {
                Ok(_) => {
                    state_lock().active_backend = LinuxShortcutBackend::Portal;
                    Ok(LinuxShortcutBackend::Portal)
                }
                Err(err) => {
                    let mut s = state_lock();
                    s.active_backend = LinuxShortcutBackend::Portal;
                    s.error = Some(err.clone());
                    Err(err)
                }
            }
        }
        LinuxShortcutsMode::Evdev => {
            stop_portal_session();
            let mut s = state_lock();
            s.active_backend = LinuxShortcutBackend::Evdev;
            s.error = None;
            Ok(LinuxShortcutBackend::Evdev)
        }
        LinuxShortcutsMode::Auto => {
            let portal_result =
                if has_wayland || std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
                    start_portal_session(app.clone(), dictation, scratchpad)
                } else {
                    Err("no desktop D-Bus session".into())
                };
            let portal_ok = portal_result.is_ok();
            let resolved = resolve_backend(mode, portal_ok, evdev_ok, has_wayland, has_display);
            if resolved != LinuxShortcutBackend::Portal {
                stop_portal_session();
            }
            let mut s = state_lock();
            s.active_backend = resolved;
            s.portal_available = portal_ok;
            if resolved == LinuxShortcutBackend::CompositorCli {
                s.error = None;
                info!(
                    "linux shortcuts: auto-selected compositor_cli (portal unavailable: {}, /dev/input readable: {})",
                    portal_result.err().unwrap_or_default(),
                    evdev_ok
                );
            } else {
                info!("linux shortcuts: auto-selected {resolved:?}");
            }
            Ok(resolved)
        }
    }
}

/// Probe shortcut health on Linux for `fork::shortcut::health`.
pub fn probe_shortcut_health() -> Option<bool> {
    let s = state_lock();
    match s.active_backend {
        LinuxShortcutBackend::Portal => Some(s.portal_healthy),
        LinuxShortcutBackend::CompositorCli => Some(true),
        LinuxShortcutBackend::Evdev => Some(can_read_dev_input() && s.evdev_healthy),
        LinuxShortcutBackend::X11 => Some(std::env::var_os("DISPLAY").is_some() && s.evdev_healthy),
    }
}

/// Refresh portal triggers when `hotkeys` settings change.
pub fn sync_portal_hotkeys<R: tauri::Runtime>(app: &AppHandle<R>) {
    let Ok(settings) = app
        .try_state::<ForkSettingsHandle>()
        .ok_or(())
        .and_then(|h| h.get(app).map_err(|_| ()))
    else {
        return;
    };
    let (dictation, scratchpad) = extract_portal_triggers(&settings.hotkeys);
    if active_backend() != LinuxShortcutBackend::Portal {
        return;
    }
    let tx = portal_tx_lock().clone();
    if let Some(tx) = tx {
        let (reply_tx, reply_rx) = oneshot::channel();
        if tx
            .send(PortalCmd::Rebind {
                dictation,
                scratchpad,
                interactive: false,
                reply: reply_tx,
            })
            .is_ok()
        {
            if let Ok(Err(e)) = reply_rx.blocking_recv() {
                warn!("linux portal: sync rebind failed: {e}");
            }
        }
    }
}

/// Rebind Linux portal shortcuts after `Capture.tsx` / `DictationKey.tsx` picks a chord.
pub fn rebind_shortcuts<R: crate::fork::ForkRuntime>(
    app: &AppHandle<R>,
    action: &str,
    chord: &str,
    interactive: bool,
) -> Result<LinuxShortcutsStatus, String> {
    let xdg = chord_to_xdg_trigger(chord);
    let (mut dictation, mut scratchpad) = {
        let s = state_lock();
        (
            s.last_dictation_trigger.clone(),
            s.last_scratchpad_trigger.clone(),
        )
    };
    match action {
        "scratchpad.open" if xdg.is_some() => scratchpad = xdg,
        "dictate" | "hands_free" if xdg.is_some() => dictation = xdg,
        _ => {}
    }

    if active_backend() == LinuxShortcutBackend::Portal {
        let tx = portal_tx_lock().clone();
        if let Some(tx) = tx {
            let (reply_tx, reply_rx) = oneshot::channel();
            tx.send(PortalCmd::Rebind {
                dictation,
                scratchpad,
                interactive,
                reply: reply_tx,
            })
            .map_err(|_| "portal shortcut thread stopped".to_string())?;
            match reply_rx.blocking_recv() {
                Ok(Ok(_bound)) => {
                    let mut s = state_lock();
                    s.portal_healthy = s
                        .portal_shortcuts
                        .iter()
                        .any(|shortcut| shortcut.id == PORTAL_DICTATION_ID);
                    s.error = None;
                }
                Ok(Err(e)) => {
                    warn!("linux portal: rebind failed: {e}");
                    state_lock().error = Some(e.clone());
                    return Err(e);
                }
                Err(_) => return Err("portal rebind response dropped".into()),
            }
        } else {
            start_portal_session(app.clone(), dictation.clone(), scratchpad.clone())?;
            let mut state = state_lock();
            state.last_dictation_trigger = dictation;
            state.last_scratchpad_trigger = scratchpad;
        }
    }

    Ok(shortcuts_status(app))
}

/// Return full Linux shortcut backend status snapshot for settings & capture UI.
pub fn shortcuts_status<R: crate::fork::ForkRuntime>(app: &AppHandle<R>) -> LinuxShortcutsStatus {
    let mode = app
        .try_state::<ForkSettingsHandle>()
        .and_then(|h| h.get(app).ok())
        .map(|s| s.shortcuts_mode)
        .unwrap_or(LinuxShortcutsMode::Auto);
    let s = state_lock().clone();
    LinuxShortcutsStatus {
        mode,
        active_backend: s.active_backend,
        portal_available: s.portal_available,
        evdev_readable: can_read_dev_input(),
        x11_available: std::env::var_os("DISPLAY").is_some()
            && std::env::var_os("WAYLAND_DISPLAY").is_none(),
        compositor: detect_compositor().into(),
        portal_shortcuts: s.portal_shortcuts,
        error: s.error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hyprland_activewindow_json() {
        let sample = r#"{
            "address": "0x55a1",
            "class": "Alacritty",
            "initialClass": "Alacritty",
            "title": "cid@omarchy:~/workspace",
            "initialTitle": "Alacritty"
        }"#;
        let app = parse_hyprland_activewindow(sample).expect("parsed hyprland");
        assert_eq!(app.bundle_id.as_deref(), Some("Alacritty"));
        assert_eq!(app.name.as_deref(), Some("cid@omarchy:~/workspace"));
    }

    #[test]
    fn parses_empty_hyprland_activewindow_as_none() {
        assert_eq!(parse_hyprland_activewindow("{}"), None);
    }

    #[test]
    fn parses_sway_tree_focused_node() {
        let sample = r#"{
            "id": 1,
            "focused": false,
            "nodes": [
                {
                    "id": 2,
                    "focused": true,
                    "app_id": "foot",
                    "name": "bash"
                }
            ],
            "floating_nodes": []
        }"#;
        let app = parse_sway_tree(sample).expect("parsed sway");
        assert_eq!(app.bundle_id.as_deref(), Some("foot"));
        assert_eq!(app.name.as_deref(), Some("bash"));
    }

    #[test]
    fn parses_xprop_outputs() {
        let root = "_NET_ACTIVE_WINDOW(WINDOW): window id # 0x3a00007\n";
        assert_eq!(
            parse_xprop_active_window_id(root).as_deref(),
            Some("0x3a00007")
        );
        assert_eq!(
            parse_xprop_active_window_id("_NET_ACTIVE_WINDOW(WINDOW): window id # 0x0\n"),
            None
        );

        let props = r#"
WM_CLASS(STRING) = "kitty", "kitty"
_NET_WM_NAME(UTF8_STRING) = "nvim main.rs"
WM_NAME(STRING) = "fallback"
"#;
        let app = parse_xprop_window_props(props).expect("parsed xprop");
        assert_eq!(app.bundle_id.as_deref(), Some("kitty"));
        assert_eq!(app.name.as_deref(), Some("nvim main.rs"));
    }

    #[test]
    fn identifies_terminals_and_reverse_dns_app_ids() {
        assert!(is_terminal_class("Alacritty"));
        assert!(is_terminal_class("com.mitchellh.ghostty"));
        assert!(is_terminal_class("org.wezfurlong.wezterm"));
        assert!(is_terminal_class("footclient"));
        assert!(!is_terminal_class("firefox"));
        assert!(!is_terminal_class("code"));
        assert!(!is_terminal_class(""));
    }

    #[test]
    fn converts_chords_to_xdg_global_shortcuts_syntax() {
        assert_eq!(
            chord_to_xdg_trigger("command+option+d").as_deref(),
            Some("LOGO+ALT+d")
        );
        assert_eq!(
            chord_to_xdg_trigger("option+command+d").as_deref(),
            Some("LOGO+ALT+d")
        );
        assert_eq!(
            chord_to_xdg_trigger("ctrl+option+space").as_deref(),
            Some("CTRL+ALT+space")
        );
        assert_eq!(
            chord_to_xdg_trigger("ctrl+shift+f12").as_deref(),
            Some("CTRL+SHIFT+F12")
        );
        assert_eq!(chord_to_xdg_trigger("ctrl+option"), None);
        assert_eq!(chord_to_xdg_trigger("fn"), None);
    }

    #[test]
    fn auto_resolves_3_tier_shortcut_backend_priority() {
        use LinuxShortcutsMode as M;
        assert_eq!(
            resolve_backend(M::Auto, true, true, true, false),
            LinuxShortcutBackend::Portal
        );
        assert_eq!(
            resolve_backend(M::Auto, false, true, true, false),
            LinuxShortcutBackend::Evdev
        );
        assert_eq!(
            resolve_backend(M::Auto, false, false, false, true),
            LinuxShortcutBackend::X11
        );
        assert_eq!(
            resolve_backend(M::Auto, false, false, true, true),
            LinuxShortcutBackend::CompositorCli
        );
        assert_eq!(
            resolve_backend(M::CompositorCli, true, true, true, true),
            LinuxShortcutBackend::CompositorCli
        );
        assert_eq!(
            resolve_backend(M::Evdev, true, false, true, false),
            LinuxShortcutBackend::Evdev
        );
    }

    #[test]
    fn extracts_portal_triggers_from_bindings_map() {
        let mut map = BTreeMap::new();
        map.insert(
            "dictate".into(),
            vec![HotkeyBinding {
                chord: "ctrl+option".into(),
                activation: crate::fork::settings::HotkeyActivation::Hold,
            }],
        );
        map.insert(
            "hands_free".into(),
            vec![HotkeyBinding {
                chord: "ctrl+option+space".into(),
                activation: crate::fork::settings::HotkeyActivation::Press,
            }],
        );
        map.insert(
            "scratchpad.open".into(),
            vec![HotkeyBinding {
                chord: "command+option+s".into(),
                activation: crate::fork::settings::HotkeyActivation::Press,
            }],
        );
        assert_eq!(
            extract_portal_triggers(&map),
            (Some("CTRL+ALT+space".into()), Some("LOGO+ALT+s".into()))
        );
    }

    #[test]
    fn quotes_desktop_exec_arguments_with_special_characters() {
        assert_eq!(
            quote_desktop_exec_arg("/opt/Wispr Bro/bin/wispr-bro"),
            "\"/opt/Wispr Bro/bin/wispr-bro\""
        );
        assert_eq!(
            quote_desktop_exec_arg("/opt/a\"b\\c$`d"),
            "\"/opt/a\\\"b\\\\c\\$\\`d\""
        );
    }
}
