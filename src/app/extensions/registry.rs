//! Per-profile record of installed extensions and the folders they are loaded from.
//!
//! Every store install goes into a new folder, so a running extension's files are
//! never rewritten: `<profile dir>/installed_extensions/<key>/<version>-<time>/`.
//!
//! Folder installs are loaded where they are. An extension without a `key` gets
//! its ID from its path, so copying it would change the ID and lose its saved data.

use super::store::{launch_page, parse_manifest};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const INSTALL_DIR: &str = "installed_extensions";
const REGISTRY_FILE: &str = "extensions.json";

/// Where an extension came from. Installing from the same place replaces it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::app) enum Origin {
    Store(String),
    Folder(PathBuf),
}

impl Origin {
    /// A name for this origin that is safe to use as a folder name.
    pub(super) fn key(&self) -> String {
        match self {
            Origin::Store(id) => id.clone(),
            Origin::Folder(path) => {
                let digest = Sha256::digest(path.to_string_lossy().to_lowercase().as_bytes());
                let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
                format!("folder-{hex}")
            }
        }
    }
}

/// An extension folder waiting to be loaded.
#[derive(Debug, Clone)]
pub(in crate::app) struct Prepared {
    pub origin: Origin,
    pub version: String,
    pub folder: PathBuf,
    /// Options or popup page named by the manifest.
    pub page: Option<String>,
}

/// An installed extension.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::app) struct Record {
    /// ID that WebView2 reports for the loaded extension.
    pub id: String,
    pub origin: Origin,
    pub version: String,
    pub folder: PathBuf,
    pub page: Option<String>,
}

pub(super) struct Registry {
    path: PathBuf,
    records: Vec<Record>,
}

impl Registry {
    pub(super) fn load(profile_dir: &Path) -> Self {
        let path = profile_dir.join(REGISTRY_FILE);
        let records = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                // Keep an unreadable file for inspection instead of overwriting it.
                let _ = std::fs::rename(&path, path.with_extension("json.bak"));
                Vec::new()
            }),
            Err(_) => Vec::new(),
        };
        Self { path, records }
    }

    pub(super) fn find(&self, id: &str) -> Option<&Record> {
        self.records.iter().find(|r| r.id == id)
    }

    /// Stores `record`, returning the one it replaces.
    pub(super) fn upsert(&mut self, record: Record) -> Result<Option<Record>, String> {
        let replaced = self
            .records
            .iter()
            .position(|r| r.origin == record.origin || r.id == record.id)
            .map(|i| self.records.remove(i));
        self.records.push(record);
        self.save()?;
        Ok(replaced)
    }

    pub(super) fn remove(&mut self, id: &str) -> Result<Option<Record>, String> {
        let Some(index) = self.records.iter().position(|r| r.id == id) else {
            return Ok(None);
        };
        let removed = self.records.remove(index);
        self.save()?;
        Ok(Some(removed))
    }

    fn save(&self) -> Result<(), String> {
        let fail = |e: std::io::Error| format!("Saving the extension list failed: {e}");
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(fail)?;
        }
        let bytes = serde_json::to_vec_pretty(&self.records).map_err(|e| e.to_string())?;
        let staging = self
            .path
            .with_extension(format!("tmp.{}", std::process::id()));
        std::fs::write(&staging, bytes).map_err(fail)?;
        std::fs::rename(&staging, &self.path).map_err(fail)
    }
}

/// Fills a staging folder using `fill`, then moves it to its own versioned folder.
/// Nothing is left behind if any step fails.
pub(super) fn prepare(
    profile_dir: &Path,
    origin: Origin,
    op_id: u64,
    fill: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<Prepared, String> {
    let root = profile_dir.join(INSTALL_DIR).join(origin.key());
    let staging = root.join(format!(".staging-{op_id}"));
    let _ = std::fs::remove_dir_all(&staging);
    let result = std::fs::create_dir_all(&staging)
        .map_err(|e| format!("Extensions dir error: {e}"))
        .and_then(|()| fill(&staging))
        .and_then(|()| finalise(&root, &staging, origin));
    if result.is_err() {
        discard(&staging);
    }
    result
}

fn finalise(root: &Path, staging: &Path, origin: Origin) -> Result<Prepared, String> {
    let (version, page) = describe(staging)?;
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let folder = root.join(format!("{version}-{millis}"));
    std::fs::rename(staging, &folder).map_err(|e| format!("Extensions dir error: {e}"))?;
    Ok(Prepared {
        origin,
        version,
        folder,
        page,
    })
}

/// Prepares a folder that is loaded from where the user keeps it.
pub(super) fn in_place(folder: PathBuf, origin: Origin) -> Result<Prepared, String> {
    let (version, page) = describe(&folder)?;
    Ok(Prepared {
        origin,
        version,
        folder,
        page,
    })
}

/// The version and launch page named by a folder's manifest.
fn describe(folder: &Path) -> Result<(String, Option<String>), String> {
    let manifest = std::fs::read_to_string(folder.join("manifest.json"))
        .map_err(|_| "The package does not contain manifest.json".to_string())?;
    // Chromium allows comments in manifests, so an unparsable one is not fatal.
    let manifest = parse_manifest(&manifest);
    let version = manifest
        .as_ref()
        .and_then(|m| m.get("version")?.as_str())
        .unwrap_or("0")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.')
        .take(32)
        .collect();
    Ok((version, manifest.as_ref().and_then(launch_page)))
}

/// Whether Lumen created this folder. Only such folders are ever deleted.
fn is_managed(folder: &Path) -> bool {
    folder
        .parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .is_some_and(|name| name == INSTALL_DIR)
}

/// Deletes an install folder, and its parent if that leaves it empty.
pub(super) fn discard(folder: &Path) {
    if !is_managed(folder) {
        return;
    }
    let _ = std::fs::remove_dir_all(folder);
    if let Some(parent) = folder.parent() {
        // Succeeds only when the directory is empty.
        let _ = std::fs::remove_dir(parent);
    }
}

/// Deletes every version installed alongside `folder`.
pub(super) fn discard_all_versions(folder: &Path) {
    if is_managed(folder)
        && let Some(parent) = folder.parent()
    {
        let _ = std::fs::remove_dir_all(parent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lumen_reg_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn manifest(dir: &Path, version: &str) -> Result<(), String> {
        std::fs::write(
            dir.join("manifest.json"),
            format!(r#"{{"version":"{version}","options_page":"o.html"}}"#),
        )
        .map_err(|e| e.to_string())
    }

    #[test]
    fn each_install_gets_its_own_folder_and_a_failure_leaves_nothing() {
        let profile = temp_dir("prepare");
        let origin = Origin::Store("abc".to_string());
        let first = prepare(&profile, origin.clone(), 1, |d| manifest(d, "1.0")).unwrap();
        assert_eq!(first.version, "1.0");
        assert_eq!(first.page.as_deref(), Some("o.html"));

        let failed = prepare(&profile, origin, 2, |_| Err("download failed".to_string()));
        assert!(failed.is_err());
        assert!(first.folder.join("manifest.json").is_file());
        assert_eq!(
            std::fs::read_dir(first.folder.parent().unwrap())
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn registry_replaces_by_origin_and_survives_a_reload() {
        let profile = temp_dir("registry");
        let record = |id: &str, version: &str| Record {
            id: id.to_string(),
            origin: Origin::Store("abc".to_string()),
            version: version.to_string(),
            folder: profile.join(version),
            page: None,
        };
        let mut registry = Registry::load(&profile);
        assert!(registry.upsert(record("abc", "1")).unwrap().is_none());
        let replaced = registry.upsert(record("abc", "2")).unwrap().unwrap();
        assert_eq!(replaced.version, "1");

        let mut reloaded = Registry::load(&profile);
        assert_eq!(reloaded.find("abc").unwrap().version, "2");
        assert!(reloaded.remove("abc").unwrap().is_some());
        assert!(Registry::load(&profile).find("abc").is_none());
    }

    #[test]
    fn never_deletes_a_folder_it_did_not_create() {
        let root = temp_dir("own");
        let users = root.join("projects").join("my-extension");
        std::fs::create_dir_all(&users).unwrap();
        manifest(&users, "2").unwrap();
        let prepared = in_place(users.clone(), Origin::Folder(users.clone())).unwrap();
        assert_eq!(prepared.folder, users);

        discard(&prepared.folder);
        discard_all_versions(&prepared.folder);
        assert!(users.join("manifest.json").is_file());

        let installed =
            prepare(&root, Origin::Store("abc".into()), 1, |d| manifest(d, "1")).unwrap();
        discard_all_versions(&installed.folder);
        assert!(!installed.folder.exists());
    }
}
