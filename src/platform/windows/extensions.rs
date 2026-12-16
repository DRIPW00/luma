//! WebView2 browser-extension backend: list, install, enable/disable and remove
//! extensions on a WebView2 profile, plus the Edge Add-ons / Chrome Web Store
//! compatibility script injected into page WebViews.
//!
//! Every entry point calls its `on_done` callback exactly once, including when the
//! WebView2 call itself fails and its completion handler will never run.

use super::super::ExtensionInfo;
use std::path::Path;
use std::sync::{Arc, Mutex};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2_13, ICoreWebView2BrowserExtension,
    ICoreWebView2BrowserExtensionList, ICoreWebView2Profile7,
};
use webview2_com::{
    BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
    FocusChangedEventHandler, ProfileAddBrowserExtensionCompletedHandler,
    ProfileGetBrowserExtensionsCompletedHandler, WebMessageReceivedEventHandler,
    WindowCloseRequestedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, MF_STRING, SetForegroundWindow,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTALIGN, TrackPopupMenu,
};
use windows_core::{BOOL, HSTRING, Interface, PWSTR};
use wry::{WebView, WebViewExtWindows};

/// Document-start script that adapts Edge Add-ons / Chrome Web Store pages to Lumen.
pub(super) const EDGE_ADDONS_COMPAT_JS: &str = include_str!("edge_addons_compat.js");

const API_UNAVAILABLE: &str = "WebView2 profile extensions API unavailable";

const STORE_MESSAGE_PREFIX: &str = "lumen-install:";

/// Forwards install requests that the store helper script posts from a store page.
/// Messages from any other origin are ignored.
pub(super) fn listen_for_store_installs(
    core: &ICoreWebView2,
    on_install: Box<dyn Fn(String) + Send + Sync>,
) -> Result<(), String> {
    let handler = WebMessageReceivedEventHandler::create(Box::new(move |_sender, args| {
        let Some(args) = args else {
            return Ok(());
        };
        let mut source = PWSTR::null();
        unsafe { args.Source(&mut source) }?;
        if !is_store_page(&take_pwstr(source)) {
            return Ok(());
        }
        let mut message = PWSTR::null();
        // Fails for non-string messages, which are not ours.
        if unsafe { args.TryGetWebMessageAsString(&mut message) }.is_ok()
            && let Some(url) = take_pwstr(message).strip_prefix(STORE_MESSAGE_PREFIX)
        {
            on_install(url.to_string());
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe { core.add_WebMessageReceived(&handler, &mut token) }
        .map_err(|e| format!("add_WebMessageReceived: {e}"))
}

fn is_store_page(source: &str) -> bool {
    url::Url::parse(source).is_ok_and(|url| {
        url.scheme() == "https"
            && matches!(
                url.host_str(),
                Some("microsoftedge.microsoft.com" | "chromewebstore.google.com")
            )
    })
}

/// Shows a popup menu at the mouse pointer. Returns `None` if it is dismissed.
pub(super) fn choose_from_menu(hwnd: HWND, items: &[String]) -> Option<usize> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        for (index, item) in items.iter().enumerate() {
            // A single `&` would mark a keyboard shortcut instead of being shown.
            let text = HSTRING::from(item.replace('&', "&&"));
            // IDs start at 1 because 0 means nothing was chosen.
            let _ = AppendMenuW(menu, MF_STRING, index + 1, &text);
        }
        let mut pointer = POINT::default();
        let _ = GetCursorPos(&mut pointer);
        let _ = SetForegroundWindow(hwnd);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTALIGN,
            pointer.x,
            pointer.y,
            None,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        usize::try_from(chosen.0).ok()?.checked_sub(1)
    }
}

/// Reports when a popup should be closed: it lost focus or called `window.close()`.
pub(super) fn watch_popup(webview: &WebView, on_dismiss: Box<dyn Fn() + Send + Sync>) {
    let on_dismiss = Arc::new(on_dismiss);
    let mut token = 0i64;
    let dismiss = Arc::clone(&on_dismiss);
    let lost_focus = FocusChangedEventHandler::create(Box::new(move |_, _| {
        dismiss();
        Ok(())
    }));
    let _ = unsafe { webview.controller().add_LostFocus(&lost_focus, &mut token) };
    let close = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
        on_dismiss();
        Ok(())
    }));
    let _ = unsafe {
        webview
            .webview()
            .add_WindowCloseRequested(&close, &mut token)
    };
}

type Callback<T> = Box<dyn FnOnce(Result<T, String>) + Send>;
/// A callback shared between a completion handler and its caller's error path.
type Pending<T> = Arc<Mutex<Option<Callback<T>>>>;

fn pending<T>(on_done: Callback<T>) -> Pending<T> {
    Arc::new(Mutex::new(Some(on_done)))
}

/// Runs the callback if it has not run yet.
fn finish<T>(cb: &Pending<T>, res: Result<T, String>) {
    let taken = cb.lock().ok().and_then(|mut g| g.take());
    if let Some(f) = taken {
        f(res);
    }
}

pub(super) fn list_extensions(webview: &WebView, on_done: Callback<Vec<ExtensionInfo>>) {
    let Some(profile) = profile7_from_webview(webview) else {
        on_done(Err(API_UNAVAILABLE.to_string()));
        return;
    };
    let cb = pending(on_done);
    let cb_handler = Arc::clone(&cb);
    let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list| {
        let res = match (hr, list) {
            (Err(e), _) => Err(format!("GetBrowserExtensions failed: {e}")),
            (Ok(()), Some(list)) => read_extension_list(&list)
                .map(|entries| entries.into_iter().map(|(info, _)| info).collect()),
            (Ok(()), None) => Ok(Vec::new()),
        };
        finish(&cb_handler, res);
        Ok(())
    }));
    if let Err(e) = unsafe { profile.GetBrowserExtensions(&handler) } {
        finish(&cb, Err(format!("GetBrowserExtensions failed: {e}")));
    }
}

pub(super) fn install_extension(
    webview: &WebView,
    folder_path: &str,
    on_done: Callback<ExtensionInfo>,
) {
    let folder = folder_path.trim().trim_matches('"');
    let p = Path::new(folder);
    if !p.is_dir() || !p.join("manifest.json").is_file() {
        on_done(Err(
            "Folder must be an unpacked Edge/Chrome extension containing manifest.json".to_string(),
        ));
        return;
    }
    let Some(profile) = profile7_from_webview(webview) else {
        on_done(Err(API_UNAVAILABLE.to_string()));
        return;
    };
    let folder_h = HSTRING::from(folder);
    let cb = pending(on_done);
    let cb_handler = Arc::clone(&cb);
    let handler = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |hr, ext| {
        let res = match (hr, ext) {
            (Err(e), _) => Err(format!("Failed to load extension: {e}")),
            (Ok(()), Some(ext)) => read_extension_info(&ext),
            (Ok(()), None) => Err("No extension handle returned".to_string()),
        };
        finish(&cb_handler, res);
        Ok(())
    }));
    if let Err(e) = unsafe { profile.AddBrowserExtension(&folder_h, &handler) } {
        finish(&cb, Err(format!("Failed to load extension: {e}")));
    }
}

pub(super) fn set_extension_enabled(
    webview: &WebView,
    id: &str,
    enabled: bool,
    on_done: Callback<()>,
) {
    mutate_extension_by_id(webview, id, ExtensionAction::Enable(enabled), on_done);
}

pub(super) fn remove_extension(webview: &WebView, id: &str, on_done: Callback<()>) {
    mutate_extension_by_id(webview, id, ExtensionAction::Remove, on_done);
}

fn profile7_from_webview(webview: &WebView) -> Option<ICoreWebView2Profile7> {
    let wv13 = webview.webview().cast::<ICoreWebView2_13>().ok()?;
    let profile = unsafe { wv13.Profile() }.ok()?;
    profile.cast::<ICoreWebView2Profile7>().ok()
}

fn read_extension_info(ext: &ICoreWebView2BrowserExtension) -> Result<ExtensionInfo, String> {
    let fail = |what: &str, e: windows_core::Error| format!("Reading extension {what} failed: {e}");

    let mut id_pwstr = PWSTR::null();
    unsafe { ext.Id(&mut id_pwstr) }.map_err(|e| fail("id", e))?;
    let id = take_pwstr(id_pwstr);

    let mut name_pwstr = PWSTR::null();
    unsafe { ext.Name(&mut name_pwstr) }.map_err(|e| fail("name", e))?;
    let name = take_pwstr(name_pwstr);

    let mut enabled = BOOL::from(false);
    unsafe { ext.IsEnabled(&mut enabled) }.map_err(|e| fail("state", e))?;

    Ok(ExtensionInfo {
        id,
        name,
        enabled: enabled.as_bool(),
    })
}

/// Reads every entry of a WebView2 extension list, skipping entries without an ID.
fn read_extension_list(
    list: &ICoreWebView2BrowserExtensionList,
) -> Result<Vec<(ExtensionInfo, ICoreWebView2BrowserExtension)>, String> {
    let mut count = 0u32;
    unsafe { list.Count(&mut count) }.map_err(|e| format!("Counting extensions failed: {e}"))?;
    let mut entries = Vec::with_capacity(count as usize);
    for i in 0..count {
        let ext = unsafe { list.GetValueAtIndex(i) }
            .map_err(|e| format!("Reading extension list failed: {e}"))?;
        let info = read_extension_info(&ext)?;
        if !info.id.is_empty() {
            entries.push((info, ext));
        }
    }
    Ok(entries)
}

enum ExtensionAction {
    Enable(bool),
    Remove,
}

fn mutate_extension_by_id(
    webview: &WebView,
    target_id: &str,
    action: ExtensionAction,
    on_done: Callback<()>,
) {
    let Some(profile) = profile7_from_webview(webview) else {
        on_done(Err(API_UNAVAILABLE.to_string()));
        return;
    };
    let target = target_id.trim().to_string();
    let cb = pending(on_done);
    let cb_handler = Arc::clone(&cb);
    let list_handler =
        ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list| {
            let matched = match (hr, list) {
                (Err(e), _) => Err(format!("GetBrowserExtensions failed: {e}")),
                (Ok(()), Some(list)) => read_extension_list(&list).and_then(|entries| {
                    entries
                        .into_iter()
                        .find(|(info, _)| info.id == target)
                        .map(|(_, ext)| ext)
                        .ok_or_else(|| "Extension not found".to_string())
                }),
                (Ok(()), None) => Err("Extension not found".to_string()),
            };
            match matched {
                Ok(ext) => apply_action(&ext, &action, &cb_handler),
                Err(err) => finish(&cb_handler, Err(err)),
            }
            Ok(())
        }));
    if let Err(e) = unsafe { profile.GetBrowserExtensions(&list_handler) } {
        finish(&cb, Err(format!("GetBrowserExtensions failed: {e}")));
    }
}

fn apply_action(ext: &ICoreWebView2BrowserExtension, action: &ExtensionAction, cb: &Pending<()>) {
    let cb_handler = Arc::clone(cb);
    match action {
        ExtensionAction::Enable(enable) => {
            let handler = BrowserExtensionEnableCompletedHandler::create(Box::new(move |res| {
                finish(&cb_handler, res.map_err(|e| format!("Enable failed: {e}")));
                Ok(())
            }));
            if let Err(e) = unsafe { ext.Enable(*enable, &handler) } {
                finish(cb, Err(format!("Enable failed: {e}")));
            }
        }
        ExtensionAction::Remove => {
            let handler = BrowserExtensionRemoveCompletedHandler::create(Box::new(move |res| {
                finish(&cb_handler, res.map_err(|e| format!("Remove failed: {e}")));
                Ok(())
            }));
            if let Err(e) = unsafe { ext.Remove(&handler) } {
                finish(cb, Err(format!("Remove failed: {e}")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_store_pages_may_request_installs() {
        assert!(is_store_page(
            "https://chromewebstore.google.com/detail/x/y"
        ));
        assert!(is_store_page("https://microsoftedge.microsoft.com/addons"));
        assert!(!is_store_page("http://chromewebstore.google.com/"));
        assert!(!is_store_page(
            "https://chromewebstore.google.com.evil.example/"
        ));
        assert!(!is_store_page(
            "https://evil.example/?https://chromewebstore.google.com"
        ));
    }
}
