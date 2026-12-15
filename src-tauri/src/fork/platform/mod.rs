// SPDX-License-Identifier: GPL-3.0-or-later
//! Clean platform abstraction layer for OS-specific integrations.
//!
//! Keeps macOS paths isolated and gives Linux (Wayland/Hyprland/Sway/X11)
//! first-class support without scattering `#[cfg]` branches through feature code.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::fork::context::frontmost::FrontApp;
use crate::fork::settings::LinuxShortcutsMode;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;

/// Resolved runtime backend driving global shortcuts on Linux.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum LinuxShortcutBackend {
    /// XDG Desktop Portal `org.freedesktop.portal.GlobalShortcuts`.
    Portal,
    /// Direct `/dev/input` evdev tap via `handy-keys`.
    Evdev,
    /// X11 global hotkey tap via `handy-keys`.
    X11,
    /// User-configured compositor CLI binds (`wispr-bro --toggle-transcription`).
    #[default]
    CompositorCli,
}

/// One shortcut registered in the XDG GlobalShortcuts portal session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PortalBoundShortcut {
    pub id: String,
    pub description: String,
    pub trigger_description: String,
}

/// Diagnostic snapshot for Linux global shortcuts UI and health reporting.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LinuxShortcutsStatus {
    pub mode: LinuxShortcutsMode,
    pub active_backend: LinuxShortcutBackend,
    pub portal_available: bool,
    pub evdev_readable: bool,
    pub x11_available: bool,
    pub compositor: String,
    pub portal_shortcuts: Vec<PortalBoundShortcut>,
    pub error: Option<String>,
}

/// Return the currently focused application window when the platform exposes it.
pub fn frontmost_app() -> Option<FrontApp> {
    #[cfg(target_os = "macos")]
    {
        macos::frontmost_app()
    }
    #[cfg(target_os = "linux")]
    {
        linux::frontmost_app()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

/// Paste `text` into the currently focused application using platform-aware handling.
pub fn paste_text(app: &tauri::AppHandle, text: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        macos::paste_text(app, text)
    }
    #[cfg(target_os = "linux")]
    {
        linux::paste_text(app, text)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        crate::utils::paste(text, app.clone())
    }
}

/// Whether the floating recording overlay is supported in the current session.
pub fn overlay_supported() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::overlay_supported()
    }
    #[cfg(target_os = "linux")]
    {
        linux::overlay_supported()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        true
    }
}

/// Describes the active global-shortcut mechanism for diagnostics and UI hints.
pub fn shortcuts_mode() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        macos::shortcuts_mode()
    }
    #[cfg(target_os = "linux")]
    {
        linux::shortcuts_mode()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        "default"
    }
}

/// Current Linux shortcut backend snapshot (returns a stub on non-Linux hosts).
pub fn linux_shortcuts_status<R: crate::fork::ForkRuntime>(
    app: &tauri::AppHandle<R>,
) -> LinuxShortcutsStatus {
    #[cfg(target_os = "linux")]
    {
        linux::shortcuts_status(app)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        LinuxShortcutsStatus {
            mode: LinuxShortcutsMode::Auto,
            active_backend: LinuxShortcutBackend::CompositorCli,
            portal_available: false,
            evdev_readable: false,
            x11_available: false,
            compositor: "non-linux".into(),
            portal_shortcuts: Vec::new(),
            error: None,
        }
    }
}

/// Rebind Linux portal shortcuts after the user picks a chord or clicks configure.
pub fn rebind_linux_shortcuts<R: crate::fork::ForkRuntime>(
    app: &tauri::AppHandle<R>,
    action: &str,
    chord: &str,
    interactive: bool,
) -> Result<LinuxShortcutsStatus, String> {
    #[cfg(target_os = "linux")]
    {
        linux::rebind_shortcuts(app, action, chord, interactive)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (action, chord, interactive);
        Ok(linux_shortcuts_status(app))
    }
}
