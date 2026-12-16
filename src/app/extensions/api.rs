//! `/api/extensions*` endpoints served to `lumen://localhost/extensions`.
//!
//! The caller (`serve_internal_page`) has already checked the request origin and token.
//! Mutating endpoints return an `opId`; the page then reads that operation's result
//! from `GET /api/extensions`.

use super::registry::{self, Origin, Registry};
use super::store::{download_and_unpack_edge_crx, extension_launch_url, extract_edge_extension_id};
use super::{ExtensionCacheState, ExtensionEvent};
use crate::app::{AppEvent, json_response};
use crate::profiles::ProfileManager;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tao::event_loop::EventLoopProxy;
use wry::http::{Method, Request, Response};

const MAX_BODY_BYTES: usize = 4096;
const MAX_PATH_CHARS: usize = 1024;

type ApiResponse = Response<Cow<'static, [u8]>>;

/// What the endpoints need to know about the profile whose page is asking.
pub(in crate::app) struct ApiContext<'a> {
    pub cache: &'a Arc<Mutex<ExtensionCacheState>>,
    pub profiles: &'a Arc<Mutex<ProfileManager>>,
    pub proxy: &'a EventLoopProxy<AppEvent>,
    pub profile_id: &'a str,
    pub is_private: bool,
}

/// Returns `Some(response)` when `path` is an extensions endpoint, `None` otherwise.
pub(in crate::app) fn handle(
    req: &Request<Vec<u8>>,
    path: &str,
    method: &Method,
    ctx: &ApiContext,
) -> Option<ApiResponse> {
    if path.starts_with("/api/extensions")
        && let Some(reason) = unavailable(ctx)
    {
        return Some(error_response(501, reason));
    }
    let response = match (method, path) {
        (&Method::GET, "/api/extensions") => list(req, ctx),
        (&Method::POST, "/api/extensions/install") => install_folder(req, ctx),
        (&Method::POST, "/api/extensions/install-edge") => install_from_store(req, ctx),
        (&Method::POST, "/api/extensions/toggle") => toggle(req, ctx),
        (&Method::POST, "/api/extensions/remove") => remove(req, ctx),
        _ => return None,
    };
    Some(response.unwrap_or_else(|error| error))
}

/// Why extensions cannot be used here, if they cannot.
fn unavailable(ctx: &ApiContext) -> Option<&'static str> {
    if !cfg!(target_os = "windows") {
        Some("Extensions are only supported on Windows")
    } else if ctx.is_private {
        Some("Extensions are turned off in private profiles")
    } else {
        None
    }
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

fn profile_dir(ctx: &ApiContext) -> Result<PathBuf, ApiResponse> {
    super::profile_dir(ctx.profiles, ctx.profile_id)
        .ok_or_else(|| error_response(404, "profile not found"))
}

fn started(op_id: u64) -> ApiResponse {
    let body = serde_json::json!({ "ok": true, "opId": op_id });
    json_response(200, body.to_string().into_bytes())
}

/// Registers a pending operation on `target`. A request for something already in
/// progress is answered with the running operation's ID.
fn begin_op(ctx: &ApiContext, target: &str) -> Result<u64, ApiResponse> {
    let mut cache = ctx
        .cache
        .lock()
        .map_err(|_| error_response(500, "extension state unavailable"))?;
    cache
        .profile(ctx.profile_id)
        .begin_op(target)
        .map_err(started)
}

fn wants_sync(query: Option<&str>) -> bool {
    query.is_some_and(|qs| {
        url::form_urlencoded::parse(qs.as_bytes()).any(|(k, v)| k == "sync" && v == "1")
    })
}

fn list(req: &Request<Vec<u8>>, ctx: &ApiContext) -> Result<ApiResponse, ApiResponse> {
    if wants_sync(req.uri().query()) {
        send(
            ctx.proxy,
            ExtensionEvent::Sync {
                profile_id: ctx.profile_id.to_string(),
            },
        );
    }
    let registry = Registry::load(&profile_dir(ctx)?);
    let mut cache = ctx
        .cache
        .lock()
        .map_err(|_| error_response(500, "extension state unavailable"))?;
    let state = cache.profile(ctx.profile_id);
    let items: Vec<serde_json::Value> = state
        .items
        .iter()
        .map(|ext| {
            let launch_url = match registry.find(&ext.id) {
                Some(record) => record
                    .page
                    .as_ref()
                    .map(|page| format!("chrome-extension://{}/{page}", ext.id)),
                // Installed before the registry existed.
                None => extension_launch_url(&ext.id),
            };
            serde_json::json!({
                "id": ext.id,
                "name": ext.name,
                "enabled": ext.enabled,
                "launchUrl": launch_url,
            })
        })
        .collect();
    let body = serde_json::json!({
        "items": items,
        "listError": state.list_error,
        "ops": state.ops,
    });
    Ok(json_response(200, body.to_string().into_bytes()))
}

/// Prepares the extension files off the UI thread, then asks the app to load them.
fn prepare_in_background(
    ctx: &ApiContext,
    profile_dir: PathBuf,
    origin: Origin,
    op_id: u64,
    fill: impl FnOnce(&Path) -> Result<(), String> + Send + 'static,
) {
    let proxy = ctx.proxy.clone();
    let profile_id = ctx.profile_id.to_string();
    std::thread::spawn(move || {
        let event = match registry::prepare(&profile_dir, origin, op_id, fill) {
            Ok(prepared) => ExtensionEvent::Install {
                op_id,
                profile_id,
                prepared,
            },
            Err(err) => ExtensionEvent::OpDone {
                op_id,
                profile_id,
                result: Err(err),
            },
        };
        send(&proxy, event);
    });
}

fn install_folder(req: &Request<Vec<u8>>, ctx: &ApiContext) -> Result<ApiResponse, ApiResponse> {
    #[derive(Deserialize)]
    struct InstallReq {
        path: String,
    }
    let parsed: InstallReq = read_body(req)?;
    let path = parsed.path.trim().trim_matches('"');
    if path.is_empty() || path.len() > MAX_PATH_CHARS || !Path::new(path).is_absolute() {
        return Err(error_response(
            400,
            "Enter the full path of the extension folder",
        ));
    }
    let source = PathBuf::from(path);
    if !source.join("manifest.json").is_file() {
        return Err(error_response(
            400,
            "That folder does not contain manifest.json",
        ));
    }
    let canonical = source
        .canonicalize()
        .map_err(|_| error_response(400, "That folder cannot be opened"))?;
    let origin = Origin::Folder(canonical);
    let op_id = begin_op(ctx, &origin.key())?;
    let profile_id = ctx.profile_id.to_string();
    let event = match registry::in_place(source, origin) {
        Ok(prepared) => ExtensionEvent::Install {
            op_id,
            profile_id,
            prepared,
        },
        Err(err) => ExtensionEvent::OpDone {
            op_id,
            profile_id,
            result: Err(err),
        },
    };
    send(ctx.proxy, event);
    Ok(started(op_id))
}

fn install_from_store(
    req: &Request<Vec<u8>>,
    ctx: &ApiContext,
) -> Result<ApiResponse, ApiResponse> {
    #[derive(Deserialize)]
    struct InstallEdgeReq {
        target: String,
    }
    let parsed: InstallEdgeReq = read_body(req)?;
    start_store_install(ctx, &parsed.target).map(started)
}

/// Starts downloading and installing from a store URL or ID, returning the operation ID.
pub(super) fn start_store_install(ctx: &ApiContext, target: &str) -> Result<u64, ApiResponse> {
    if let Some(reason) = unavailable(ctx) {
        return Err(error_response(501, reason));
    }
    let Some((ext_id, store)) = extract_edge_extension_id(target) else {
        return Err(error_response(
            400,
            "Enter a valid Edge Add-ons / Chrome Web Store URL or 32-character extension ID",
        ));
    };
    let dir = profile_dir(ctx)?;
    let origin = Origin::Store(ext_id.clone());
    let op_id = begin_op(ctx, &origin.key())?;
    prepare_in_background(ctx, dir, origin, op_id, move |staging| {
        download_and_unpack_edge_crx(&ext_id, store, staging)
    });
    Ok(op_id)
}

fn toggle(req: &Request<Vec<u8>>, ctx: &ApiContext) -> Result<ApiResponse, ApiResponse> {
    #[derive(Deserialize)]
    struct ToggleReq {
        id: String,
        enabled: bool,
    }
    let parsed: ToggleReq = read_body(req)?;
    if parsed.id.trim().is_empty() {
        return Err(error_response(400, "missing id"));
    }
    let op_id = begin_op(ctx, &format!("id:{}", parsed.id))?;
    send(
        ctx.proxy,
        ExtensionEvent::Toggle {
            op_id,
            profile_id: ctx.profile_id.to_string(),
            id: parsed.id,
            enabled: parsed.enabled,
        },
    );
    Ok(started(op_id))
}

fn remove(req: &Request<Vec<u8>>, ctx: &ApiContext) -> Result<ApiResponse, ApiResponse> {
    #[derive(Deserialize)]
    struct RemoveReq {
        id: String,
    }
    let parsed: RemoveReq = read_body(req)?;
    if parsed.id.trim().is_empty() {
        return Err(error_response(400, "missing id"));
    }
    let op_id = begin_op(ctx, &format!("id:{}", parsed.id))?;
    send(
        ctx.proxy,
        ExtensionEvent::Remove {
            op_id,
            profile_id: ctx.profile_id.to_string(),
            id: parsed.id,
        },
    );
    Ok(started(op_id))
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
        assert_eq!(parse_body::<serde_json::Value>(&big).unwrap_err().0, 413);
        assert_eq!(
            parse_body::<serde_json::Value>(b"{oops").unwrap_err().0,
            400
        );
    }
}
