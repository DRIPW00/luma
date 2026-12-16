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

/// Last known extension list of the active profile, shown by `lumen://extensions`.
#[derive(Default)]
pub(super) struct ExtensionCacheState {
    items: Vec<ExtensionInfo>,
    last_error: Option<String>,
}

/// Extension operations routed through the app event loop.
#[derive(Debug)]
pub(super) enum ExtensionEvent {
    /// Re-read the extension list from the active tab's WebView2 profile.
    Sync,
    /// Load an unpacked extension folder into the active profile.
    Install { path: String },
    /// Enable or disable an installed extension.
    Toggle { id: String, enabled: bool },
    /// Remove an installed extension from the active profile.
    Remove { id: String },
    /// Result of a [`ExtensionEvent::Sync`].
    Updated(Result<Vec<ExtensionInfo>, String>),
    /// Result of an install, toggle or remove.
    OpDone(Result<(), String>),
}
