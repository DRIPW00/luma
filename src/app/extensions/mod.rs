//! Browser extension support for page WebViews.
//!
//! - [`events`]: app-loop handling of extension operations (list, install, toggle, remove).
//! - [`api`]: the `lumen://localhost/api/extensions*` endpoints used by `extensions.html`.
//! - `store`: Edge Add-ons / Chrome Web Store ID parsing, CRX download and launch URLs.
//! - `crx`: unpacking CRX / ZIP archives into an unpacked extension folder.

pub(super) mod api;
mod crx;
pub(super) mod events;
mod store;

use crate::platform::ExtensionInfo;
use serde::Serialize;
use std::collections::VecDeque;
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

/// Last known extension list and recent operations, shown by `lumen://extensions`.
#[derive(Default)]
pub(super) struct ExtensionCacheState {
    items: Vec<ExtensionInfo>,
    /// Why the last list refresh failed. Operation failures are kept in `ops`.
    list_error: Option<String>,
    ops: VecDeque<OpStatus>,
}

impl ExtensionCacheState {
    /// Records a new pending operation and returns its ID.
    fn begin_op(&mut self) -> u64 {
        static NEXT_OP_ID: AtomicU64 = AtomicU64::new(1);
        let id = NEXT_OP_ID.fetch_add(1, Ordering::Relaxed);
        if self.ops.len() >= MAX_REMEMBERED_OPS {
            self.ops.pop_front();
        }
        self.ops.push_back(OpStatus {
            id,
            state: OpState::Pending,
            error: None,
        });
        id
    }

    fn finish_op(&mut self, id: u64, result: Result<(), String>) {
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

/// Extension operations routed through the app event loop.
#[derive(Debug)]
pub(super) enum ExtensionEvent {
    /// Re-read the extension list from the active tab's WebView2 profile.
    Sync,
    /// Load an unpacked extension folder into the active profile.
    Install { op_id: u64, path: String },
    /// Enable or disable an installed extension.
    Toggle {
        op_id: u64,
        id: String,
        enabled: bool,
    },
    /// Remove an installed extension from the active profile.
    Remove { op_id: u64, id: String },
    /// Result of a [`ExtensionEvent::Sync`].
    Updated(Result<Vec<ExtensionInfo>, String>),
    /// Result of an install, toggle or remove.
    OpDone {
        op_id: u64,
        result: Result<(), String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_results_are_kept_per_operation() {
        let mut state = ExtensionCacheState::default();
        let failed = state.begin_op();
        let succeeded = state.begin_op();
        state.finish_op(failed, Err("bad folder".to_string()));
        state.finish_op(succeeded, Ok(()));

        assert_eq!(state.ops[0].state, OpState::Error);
        assert_eq!(state.ops[0].error.as_deref(), Some("bad folder"));
        assert_eq!(state.ops[1].state, OpState::Ok);
    }

    #[test]
    fn only_recent_operations_are_remembered() {
        let mut state = ExtensionCacheState::default();
        for _ in 0..(MAX_REMEMBERED_OPS + 5) {
            state.begin_op();
        }
        assert_eq!(state.ops.len(), MAX_REMEMBERED_OPS);
    }
}
