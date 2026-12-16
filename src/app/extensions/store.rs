//! Edge Add-ons / Chrome Web Store integration: extension ID parsing, CRX download,
//! and resolving an extension's options / popup page for the "Open" button.

use super::crx::{crx3_public_key, unpack_crx_zip_to_dir};
use std::io::Read;
use std::path::Path;
use std::time::Duration;
use url::Url;

const MAX_PACKAGE_BYTES: u64 = 64 * 1024 * 1024;
/// Used when the installed WebView2 version cannot be read.
const FALLBACK_VERSION: &str = "131.0.0.0";

/// The version the stores should pick a package for.
fn browser_version(runtime: Option<String>) -> String {
    runtime
        .and_then(|v| v.split_whitespace().next().map(str::to_string))
        .filter(|v| v.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
        .unwrap_or_else(|| FALLBACK_VERSION.to_string())
}

fn user_agent(version: &str) -> String {
    format!(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{version} Safari/537.36 Edg/{version}"
    )
}

fn is_crx_id_segment(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'a'..=b'p' | b'A'..=b'P'))
}

/// Which store a package should be requested from first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Store {
    Edge,
    Chrome,
}

/// Reads an extension ID from a bare ID or a store detail page URL.
pub(super) fn extract_edge_extension_id(raw: &str) -> Option<(String, Store)> {
    let trimmed = raw.trim();
    if is_crx_id_segment(trimmed) {
        return Some((trimmed.to_ascii_lowercase(), Store::Edge));
    }
    let parsed = Url::parse(trimmed).ok()?;
    let segments: Vec<&str> = parsed.path_segments()?.collect();
    let store = match parsed.host_str()?.to_ascii_lowercase().as_str() {
        "microsoftedge.microsoft.com" => Store::Edge,
        "chromewebstore.google.com" => Store::Chrome,
        // Links to the previous Chrome Web Store address are still common.
        "chrome.google.com" if segments.first() == Some(&"webstore") => Store::Chrome,
        _ => return None,
    };
    // Detail pages are `…/detail/<slug>/<id>` or `…/detail/<id>`.
    let after = &segments[segments.iter().position(|s| *s == "detail")? + 1..];
    [after.get(1), after.first()]
        .into_iter()
        .flatten()
        .find(|segment| is_crx_id_segment(segment))
        .map(|id| (id.to_ascii_lowercase(), store))
}

/// Launch URL of an extension installed into the old shared `extensions/<id>` folder.
pub(super) fn extension_launch_url(ext_id: &str) -> Option<String> {
    if !is_crx_id_segment(ext_id) {
        return None;
    }
    let manifest_path = crate::app::app_data_root()
        .join("extensions")
        .join(ext_id.to_ascii_lowercase())
        .join("manifest.json");
    let manifest = parse_manifest(&std::fs::read_to_string(manifest_path).ok()?)?;
    let page = launch_page(&manifest)?;
    Some(format!(
        "chrome-extension://{}/{page}",
        ext_id.to_ascii_lowercase()
    ))
}

pub(super) fn parse_manifest(raw: &str) -> Option<serde_json::Value> {
    // Chromium accepts a UTF-8 byte order mark; serde_json does not.
    serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()
}

/// The options page named by a manifest, opened by the "Open" button.
pub(super) fn launch_page(manifest: &serde_json::Value) -> Option<String> {
    first_page(manifest, &["/options_ui/page", "/options_page"])
}

/// The toolbar popup named by a manifest.
pub(super) fn popup_page(manifest: &serde_json::Value) -> Option<String> {
    first_page(
        manifest,
        &["/action/default_popup", "/browser_action/default_popup"],
    )
}

fn first_page(manifest: &serde_json::Value, pointers: &[&str]) -> Option<String> {
    pointers
        .iter()
        .filter_map(|pointer| manifest.pointer(pointer)?.as_str())
        .map(|page| page.trim().trim_start_matches('/'))
        .find(|page| {
            !page.is_empty() && !page.contains('\\') && !page.split('/').any(|part| part == "..")
        })
        .map(str::to_string)
}

/// Writes the store's public key into the manifest so that the unpacked
/// extension keeps its store ID instead of getting one based on its folder.
fn add_manifest_key(dir: &Path, public_key: &[u8]) -> Result<(), String> {
    let path = dir.join("manifest.json");
    let raw =
        std::fs::read_to_string(&path).map_err(|e| format!("Reading manifest failed: {e}"))?;
    let Some(mut manifest) = parse_manifest(&raw) else {
        // Chromium also allows comments in manifests; leave such a file as it is.
        return Ok(());
    };
    let Some(fields) = manifest.as_object_mut() else {
        return Err("manifest.json is not a JSON object".to_string());
    };
    fields.insert(
        "key".to_string(),
        crate::adblock_resources::encode_base64(public_key).into(),
    );
    let bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    std::fs::write(&path, bytes).map_err(|e| format!("Writing manifest failed: {e}"))
}

/// HTTP client for package downloads. Extension packages can be tens of megabytes,
/// so each stage has its own generous limit instead of one short overall timeout.
fn build_store_agent() -> ureq::Agent {
    let tls_config = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls_config)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(300)))
        .build()
        .into()
}

fn fetch_crx_bytes(agent: &ureq::Agent, url: &str, version: &str) -> Result<Vec<u8>, String> {
    let mut resp = agent
        .get(url)
        .header("User-Agent", user_agent(version))
        .call()
        .map_err(|e| format!("Store download failed: {e}"))?;
    read_package(resp.body_mut().as_reader(), MAX_PACKAGE_BYTES)
}

/// Reads a downloaded package, rejecting one that is too large or is not a CRX / ZIP.
fn read_package(reader: impl Read, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("CRX read failed: {e}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!(
            "Extension package is larger than {} MB",
            limit / (1024 * 1024)
        ));
    }
    if !bytes.starts_with(b"Cr24") && !bytes.starts_with(b"PK\x03\x04") {
        return Err("Store returned an invalid extension package".to_string());
    }
    Ok(bytes)
}

pub(super) fn download_and_unpack_edge_crx(
    ext_id: &str,
    store: Store,
    dest: &Path,
) -> Result<(), String> {
    let version = browser_version(wry::webview_version().ok());
    let edge_url = format!(
        "https://edge.microsoft.com/extensionwebstorebase/v1/crx?response=redirect&prod=edgecrx&prodchannel=&x=id%3D{ext_id}%26installsource%3Dondemand%26uc"
    );
    let cws_url = format!(
        "https://clients2.google.com/service/update2/crx?response=redirect&prodversion={version}&acceptformat=crx2,crx3&x=id%3D{ext_id}%26uc"
    );
    let agent = build_store_agent();
    let edge = ("Edge Add-ons", edge_url);
    let chrome = ("Chrome Web Store", cws_url);
    let sources = match store {
        Store::Edge => [edge, chrome],
        Store::Chrome => [chrome, edge],
    };
    let mut bytes = None;
    let mut errors = Vec::new();
    for (name, url) in sources {
        match fetch_crx_bytes(&agent, &url, &version) {
            Ok(b) => {
                bytes = Some(b);
                break;
            }
            Err(err) => errors.push(format!("{name}: {err}")),
        }
    }
    let bytes = bytes.ok_or_else(|| errors.join("; "))?;

    unpack_crx_zip_to_dir(&bytes, dest)?;
    if !dest.join("manifest.json").is_file() {
        return Err("Downloaded package did not contain manifest.json".to_string());
    }
    if let Some(key) = crx3_public_key(&bytes, ext_id) {
        add_manifest_key(dest, key)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "cjpalhdlnbpafiamejdnhcphjbkeiagm";

    fn parsed(url: &str) -> Option<(String, Store)> {
        extract_edge_extension_id(url)
    }

    #[test]
    fn extracts_edge_extension_id_from_url_or_bare_id() {
        assert_eq!(parsed(ID), Some((ID.to_string(), Store::Edge)));
        assert_eq!(
            parsed(
                "https://microsoftedge.microsoft.com/addons/detail/ublock-origin/ODFAFEPNKMBHCCPBEJGMIEHPCHACAEAK?hl=en-US"
            ),
            Some(("odfafepnkmbhccpbejgmiehpchacaeak".to_string(), Store::Edge))
        );
        assert_eq!(
            parsed("https://evil.example/detail/x/cjpalhdlnbpafiamejdnhcphjbkeiagm"),
            None
        );
        assert_eq!(parsed("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"), None);
    }

    #[test]
    fn accepts_chrome_store_layouts_including_the_old_address() {
        let chrome = Some((ID.to_string(), Store::Chrome));
        for url in [
            format!("https://chromewebstore.google.com/detail/ublock-origin/{ID}"),
            format!("https://chromewebstore.google.com/detail/{ID}"),
            format!("https://chromewebstore.google.com/detail/ublock-origin/{ID}/reviews"),
            format!("https://chrome.google.com/webstore/detail/ublock-origin/{ID}"),
        ] {
            assert_eq!(parsed(&url), chrome, "{url}");
        }
    }

    #[test]
    fn a_slug_that_looks_like_an_id_is_not_taken_as_one() {
        let url = format!(
            "https://chromewebstore.google.com/detail/abcdefghijklmnopabcdefghijklmnop/{ID}"
        );
        assert_eq!(parsed(&url), Some((ID.to_string(), Store::Chrome)));
    }

    #[test]
    fn options_and_popup_pages_skip_empty_and_unsafe_entries() {
        let manifest = |json: &str| parse_manifest(json).unwrap();
        let both = manifest(
            r#"{"options_ui":{"page":""},"options_page":"o.html","action":{"default_popup":"/popup.html"}}"#,
        );
        assert_eq!(launch_page(&both), Some("o.html".to_string()));
        assert_eq!(popup_page(&both), Some("popup.html".to_string()));
        assert_eq!(
            launch_page(&manifest("\u{feff}{\"options_page\":\"options..html\"}")),
            Some("options..html".to_string())
        );
        assert_eq!(
            launch_page(&manifest(r#"{"options_page":"a/../../b.html"}"#)),
            None
        );
    }

    #[test]
    fn asks_the_stores_for_the_installed_runtime_version() {
        assert_eq!(
            browser_version(Some("140.0.3485.66".into())),
            "140.0.3485.66"
        );
        assert_eq!(
            browser_version(Some("141.0.1.0 canary".into())),
            "141.0.1.0"
        );
        assert_eq!(browser_version(Some("1&x=y".into())), FALLBACK_VERSION);
        assert_eq!(browser_version(None), FALLBACK_VERSION);
    }

    #[test]
    fn rejects_oversized_and_non_package_downloads() {
        assert!(read_package(&b"PK\x03\x04rest"[..], 8).is_ok());
        assert!(
            read_package(&b"PK\x03\x04rest!"[..], 8)
                .unwrap_err()
                .contains("larger")
        );
        assert!(read_package(&b"<html>PK\x03\x04"[..], 64).is_err());
    }
}
