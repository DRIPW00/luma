use crate::storage::{FavoriteEntry, StorageService};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const WEBKIT_TO_UNIX_EPOCH_SEC: i64 = 11_644_473_600;
const MAX_IMPORT_HISTORY: usize = 2_000;
const MAX_FAVORITES: usize = 8;
const MAX_BOOKMARKS_JSON_BYTES: u64 = 16 * 1024 * 1024;
const MAX_BOOKMARK_DEPTH: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BrowserKind {
    Chromium,
    Firefox,
}

#[derive(Debug, Clone)]
struct BrowserProfileSource {
    id: String,
    browser: String,
    profile_name: String,
    kind: BrowserKind,
    history_path: Option<PathBuf>,
    bookmarks_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedBrowserProfile {
    pub id: String,
    pub browser: String,
    pub profile_name: String,
    pub has_history: bool,
    pub has_favorites: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub browser: String,
    pub profile_name: String,
    pub history_imported: usize,
    pub favorites_imported: usize,
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        for suffix in ["-wal", "-shm"] {
            let mut side = self.0.as_os_str().to_os_string();
            side.push(suffix);
            let _ = std::fs::remove_file(PathBuf::from(side));
        }
    }
}

struct TempSqliteCopy {
    conn: Option<Connection>,
    _guard: TempFileGuard,
}

impl TempSqliteCopy {
    fn connection(&self) -> &Connection {
        self.conn.as_ref().expect("temp sqlite connection active")
    }
}

impl Drop for TempSqliteCopy {
    fn drop(&mut self) {
        // Drop SQLite handle before TempFileGuard unlinks the temp copy on Windows.
        self.conn.take();
    }
}

/// Detect installed browser profiles that contain importable history or bookmarks.
pub fn detect_browsers() -> Vec<DetectedBrowserProfile> {
    discover_sources()
        .into_iter()
        .map(|s| DetectedBrowserProfile {
            id: s.id,
            browser: s.browser,
            profile_name: s.profile_name,
            has_history: s.history_path.is_some(),
            has_favorites: s.bookmarks_path.is_some(),
        })
        .collect()
}

/// Import history and/or New Tab favorites from the selected browser profile into `storage`.
pub fn import_browser_data(
    profile_id: &str,
    import_history: bool,
    import_favorites: bool,
    storage: &StorageService,
) -> Result<ImportResult, String> {
    let source = discover_sources()
        .into_iter()
        .find(|s| s.id == profile_id)
        .ok_or_else(|| "Selected browser profile was not found".to_string())?;

    let mut history_imported = 0usize;
    let mut history_err: Option<String> = None;
    if import_history
        && let Some(hist_path) = source.history_path.as_deref() {
            let res = match source.kind {
                BrowserKind::Chromium => read_chromium_history(hist_path),
                BrowserKind::Firefox => read_firefox_history(hist_path),
            };
            match res {
                Ok(entries) => {
                    history_imported = storage.import_history_entries(&entries);
                }
                Err(e) => {
                    history_err = Some(e);
                }
            }
        }

    let mut favorites_imported = 0usize;
    let mut fav_err: Option<String> = None;
    if import_favorites {
        let res = match source.kind {
            BrowserKind::Chromium => source
                .bookmarks_path
                .as_deref()
                .map(read_chromium_bookmarks)
                .transpose()
                .map(|o| o.unwrap_or_default()),
            BrowserKind::Firefox => source
                .bookmarks_path
                .as_deref()
                .map(read_firefox_bookmarks)
                .transpose()
                .map(|o| o.unwrap_or_default()),
        };
        match res {
            Ok(candidates) if !candidates.is_empty() => {
                let mut settings = storage.load_settings();
                favorites_imported =
                    merge_favorites(&mut settings.favorites, &candidates, MAX_FAVORITES);
                if favorites_imported > 0
                    && let Err(e) = storage.save_settings(&settings)
                {
                    fav_err = Some(e);
                }
            }
            Ok(_) => {}
            Err(e) => {
                fav_err = Some(e);
            }
        }
    }

    if let (Some(he), true) = (&history_err, favorites_imported == 0 && !import_favorites) {
        return Err(he.clone());
    }
    if let (Some(he), Some(fe)) = (history_err, fav_err) {
        return Err(format!("{he}; {fe}"));
    }

    Ok(ImportResult {
        browser: source.browser,
        profile_name: source.profile_name,
        history_imported,
        favorites_imported,
    })
}

fn discover_sources() -> Vec<BrowserProfileSource> {
    let mut out = Vec::new();
    let roaming_app = dirs::config_dir();

    let mut chromium_roots: Vec<(&str, &str, PathBuf, bool)> = Vec::new();
    #[cfg(target_os = "windows")]
    {
        let local_app = dirs::data_local_dir();
        if let Some(ref local) = local_app {
            chromium_roots.push(("chrome", "Google Chrome", local.join(r"Google\Chrome\User Data"), false));
            chromium_roots.push(("edge", "Microsoft Edge", local.join(r"Microsoft\Edge\User Data"), false));
            chromium_roots.push(("brave", "Brave", local.join(r"BraveSoftware\Brave-Browser\User Data"), false));
            chromium_roots.push(("vivaldi", "Vivaldi", local.join(r"Vivaldi\User Data"), false));
            chromium_roots.push(("arc", "Arc", local.join(r"Arc\User Data"), false));
        }
        if let Some(ref roaming) = roaming_app {
            chromium_roots.push(("opera", "Opera", roaming.join(r"Opera Software\Opera Stable"), true));
            chromium_roots.push(("operagx", "Opera GX", roaming.join(r"Opera Software\Opera GX Stable"), true));
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(ref app_sup) = roaming_app {
        chromium_roots.push(("chrome", "Google Chrome", app_sup.join("Google/Chrome"), false));
        chromium_roots.push(("edge", "Microsoft Edge", app_sup.join("Microsoft Edge"), false));
        chromium_roots.push(("brave", "Brave", app_sup.join("BraveSoftware/Brave-Browser"), false));
        chromium_roots.push(("vivaldi", "Vivaldi", app_sup.join("Vivaldi"), false));
        chromium_roots.push(("arc", "Arc", app_sup.join("Arc/User Data"), false));
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    if let Some(ref cfg) = roaming_app {
        chromium_roots.push(("chrome", "Google Chrome", cfg.join("google-chrome"), false));
        chromium_roots.push(("chromium", "Chromium", cfg.join("chromium"), false));
        chromium_roots.push(("brave", "Brave", cfg.join("BraveSoftware/Brave-Browser"), false));
        chromium_roots.push(("edge", "Microsoft Edge", cfg.join("microsoft-edge"), false));
    }

    for (slug, label, root, single_dir) in chromium_roots {
        if !root.is_dir() {
            continue;
        }
        if single_dir {
            push_chromium_profile(&mut out, slug, label, "Default", &root);
            continue;
        }
        let default_dir = root.join("Default");
        if default_dir.is_dir() {
            push_chromium_profile(&mut out, slug, label, "Default", &default_dir);
        }
        if let Ok(entries) = std::fs::read_dir(&root) {
            let mut extra: Vec<(String, PathBuf)> = entries
                .filter_map(Result::ok)
                .filter_map(|e| {
                    let path = e.path();
                    let name = e.file_name().to_string_lossy().into_owned();
                    if path.is_dir() && name.starts_with("Profile ") {
                        Some((name, path))
                    } else {
                        None
                    }
                })
                .collect();
            extra.sort_by(|a, b| a.0.cmp(&b.0));
            for (prof_name, prof_dir) in extra {
                push_chromium_profile(&mut out, slug, label, &prof_name, &prof_dir);
            }
        }
    }

    let mut firefox_roots: Vec<(&str, &str, PathBuf)> = Vec::new();
    if let Some(ref roaming) = roaming_app {
        #[cfg(target_os = "windows")]
        {
            firefox_roots.push(("firefox", "Mozilla Firefox", roaming.join(r"Mozilla\Firefox\Profiles")));
            firefox_roots.push(("librewolf", "LibreWolf", roaming.join(r"librewolf\Profiles")));
            firefox_roots.push(("zen", "Zen Browser", roaming.join(r"zen\Profiles")));
        }
        #[cfg(target_os = "macos")]
        {
            firefox_roots.push(("firefox", "Mozilla Firefox", roaming.join("Firefox/Profiles")));
        }
        #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
        if let Some(home) = dirs::home_dir() {
            firefox_roots.push(("firefox", "Mozilla Firefox", home.join(".mozilla/firefox")));
        }
    }

    for (slug, label, root) in firefox_roots {
        if !root.is_dir() {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&root) {
            let mut dirs_list: Vec<(String, PathBuf)> = entries
                .filter_map(Result::ok)
                .filter_map(|e| {
                    let path = e.path();
                    if path.is_dir() {
                        Some((e.file_name().to_string_lossy().into_owned(), path))
                    } else {
                        None
                    }
                })
                .collect();
            dirs_list.sort_by(|a, b| a.0.cmp(&b.0));
            for (dir_name, dir_path) in dirs_list {
                let places = dir_path.join("places.sqlite");
                if places.is_file() {
                    let friendly = dir_name
                        .split('.')
                        .nth(1)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&dir_name)
                        .to_string();
                    out.push(BrowserProfileSource {
                        id: format!("{slug}:{dir_name}"),
                        browser: label.to_string(),
                        profile_name: friendly,
                        kind: BrowserKind::Firefox,
                        history_path: Some(places.clone()),
                        bookmarks_path: Some(places),
                    });
                }
            }
        }
    }

    out
}

fn push_chromium_profile(
    out: &mut Vec<BrowserProfileSource>,
    slug: &str,
    browser_label: &str,
    profile_name: &str,
    dir: &Path,
) {
    let hist = dir.join("History");
    let bkmk = dir.join("Bookmarks");
    let history_path = hist.is_file().then_some(hist);
    let bookmarks_path = bkmk.is_file().then_some(bkmk);
    if history_path.is_none() && bookmarks_path.is_none() {
        return;
    }
    out.push(BrowserProfileSource {
        id: format!("{slug}:{profile_name}"),
        browser: browser_label.to_string(),
        profile_name: profile_name.to_string(),
        kind: BrowserKind::Chromium,
        history_path,
        bookmarks_path,
    });
}

fn copy_sqlite_to_temp(src: &Path) -> Result<TempSqliteCopy, String> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = std::env::temp_dir().join(format!(
        "lumen_import_{}_{nonce}.sqlite",
        std::process::id()
    ));
    let guard = TempFileGuard(tmp.clone());
    std::fs::copy(src, &tmp).map_err(|e| format!("Failed reading browser database: {e}"))?;
    for suffix in ["-wal", "-shm"] {
        let mut src_side = src.as_os_str().to_os_string();
        src_side.push(suffix);
        let src_side_path = PathBuf::from(src_side);
        if src_side_path.is_file() {
            let mut tmp_side = tmp.as_os_str().to_os_string();
            tmp_side.push(suffix);
            let _ = std::fs::copy(&src_side_path, PathBuf::from(tmp_side));
        }
    }
    let conn = Connection::open_with_flags(
        &tmp,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("Failed opening copied database: {e}"))?;
    Ok(TempSqliteCopy {
        conn: Some(conn),
        _guard: guard,
    })
}

fn webkit_us_to_unix_sec(webkit_us: i64) -> i64 {
    if webkit_us <= 0 {
        return 0;
    }
    (webkit_us / 1_000_000 - WEBKIT_TO_UNIX_EPOCH_SEC).max(0)
}

fn is_importable_url(url: &str) -> bool {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://")) && trimmed.len() <= 2048
}

fn read_chromium_history(path: &Path) -> Result<Vec<(String, String, i64, i64)>, String> {
    let db = copy_sqlite_to_temp(path)?;
    let mut stmt = db
        .connection()
        .prepare(
            "SELECT url, title, visit_count, last_visit_time
             FROM urls
             WHERE hidden = 0
               AND (url LIKE 'http://%' OR url LIKE 'https://%')
             ORDER BY last_visit_time DESC
             LIMIT ?1",
        )
        .map_err(|e| format!("Chromium history query error: {e}"))?;

    let rows = stmt
        .query_map([MAX_IMPORT_HISTORY as i64], |row| {
            let url: String = row.get(0)?;
            let title: String = row.get::<_, Option<String>>(1)?.unwrap_or_default();
            let visits: i64 = row.get::<_, Option<i64>>(2)?.unwrap_or(1).max(1);
            let last_webkit: i64 = row.get::<_, Option<i64>>(3)?.unwrap_or(0);
            Ok((url.trim().to_string(), title, visits, webkit_us_to_unix_sec(last_webkit)))
        })
        .map_err(|e| format!("Chromium history read error: {e}"))?;

    Ok(rows
        .filter_map(Result::ok)
        .filter(|(url, _, _, _)| is_importable_url(url))
        .collect())
}

fn read_firefox_history(path: &Path) -> Result<Vec<(String, String, i64, i64)>, String> {
    let db = copy_sqlite_to_temp(path)?;
    let mut stmt = db
        .connection()
        .prepare(
            "SELECT url, title, visit_count, last_visit_date
             FROM moz_places
             WHERE hidden = 0 AND visit_count > 0
               AND (url LIKE 'http://%' OR url LIKE 'https://%')
             ORDER BY last_visit_date DESC
             LIMIT ?1",
        )
        .map_err(|e| format!("Firefox history query error: {e}"))?;

    let rows = stmt
        .query_map([MAX_IMPORT_HISTORY as i64], |row| {
            let url: String = row.get(0)?;
            let title: String = row.get::<_, Option<String>>(1)?.unwrap_or_default();
            let visits: i64 = row.get::<_, Option<i64>>(2)?.unwrap_or(1).max(1);
            let last_us: i64 = row.get::<_, Option<i64>>(3)?.unwrap_or(0);
            Ok((url.trim().to_string(), title, visits, (last_us / 1_000_000).max(0)))
        })
        .map_err(|e| format!("Firefox history read error: {e}"))?;

    Ok(rows
        .filter_map(Result::ok)
        .filter(|(url, _, _, _)| is_importable_url(url))
        .collect())
}

fn read_chromium_bookmarks(path: &Path) -> Result<Vec<FavoriteEntry>, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("Failed reading Chromium Bookmarks: {e}"))?;
    if meta.len() > MAX_BOOKMARKS_JSON_BYTES {
        return Err("Bookmarks file exceeds 16 MB limit".to_string());
    }
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("Failed reading Chromium Bookmarks: {e}"))?;
    extract_chromium_bookmarks(&raw)
}

fn extract_chromium_bookmarks(json_str: &str) -> Result<Vec<FavoriteEntry>, String> {
    let val: serde_json::Value =
        serde_json::from_str(json_str).map_err(|e| format!("Invalid Bookmarks JSON: {e}"))?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(roots) = val.get("roots").and_then(|r| r.as_object()) {
        for key in ["bookmark_bar", "other", "synced"] {
            if let Some(node) = roots.get(key) {
                collect_chromium_bookmark_nodes(node, 0, &mut seen, &mut out);
            }
        }
    }
    Ok(out)
}

fn normalize_fav_url_key(url: &str) -> String {
    url.trim().trim_end_matches('/').to_ascii_lowercase()
}

fn collect_chromium_bookmark_nodes(
    node: &serde_json::Value,
    depth: usize,
    seen: &mut HashSet<String>,
    out: &mut Vec<FavoriteEntry>,
) {
    if out.len() >= 64 || depth > MAX_BOOKMARK_DEPTH {
        return;
    }
    if node.get("type").and_then(|t| t.as_str()) == Some("url")
        && let Some(url) = node.get("url").and_then(|u| u.as_str())
    {
        let trimmed_url = url.trim();
        if is_importable_url(trimmed_url) && seen.insert(normalize_fav_url_key(trimmed_url)) {
            let title = node
                .get("name")
                .and_then(|n| n.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(trimmed_url)
                .to_string();
            out.push(FavoriteEntry {
                title,
                url: trimmed_url.to_string(),
            });
        }
    }
    if let Some(children) = node.get("children").and_then(|c| c.as_array()) {
        for child in children {
            collect_chromium_bookmark_nodes(child, depth + 1, seen, out);
        }
    }
}

fn read_firefox_bookmarks(path: &Path) -> Result<Vec<FavoriteEntry>, String> {
    let db = copy_sqlite_to_temp(path)?;
    let mut stmt = db
        .connection()
        .prepare(
            "SELECT CASE
                      WHEN length(trim(COALESCE(b.title, ''))) > 0 THEN trim(b.title)
                      ELSE COALESCE(p.title, '')
                    END AS title,
                    p.url
             FROM moz_bookmarks b
             JOIN moz_places p ON b.fk = p.id
             LEFT JOIN moz_bookmarks parent ON b.parent = parent.id
             WHERE b.type = 1
               AND b.parent != 4
               AND COALESCE(parent.guid, '') != 'tags________'
               AND (p.url LIKE 'http://%' OR p.url LIKE 'https://%')
             ORDER BY b.dateAdded ASC
             LIMIT 64",
        )
        .map_err(|e| format!("Firefox bookmarks query error: {e}"))?;

    let rows = stmt
        .query_map([], |row| {
            let title: String = row.get(0)?;
            let url: String = row.get(1)?;
            Ok((title.trim().to_string(), url.trim().to_string()))
        })
        .map_err(|e| format!("Firefox bookmarks read error: {e}"))?;

    Ok(rows
        .filter_map(Result::ok)
        .filter(|(_, url)| is_importable_url(url))
        .map(|(title, url)| FavoriteEntry {
            title: if title.is_empty() {
                url.clone()
            } else {
                title
            },
            url,
        })
        .collect())
}

fn merge_favorites(
    existing: &mut Vec<FavoriteEntry>,
    candidates: &[FavoriteEntry],
    cap: usize,
) -> usize {
    let mut seen: HashSet<String> = existing
        .iter()
        .map(|f| normalize_fav_url_key(&f.url))
        .collect();
    let mut added = 0usize;
    for item in candidates {
        if existing.len() >= cap {
            break;
        }
        if seen.insert(normalize_fav_url_key(&item.url)) {
            existing.push(item.clone());
            added += 1;
        }
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_webkit_microseconds_to_unix_seconds() {
        // 2024-01-01T00:00:00Z = 1704067200 unix sec
        let unix = 1_704_067_200_i64;
        let webkit = (unix + WEBKIT_TO_UNIX_EPOCH_SEC) * 1_000_000;
        assert_eq!(webkit_us_to_unix_sec(webkit), unix);
        assert_eq!(webkit_us_to_unix_sec(0), 0);
    }

    #[test]
    fn extracts_chromium_bookmarks_and_skips_non_http() {
        let sample = r#"{
          "roots": {
            "bookmark_bar": {
              "type": "folder",
              "children": [
                { "type": "url", "name": "Rust", "url": "https://www.rust-lang.org/" },
                { "type": "url", "name": "Internal", "url": "chrome://settings" }
              ]
            },
            "other": { "type": "folder", "children": [] },
            "synced": { "type": "folder", "children": [] }
          }
        }"#;
        let items = extract_chromium_bookmarks(sample).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Rust");
        assert_eq!(items[0].url, "https://www.rust-lang.org/");
    }

    #[test]
    fn merges_favorites_without_duplicates_up_to_cap() {
        let mut existing = vec![FavoriteEntry {
            title: "GitHub".into(),
            url: "https://github.com".into(),
        }];
        let candidates = vec![
            FavoriteEntry {
                title: "GitHub Dup".into(),
                url: "https://github.com".into(),
            },
            FavoriteEntry {
                title: "Rust".into(),
                url: "https://www.rust-lang.org".into(),
            },
            FavoriteEntry {
                title: "Docs".into(),
                url: "https://docs.rs".into(),
            },
        ];
        let added = merge_favorites(&mut existing, &candidates, 2);
        assert_eq!(added, 1);
        assert_eq!(existing.len(), 2);
        assert_eq!(existing[1].url, "https://www.rust-lang.org");
    }
}
