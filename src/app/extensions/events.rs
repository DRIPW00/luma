//! App event-loop handling for extension operations.

use super::api::{self, ApiContext};
use super::registry::{self, Prepared, Record, Registry};
use super::{ExtensionEvent, ProfileExtensions};
use crate::app::{AppEvent, BrowserEnv};
use crate::platform::{ExtensionInfo, PlatformBackend};
use crate::tabs::TabManager;
use crate::url_util::{INTERNAL_EXTENSIONS_URL, normalize_internal_url};
use tao::event_loop::EventLoopProxy;
use wry::WebView;

type ListCallback = Box<dyn FnOnce(Result<Vec<ExtensionInfo>, String>) + Send>;

const NO_PAGE: &str =
    "No loaded page in this profile to apply the change to. Open one and try again.";

/// Handles one [`ExtensionEvent`] on the UI thread. `tabs` are the active profile's.
pub(in crate::app) fn handle(
    event: ExtensionEvent,
    tabs: &TabManager,
    env: &BrowserEnv,
    platform: &dyn PlatformBackend,
) {
    let webview_of = |profile_id: &str| profile_webview(profile_id, tabs, env);
    match event {
        ExtensionEvent::Sync { profile_id } => {
            let p = env.proxy.clone();
            let pid = profile_id.clone();
            let done: ListCallback = Box::new(move |result| {
                send(
                    &p,
                    ExtensionEvent::Updated {
                        profile_id: pid,
                        result,
                    },
                );
            });
            match webview_of(&profile_id) {
                Some(wv) => platform.list_extensions(wv, done),
                None => done(Err(NO_PAGE.to_string())),
            }
        }
        ExtensionEvent::MenuRequested { profile_id } => {
            let p = env.proxy.clone();
            let pid = profile_id.clone();
            let done: ListCallback = Box::new(move |result| {
                send(
                    &p,
                    ExtensionEvent::MenuReady {
                        profile_id: pid,
                        result,
                    },
                );
            });
            match webview_of(&profile_id) {
                Some(wv) => platform.list_extensions(wv, done),
                None => done(Err(NO_PAGE.to_string())),
            }
        }
        // These need the window, so the app loop handles them itself.
        ExtensionEvent::MenuReady { .. }
        | ExtensionEvent::ArmPopup
        | ExtensionEvent::ClosePopup => {}
        ExtensionEvent::StorePageInstall { profile_id, url } => {
            let is_private = env.is_private
                || env
                    .profiles
                    .lock()
                    .ok()
                    .and_then(|p| p.get(&profile_id).map(|p| p.is_incognito))
                    .unwrap_or(false);
            let ctx = ApiContext {
                cache: &env.extensions_cache,
                profiles: &env.profiles,
                proxy: &env.proxy,
                profile_id: &profile_id,
                is_private,
            };
            // The extensions page shows progress, or why installing is not possible.
            let _ = api::start_store_install(&ctx, &url);
            let _ = env.proxy.send_event(AppEvent::OpenInNewTab {
                profile_id,
                url: INTERNAL_EXTENSIONS_URL.to_string(),
            });
        }
        ExtensionEvent::Install {
            op_id,
            profile_id,
            prepared,
        } => install(op_id, profile_id, prepared, env, webview_of, platform),
        ExtensionEvent::Installed {
            op_id,
            profile_id,
            record,
        } => {
            let webview = webview_of(&profile_id);
            let result = record_install(env, &profile_id, record, webview, platform);
            finish(env, op_id, profile_id, result);
        }
        ExtensionEvent::Toggle {
            op_id,
            profile_id,
            id,
            enabled,
        } => {
            let done = op_done(env, op_id, profile_id.clone());
            match webview_of(&profile_id) {
                Some(wv) => platform.set_extension_enabled(wv, &id, enabled, done),
                None => done(Err(NO_PAGE.to_string())),
            }
        }
        ExtensionEvent::Remove {
            op_id,
            profile_id,
            id,
        } => {
            let Some(wv) = webview_of(&profile_id) else {
                finish(env, op_id, profile_id, Err(NO_PAGE.to_string()));
                return;
            };
            let p = env.proxy.clone();
            let removed_id = id.clone();
            platform.remove_extension(
                wv,
                &id,
                Box::new(move |result| match result {
                    Ok(()) => send(
                        &p,
                        ExtensionEvent::Removed {
                            op_id,
                            profile_id,
                            id: removed_id,
                        },
                    ),
                    Err(err) => send(
                        &p,
                        ExtensionEvent::OpDone {
                            op_id,
                            profile_id,
                            result: Err(err),
                        },
                    ),
                }),
            );
        }
        ExtensionEvent::Removed {
            op_id,
            profile_id,
            id,
        } => {
            let result = forget(env, &profile_id, &id);
            finish(env, op_id, profile_id, result);
        }
        ExtensionEvent::Updated { profile_id, result } => {
            with_state(env, &profile_id, |state| match result {
                Ok(items) => {
                    state.items = items;
                    state.list_error = None;
                }
                Err(err) => state.list_error = Some(err),
            });
            refresh_extensions_tabs(&profile_id, tabs, env);
        }
        ExtensionEvent::OpDone {
            op_id,
            profile_id,
            result,
        } => {
            let succeeded = result.is_ok();
            with_state(env, &profile_id, |state| state.finish_op(op_id, result));
            if succeeded {
                send(
                    &env.proxy,
                    ExtensionEvent::Sync {
                        profile_id: profile_id.clone(),
                    },
                );
            }
            refresh_extensions_tabs(&profile_id, tabs, env);
        }
    }
}

fn send(proxy: &EventLoopProxy<AppEvent>, event: ExtensionEvent) {
    let _ = proxy.send_event(AppEvent::Extension(event));
}

fn finish(env: &BrowserEnv, op_id: u64, profile_id: String, result: Result<(), String>) {
    send(
        &env.proxy,
        ExtensionEvent::OpDone {
            op_id,
            profile_id,
            result,
        },
    );
}

/// Builds the callback that posts a toggle result back to the app loop.
fn op_done(
    env: &BrowserEnv,
    op_id: u64,
    profile_id: String,
) -> Box<dyn FnOnce(Result<(), String>) + Send> {
    let p = env.proxy.clone();
    Box::new(move |result| {
        send(
            &p,
            ExtensionEvent::OpDone {
                op_id,
                profile_id,
                result,
            },
        );
    })
}

/// Loads a prepared folder. Nothing is removed before the new version has loaded.
fn install<'a>(
    op_id: u64,
    profile_id: String,
    prepared: Prepared,
    env: &BrowserEnv,
    webview_of: impl Fn(&str) -> Option<&'a WebView>,
    platform: &dyn PlatformBackend,
) {
    let Some(wv) = webview_of(&profile_id) else {
        registry::discard(&prepared.folder);
        finish(env, op_id, profile_id, Err(NO_PAGE.to_string()));
        return;
    };
    let p = env.proxy.clone();
    let path = prepared.folder.to_string_lossy().into_owned();
    platform.install_extension(
        wv,
        &path,
        Box::new(move |result| match result {
            Ok(info) => send(
                &p,
                ExtensionEvent::Installed {
                    op_id,
                    profile_id,
                    record: Record {
                        id: info.id,
                        origin: prepared.origin,
                        version: prepared.version,
                        folder: prepared.folder,
                        page: prepared.page,
                    },
                },
            ),
            Err(err) => {
                registry::discard(&prepared.folder);
                send(
                    &p,
                    ExtensionEvent::OpDone {
                        op_id,
                        profile_id,
                        result: Err(err),
                    },
                );
            }
        }),
    );
}

fn record_install(
    env: &BrowserEnv,
    profile_id: &str,
    record: Record,
    webview: Option<&WebView>,
    platform: &dyn PlatformBackend,
) -> Result<(), String> {
    let dir = super::profile_dir(&env.profiles, profile_id)
        .ok_or_else(|| "The profile no longer exists".to_string())?;
    let new_id = record.id.clone();
    let new_folder = record.folder.clone();
    let Some(old) = Registry::load(&dir).upsert(record)? else {
        return Ok(());
    };
    // With the same ID, WebView2 may still be using the old folder, so it is kept
    // until the extension is removed. A different ID means a second registration.
    if old.id != new_id
        && old.folder != new_folder
        && let Some(wv) = webview
    {
        let folder = old.folder;
        platform.remove_extension(
            wv,
            &old.id,
            Box::new(move |result| {
                if result.is_ok() {
                    registry::discard(&folder);
                }
            }),
        );
    }
    Ok(())
}

fn forget(env: &BrowserEnv, profile_id: &str, id: &str) -> Result<(), String> {
    let dir = super::profile_dir(&env.profiles, profile_id)
        .ok_or_else(|| "The profile no longer exists".to_string())?;
    if let Some(record) = Registry::load(&dir).remove(id)? {
        registry::discard_all_versions(&record.folder);
    }
    Ok(())
}

fn with_state(env: &BrowserEnv, profile_id: &str, update: impl FnOnce(&mut ProfileExtensions)) {
    if let Ok(mut cache) = env.extensions_cache.lock() {
        update(cache.profile(profile_id));
    }
}

fn profile_tabs<'a>(
    profile_id: &str,
    active_tabs: &'a TabManager,
    env: &'a BrowserEnv,
) -> Option<&'a TabManager> {
    if profile_id == env.active_profile_id {
        Some(active_tabs)
    } else {
        env.inactive_profiles.get(profile_id).map(|r| &r.tabs)
    }
}

/// Any loaded WebView of the profile: it is only used to reach the WebView2 profile.
fn profile_webview<'a>(
    profile_id: &str,
    active_tabs: &'a TabManager,
    env: &'a BrowserEnv,
) -> Option<&'a WebView> {
    let tabs = profile_tabs(profile_id, active_tabs, env)?;
    tabs.active_tab()
        .webview
        .as_ref()
        .or_else(|| tabs.tabs().iter().find_map(|tab| tab.webview.as_ref()))
}

/// Asks the profile's open `lumen://extensions` tabs to re-fetch the extension list.
fn refresh_extensions_tabs(profile_id: &str, active_tabs: &TabManager, env: &BrowserEnv) {
    let Some(tabs) = profile_tabs(profile_id, active_tabs, env) else {
        return;
    };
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
