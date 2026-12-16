//! The toolbar extensions menu and the popup it opens.
//!
//! WebView2 treats every WebView as its own window, so a popup asking for the
//! current tab would only find itself. A script injected into the popup answers
//! that one question with the page the user is looking at. It does not cover an
//! extension's background worker, and it cannot grant `activeTab` access.

use super::ExtensionCacheState;
use super::registry::Registry;
use super::store::{parse_manifest, popup_page};
use crate::app::{AppEvent, BrowserEnv};
use crate::platform::{ExtensionInfo, PlatformBackend};
use crate::tabs::TabManager;
use crate::ui_bridge::UiCommand;
use std::path::Path;
use tao::window::{Theme, Window};
use wry::{Rect, WebContext, WebView};

const WIDTH: f64 = 400.0;
const HEIGHT: f64 = 560.0;
const MARGIN: f64 = 8.0;
const MENU_SETTLE: std::time::Duration = std::time::Duration::from_millis(250);

/// An extension that has a toolbar popup.
#[derive(Debug, PartialEq, Eq)]
struct Entry {
    id: String,
    label: String,
    page: String,
}

/// The popup page named by a manifest, and whether it will be unable to read the
/// current page because its access depends on `activeTab`.
fn popup_of(manifest: &serde_json::Value) -> Option<(String, bool)> {
    let page = popup_page(manifest)?;
    let strings = |key: &str| {
        manifest
            .get(key)
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str())
    };
    let has_site_access = strings("host_permissions").next().is_some()
        || strings("permissions").any(|p| p == "<all_urls>" || p.contains("://"));
    let needs_click = strings("permissions").any(|p| p == "activeTab");
    Some((page, needs_click && !has_site_access))
}

fn entry(ext: &ExtensionInfo, folder: &Path) -> Option<Entry> {
    let raw = std::fs::read_to_string(folder.join("manifest.json")).ok()?;
    let (page, limited) = popup_of(&parse_manifest(&raw)?)?;
    let name = if ext.name.is_empty() {
        &ext.id
    } else {
        &ext.name
    };
    let label = if limited {
        format!("{name}  (cannot read this page)")
    } else {
        name.clone()
    };
    Some(Entry {
        id: ext.id.clone(),
        label,
        page,
    })
}

/// Enabled extensions of a profile that have a popup.
fn entries(items: &[ExtensionInfo], registry: &Registry) -> Vec<Entry> {
    let shared = crate::app::app_data_root().join("extensions");
    items
        .iter()
        .filter(|ext| ext.enabled)
        .filter_map(|ext| match registry.find(&ext.id) {
            Some(record) => entry(ext, &record.folder),
            // Installed before the registry existed.
            None => entry(ext, &shared.join(&ext.id)),
        })
        .collect()
}

/// Makes `chrome.tabs.query` for the current tab answer with the page at `page_url`.
fn redirect_script(page_url: &str) -> String {
    let url = serde_json::Value::from(page_url).to_string();
    format!(
        r#"(() => {{
  if (location.protocol !== 'chrome-extension:' || !window.chrome?.tabs?.query) return;
  const real = chrome.tabs.query.bind(chrome.tabs);
  const page = {url};
  chrome.tabs.query = (info, callback) => {{
    const current = info?.active && (info.currentWindow || info.lastFocusedWindow);
    const result = current
      ? real({{}}).then((tabs) => {{
          const match = tabs.find((t) => t.url === page);
          return match ? [match] : real(info);
        }})
      : real(info);
    if (callback) {{ result.then(callback); return; }}
    return result;
  }};
}})();"#
    )
}

/// The one popup that can be open.
#[derive(Default)]
pub(in crate::app) struct ExtensionPopup(Option<WebView>);

impl ExtensionPopup {
    /// Focuses a newly opened popup and closes it once focus moves elsewhere.
    pub(in crate::app) fn arm(&self, env: &BrowserEnv, platform: &dyn PlatformBackend) {
        let Some(webview) = self.0.as_ref() else {
            return;
        };
        let _ = webview.focus();
        let proxy = env.proxy.clone();
        platform.watch_popup(
            webview,
            Box::new(move || {
                let _ = proxy.send_event(AppEvent::Extension(super::ExtensionEvent::ClosePopup));
            }),
        );
    }

    pub(in crate::app) fn close(&mut self) {
        self.0 = None;
    }

    /// Shows the menu for the active profile's extensions and opens the chosen popup.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::app) fn show_menu(
        &mut self,
        profile_id: &str,
        result: Result<Vec<ExtensionInfo>, String>,
        window: &Window,
        web_context: &mut WebContext,
        tabs: &TabManager,
        env: &BrowserEnv,
        theme: Theme,
        platform: &dyn PlatformBackend,
    ) {
        self.close();
        // The profile may have changed while the list was being read.
        if profile_id != env.active_profile_id {
            return;
        }
        let manage = || {
            let _ = env
                .proxy
                .send_event(AppEvent::Ui(UiCommand::OpenExtensions));
        };
        // The extensions page shows why the list could not be read.
        let (Ok(items), Some(dir)) = (result, super::profile_dir(&env.profiles, profile_id)) else {
            manage();
            return;
        };
        remember(&env.extensions_cache, profile_id, &items);
        let entries = entries(&items, &Registry::load(&dir));
        let mut labels: Vec<String> = entries.iter().map(|e| e.label.clone()).collect();
        labels.push("Manage extensions…".to_string());
        let Some(choice) = platform.choose_from_menu(window, &labels) else {
            return;
        };
        match entries.get(choice) {
            Some(entry) => match open(entry, window, web_context, tabs, env, theme, platform) {
                Ok(webview) => self.0 = Some(webview),
                Err(err) => eprintln!("[Lumen Extensions] popup failed to open: {err}"),
            },
            None => manage(),
        }
    }
}

fn remember(
    cache: &std::sync::Mutex<ExtensionCacheState>,
    profile_id: &str,
    items: &[ExtensionInfo],
) {
    if let Ok(mut cache) = cache.lock() {
        let state = cache.profile(profile_id);
        state.items = items.to_vec();
        state.list_error = None;
    }
}

fn popup_bounds(window: &Window) -> Rect {
    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    let top = crate::app::TOOLBAR_HEIGHT_LOGICAL;
    let width = WIDTH.min(size.width);
    let height = HEIGHT.min((size.height - top - MARGIN).max(0.0));
    Rect {
        position: tao::dpi::LogicalPosition::new((size.width - width - MARGIN).max(0.0), top)
            .into(),
        size: tao::dpi::LogicalSize::new(width, height).into(),
    }
}

fn open(
    entry: &Entry,
    window: &Window,
    web_context: &mut WebContext,
    tabs: &TabManager,
    env: &BrowserEnv,
    theme: Theme,
    platform: &dyn PlatformBackend,
) -> Result<WebView, wry::Error> {
    let page_url = tabs
        .active_tab()
        .webview
        .as_ref()
        .and_then(|wv| wv.url().ok())
        .unwrap_or_default();
    let origin = format!("chrome-extension://{}/", entry.id);
    let url = format!("{origin}{}", entry.page);
    let new_tab = env.proxy.clone();
    let profile_id = env.active_profile_id.clone();

    // The popup must use the same WebView2 profile and environment as the pages.
    #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
    let mut builder = wry::WebViewBuilder::new_with_web_context(web_context)
        .with_bounds(popup_bounds(window))
        .with_focused(false)
        .with_initialization_script(redirect_script(&page_url))
        .with_url(&url)
        .with_navigation_handler(move |target| target.starts_with(&origin))
        .with_new_window_req_handler(move |url, _| {
            let _ = new_tab.send_event(AppEvent::OpenInNewTab {
                profile_id: profile_id.clone(),
                url,
            });
            wry::NewWindowResponse::Deny
        })
        .with_devtools(cfg!(debug_assertions));
    #[cfg(target_os = "windows")]
    {
        use wry::WebViewBuilderExtWindows;
        builder = builder
            .with_theme(crate::app::to_wry_theme(theme))
            .with_additional_browser_args(crate::app::LOW_RESOURCE_BROWSER_ARGS)
            .with_browser_extensions_enabled(true);
        if let Some(name) = env.active_profile_webview_name() {
            builder = builder.with_profile_name(name);
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = theme;

    let webview = builder.build_as_child(window)?;
    platform.bring_to_front(&webview);
    // The closing menu still has to hand focus back. Watching for focus loss
    // before that would close the popup as soon as it opened.
    crate::app::send_after(
        &env.proxy,
        MENU_SETTLE,
        AppEvent::Extension(super::ExtensionEvent::ArmPopup),
    );
    Ok(webview)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn popup(json: &str) -> Option<(String, bool)> {
        popup_of(&parse_manifest(json)?)
    }

    #[test]
    fn finds_popups_and_flags_those_that_cannot_read_the_page() {
        assert_eq!(
            popup(r#"{"action":{"default_popup":"/p.html"},"permissions":["activeTab"]}"#),
            Some(("p.html".to_string(), true))
        );
        assert_eq!(
            popup(
                r#"{"action":{"default_popup":"p.html"},"permissions":["activeTab"],"host_permissions":["<all_urls>"]}"#
            ),
            Some(("p.html".to_string(), false))
        );
        // MV2 puts site patterns in `permissions`.
        assert_eq!(
            popup(
                r#"{"browser_action":{"default_popup":"p.html"},"permissions":["activeTab","https://*/*"]}"#
            ),
            Some(("p.html".to_string(), false))
        );
        assert_eq!(popup(r#"{"options_page":"o.html"}"#), None);
    }

    #[test]
    fn page_address_cannot_break_out_of_the_injected_script() {
        let script = redirect_script("https://a.example/\"};alert(1)//");
        assert!(script.contains(r#"const page = "https://a.example/\"};alert(1)//";"#));
    }
}
