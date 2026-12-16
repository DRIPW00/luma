//! Browser extension support for page WebViews.
//!
//! - [`events`]: app-loop handling of extension operations (list, install, toggle, remove).
//! - [`api`]: the `lumen://localhost/api/extensions*` endpoints used by `extensions.html`.
//! - `popup`: the toolbar extensions menu and popup window.
//! - `registry`: per-profile record of installed extensions and their folders.
//! - `store`: Edge Add-ons / Chrome Web Store ID parsing, CRX download and launch pages.
//! - `crx`: unpacking CRX / ZIP archives into an unpacked extension folder.
//!
//! WebView2 extensions belong to a browser profile, so all state and every event
//! carry the ID of the Lumen profile that asked.

pub(super) mod api;
mod crx;
pub(super) mod events;
pub(super) mod popup;
mod registry;
mod store;

use crate::platform::ExtensionInfo;
use crate::profiles::ProfileManager;
use registry::{Prepared, Record};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// How many finished operations the page can still ask about.
const MAX_REMEMBERED_OPS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum OpState {
    Pending,
    Ok,
    Error,
}

/// Progress of one install / toggle / remove request.
#[derive(Debug, Clone, Serialize)]
struct OpStatus {
    id: u64,
    state: OpState,
    error: Option<String>,
}

/// Last known extension list and recent operations of one profile.
#[derive(Default)]
struct ProfileExtensions {
    items: Vec<ExtensionInfo>,
    /// Why the last list refresh failed. Operation failures are kept in `ops`.
    list_error: Option<String>,
    ops: VecDeque<OpStatus>,
    /// Target of each running operation, so that it is not started twice.
    in_flight: HashMap<String, u64>,
}

impl ProfileExtensions {
    /// Records a new pending operation on `target` and returns its ID.
    /// If one is already running for that target, returns its ID as the error.
    fn begin_op(&mut self, target: &str) -> Result<u64, u64> {
        static NEXT_OP_ID: AtomicU64 = AtomicU64::new(1);
        if let Some(&running) = self.in_flight.get(target) {
            return Err(running);
        }
        let id = NEXT_OP_ID.fetch_add(1, Ordering::Relaxed);
        if self.ops.len() >= MAX_REMEMBERED_OPS {
            self.ops.pop_front();
        }
        self.ops.push_back(OpStatus {
            id,
            state: OpState::Pending,
            error: None,
        });
        self.in_flight.insert(target.to_string(), id);
        Ok(id)
    }

    fn finish_op(&mut self, id: u64, result: Result<(), String>) {
        self.in_flight.retain(|_, running| *running != id);
        if let Some(op) = self.ops.iter_mut().find(|op| op.id == id) {
            op.state = if result.is_ok() {
                OpState::Ok
            } else {
                OpState::Error
            };
            op.error = result.err();
        }
    }
}

/// Extension state of every profile, shown by `lumen://extensions`.
#[derive(Default)]
pub(super) struct ExtensionCacheState {
    profiles: HashMap<String, ProfileExtensions>,
}

impl ExtensionCacheState {
    fn profile(&mut self, profile_id: &str) -> &mut ProfileExtensions {
        self.profiles.entry(profile_id.to_string()).or_default()
    }
}

/// The folder holding a profile's data.
fn profile_dir(profiles: &Mutex<ProfileManager>, profile_id: &str) -> Option<PathBuf> {
    let root = crate::app::app_data_root();
    profiles
        .lock()
        .ok()?
        .get(profile_id)
        .map(|profile| profile.storage_dir(&root))
}

/// Extension operations routed through the app event loop.
#[derive(Debug)]
pub(super) enum ExtensionEvent {
    /// Re-read a profile's extension list.
    Sync { profile_id: String },
    /// The toolbar Extensions button was pressed.
    MenuRequested { profile_id: String },
    /// The extension list for the toolbar menu has been read.
    MenuReady {
        profile_id: String,
        result: Result<Vec<ExtensionInfo>, String>,
    },
    /// The menu has closed, so the popup can take focus.
    ArmPopup,
    /// The toolbar popup lost focus or asked to close.
    ClosePopup,
    /// The "Install in Lumen" button was used on a store page.
    StorePageInstall { profile_id: String, url: String },
    /// Load a prepared extension folder.
    Install {
        op_id: u64,
        profile_id: String,
        prepared: Prepared,
    },
    /// WebView2 loaded an extension; record it and drop what it replaces.
    Installed {
        op_id: u64,
        profile_id: String,
        record: Record,
    },
    /// Enable or disable an installed extension.
    Toggle {
        op_id: u64,
        profile_id: String,
        id: String,
        enabled: bool,
    },
    /// Remove an installed extension.
    Remove {
        op_id: u64,
        profile_id: String,
        id: String,
    },
    /// WebView2 removed an extension; forget it and delete its files.
    Removed {
        op_id: u64,
        profile_id: String,
        id: String,
    },
    /// Result of a [`ExtensionEvent::Sync`].
    Updated {
        profile_id: String,
        result: Result<Vec<ExtensionInfo>, String>,
    },
    /// Final result of an install, toggle or remove.
    OpDone {
        op_id: u64,
        profile_id: String,
        result: Result<(), String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_results_are_kept_per_operation() {
        let mut state = ProfileExtensions::default();
        let failed = state.begin_op("a").unwrap();
        let succeeded = state.begin_op("b").unwrap();
        state.finish_op(failed, Err("bad folder".to_string()));
        state.finish_op(succeeded, Ok(()));

        assert_eq!(state.ops[0].state, OpState::Error);
        assert_eq!(state.ops[0].error.as_deref(), Some("bad folder"));
        assert_eq!(state.ops[1].state, OpState::Ok);
    }

    #[test]
    fn a_target_cannot_be_started_twice_until_it_finishes() {
        let mut cache = ExtensionCacheState::default();
        let first = cache.profile("work").begin_op("a").unwrap();
        assert_eq!(cache.profile("work").begin_op("a"), Err(first));
        assert!(cache.profile("home").begin_op("a").is_ok());
        cache.profile("work").finish_op(first, Ok(()));
        assert!(cache.profile("work").begin_op("a").is_ok());
    }

    #[test]
    fn only_recent_operations_are_remembered() {
        let mut state = ProfileExtensions::default();
        for i in 0..(MAX_REMEMBERED_OPS + 5) {
            state.begin_op(&i.to_string()).unwrap();
        }
        assert_eq!(state.ops.len(), MAX_REMEMBERED_OPS);
    }
}
