//! Edge Add-ons / Chrome Web Store integration: extension ID parsing, CRX download,
//! and resolving an extension's options / popup page for the "Open" button.

use super::crx::unpack_crx_zip_to_dir;
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;
use url::Url;

fn is_crx_id_segment(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'a'..=b'p' | b'A'..=b'P'))
}

pub(super) fn extract_edge_extension_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if is_crx_id_segment(trimmed) {
        return Some(trimmed.to_ascii_lowercase());
    }
    let parsed = Url::parse(trimmed).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host != "microsoftedge.microsoft.com" && host != "chromewebstore.google.com" {
        return None;
    }
    parsed
        .path_segments()?
        .find(|seg| is_crx_id_segment(seg))
        .map(|s| s.to_ascii_lowercase())
}

pub(super) fn extension_launch_url(ext_id: &str) -> Option<String> {
    if !is_crx_id_segment(ext_id) {
        return None;
    }
    let manifest_path = crate::app::app_data_root()
        .join("extensions")
        .join(ext_id.to_ascii_lowercase())
        .join("manifest.json");
    let raw = std::fs::read_to_string(manifest_path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let rel = val
        .get("options_ui")
        .and_then(|o| o.get("page"))
        .and_then(|v| v.as_str())
        .or_else(|| val.get("options_page").and_then(|v| v.as_str()))
        .or_else(|| {
            val.get("action")
                .and_then(|a| a.get("default_popup"))
                .and_then(|v| v.as_str())
        })
        .or_else(|| {
            val.get("browser_action")
                .and_then(|a| a.get("default_popup"))
                .and_then(|v| v.as_str())
        })?
        .trim()
        .trim_start_matches('/');
    if rel.is_empty() || rel.contains("..") || rel.contains('\\') {
        return None;
    }
    Some(format!("chrome-extension://{}/{rel}", ext_id.to_ascii_lowercase()))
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

fn fetch_crx_bytes(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, String> {
    let mut resp = agent
        .get(url)
        .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0")
        .call()
        .map_err(|e| format!("Store download failed: {e}"))?;
    let mut bytes = Vec::new();
    resp.body_mut()
        .as_reader()
        .take(64 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("CRX read failed: {e}"))?;
    if !bytes.starts_with(b"Cr24") && !bytes.windows(4).any(|w| w == b"PK\x03\x04") {
        return Err("Store returned an invalid extension package".to_string());
    }
    Ok(bytes)
}

pub(super) fn download_and_unpack_edge_crx(ext_id: &str, prefer_cws: bool) -> Result<PathBuf, String> {
    let edge_url = format!(
        "https://edge.microsoft.com/extensionwebstorebase/v1/crx?response=redirect&prod=edgecrx&prodchannel=&x=id%3D{ext_id}%26installsource%3Dondemand%26uc"
    );
    let cws_url = format!(
        "https://clients2.google.com/service/update2/crx?response=redirect&prodversion=131.0.0.0&acceptformat=crx2,crx3&x=id%3D{ext_id}%26uc"
    );
    let agent = build_store_agent();
    let urls = if prefer_cws {
        [cws_url, edge_url]
    } else {
        [edge_url, cws_url]
    };
    let mut bytes = None;
    let mut last_err = String::from("Extension download failed");
    for u in urls {
        match fetch_crx_bytes(&agent, &u) {
            Ok(b) => {
                bytes = Some(b);
                break;
            }
            Err(err) => last_err = err,
        }
    }
    let bytes = bytes.ok_or(last_err)?;

    let dest = crate::app::app_data_root().join("extensions").join(ext_id);
    if dest.exists() {
        let _ = std::fs::remove_dir_all(&dest);
    }
    std::fs::create_dir_all(&dest).map_err(|e| format!("Extensions dir error: {e}"))?;
    unpack_crx_zip_to_dir(&bytes, &dest)?;
    if !dest.join("manifest.json").is_file() {
        return Err("Downloaded package did not contain manifest.json".to_string());
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_edge_extension_id_from_url_or_bare_id() {
        assert_eq!(
            extract_edge_extension_id("odfafepnkmbhccpbejgmiehpchacaeak"),
            Some("odfafepnkmbhccpbejgmiehpchacaeak".to_string())
        );
        assert_eq!(
            extract_edge_extension_id(
                "https://microsoftedge.microsoft.com/addons/detail/ublock-origin/ODFAFEPNKMBHCCPBEJGMIEHPCHACAEAK?hl=en-US"
            ),
            Some("odfafepnkmbhccpbejgmiehpchacaeak".to_string())
        );
        assert_eq!(extract_edge_extension_id("https://evil.example/abc"), None);
        assert_eq!(extract_edge_extension_id("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"), None);
    }
}
