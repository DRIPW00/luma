use super::{
    BrowserShortcut, ExtensionInfo, PageLifecycleCallbacks, PlatformBackend, SystemAccessibility,
};
use crate::adblock::AdblockService;
use crate::downloads::DownloadId;
use crate::storage::StorageService;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use tao::window::{Theme, Window};
use wry::WebView;

/// macOS platform backend built on cross-platform tao/wry WKWebView primitives.
pub struct MacosBackend;

impl MacosBackend {
    pub fn new() -> Self {
        Self
    }
}

fn read_universal_access_bool(key: &str) -> bool {
    Command::new("defaults")
        .args(["read", "com.apple.universalaccess", key])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| {
            let val = String::from_utf8_lossy(&out.stdout);
            let trimmed = val.trim();
            trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
        })
        .unwrap_or(false)
}

/// Reveals or opens a local file/directory in Finder/macOS default handler.
pub fn open_path_in_shell(path: &Path) {
    let _ = Command::new("open").arg(path).spawn();
}

impl PlatformBackend for MacosBackend {
    fn configure_window(&self, window: &Window, theme: Theme, reduce_transparency: bool) {
        let _ = reduce_transparency;
        window.set_theme(Some(theme));
    }

    fn update_window_theme(&self, window: &Window, theme: Theme, reduce_transparency: bool) {
        let _ = reduce_transparency;
        window.set_theme(Some(theme));
    }

    fn system_accessibility(&self) -> SystemAccessibility {
        SystemAccessibility {
            reduce_motion: read_universal_access_bool("reduceMotion"),
            reduce_transparency: read_universal_access_bool("reduceTransparency"),
        }
    }

    fn display_refresh_hz(&self, window: &Window) -> u32 {
        let _ = window;
        60
    }

    fn stop_loading(&self, webview: &WebView) -> Result<(), String> {
        webview
            .evaluate_script("window.stop();")
            .map_err(|e| e.to_string())
    }

    fn bring_to_front(&self, webview: &WebView) {
        let _ = webview.focus();
    }

    fn is_playing_audio(&self, webview: &WebView) -> bool {
        let _ = webview;
        false
    }

    fn supports_request_counting(&self) -> bool {
        false
    }

    fn set_zoom(&self, webview: &WebView, factor: f64) {
        let _ = webview.zoom(factor);
    }

    fn print_page(&self, webview: &WebView) {
        let _ = webview.print();
    }

    fn clear_browsing_data(&self, webview: &WebView) {
        let _ = webview.clear_all_browsing_data();
    }

    fn cancel_download(&self, id: DownloadId) {
        let _ = id;
    }

    fn resolve_permission(&self, req_id: u64, allow: bool) {
        let _ = (req_id, allow);
    }

    fn configure_chrome_webview(&self, webview: &WebView) {
        let _ = webview;
    }

    fn set_low_memory_mode(&self, webview: &WebView, low: bool) {
        let _ = (webview, low);
    }

    fn set_suspended(&self, webview: &WebView, suspended: bool) {
        let _ = (webview, suspended);
    }

    fn trim_process_memory(&self) {}

    fn list_extensions(
        &self,
        webview: &WebView,
        on_done: Box<dyn FnOnce(Result<Vec<ExtensionInfo>, String>) + Send>,
    ) {
        let _ = webview;
        on_done(Ok(Vec::new()));
    }

    fn choose_from_menu(&self, _window: &Window, _items: &[String]) -> Option<usize> {
        None
    }

    fn watch_popup(&self, _webview: &WebView, _on_dismiss: Box<dyn Fn() + Send + Sync>) {}

    fn install_extension(
        &self,
        webview: &WebView,
        folder_path: &str,
        on_done: Box<dyn FnOnce(Result<ExtensionInfo, String>) + Send>,
    ) {
        let _ = (webview, folder_path);
        on_done(Err("Edge extensions require Windows WebView2".to_string()));
    }

    fn set_extension_enabled(
        &self,
        webview: &WebView,
        id: &str,
        enabled: bool,
        on_done: Box<dyn FnOnce(Result<(), String>) + Send>,
    ) {
        let _ = (webview, id, enabled);
        on_done(Err("Edge extensions require Windows WebView2".to_string()));
    }

    fn remove_extension(
        &self,
        webview: &WebView,
        id: &str,
        on_done: Box<dyn FnOnce(Result<(), String>) + Send>,
    ) {
        let _ = (webview, id);
        on_done(Err("Edge extensions require Windows WebView2".to_string()));
    }

    fn install_shortcuts(
        &self,
        webview: &WebView,
        on_shortcut: Box<dyn Fn(BrowserShortcut) + Send + Sync>,
    ) -> Result<(), String> {
        let _ = (webview, on_shortcut);
        Ok(())
    }

    fn install_page_hooks(
        &self,
        webview: &WebView,
        adblock: Arc<AdblockService>,
        storage: Arc<StorageService>,
        block_popups: Arc<AtomicBool>,
        on_blocked: Box<dyn Fn() + Send + Sync>,
        callbacks: PageLifecycleCallbacks,
    ) -> Result<(), String> {
        let _ = (webview, adblock, storage, block_popups, on_blocked, callbacks);
        Ok(())
    }
}
