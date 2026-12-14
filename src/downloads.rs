use crate::adblock_resources::encode_base64;
use serde::Serialize;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub type DownloadId = u64;
const MAX_DOWNLOAD_ITEMS: usize = 100;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DownloadStatus {
    InProgress,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadItem {
    pub id: DownloadId,
    pub filename: String,
    pub url: String,
    pub path: String,
    pub received_bytes: i64,
    pub total_bytes: i64,
    pub status: DownloadStatus,
    pub created_at: i64,
}

pub struct DownloadManager {
    items: Vec<DownloadItem>,
}

impl DownloadManager {
    pub fn load(mut items: Vec<DownloadItem>) -> Self {
        items.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| b.id.cmp(&a.id)));
        items.truncate(MAX_DOWNLOAD_ITEMS);
        Self { items }
    }

    pub fn add_or_update(&mut self, item: DownloadItem) -> Option<DownloadItem> {
        if let Some(existing) = self.items.iter_mut().find(|d| d.id == item.id) {
            *existing = item.clone();
            return Some(item);
        }
        self.items.insert(0, item.clone());
        while self.items.len() > MAX_DOWNLOAD_ITEMS {
            if let Some(pos) = self
                .items
                .iter()
                .rposition(|d| d.status != DownloadStatus::InProgress)
            {
                self.items.remove(pos);
            } else {
                break;
            }
        }
        Some(item)
    }

    pub fn update_progress(
        &mut self,
        id: DownloadId,
        received_bytes: i64,
        total_bytes: i64,
    ) -> Option<DownloadItem> {
        let item = self.items.iter_mut().find(|d| d.id == id)?;
        item.received_bytes = received_bytes;
        if total_bytes > 0 {
            item.total_bytes = total_bytes;
        }
        Some(item.clone())
    }

    pub fn update_status(&mut self, id: DownloadId, status: DownloadStatus) -> Option<DownloadItem> {
        let item = self.items.iter_mut().find(|d| d.id == id)?;
        if item.status == DownloadStatus::Completed && status != DownloadStatus::Completed {
            return Some(item.clone());
        }
        item.status = status;
        if status == DownloadStatus::Completed && item.total_bytes > 0 {
            item.received_bytes = item.total_bytes;
        }
        Some(item.clone())
    }

    pub fn get(&self, id: DownloadId) -> Option<&DownloadItem> {
        self.items.iter().find(|d| d.id == id)
    }

    pub fn remove(&mut self, id: DownloadId) -> Option<DownloadItem> {
        let pos = self.items.iter().position(|d| d.id == id)?;
        Some(self.items.remove(pos))
    }

    pub fn items(&self) -> &[DownloadItem] {
        &self.items
    }

    pub fn has_active(&self) -> bool {
        self.items
            .iter()
            .any(|d| d.status == DownloadStatus::InProgress)
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn now_epoch_i64() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn default_download_dir() -> PathBuf {
    dirs::download_dir().unwrap_or_else(|| {
        dirs::home_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("Downloads")
    })
}

pub fn reveal_in_folder(path: &str) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let windir = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let explorer = windir.join("explorer.exe");
        let sanitized = path.replace('"', "");
        let _ = std::process::Command::new(explorer)
            .raw_arg(format!("/select,\"{sanitized}\""))
            .spawn();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
    }
}

pub fn is_executable_or_script(filename: &str) -> bool {
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "exe"
            | "msi"
            | "msix"
            | "bat"
            | "cmd"
            | "ps1"
            | "vbs"
            | "vbe"
            | "scr"
            | "lnk"
            | "jar"
            | "js"
            | "jse"
            | "com"
            | "pif"
            | "hta"
            | "reg"
            | "ws"
            | "wsf"
            | "wsh"
            | "dll"
            | "cpl"
            | "msc"
            | "chm"
            | "inf"
    )
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn sanitize_download_filename(raw: &str) -> String {
    let leaf = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim_matches(|c: char| c.is_control() || c == ' ' || c == '.');
    let cleaned: String = leaf
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    if cleaned.is_empty() {
        return "download".to_string();
    }
    let stem = Path::new(&cleaned)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_uppercase();
    let is_reserved = matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_reserved {
        format!("_{cleaned}")
    } else {
        cleaned
    }
}

pub fn media_kind_and_mime(filename: &str) -> (&'static str, &'static str, &'static str) {
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "png" => ("image", "image/png", "PNG"),
        "jpg" | "jpeg" => ("image", "image/jpeg", "JPEG"),
        "webp" => ("image", "image/webp", "WEBP"),
        "gif" => ("image", "image/gif", "GIF"),
        "svg" => ("image", "image/svg+xml", "SVG"),
        "bmp" => ("image", "image/bmp", "BMP"),
        "ico" => ("image", "image/x-icon", "ICO"),
        "avif" => ("image", "image/avif", "AVIF"),
        "mp4" => ("video", "video/mp4", "MP4"),
        "m4v" => ("video", "video/mp4", "M4V"),
        "webm" => ("video", "video/webm", "WEBM"),
        "mov" => ("video", "video/quicktime", "MOV"),
        "mkv" => ("video", "video/x-matroska", "MKV"),
        "ogv" => ("video", "video/ogg", "OGV"),
        "mp3" => ("audio", "audio/mpeg", "MP3"),
        "wav" => ("audio", "audio/wav", "WAV"),
        "flac" => ("audio", "audio/flac", "FLAC"),
        "m4a" => ("audio", "audio/mp4", "M4A"),
        "aac" => ("audio", "audio/aac", "AAC"),
        "ogg" => ("audio", "audio/ogg", "OGG"),
        "opus" => ("audio", "audio/ogg", "OPUS"),
        "pdf" => ("pdf", "application/pdf", "PDF"),
        "zip" => ("archive", "application/zip", "ZIP"),
        "7z" => ("archive", "application/x-7z-compressed", "7Z"),
        "rar" => ("archive", "application/vnd.rar", "RAR"),
        "tar" => ("archive", "application/x-tar", "TAR"),
        "gz" => ("archive", "application/gzip", "GZ"),
        "xz" => ("archive", "application/x-xz", "XZ"),
        "crx" => ("archive", "application/x-chrome-extension", "CRX"),
        "exe" => ("executable", "application/octet-stream", "EXE"),
        "msi" => ("executable", "application/octet-stream", "MSI"),
        "msix" => ("executable", "application/octet-stream", "MSIX"),
        "bat" => ("executable", "text/plain; charset=utf-8", "BAT"),
        "cmd" => ("executable", "text/plain; charset=utf-8", "CMD"),
        "ps1" => ("executable", "text/plain; charset=utf-8", "PS1"),
        "txt" => ("document", "text/plain; charset=utf-8", "TXT"),
        "md" => ("document", "text/plain; charset=utf-8", "MD"),
        "json" => ("document", "application/json; charset=utf-8", "JSON"),
        "csv" => ("document", "text/csv; charset=utf-8", "CSV"),
        "log" => ("document", "text/plain; charset=utf-8", "LOG"),
        "rs" => ("document", "text/plain; charset=utf-8", "RS"),
        "js" => ("executable", "text/plain; charset=utf-8", "JS"),
        "ts" => ("document", "text/plain; charset=utf-8", "TS"),
        "html" => ("document", "text/html; charset=utf-8", "HTML"),
        "css" => ("document", "text/css; charset=utf-8", "CSS"),
        "xml" => ("document", "application/xml; charset=utf-8", "XML"),
        _ => ("file", "application/octet-stream", "FILE"),
    }
}

/// Extracts an embedded ID3v2 APIC cover image from an MP3 file if present.
pub fn extract_mp3_cover_data_url(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut header = [0u8; 10];
    file.read_exact(&mut header).ok()?;
    if &header[0..3] != b"ID3" {
        return None;
    }
    let version = header[3];
    if !(3..=4).contains(&version) {
        return None;
    }
    let tag_size = (((header[6] & 0x7F) as usize) << 21)
        | (((header[7] & 0x7F) as usize) << 14)
        | (((header[8] & 0x7F) as usize) << 7)
        | ((header[9] & 0x7F) as usize);
    let capped = tag_size.min(8 * 1024 * 1024);
    let mut body = Vec::new();
    let mut limited = file.take(capped as u64);
    limited.read_to_end(&mut body).ok()?;

    let mut pos = 0usize;
    while pos + 10 <= body.len() {
        let frame_id = &body[pos..pos + 4];
        if frame_id == [0, 0, 0, 0] {
            break;
        }
        let fsize = if version == 4 {
            (((body[pos + 4] & 0x7F) as usize) << 21)
                | (((body[pos + 5] & 0x7F) as usize) << 14)
                | (((body[pos + 6] & 0x7F) as usize) << 7)
                | ((body[pos + 7] & 0x7F) as usize)
        } else {
            u32::from_be_bytes([body[pos + 4], body[pos + 5], body[pos + 6], body[pos + 7]])
                as usize
        };
        pos += 10;
        let Some(end_pos) = pos.checked_add(fsize) else {
            break;
        };
        if fsize == 0 || end_pos > body.len() {
            break;
        }
        if frame_id == b"APIC" && fsize > 4 {
            let frame = &body[pos..end_pos];
            let enc = frame[0];
            let rest = &frame[1..];
            let mime_end = rest.iter().position(|&b| b == 0)?;
            let after_mime = &rest[mime_end + 1..];
            if after_mime.is_empty() {
                return None;
            }
            let after_type = &after_mime[1..];
            let desc_end = if enc == 1 || enc == 2 {
                let mut i = 0;
                let mut found = None;
                while i + 1 < after_type.len() {
                    if after_type[i] == 0 && after_type[i + 1] == 0 {
                        found = Some(i + 2);
                        break;
                    }
                    i += 2;
                }
                found?
            } else {
                after_type.iter().position(|&b| b == 0)? + 1
            };
            let img_bytes = &after_type[desc_end..];
            if img_bytes.is_empty() || img_bytes.len() > 6 * 1024 * 1024 {
                return None;
            }
            let safe_mime = detect_raster_image_mime(img_bytes)?;
            let b64 = encode_base64(img_bytes);
            return Some(format!("data:{safe_mime};base64,{b64}"));
        }
        pos = end_pos;
    }
    None
}

fn detect_raster_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloads_manager_orders_updates_and_removes() {
        let mut mgr = DownloadManager::load(vec![DownloadItem {
            id: 1,
            filename: "old.png".to_string(),
            url: "https://example.com/old.png".to_string(),
            path: "C:\\old.png".to_string(),
            received_bytes: 100,
            total_bytes: 100,
            status: DownloadStatus::Completed,
            created_at: 10,
        }]);
        mgr.add_or_update(DownloadItem {
            id: 2,
            filename: "clip.mp4".to_string(),
            url: "https://example.com/clip.mp4".to_string(),
            path: "C:\\clip.mp4".to_string(),
            received_bytes: 50,
            total_bytes: 200,
            status: DownloadStatus::InProgress,
            created_at: 20,
        });
        assert!(mgr.has_active());
        assert_eq!(mgr.items()[0].id, 2);
        mgr.update_progress(2, 200, 200);
        mgr.update_status(2, DownloadStatus::Completed);
        assert!(!mgr.has_active());
        assert!(mgr.remove(1).is_some());
        assert_eq!(mgr.items().len(), 1);
    }

    #[test]
    fn resolves_media_kinds_and_mimes() {
        assert_eq!(media_kind_and_mime("movie.mp4"), ("video", "video/mp4", "MP4"));
        assert_eq!(media_kind_and_mime("cover.webp"), ("image", "image/webp", "WEBP"));
        assert_eq!(media_kind_and_mime("song.mp3"), ("audio", "audio/mpeg", "MP3"));
        assert_eq!(media_kind_and_mime("spec.pdf"), ("pdf", "application/pdf", "PDF"));
    }

    #[test]
    fn hardens_download_filenames_and_executable_list() {
        assert!(is_executable_or_script("payload.dll"));
        assert!(is_executable_or_script("setup.inf"));
        assert!(is_executable_or_script("task.wsh"));
        assert!(!is_executable_or_script("photo.png"));

        assert_eq!(sanitize_download_filename("..\\..\\CON.txt"), "_CON.txt");
        assert_eq!(sanitize_download_filename("nul"), "_nul");
        assert_eq!(sanitize_download_filename("report:final?.pdf"), "report_final_.pdf");
        assert_eq!(sanitize_download_filename("..."), "download");
    }
}
