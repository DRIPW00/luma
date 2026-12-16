//! WebView2 browser-extension backend: list, install, enable/disable and remove
//! extensions on a WebView2 profile, plus the Edge Add-ons / Chrome Web Store
//! compatibility script injected into page WebViews.

use super::super::ExtensionInfo;
use std::path::Path;
use std::sync::{Arc, Mutex};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2_13, ICoreWebView2BrowserExtension, ICoreWebView2Profile7,
};
use webview2_com::{
    BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
    ProfileAddBrowserExtensionCompletedHandler, ProfileGetBrowserExtensionsCompletedHandler,
    take_pwstr,
};
use windows_core::{BOOL, HSTRING, Interface, PWSTR};
use wry::{WebView, WebViewExtWindows};

/// Document-start script that adapts Edge Add-ons / Chrome Web Store pages to Lumen.
pub(super) const EDGE_ADDONS_COMPAT_JS: &str = include_str!("edge_addons_compat.js");

pub(super) fn list_extensions(
    webview: &WebView,
    on_done: Box<dyn FnOnce(Result<Vec<ExtensionInfo>, String>) + Send>,
) {
    let Some(profile) = profile7_from_webview(webview) else {
        on_done(Err("WebView2 profile extensions API unavailable".to_string()));
        return;
    };
    let cb = Arc::new(Mutex::new(Some(on_done)));
    let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list| {
        let res = if let Err(e) = hr {
            Err(format!("GetBrowserExtensions failed: {e}"))
        } else if let Some(list) = list {
            let mut count = 0u32;
            let _ = unsafe { list.Count(&mut count) };
            let mut items = Vec::with_capacity(count as usize);
            for i in 0..count {
                if let Ok(ext) = unsafe { list.GetValueAtIndex(i) } {
                    items.push(read_extension_info(&ext));
                }
            }
            Ok(items)
        } else {
            Ok(Vec::new())
        };
        if let Ok(mut g) = cb.lock()
            && let Some(f) = g.take()
        {
            f(res);
        }
        Ok(())
    }));
    if let Err(e) = unsafe { profile.GetBrowserExtensions(&handler) } {
        eprintln!("[Lumen Extensions] GetBrowserExtensions error: {e}");
    }
}

pub(super) fn install_extension(
    webview: &WebView,
    folder_path: &str,
    on_done: Box<dyn FnOnce(Result<ExtensionInfo, String>) + Send>,
) {
    let folder = folder_path.trim().trim_matches('"');
    let p = Path::new(folder);
    if !p.is_dir() || !p.join("manifest.json").is_file() {
        on_done(Err("Folder must be an unpacked Edge/Chrome extension containing manifest.json".to_string()));
        return;
    }
    let Some(profile) = profile7_from_webview(webview) else {
        on_done(Err("WebView2 profile extensions API unavailable".to_string()));
        return;
    };
    let folder_h = HSTRING::from(folder);
    let cb = Arc::new(Mutex::new(Some(on_done)));
    let handler = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |hr, ext| {
        let res = if let Err(e) = hr {
            Err(format!("Failed to load extension: {e}"))
        } else if let Some(ext) = ext {
            Ok(read_extension_info(&ext))
        } else {
            Err("No extension handle returned".to_string())
        };
        if let Ok(mut g) = cb.lock()
            && let Some(f) = g.take()
        {
            f(res);
        }
        Ok(())
    }));
    if let Err(e) = unsafe { profile.AddBrowserExtension(&folder_h, &handler) } {
        eprintln!("[Lumen Extensions] AddBrowserExtension error: {e}");
    }
}

pub(super) fn set_extension_enabled(
    webview: &WebView,
    id: &str,
    enabled: bool,
    on_done: Box<dyn FnOnce(Result<(), String>) + Send>,
) {
    mutate_extension_by_id(webview, id, ExtensionAction::Enable(enabled), on_done);
}

pub(super) fn remove_extension(
    webview: &WebView,
    id: &str,
    on_done: Box<dyn FnOnce(Result<(), String>) + Send>,
) {
    mutate_extension_by_id(webview, id, ExtensionAction::Remove, on_done);
}

fn profile7_from_webview(webview: &WebView) -> Option<ICoreWebView2Profile7> {
    let wv13 = webview.webview().cast::<ICoreWebView2_13>().ok()?;
    let profile = unsafe { wv13.Profile() }.ok()?;
    profile.cast::<ICoreWebView2Profile7>().ok()
}

fn read_extension_info(ext: &ICoreWebView2BrowserExtension) -> ExtensionInfo {
    let mut id_pwstr = PWSTR::null();
    let _ = unsafe { ext.Id(&mut id_pwstr) };
    let id = take_pwstr(id_pwstr);

    let mut name_pwstr = PWSTR::null();
    let _ = unsafe { ext.Name(&mut name_pwstr) };
    let name = take_pwstr(name_pwstr);

    let mut enabled_b = BOOL::from(true);
    let _ = unsafe { ext.IsEnabled(&mut enabled_b) };

    ExtensionInfo {
        id,
        name,
        enabled: enabled_b.as_bool(),
    }
}

enum ExtensionAction {
    Enable(bool),
    Remove,
}

fn mutate_extension_by_id(
    webview: &WebView,
    target_id: &str,
    action: ExtensionAction,
    on_done: Box<dyn FnOnce(Result<(), String>) + Send>,
) {
    let Some(profile) = profile7_from_webview(webview) else {
        on_done(Err("WebView2 profile extensions API unavailable".to_string()));
        return;
    };
    let target = target_id.trim().to_string();
    let cb = Arc::new(Mutex::new(Some(on_done)));
    let list_handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list| {
        if let Err(e) = hr {
            if let Ok(mut g) = cb.lock()
                && let Some(f) = g.take()
            {
                f(Err(format!("GetBrowserExtensions failed: {e}")));
            }
            return Ok(());
        }
        let Some(list) = list else {
            if let Ok(mut g) = cb.lock()
                && let Some(f) = g.take()
            {
                f(Err("Extension not found".to_string()));
            }
            return Ok(());
        };
        let mut count = 0u32;
        let _ = unsafe { list.Count(&mut count) };
        let mut matched: Option<ICoreWebView2BrowserExtension> = None;
        for i in 0..count {
            if let Ok(ext) = unsafe { list.GetValueAtIndex(i) } {
                let info = read_extension_info(&ext);
                if info.id == target {
                    matched = Some(ext);
                    break;
                }
            }
        }
        let Some(ext) = matched else {
            if let Ok(mut g) = cb.lock()
                && let Some(f) = g.take()
            {
                f(Err("Extension not found".to_string()));
            }
            return Ok(());
        };
        let cb_inner = Arc::clone(&cb);
        match action {
            ExtensionAction::Enable(en) => {
                let h = BrowserExtensionEnableCompletedHandler::create(Box::new(move |err| {
                    if let Ok(mut g) = cb_inner.lock()
                        && let Some(f) = g.take()
                    {
                        f(err.map_err(|e| format!("Enable failed: {e}")));
                    }
                    Ok(())
                }));
                let _ = unsafe { ext.Enable(en, &h) };
            }
            ExtensionAction::Remove => {
                let h = BrowserExtensionRemoveCompletedHandler::create(Box::new(move |err| {
                    if let Ok(mut g) = cb_inner.lock()
                        && let Some(f) = g.take()
                    {
                        f(err.map_err(|e| format!("Remove failed: {e}")));
                    }
                    Ok(())
                }));
                let _ = unsafe { ext.Remove(&h) };
            }
        }
        Ok(())
    }));
    if let Err(e) = unsafe { profile.GetBrowserExtensions(&list_handler) } {
        eprintln!("[Lumen Extensions] mutate GetBrowserExtensions error: {e}");
    }
}
