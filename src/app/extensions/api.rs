//! `/api/extensions*` endpoints served to `lumen://localhost/extensions`.
//!
//! The caller (`serve_internal_page`) has already checked the request origin and token.

use super::store::{download_and_unpack_edge_crx, extension_launch_url, extract_edge_extension_id};
use super::{ExtensionCacheState, ExtensionEvent};
use crate::app::{AppEvent, json_response};
use serde::Deserialize;
use std::borrow::Cow;
use std::sync::{Arc, Mutex};
use tao::event_loop::EventLoopProxy;
use wry::http::{Method, Request, Response};

type ApiResponse = Response<Cow<'static, [u8]>>;

/// Returns `Some(response)` when `path` is an extensions endpoint, `None` otherwise.
pub(in crate::app) fn handle(
    req: &Request<Vec<u8>>,
    path: &str,
    method: &Method,
    extensions_cache: &Arc<Mutex<ExtensionCacheState>>,
    proxy: &EventLoopProxy<AppEvent>,
) -> Option<ApiResponse> {
    let response = match (method, path) {
        (&Method::GET, "/api/extensions") => list(req, extensions_cache, proxy),
        (&Method::POST, "/api/extensions/install") => install_folder(req, proxy),
        (&Method::POST, "/api/extensions/install-edge") => install_from_store(req, proxy),
        (&Method::POST, "/api/extensions/toggle") => toggle(req, proxy),
        (&Method::POST, "/api/extensions/remove") => remove(req, proxy),
        _ => return None,
    };
    Some(response)
}

fn send(proxy: &EventLoopProxy<AppEvent>, event: ExtensionEvent) {
    let _ = proxy.send_event(AppEvent::Extension(event));
}

fn list(
    req: &Request<Vec<u8>>,
    extensions_cache: &Arc<Mutex<ExtensionCacheState>>,
    proxy: &EventLoopProxy<AppEvent>,
) -> ApiResponse {
    if req
        .uri()
        .query()
        .is_some_and(|qs| qs.contains("sync=1"))
    {
        send(proxy, ExtensionEvent::Sync);
    }
    let (items, error) = extensions_cache
        .lock()
        .map(|g| (g.items.clone(), g.last_error.clone()))
        .unwrap_or_default();
    let enriched: Vec<serde_json::Value> = items
        .into_iter()
        .map(|ext| {
            let launch_url = extension_launch_url(&ext.id);
            serde_json::json!({
                "id": ext.id,
                "name": ext.name,
                "enabled": ext.enabled,
                "launchUrl": launch_url,
            })
        })
        .collect();
    let bytes = serde_json::json!({ "items": enriched, "error": error })
        .to_string()
        .into_bytes();
    json_response(200, bytes)
}

fn install_folder(req: &Request<Vec<u8>>, proxy: &EventLoopProxy<AppEvent>) -> ApiResponse {
    #[derive(Deserialize)]
    struct InstallReq {
        path: String,
    }
    if req.body().len() > 4096 {
        return json_response(413, br#"{"ok":false,"error":"payload too large"}"#.to_vec());
    }
    let Ok(parsed) = serde_json::from_slice::<InstallReq>(req.body()) else {
        return json_response(400, br#"{"ok":false,"error":"invalid json"}"#.to_vec());
    };
    let p = parsed.path.trim().trim_matches('"').to_string();
    if p.is_empty() || p.len() > 1024 {
        return json_response(400, br#"{"ok":false,"error":"invalid path"}"#.to_vec());
    }
    send(proxy, ExtensionEvent::Install { path: p });
    json_response(200, br#"{"ok":true}"#.to_vec())
}

fn install_from_store(req: &Request<Vec<u8>>, proxy: &EventLoopProxy<AppEvent>) -> ApiResponse {
    #[derive(Deserialize)]
    struct InstallEdgeReq {
        target: String,
    }
    if req.body().len() > 4096 {
        return json_response(413, br#"{"ok":false,"error":"payload too large"}"#.to_vec());
    }
    let Ok(parsed) = serde_json::from_slice::<InstallEdgeReq>(req.body()) else {
        return json_response(400, br#"{"ok":false,"error":"invalid json"}"#.to_vec());
    };
    let Some(ext_id) = extract_edge_extension_id(&parsed.target) else {
        return json_response(
            400,
            br#"{"ok":false,"error":"Enter a valid Edge Add-ons / Chrome Web Store URL or 32-character extension ID"}"#.to_vec(),
        );
    };
    let prefer_cws = parsed
        .target
        .to_ascii_lowercase()
        .contains("chromewebstore.google.com");
    let p = proxy.clone();
    std::thread::spawn(move || match download_and_unpack_edge_crx(&ext_id, prefer_cws) {
        Ok(dir) => send(
            &p,
            ExtensionEvent::Install {
                path: dir.to_string_lossy().into_owned(),
            },
        ),
        Err(err) => send(&p, ExtensionEvent::OpDone(Err(err))),
    });
    json_response(200, br#"{"ok":true}"#.to_vec())
}

fn toggle(req: &Request<Vec<u8>>, proxy: &EventLoopProxy<AppEvent>) -> ApiResponse {
    #[derive(Deserialize)]
    struct ToggleReq {
        id: String,
        enabled: bool,
    }
    let Ok(parsed) = serde_json::from_slice::<ToggleReq>(req.body()) else {
        return json_response(400, br#"{"ok":false,"error":"invalid json"}"#.to_vec());
    };
    if parsed.id.trim().is_empty() {
        return json_response(400, br#"{"ok":false,"error":"missing id"}"#.to_vec());
    }
    send(
        proxy,
        ExtensionEvent::Toggle {
            id: parsed.id,
            enabled: parsed.enabled,
        },
    );
    json_response(200, br#"{"ok":true}"#.to_vec())
}

fn remove(req: &Request<Vec<u8>>, proxy: &EventLoopProxy<AppEvent>) -> ApiResponse {
    #[derive(Deserialize)]
    struct RemoveReq {
        id: String,
    }
    let Ok(parsed) = serde_json::from_slice::<RemoveReq>(req.body()) else {
        return json_response(400, br#"{"ok":false,"error":"invalid json"}"#.to_vec());
    };
    if parsed.id.trim().is_empty() {
        return json_response(400, br#"{"ok":false,"error":"missing id"}"#.to_vec());
    }
    send(proxy, ExtensionEvent::Remove { id: parsed.id });
    json_response(200, br#"{"ok":true}"#.to_vec())
}
