use crate::adblock::AdblockService;
use crate::downloads::{DownloadId, DownloadItem, DownloadStatus};
use crate::storage::StorageService;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use tao::window::{Theme, Window};
use wry::WebView;

/// Script that adapts the Edge Add-ons and Chrome Web Store pages to Lumen.
/// It has to be given to the WebView builder, so that it is in place before the
/// first page loads.
#[cfg(target_os = "windows")]
pub const STORE_HELPER_JS: &str = include_str!("windows/edge_addons_compat.js");

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

/// Accessibility preferences that affect UI animations and translucency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemAccessibility {
    pub reduce_motion: bool,
    pub reduce_transparency: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionInfo {
    pub id: String,
    pub name: String,
    pub enabled: bool,
}

/// Global keyboard shortcuts intercepted from WebViews and dispatched to the app loop.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserShortcut {
    FocusAddressBar,
    Reload,
    Back,
    Forward,
    NewTab,
    CloseTab,
    ReopenClosedTab,
    PrivateWindow,
    FindInPage,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Print,
    OpenSettings,
    OpenHistory,
    OpenDownloads,
    ToggleProfileWheel,
    NextTab,
    PrevTab,
    SelectTab(usize),
    ToggleFrameOverlay,
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[derive(Debug, Clone)]
pub enum PlatformDownloadEvent {
    Started(DownloadItem),
    Progress {
        id: DownloadId,
        received_bytes: i64,
        total_bytes: i64,
    },
    Finished {
        id: DownloadId,
        status: DownloadStatus,
    },
}

#[derive(Debug, Clone)]
pub struct PermissionPromptRequest {
    pub req_id: u64,
    pub host: String,
    pub kind: String,
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub struct PageLifecycleCallbacks {
    pub on_url_changed: Box<dyn Fn(String, bool, bool, bool) + Send + Sync>,
    pub on_favicon: Box<dyn Fn(Option<String>) + Send + Sync>,
    pub on_audio_changed: Box<dyn Fn(bool) + Send + Sync>,
    pub on_open_in_new_tab: Box<dyn Fn(String) + Send + Sync>,
    pub on_fullscreen_changed: Box<dyn Fn(bool) + Send + Sync>,
    pub on_navigation_error: Box<dyn Fn(String, String) + Send + Sync>,
    pub on_process_failed: Box<dyn Fn(String) + Send + Sync>,
    pub on_download_event: Box<dyn Fn(PlatformDownloadEvent) + Send + Sync>,
    pub on_permission_request: Box<dyn Fn(PermissionPromptRequest) + Send + Sync>,
    /// A store page asked to install the extension at the given URL.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub on_store_install: Box<dyn Fn(String) + Send + Sync>,
}

/// Platform abstraction for window backdrop, theme, accessibility, and native web engine hooks.
pub trait PlatformBackend {
    fn configure_window(&self, window: &Window, theme: Theme, reduce_transparency: bool);
    fn update_window_theme(&self, window: &Window, theme: Theme, reduce_transparency: bool);
    fn system_accessibility(&self) -> SystemAccessibility;
    fn display_refresh_hz(&self, window: &Window) -> u32;
    fn stop_loading(&self, webview: &WebView) -> Result<(), String>;
    fn bring_to_front(&self, webview: &WebView);
    fn is_playing_audio(&self, webview: &WebView) -> bool;
    fn supports_request_counting(&self) -> bool;
    fn set_zoom(&self, webview: &WebView, factor: f64);
    fn print_page(&self, webview: &WebView);
    fn clear_browsing_data(&self, webview: &WebView);
    fn cancel_download(&self, id: DownloadId);
    fn resolve_permission(&self, req_id: u64, allow: bool);
    fn configure_chrome_webview(&self, webview: &WebView);
    fn set_low_memory_mode(&self, webview: &WebView, low: bool);
    fn set_suspended(&self, webview: &WebView, suspended: bool);
    fn trim_process_memory(&self);
    fn list_extensions(
        &self,
        webview: &WebView,
        on_done: Box<dyn FnOnce(Result<Vec<ExtensionInfo>, String>) + Send>,
    );
    fn install_extension(
        &self,
        webview: &WebView,
        folder_path: &str,
        on_done: Box<dyn FnOnce(Result<ExtensionInfo, String>) + Send>,
    );
    fn set_extension_enabled(
        &self,
        webview: &WebView,
        id: &str,
        enabled: bool,
        on_done: Box<dyn FnOnce(Result<(), String>) + Send>,
    );
    fn remove_extension(
        &self,
        webview: &WebView,
        id: &str,
        on_done: Box<dyn FnOnce(Result<(), String>) + Send>,
    );

    /// Shows a native menu at the mouse pointer and returns the chosen item's index.
    fn choose_from_menu(&self, window: &Window, items: &[String]) -> Option<usize>;
    /// Calls `on_dismiss` when an extension popup loses focus or closes itself.
    fn watch_popup(&self, webview: &WebView, on_dismiss: Box<dyn Fn() + Send + Sync>);

    fn install_shortcuts(
        &self,
        webview: &WebView,
        on_shortcut: Box<dyn Fn(BrowserShortcut) + Send + Sync>,
    ) -> Result<(), String>;

    fn install_page_hooks(
        &self,
        webview: &WebView,
        adblock: Arc<AdblockService>,
        storage: Arc<StorageService>,
        block_popups: Arc<std::sync::atomic::AtomicBool>,
        on_blocked: Box<dyn Fn() + Send + Sync>,
        callbacks: PageLifecycleCallbacks,
    ) -> Result<(), String>;
}

pub fn file_icon_data_url(path: &Path) -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        windows::extract_shell_icon_bmp_data_url(path)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
        None
    }
}

pub fn open_path_in_os(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        windows::open_path_in_shell(path);
    }
    #[cfg(target_os = "macos")]
    {
        macos::open_path_in_shell(path);
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = path;
    }
}

pub fn current_backend() -> Box<dyn PlatformBackend> {
    #[cfg(target_os = "windows")]
    {
        Box::new(windows::WindowsBackend::new())
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::MacosBackend::new())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        compile_error!("Unsupported target OS; only Windows and macOS are supported.")
    }
}
