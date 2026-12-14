use crate::downloads::{DownloadItem, DownloadStatus};
use crate::url_util::SearchEngine;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FavoriteEntry {
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BrowserSettings {
    pub search_engine: SearchEngine,
    pub online_suggestions: bool,
    pub tab_sleep_minutes: u64,
    pub restore_session: bool,
    pub block_popups: bool,
    pub theme: ThemePreference,
    pub reduce_motion: Option<bool>,
    pub reduce_transparency: Option<bool>,
    pub favorites: Vec<FavoriteEntry>,
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self {
            search_engine: SearchEngine::DuckDuckGo,
            online_suggestions: false,
            tab_sleep_minutes: 10,
            restore_session: true,
            block_popups: true,
            theme: ThemePreference::System,
            reduce_motion: None,
            reduce_transparency: None,
            favorites: vec![
                FavoriteEntry {
                    title: "DuckDuckGo".to_string(),
                    url: "https://duckduckgo.com/".to_string(),
                },
                FavoriteEntry {
                    title: "Wikipedia".to_string(),
                    url: "https://www.wikipedia.org/".to_string(),
                },
                FavoriteEntry {
                    title: "GitHub".to_string(),
                    url: "https://github.com/".to_string(),
                },
                FavoriteEntry {
                    title: "YouTube".to_string(),
                    url: "https://www.youtube.com/".to_string(),
                },
            ],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub visit_count: i64,
    pub last_visited: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BookmarkEntry {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub favicon: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSessionTab {
    pub url: String,
    pub title: String,
    pub is_pinned: bool,
    pub is_active: bool,
}

pub struct StorageService {
    conn: Mutex<Connection>,
    settings_path: PathBuf,
    is_private: bool,
}

impl StorageService {
    pub fn open(base_dir: PathBuf, is_private: bool) -> Result<Self, String> {
        let _ = fs::create_dir_all(&base_dir);
        let settings_path = base_dir.join("settings.json");

        let conn = if is_private {
            Connection::open_in_memory().map_err(|e| format!("SQLite memory init: {e}"))?
        } else {
            let db_path = base_dir.join("lumen.db");
            let c = Connection::open(&db_path).map_err(|e| format!("SQLite open: {e}"))?;
            let _ = c.execute_batch(
                "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA secure_delete = ON;",
            );
            c
        };

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                url TEXT NOT NULL UNIQUE,
                title TEXT NOT NULL,
                visit_count INTEGER NOT NULL DEFAULT 1,
                last_visited INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_history_last ON history(last_visited DESC);

            CREATE TABLE IF NOT EXISTS bookmarks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                url TEXT NOT NULL UNIQUE,
                title TEXT NOT NULL,
                favicon TEXT,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_bookmarks_created ON bookmarks(created_at DESC, id DESC);

            CREATE TABLE IF NOT EXISTS site_zoom (
                host TEXT PRIMARY KEY,
                zoom_factor REAL NOT NULL
            );

            CREATE TABLE IF NOT EXISTS site_permissions (
                host TEXT NOT NULL,
                kind TEXT NOT NULL,
                allowed INTEGER NOT NULL,
                PRIMARY KEY (host, kind)
            );

            CREATE TABLE IF NOT EXISTS session_tabs (
                position INTEGER PRIMARY KEY,
                url TEXT NOT NULL,
                title TEXT NOT NULL,
                is_pinned INTEGER NOT NULL,
                is_active INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS downloads (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                filename TEXT NOT NULL,
                url TEXT NOT NULL,
                path TEXT NOT NULL UNIQUE,
                received_bytes INTEGER NOT NULL,
                total_bytes INTEGER NOT NULL,
                status TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_downloads_created ON downloads(created_at DESC, id DESC);",
        )
        .map_err(|e| format!("SQLite schema error: {e}"))?;

        let _ = conn.execute("ALTER TABLE bookmarks ADD COLUMN favicon TEXT", []);

        let _ = conn.execute_batch(
            "DELETE FROM history WHERE id NOT IN (SELECT id FROM history ORDER BY last_visited DESC LIMIT 5000);
             DELETE FROM downloads WHERE id NOT IN (SELECT id FROM downloads ORDER BY created_at DESC, id DESC LIMIT 500);",
        );

        Ok(Self {
            conn: Mutex::new(conn),
            settings_path,
            is_private,
        })
    }

    pub fn load_settings(&self) -> BrowserSettings {
        let Ok(raw) = fs::read_to_string(&self.settings_path) else {
            return BrowserSettings::default();
        };
        let mut parsed: BrowserSettings = match serde_json::from_str(&raw) {
            Ok(s) => s,
            Err(_) => {
                if !self.is_private {
                    let bak = self.settings_path.with_extension("json.bak");
                    let _ = fs::rename(&self.settings_path, &bak);
                }
                return BrowserSettings::default();
            }
        };
        parsed.favorites.truncate(8);
        parsed.tab_sleep_minutes = parsed.tab_sleep_minutes.clamp(1, 240);
        parsed
    }

    pub fn save_settings(&self, settings: &BrowserSettings) -> Result<(), String> {
        if self.is_private {
            return Ok(());
        }
        let mut clean = settings.clone();
        clean.favorites.truncate(8);
        clean.tab_sleep_minutes = clean.tab_sleep_minutes.clamp(1, 240);
        let json = serde_json::to_string_pretty(&clean)
            .map_err(|e| format!("Settings serialize error: {e}"))?;
        write_atomic(&self.settings_path, json.as_bytes())
            .map_err(|e| format!("Settings write error: {e}"))
    }

    pub fn record_visit(&self, url: &str, title: &str) {
        if self.is_private || !is_recordable_url(url) {
            return;
        }
        let now = now_epoch_i64();
        let trimmed_title = title.trim();
        let initial_title = if trimmed_title.is_empty() {
            url
        } else {
            trimmed_title
        };
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO history (url, title, visit_count, last_visited)
                 VALUES (?1, ?2, 1, ?3)
                 ON CONFLICT(url) DO UPDATE SET
                   title = CASE WHEN length(?4) > 0 THEN ?4 ELSE history.title END,
                   visit_count = history.visit_count + 1,
                   last_visited = ?3",
                params![url, initial_title, now, trimmed_title],
            );
        }
    }

    pub fn update_history_title(&self, url: &str, title: &str) {
        let trimmed = title.trim();
        if self.is_private || trimmed.is_empty() || !is_recordable_url(url) {
            return;
        }
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "UPDATE history SET title = ?2 WHERE url = ?1",
                params![url, trimmed],
            );
        }
    }

    pub fn import_history_entries(&self, entries: &[(String, String, i64, i64)]) -> usize {
        if self.is_private || entries.is_empty() {
            return 0;
        }
        let Ok(mut conn) = self.conn.lock() else {
            return 0;
        };
        let Ok(tx) = conn.transaction() else {
            return 0;
        };
        let mut count = 0usize;
        {
            let Ok(mut stmt) = tx.prepare(
                "INSERT INTO history (url, title, visit_count, last_visited)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(url) DO UPDATE SET
                   title = CASE WHEN length(?2) > 0 THEN ?2 ELSE history.title END,
                   visit_count = MAX(history.visit_count, excluded.visit_count),
                   last_visited = MAX(history.last_visited, excluded.last_visited)",
            ) else {
                return 0;
            };
            for (url, title, visit_count, last_visited) in entries {
                if !is_recordable_url(url) {
                    continue;
                }
                let clean_title = if title.trim().is_empty() {
                    url.as_str()
                } else {
                    title.trim()
                };
                if stmt
                    .execute(params![
                        url,
                        clean_title,
                        (*visit_count).max(1),
                        (*last_visited).max(0)
                    ])
                    .is_ok()
                {
                    count += 1;
                }
            }
        }
        if tx.commit().is_ok() {
            count
        } else {
            0
        }
    }

    pub fn search_history(&self, query: &str, limit: usize) -> Vec<HistoryEntry> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let q = query.trim();
        let limit_i = limit.min(200) as i64;
        if q.is_empty() {
            let Ok(mut stmt) = conn.prepare(
                "SELECT id, url, title, visit_count, last_visited
                 FROM history ORDER BY last_visited DESC LIMIT ?1",
            ) else {
                return Vec::new();
            };
            return stmt
                .query_map(params![limit_i], map_history_row)
                .map(|rows| rows.filter_map(Result::ok).collect())
                .unwrap_or_default();
        }
        let escaped = escape_like_pattern(q);
        let like = format!("%{escaped}%");
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, url, title, visit_count, last_visited
             FROM history
             WHERE url LIKE ?1 ESCAPE '\\' OR title LIKE ?1 ESCAPE '\\'
             ORDER BY visit_count DESC, last_visited DESC
             LIMIT ?2",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![like, limit_i], map_history_row)
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    pub fn clear_history(&self) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute_batch(
                "PRAGMA secure_delete = ON; DELETE FROM history; PRAGMA wal_checkpoint(TRUNCATE);",
            );
        }
    }

    pub fn delete_download(&self, path: &str) {
        let Ok(conn) = self.conn.lock() else {
            return;
        };
        let _ = conn.execute("DELETE FROM downloads WHERE path = ?1", params![path]);
    }

    pub fn upsert_download(&self, item: &DownloadItem) {
        let Ok(conn) = self.conn.lock() else {
            return;
        };
        let status_str = match item.status {
            DownloadStatus::InProgress => "in_progress",
            DownloadStatus::Completed => "completed",
            DownloadStatus::Cancelled => "cancelled",
            DownloadStatus::Failed => "failed",
        };
        let _ = conn.execute(
            "INSERT INTO downloads (filename, url, path, received_bytes, total_bytes, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(path) DO UPDATE SET
               filename = excluded.filename,
               url = excluded.url,
               received_bytes = excluded.received_bytes,
               total_bytes = excluded.total_bytes,
               status = excluded.status,
               created_at = excluded.created_at",
            params![
                item.filename,
                item.url,
                item.path,
                item.received_bytes,
                item.total_bytes,
                status_str,
                item.created_at
            ],
        );
    }

    pub fn list_downloads(&self) -> Vec<DownloadItem> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, filename, url, path, received_bytes, total_bytes, status, created_at
             FROM downloads
             ORDER BY created_at DESC, id DESC
             LIMIT 100",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |row| {
            let status_raw: String = row.get(6)?;
            let status = match status_raw.as_str() {
                "completed" => DownloadStatus::Completed,
                "cancelled" => DownloadStatus::Cancelled,
                "failed" => DownloadStatus::Failed,
                _ => DownloadStatus::Cancelled,
            };
            Ok(DownloadItem {
                id: row.get::<_, i64>(0)? as u64,
                filename: row.get(1)?,
                url: row.get(2)?,
                path: row.get(3)?,
                received_bytes: row.get(4)?,
                total_bytes: row.get(5)?,
                status,
                created_at: row.get(7)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    pub fn delete_history_entry(&self, id: i64) -> bool {
        if let Ok(conn) = self.conn.lock() {
            return conn
                .execute("DELETE FROM history WHERE id = ?1", params![id])
                .map(|n| n > 0)
                .unwrap_or(false);
        }
        false
    }

    pub fn get_site_zoom(&self, host: &str) -> Option<f64> {
        if host.is_empty() {
            return None;
        }
        let Ok(conn) = self.conn.lock() else {
            return None;
        };
        conn.query_row(
            "SELECT zoom_factor FROM site_zoom WHERE host = ?1",
            params![host],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn set_site_zoom(&self, host: &str, factor: f64) {
        if self.is_private || host.is_empty() || !factor.is_finite() {
            return;
        }
        let clamped = factor.clamp(0.25, 5.0);
        let Ok(conn) = self.conn.lock() else {
            return;
        };
        if (clamped - 1.0).abs() < 0.01 {
            let _ = conn.execute("DELETE FROM site_zoom WHERE host = ?1", params![host]);
        } else {
            let _ = conn.execute(
                "INSERT INTO site_zoom (host, zoom_factor) VALUES (?1, ?2)
                 ON CONFLICT(host) DO UPDATE SET zoom_factor = ?2",
                params![host, clamped],
            );
        }
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn get_permission(&self, host: &str, kind: &str) -> Option<bool> {
        if self.is_private || host.is_empty() {
            return None;
        }
        let Ok(conn) = self.conn.lock() else {
            return None;
        };
        conn.query_row(
            "SELECT allowed FROM site_permissions WHERE host = ?1 AND kind = ?2",
            params![host, kind],
            |row| row.get::<_, i64>(0).map(|v| v != 0),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn set_permission(&self, host: &str, kind: &str, allowed: bool) {
        if self.is_private || host.is_empty() {
            return;
        }
        let Ok(conn) = self.conn.lock() else {
            return;
        };
        let _ = conn.execute(
            "INSERT INTO site_permissions (host, kind, allowed) VALUES (?1, ?2, ?3)
             ON CONFLICT(host, kind) DO UPDATE SET allowed = ?3",
            params![host, kind, if allowed { 1 } else { 0 }],
        );
    }

    pub fn save_session(&self, tabs: &[SavedSessionTab]) {
        if self.is_private {
            return;
        }
        let Ok(mut conn) = self.conn.lock() else {
            return;
        };
        let Ok(tx) = conn.transaction() else {
            return;
        };
        let _ = tx.execute("DELETE FROM session_tabs", []);
        for (idx, t) in tabs.iter().enumerate() {
            let _ = tx.execute(
                "INSERT INTO session_tabs (position, url, title, is_pinned, is_active)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    idx as i64,
                    t.url,
                    t.title,
                    if t.is_pinned { 1 } else { 0 },
                    if t.is_active { 1 } else { 0 },
                ],
            );
        }
        let _ = tx.commit();
    }

    pub fn load_session(&self) -> Vec<SavedSessionTab> {
        if self.is_private {
            return Vec::new();
        }
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT url, title, is_pinned, is_active FROM session_tabs ORDER BY position ASC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |row| {
            Ok(SavedSessionTab {
                url: row.get(0)?,
                title: row.get(1)?,
                is_pinned: row.get::<_, i64>(2)? != 0,
                is_active: row.get::<_, i64>(3)? != 0,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        if !is_recordable_url(url) {
            return false;
        }
        let Ok(conn) = self.conn.lock() else {
            return false;
        };
        conn.query_row(
            "SELECT 1 FROM bookmarks WHERE url = ?1 LIMIT 1",
            params![url],
            |_| Ok(()),
        )
        .optional()
        .ok()
        .flatten()
        .is_some()
    }

    pub fn bookmark_count(&self) -> usize {
        let Ok(conn) = self.conn.lock() else {
            return 0;
        };
        conn.query_row("SELECT COUNT(*) FROM bookmarks", [], |row| row.get::<_, i64>(0))
            .unwrap_or(0)
            .max(0) as usize
    }

    pub fn list_bookmarks(&self) -> Vec<BookmarkEntry> {
        let Ok(conn) = self.conn.lock() else {
            return Vec::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, url, title, favicon, created_at FROM bookmarks ORDER BY created_at DESC, id DESC LIMIT 500",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |row| {
            Ok(BookmarkEntry {
                id: row.get(0)?,
                url: row.get(1)?,
                title: row.get(2)?,
                favicon: row.get(3)?,
                created_at: row.get(4)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    pub fn upsert_bookmark(&self, url: &str, title: &str, favicon: Option<&str>) -> Result<(), String> {
        if !is_recordable_url(url) {
            return Err("Only http/https URLs can be bookmarked".to_string());
        }
        let now = now_epoch_i64();
        let trimmed = title.trim();
        let effective_title = if trimmed.is_empty() { url } else { trimmed };
        let conn = self.conn.lock().map_err(|_| "DB lock error".to_string())?;
        conn.execute(
            "INSERT INTO bookmarks (url, title, favicon, created_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(url) DO UPDATE SET
               title = excluded.title,
               favicon = COALESCE(excluded.favicon, bookmarks.favicon)",
            params![url, effective_title, favicon, now],
        )
        .map_err(|e| format!("Bookmark save error: {e}"))?;
        Ok(())
    }

    pub fn toggle_bookmark(&self, url: &str, title: &str, favicon: Option<&str>) -> bool {
        if !is_recordable_url(url) {
            return false;
        }
        if self.is_bookmarked(url) {
            if let Ok(conn) = self.conn.lock() {
                let _ = conn.execute("DELETE FROM bookmarks WHERE url = ?1", params![url]);
            }
            false
        } else {
            self.upsert_bookmark(url, title, favicon).is_ok()
        }
    }

    pub fn delete_bookmark(&self, id: i64) -> bool {
        let Ok(conn) = self.conn.lock() else {
            return false;
        };
        conn.execute("DELETE FROM bookmarks WHERE id = ?1", params![id])
            .map(|n| n > 0)
            .unwrap_or(false)
    }
}

fn map_history_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryEntry> {
    Ok(HistoryEntry {
        id: row.get(0)?,
        url: row.get(1)?,
        title: row.get(2)?,
        visit_count: row.get(3)?,
        last_visited: row.get(4)?,
    })
}

fn is_recordable_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://"))
        && !lower.starts_with("http://lumen.localhost/")
        && !lower.starts_with("https://lumen.localhost/")
        && lower != "http://lumen.localhost"
        && lower != "https://lumen.localhost"
}

fn escape_like_pattern(q: &str) -> String {
    let mut out = String::with_capacity(q.len());
    for ch in q.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn write_atomic(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = target.with_extension(format!("tmp.{}", std::process::id()));
    if let Err(e) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

fn now_epoch_i64() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_history_zoom_permissions_and_session() {
        let dir = std::env::temp_dir().join(format!("lumen-storage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let svc = StorageService::open(dir.clone(), false).expect("open storage");

        svc.record_visit("https://rust-lang.org/", "Rust Programming Language");
        svc.record_visit("https://rust-lang.org/", "Rust");
        let found = svc.search_history("rust", 10);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].visit_count, 2);

        svc.set_site_zoom("example.com", 1.25);
        assert_eq!(svc.get_site_zoom("example.com"), Some(1.25));
        svc.set_site_zoom("example.com", 1.0);
        assert_eq!(svc.get_site_zoom("example.com"), None);

        svc.set_permission("meet.example.com", "camera", true);
        assert_eq!(svc.get_permission("meet.example.com", "camera"), Some(true));

        let session = vec![SavedSessionTab {
            url: "https://example.com/".to_string(),
            title: "Example".to_string(),
            is_pinned: true,
            is_active: true,
        }];
        svc.save_session(&session);
        assert_eq!(svc.load_session(), session);

        let mut settings = svc.load_settings();
        settings.search_engine = SearchEngine::Brave;
        svc.save_settings(&settings).expect("save settings");
        assert_eq!(svc.load_settings().search_engine, SearchEngine::Brave);

        svc.clear_history();
        assert!(svc.search_history("", 10).is_empty());

        svc.record_visit("https://a.example/", "A");
        svc.record_visit("https://b.example/", "B");
        let items = svc.search_history("", 10);
        assert_eq!(items.len(), 2);
        svc.delete_history_entry(items[0].id);
        assert_eq!(svc.search_history("", 10).len(), 1);

        let dl = DownloadItem {
            id: 99,
            filename: "sample.mp4".to_string(),
            url: "https://example.com/sample.mp4".to_string(),
            path: dir.join("sample.mp4").to_string_lossy().to_string(),
            received_bytes: 512,
            total_bytes: 1024,
            status: DownloadStatus::InProgress,
            created_at: 1700000000,
        };
        svc.upsert_download(&dl);
        let mut dl_done = dl.clone();
        dl_done.received_bytes = 1024;
        dl_done.status = DownloadStatus::Completed;
        svc.upsert_download(&dl_done);
        let stored = svc.list_downloads();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].status, DownloadStatus::Completed);
        svc.delete_download(&dl.path);
        assert!(svc.list_downloads().is_empty());

        assert!(!svc.is_bookmarked("https://rust-lang.org/"));
        assert!(svc.toggle_bookmark("https://rust-lang.org/", "Rust", None));
        assert!(svc.is_bookmarked("https://rust-lang.org/"));
        assert_eq!(svc.bookmark_count(), 1);
        let bms = svc.list_bookmarks();
        assert_eq!(bms.len(), 1);
        assert_eq!(bms[0].title, "Rust");
        assert!(!svc.toggle_bookmark("https://rust-lang.org/", "Rust", None));
        assert!(!svc.is_bookmarked("https://rust-lang.org/"));
        svc.upsert_bookmark("https://example.org/", "Example", None).expect("upsert");
        let bms2 = svc.list_bookmarks();
        assert!(svc.delete_bookmark(bms2[0].id));
        assert_eq!(svc.bookmark_count(), 0);

        drop(svc);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_storage_persists_nothing_to_disk() {
        let dir = std::env::temp_dir().join(format!("lumen-priv-storage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let svc = StorageService::open(dir.clone(), true).expect("open private");
        svc.record_visit("https://secret.example/", "Secret");
        assert!(svc.search_history("secret", 10).is_empty());
        assert!(!dir.join("lumen.db").exists());
        drop(svc);
        let _ = fs::remove_dir_all(&dir);
    }
}
