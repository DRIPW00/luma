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
            let p = env.proxy.clone();
            let done = Box::new(move |res| {
                let _ = p.send_event(AppEvent::Extension(ExtensionEvent::Updated(res)));
            });
            match tabs.active_tab().webview.as_ref() {
                Some(wv) => platform.list_extensions(wv, done),
                None => done(Err(NO_ACTIVE_PAGE.to_string())),
            }
        }
        ExtensionEvent::Install { op_id, path } => {
            let done = op_done(env, op_id);
            match tabs.active_tab().webview.as_ref() {
                Some(wv) => platform.install_extension(
                    wv,
                    &path,
                    Box::new(move |res| done(res.map(|_| ()))),
                ),
                None => done(Err(NO_ACTIVE_PAGE.to_string())),
            }
        }
        ExtensionEvent::Toggle { op_id, id, enabled } => {
            let done = op_done(env, op_id);
            match tabs.active_tab().webview.as_ref() {
                Some(wv) => platform.set_extension_enabled(wv, &id, enabled, done),
                None => done(Err(NO_ACTIVE_PAGE.to_string())),
            }
        }
        ExtensionEvent::Remove { op_id, id } => {
            let done = op_done(env, op_id);
            match tabs.active_tab().webview.as_ref() {
                Some(wv) => platform.remove_extension(wv, &id, done),
                None => done(Err(NO_ACTIVE_PAGE.to_string())),
            }
        }
        ExtensionEvent::OpDone { op_id, result } => {
            let succeeded = result.is_ok();
            if let Ok(mut state) = env.extensions_cache.lock() {
                state.finish_op(op_id, result);
            }
            if succeeded {
                // The refreshed list triggers the page update.
                let _ = env
                    .proxy
                    .send_event(AppEvent::Extension(ExtensionEvent::Sync));
            }
            refresh_extensions_tabs(tabs);
        }
        ExtensionEvent::Updated(res) => {
            if let Ok(mut state) = env.extensions_cache.lock() {
                match res {
                    Ok(items) => {
                        state.items = items;
                        state.list_error = None;
                    }
                    Err(err) => state.list_error = Some(err),
                }
            }
            refresh_extensions_tabs(tabs);
        }
    }
}

const NO_ACTIVE_PAGE: &str = "No active page to apply the extension change to. Try again.";

/// Builds the callback that posts an install / toggle / remove result back to the app loop.
fn op_done(env: &BrowserEnv, op_id: u64) -> Box<dyn FnOnce(Result<(), String>) + Send> {
    let p = env.proxy.clone();
    Box::new(move |result| {
        let _ = p.send_event(AppEvent::Extension(ExtensionEvent::OpDone { op_id, result }));
    })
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
