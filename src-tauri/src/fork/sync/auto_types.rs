// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared data types for automatic sync (`fork::sync::auto`).
//!
//! Kept platform-independent so Tauri command bindings (`specta::Type`) and
//! non-macOS/iOS builds compile without the mDNS/Bonjour engine.

use serde::{Deserialize, Serialize};
use specta::Type;

/// Which side of the pair this device is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SyncRole {
    /// Listens and shows the pairing code.
    Mac,
    /// Looks for Macs and connects.
    Phone,
}

/// A Mac found on the network.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct FoundDevice {
    /// What to pass to `fork_sync_pair`.
    pub service: String,
    pub name: String,
    /// Already paired with this device.
    pub paired: bool,
}

/// A paired device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PairedDevice {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub paired_at: i64,
    pub last_sync_at: Option<i64>,
    /// A session with it is up right now.
    pub connected: bool,
    /// It is on the network (the phone sees the Mac).
    pub found: bool,
    /// Its app speaks another version of sync: one of the two needs an
    /// update before they sync again.
    pub needs_update: bool,
    /// Its app syncs everything but Scratchpad notes (protocol minor 0):
    /// "Update Wispr Bro on your … to sync notes".
    pub notes_need_update: bool,
}

/// Where a pairing stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum SyncPairing {
    /// Phone: reaching the Mac.
    Connecting { device_name: String },
    /// Phone: the Mac shows a code; the user types it here.
    EnterCode { device_name: String },
    /// Phone: the code is being checked.
    Checking { device_name: String },
    /// Mac: show `code` to the phone's user.
    ShowCode { device_name: String, code: String },
    /// It did not work: `wrong_code`, `no_code`, `busy`, `unreachable`
    /// (never connected), `denied` (no local network access on this
    /// device), `dropped` (the connection broke midway), `update_this`
    /// (this app is the older one), `update_mac` / `update_phone` (the
    /// other one is), `version` (one of the two, not known which),
    /// `failed`.
    Failed {
        device_name: String,
        problem: String,
    },
}

/// Everything the Sync pages show about automatic sync.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AutoStatus {
    pub role: SyncRole,
    pub device_name: String,
    /// Automatic sync is on.
    pub enabled: bool,
    pub devices: Vec<PairedDevice>,
    /// Phone: Macs on the network, while searching.
    pub found: Vec<FoundDevice>,
    pub searching: bool,
    pub pairing: Option<SyncPairing>,
    /// The system refused local network access.
    pub network_denied: bool,
}
