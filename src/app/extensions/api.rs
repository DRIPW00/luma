//! `/api/extensions*` endpoints served to `lumen://localhost/extensions`.
//!
//! The caller (`serve_internal_page`) has already checked the request origin and token.
//! Mutating endpoints return an `opId`; the page then reads that operation's result
//! from `GET /api/extensions`.

use super::store::{download_and_unpack_edge_crx, extension_launch_url, extract_edge_extension_id};
use super::{ExtensionCacheState, ExtensionEvent};
use crate::app::{AppEvent, json_response};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::borrow::Cow;
use std::sync::{Arc, Mutex};
use tao::event_loop::EventLoopProxy;
use wry::http::{Method, Request, Response};

const MAX_BODY_BYTES: usize = 4096;
const MAX_PATH_CHARS: usize = 1024;

type ApiResponse = Response<Cow<'static, [u8]>>;
type Cache = Arc<Mutex<ExtensionCacheState>>;

/// Returns `Some(response)` when `path` is an extensions endpoint, `None` otherwise.
pub(in crate::app) fn handle(
    req: &Request<Vec<u8>>,
    path: &str,
    method: &Method,
    cache: &Cache,
    proxy: &EventLoopProxy<AppEvent>,
) -> Option<ApiResponse> {
    let response = match (method, path) {
        (&Method::GET, "/api/extensions") => Ok(list(req, cache, proxy)),
        (&Method::POST, "/api/extensions/install") => install_folder(req, cache, proxy),
        (&Method::POST, "/api/extensions/install-edge") => install_from_store(req, cache, proxy),
        (&Method::POST, "/api/extensions/toggle") => toggle(req, cache, proxy),
        (&Method::POST, "/api/extensions/remove") => remove(req, cache, proxy),
        _ => return None,
    };
    Some(response.unwrap_or_else(|error| error))
}

fn send(proxy: &EventLoopProxy<AppEvent>, event: ExtensionEvent) {
    let _ = proxy.send_event(AppEvent::Extension(event));
}

fn error_response(status: u16, message: &str) -> ApiResponse {
    json_response(
        status,
        serde_json::json!({ "ok": false, "error": message })
            .to_string()
            .into_bytes(),
    )
}

fn parse_body<T: DeserializeOwned>(body: &[u8]) -> Result<T, (u16, &'static str)> {
    if body.len() > MAX_BODY_BYTES {
        return Err((413, "payload too large"));
    }
    serde_json::from_slice(body).map_err(|_| (400, "invalid json"))
}

fn read_body<T: DeserializeOwned>(req: &Request<Vec<u8>>) -> Result<T, ApiResponse> {
    parse_body(req.body()).map_err(|(status, message)| error_response(status, message))
}

/// Registers a pending operation, returning its ID and the `{"ok":true,"opId":…}` reply.
fn begin_op(cache: &Cache) -> Result<(u64, ApiResponse), ApiResponse> {
    let op_id = cache
        .lock()
        .map(|mut state| state.begin_op())
        .map_err(|_| error_response(500, "extension state unavailable"))?;
    let body = serde_json::json!({ "ok": true, "opId": op_id });
    Ok((op_id, json_response(200, body.to_string().into_bytes())))
}

fn wants_sync(query: Option<&str>) -> bool {
    query.is_some_and(|qs| {
        url::form_urlencoded::parse(qs.as_bytes()).any(|(k, v)| k == "sync" && v == "1")
    })
}

fn list(req: &Request<Vec<u8>>, cache: &Cache, proxy: &EventLoopProxy<AppEvent>) -> ApiResponse {
    if wants_sync(req.uri().query()) {
        send(proxy, ExtensionEvent::Sync);
    }
    let Ok(state) = cache.lock() else {
        return error_response(500, "extension state unavailable");
    };
    let items: Vec<serde_json::Value> = state
        .items
        .iter()
        .map(|ext| {
            serde_json::json!({
                "id": ext.id,
                "name": ext.name,
                "enabled": ext.enabled,
                "launchUrl": extension_launch_url(&ext.id),
            })
        })
        .collect();
    let body = serde_json::json!({
        "items": items,
        "listError": state.list_error,
        "ops": state.ops,
    });
    json_response(200, body.to_string().into_bytes())
}

fn install_folder(
    req: &Request<Vec<u8>>,
    cache: &Cache,
    proxy: &EventLoopProxy<AppEvent>,
) -> Result<ApiResponse, ApiResponse> {
    #[derive(Deserialize)]
    struct InstallReq {
        path: String,
    }
    let parsed: InstallReq = read_body(req)?;
    let path = parsed.path.trim().trim_matches('"').to_string();
    if path.is_empty() || path.len() > MAX_PATH_CHARS {
        return Err(error_response(400, "invalid path"));
    }
    let (op_id, response) = begin_op(cache)?;
    send(proxy, ExtensionEvent::Install { op_id, path });
    Ok(response)
}

fn install_from_store(
    req: &Request<Vec<u8>>,
    cache: &Cache,
    proxy: &EventLoopProxy<AppEvent>,
) -> Result<ApiResponse, ApiResponse> {
    #[derive(Deserialize)]
    struct InstallEdgeReq {
        target: String,
    }
    let parsed: InstallEdgeReq = read_body(req)?;
    let Some(ext_id) = extract_edge_extension_id(&parsed.target) else {
        return Err(error_response(
            400,
            "Enter a valid Edge Add-ons / Chrome Web Store URL or 32-character extension ID",
        ));
    };
    let prefer_cws = parsed
        .target
        .to_ascii_lowercase()
        .contains("chromewebstore.google.com");
    let (op_id, response) = begin_op(cache)?;
    let p = proxy.clone();
    std::thread::spawn(move || match download_and_unpack_edge_crx(&ext_id, prefer_cws) {
        Ok(dir) => send(
            &p,
            ExtensionEvent::Install {
                op_id,
                path: dir.to_string_lossy().into_owned(),
            },
        ),
        Err(err) => send(
            &p,
            ExtensionEvent::OpDone {
                op_id,
                result: Err(err),
            },
        ),
    });
    Ok(response)
}

fn toggle(
    req: &Request<Vec<u8>>,
    cache: &Cache,
    proxy: &EventLoopProxy<AppEvent>,
) -> Result<ApiResponse, ApiResponse> {
    #[derive(Deserialize)]
    struct ToggleReq {
        id: String,
        enabled: bool,
    }
    let parsed: ToggleReq = read_body(req)?;
    if parsed.id.trim().is_empty() {
        return Err(error_response(400, "missing id"));
    }
    let (op_id, response) = begin_op(cache)?;
    send(
        proxy,
        ExtensionEvent::Toggle {
            op_id,
            id: parsed.id,
            enabled: parsed.enabled,
        },
    );
    Ok(response)
}

fn remove(
    req: &Request<Vec<u8>>,
    cache: &Cache,
    proxy: &EventLoopProxy<AppEvent>,
) -> Result<ApiResponse, ApiResponse> {
    #[derive(Deserialize)]
    struct RemoveReq {
        id: String,
    }
    let parsed: RemoveReq = read_body(req)?;
    if parsed.id.trim().is_empty() {
        return Err(error_response(400, "missing id"));
    }
    let (op_id, response) = begin_op(cache)?;
    send(
        proxy,
        ExtensionEvent::Remove {
            op_id,
            id: parsed.id,
        },
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_requires_the_exact_query_parameter() {
        assert!(wants_sync(Some("sync=1")));
        assert!(wants_sync(Some("a=b&sync=1")));
        assert!(!wants_sync(Some("nosync=1")));
        assert!(!wants_sync(Some("sync=10")));
        assert!(!wants_sync(None));
    }

    #[test]
    fn rejects_oversized_and_malformed_bodies() {
        let big = vec![b' '; MAX_BODY_BYTES + 1];
        assert_eq!(
            parse_body::<serde_json::Value>(&big).unwrap_err().0,
            413
        );
        assert_eq!(
            parse_body::<serde_json::Value>(b"{oops").unwrap_err().0,
            400
        );
    }
}
