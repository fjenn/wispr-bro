// SPDX-License-Identifier: GPL-3.0-or-later
//! macOS platform adapters delegating to existing fork macOS implementations.

use crate::fork::context::frontmost::FrontApp;

/// Return the frontmost macOS application via NSWorkspace.
pub fn frontmost_app() -> Option<FrontApp> {
    crate::fork::context::frontmost::frontmost()
}

/// Paste via Handy's default clipboard pipeline on macOS.
pub fn paste_text(app: &tauri::AppHandle, text: String) -> Result<(), String> {
    crate::utils::paste(text, app.clone())
}

/// Floating NSPanel overlay is always supported on macOS.
pub fn overlay_supported() -> bool {
    true
}

/// macOS uses native CGEventTap / NSEvent shortcut capture.
pub fn shortcuts_mode() -> &'static str {
    "cgeventtap"
}
