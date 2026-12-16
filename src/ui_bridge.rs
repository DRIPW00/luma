use crate::downloads::DownloadId;
use crate::tabs::TabId;
use serde::{Deserialize, Serialize};

/// Typed commands accepted exclusively from trusted Lumen UI WebViews.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiCommand {
    Ready,
    SidebarReady,
    OverlayReady,
    Navigate { input: String },
    Back,
    Forward,
    ReloadOrStop,
    NewTab { url: Option<String> },
    SelectTab { id: TabId },
    CloseTab { id: TabId },
    ReopenClosedTab,
    DuplicateTab { id: TabId },
    TogglePinTab { id: TabId },
    CloseOtherTabs { id: TabId },
    ReorderTab { id: TabId, to_index: usize },
    SidebarHover { expanded: bool },
    SidebarCollapseFinished,
    ShowTabContextMenu { id: TabId, x: f64, y: f64 },
    ToggleShieldPanel,
    SetShieldGlobal { enabled: bool },
    SetShieldSite { host: String, enabled: bool },
    UpdateAdblockLists,
    SaveCustomRules { rules: String },
    ToggleDownloadsPanel,
    CancelDownload { id: DownloadId },
    ToggleBookmark,
    OpenBookmarks,
    FindQuery { query: String, forward: bool },
    CloseFindBar,
    ZoomReset,
    RespondPermission {
        req_id: u64,
        host: String,
        kind: String,
        allow: bool,
    },
    OpenPrivateWindow,
    OpenSettings,
    OpenHistory,
    OpenExtensions,
    OpenExtensionsMenu,
    OpenTabShield { id: TabId },
    OpenProfileWheel,
    SwitchProfile { id: String },
    CreateProfile {
        name: String,
        #[serde(default)]
        is_incognito: bool,
        #[serde(default)]
        color_a: Option<String>,
        #[serde(default)]
        color_b: Option<String>,
    },
    DeleteProfile { id: String },
    DismissOverlay,
    AddressBarInput { query: String, focused: bool },
    ClearAddressDraft,
    SuggestionStep { delta: i8 },
    DragWindow,
    WindowControl { action: WindowAction },
    ReturnFocusToPage,
    ReportFrameSamples { samples_ms: Vec<f64> },
    CloseFrameOverlay,
    RestartToUpdate,
    DismissUpdateBanner,
    DismissDownloadToast,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WindowAction {
    Minimize,
    MaximizeToggle,
    Close,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TabSnapshot {
    pub id: TabId,
    pub title: String,
    pub host_label: String,
    pub monogram: String,
    pub favicon: Option<String>,
    pub is_active: bool,
    pub is_loading: bool,
    pub is_pinned: bool,
    pub is_playing_audio: bool,
    pub is_sleeping: bool,
    pub is_new_tab: bool,
    pub blocked_count: u64,
    pub shield_active: bool,
}

/// Complete toolbar UI snapshot sent from Rust to the top toolbar WebView.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolbarState {
    pub tab_id: TabId,
    pub url: String,
    pub draft: Option<String>,
    pub is_new_tab: bool,
    pub is_loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub is_secure: bool,
    pub download_count: usize,
    pub downloading_active: bool,
    pub is_bookmarked: bool,
    pub bookmark_count: usize,
    pub is_private: bool,
    pub zoom_pct: u32,
    pub profile_id: String,
    pub profile_name: String,
    pub theme: &'static str,
    pub reduce_motion: bool,
    pub reduce_transparency: bool,
    pub suggestions_open: bool,
}

/// Sidebar tab list & expansion state sent from Rust to the sidebar WebView.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarState {
    pub tabs: Vec<TabSnapshot>,
    pub expanded: bool,
    pub is_private: bool,
    pub theme: &'static str,
    pub reduce_motion: bool,
    pub reduce_transparency: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestionItem {
    pub kind: &'static str,
    pub title: String,
    pub subtitle: String,
    pub target: String,
    pub tab_id: Option<TabId>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextMenuPayload {
    pub tab_id: TabId,
    pub x: f64,
    pub y: f64,
    pub is_pinned: bool,
    pub can_close_others: bool,
    pub can_reopen_closed: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShieldListInfo {
    pub name: &'static str,
    pub license: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShieldPanelPayload {
    pub site_host: String,
    pub global_enabled: bool,
    pub site_enabled: bool,
    pub blocked_count: Option<u64>,
    pub engine_ready: bool,
    pub updating: bool,
    pub last_updated_secs: Option<u64>,
    pub last_error: Option<String>,
    pub loaded_lists: usize,
    pub custom_rules: String,
    pub lists: Vec<ShieldListInfo>,
    pub youtube_logs: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionPromptPayload {
    pub req_id: u64,
    pub host: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FindBarPayload {
    pub visible: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameStatsPayload {
    pub visible: bool,
    pub avg_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
    pub fps: f64,
    pub target_fps: f64,
    pub budget_ms: f64,
    pub under_budget_pct: f64,
    pub sample_count: usize,
    pub recent_ms: Vec<f64>,
}

/// Overlay state pushed to the transparent overlay WebView.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayState {
    pub is_private: bool,
    pub theme: &'static str,
    pub reduce_motion: bool,
    pub reduce_transparency: bool,
    pub context_menu: Option<ContextMenuPayload>,
    pub suggestions: Option<Vec<SuggestionItem>>,
    pub shield_panel: Option<ShieldPanelPayload>,
    pub find_bar: Option<FindBarPayload>,
    pub permission_prompt: Option<PermissionPromptPayload>,
    pub profile_wheel: Option<ProfileWheelPayload>,
    pub profile_transition: Option<ProfileTransitionPayload>,
    pub update_banner: Option<UpdateBannerPayload>,
    pub download_toast: Option<DownloadToastPayload>,
    pub frame_stats: FrameStatsPayload,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadToastPayload {
    pub id: DownloadId,
    pub seq: u64,
    pub filename: String,
    pub media_kind: String,
    pub total_bytes: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateBannerPayload {
    pub version: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileTransitionPayload {
    pub seq: u64,
    pub name: String,
    pub color_a: String,
    pub color_b: String,
    pub is_incognito: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileCardPayload {
    pub id: String,
    pub name: String,
    pub subtitle: String,
    pub color_a: String,
    pub color_b: String,
    pub is_incognito: bool,
    pub is_default: bool,
    pub is_active: bool,
    pub open_tabs: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileWheelPayload {
    pub active_id: String,
    pub profiles: Vec<ProfileCardPayload>,
}

/// Validates that an IPC message came from our trusted UI origin and parses it into `UiCommand`.
pub fn parse_ui_command(origin_uri: &str, body: &str) -> Result<UiCommand, String> {
    if !is_trusted_ui_uri(origin_uri) {
        return Err("Untrusted IPC origin rejected".to_string());
    }
    if body.len() > 64 * 1024 {
        return Err("IPC payload too large".to_string());
    }
    serde_json::from_str::<UiCommand>(body).map_err(|e| format!("Invalid UI command JSON: {e}"))
}

pub fn is_trusted_ui_uri(uri: &str) -> bool {
    let Ok(parsed) = url::Url::parse(uri) else {
        return false;
    };
    if parsed.port().is_some() || !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let host_ok = match parsed.scheme() {
        "http" | "https" => parsed
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("lumen.localhost")),
        "lumen" => parsed
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("localhost")),
        _ => false,
    };
    host_ok
        && matches!(
            parsed.path(),
            "/__ui/toolbar" | "/__ui/sidebar" | "/__ui/overlay"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_ui_commands() {
        let cmd = parse_ui_command(
            "http://lumen.localhost/__ui/toolbar",
            r#"{"type":"navigate","input":"rust-lang.org"}"#,
        )
        .expect("valid command");
        assert_eq!(
            cmd,
            UiCommand::Navigate {
                input: "rust-lang.org".to_string()
            }
        );

        let perm = parse_ui_command(
            "lumen://localhost/__ui/overlay",
            r#"{"type":"respond_permission","req_id":7,"host":"meet.example","kind":"camera","allow":true}"#,
        )
        .expect("valid perm");
        assert_eq!(
            perm,
            UiCommand::RespondPermission {
                req_id: 7,
                host: "meet.example".to_string(),
                kind: "camera".to_string(),
                allow: true,
            }
        );

        let step = parse_ui_command(
            "lumen://localhost/__ui/toolbar",
            r#"{"type":"suggestion_step","delta":1}"#,
        )
        .expect("valid suggestion step");
        assert_eq!(step, UiCommand::SuggestionStep { delta: 1 });

        let clear = parse_ui_command(
            "lumen://localhost/__ui/toolbar",
            r#"{"type":"clear_address_draft"}"#,
        )
        .expect("valid clear draft");
        assert_eq!(clear, UiCommand::ClearAddressDraft);

        let dl_dismiss = parse_ui_command(
            "lumen://localhost/__ui/overlay",
            r#"{"type":"dismiss_download_toast"}"#,
        )
        .expect("valid dismiss download toast");
        assert_eq!(dl_dismiss, UiCommand::DismissDownloadToast);
    }

    #[test]
    fn rejects_untrusted_origins_and_bad_json() {
        assert!(parse_ui_command("https://evil.com/", r#"{"type":"back"}"#).is_err());
        assert!(parse_ui_command("about:blank", r#"{"type":"back"}"#).is_err());
        assert!(parse_ui_command("data:text/html,<h1>x</h1>", r#"{"type":"back"}"#).is_err());
        assert!(parse_ui_command("http://lumen.localhost.evil.com/__ui/toolbar", r#"{"type":"back"}"#).is_err());
        assert!(parse_ui_command("http://lumen.localhost:8080/__ui/toolbar", r#"{"type":"back"}"#).is_err());
        assert!(parse_ui_command("http://user@lumen.localhost/__ui/toolbar", r#"{"type":"back"}"#).is_err());
        assert!(parse_ui_command("http://lumen.localhost/settings", r#"{"type":"back"}"#).is_err());
        assert!(parse_ui_command("http://lumen.localhost/__ui/toolbar", r#"{"type":"unknown"}"#).is_err());
        assert!(parse_ui_command("http://lumen.localhost/__ui/toolbar", "{bad json").is_err());
    }
}
