//! App event-loop handling for extension operations.

use super::ExtensionEvent;
use crate::app::{AppEvent, BrowserEnv};
use crate::platform::PlatformBackend;
use crate::tabs::TabManager;
use crate::url_util::{INTERNAL_EXTENSIONS_URL, normalize_internal_url};

/// Handles one [`ExtensionEvent`] on the UI thread.
///
/// Operations run against the active tab's WebView (and therefore its WebView2 profile).
pub(in crate::app) fn handle(
    event: ExtensionEvent,
    tabs: &TabManager,
    env: &BrowserEnv,
    platform: &dyn PlatformBackend,
) {
    match event {
        ExtensionEvent::Sync => {
            if let Some(wv) = tabs.active_tab().webview.as_ref() {
                let p = env.proxy.clone();
                platform.list_extensions(
                    wv,
                    Box::new(move |res| {
                        let _ = p.send_event(AppEvent::Extension(ExtensionEvent::Updated(res)));
                    }),
                );
            }
        }
        ExtensionEvent::Install { path } => {
            if let Some(wv) = tabs.active_tab().webview.as_ref() {
                let p = env.proxy.clone();
                platform.install_extension(
                    wv,
                    &path,
                    Box::new(move |res| {
                        let _ = p.send_event(AppEvent::Extension(ExtensionEvent::OpDone(
                            res.map(|_| ()),
                        )));
                    }),
                );
            }
        }
        ExtensionEvent::Toggle { id, enabled } => {
            if let Some(wv) = tabs.active_tab().webview.as_ref() {
                let p = env.proxy.clone();
                platform.set_extension_enabled(
                    wv,
                    &id,
                    enabled,
                    Box::new(move |res| {
                        let _ = p.send_event(AppEvent::Extension(ExtensionEvent::OpDone(res)));
                    }),
                );
            }
        }
        ExtensionEvent::Remove { id } => {
            if let Some(wv) = tabs.active_tab().webview.as_ref() {
                let p = env.proxy.clone();
                platform.remove_extension(
                    wv,
                    &id,
                    Box::new(move |res| {
                        let _ = p.send_event(AppEvent::Extension(ExtensionEvent::OpDone(res)));
                    }),
                );
            }
        }
        ExtensionEvent::OpDone(res) => {
            if let Err(err) = res {
                if let Ok(mut g) = env.extensions_cache.lock() {
                    g.last_error = Some(err);
                }
                refresh_extensions_tabs(tabs);
            } else {
                if let Ok(mut g) = env.extensions_cache.lock() {
                    g.last_error = None;
                }
                let _ = env
                    .proxy
                    .send_event(AppEvent::Extension(ExtensionEvent::Sync));
            }
        }
        ExtensionEvent::Updated(res) => {
            if let Ok(mut g) = env.extensions_cache.lock() {
                match res {
                    Ok(items) => {
                        g.items = items;
                        g.last_error = None;
                    }
                    Err(err) => g.last_error = Some(err),
                }
            }
            refresh_extensions_tabs(tabs);
        }
    }
}

/// Asks every open `lumen://extensions` tab to re-fetch the extension list.
fn refresh_extensions_tabs(tabs: &TabManager) {
    for tab in tabs.tabs() {
        if normalize_internal_url(&tab.url) == INTERNAL_EXTENSIONS_URL
            && let Some(wv) = tab.webview.as_ref()
        {
            let _ = wv.evaluate_script(
                "window.__lumenRefreshExtensions && window.__lumenRefreshExtensions();",
            );
        }
    }
}
