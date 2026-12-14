use crate::adblock::{AdblockService, FILTER_LISTS, host_from_url};
use crate::downloads::{
    DownloadId, DownloadManager, DownloadStatus, default_download_dir, extract_mp3_cover_data_url,
    is_executable_or_script, media_kind_and_mime, reveal_in_folder,
};
use crate::platform::{
    BrowserShortcut, ExtensionInfo, PageLifecycleCallbacks, PermissionPromptRequest, PlatformBackend,
    PlatformDownloadEvent, SystemAccessibility, current_backend, file_icon_data_url,
    open_path_in_os,
};
use crate::profiles::{BrowserProfile, ProfileManager, cleanup_deleted_profile_disk};
use crate::storage::{BrowserSettings, SavedSessionTab, StorageService, ThemePreference};
use crate::tabs::{CloseResult, Tab, TabId, TabManager};
use crate::ui_bridge::{
    ContextMenuPayload, DownloadToastPayload, FindBarPayload, FrameStatsPayload, OverlayState,
    PermissionPromptPayload, ProfileCardPayload, ProfileTransitionPayload, ProfileWheelPayload,
    ShieldListInfo, ShieldPanelPayload, SidebarState, SuggestionItem, TabSnapshot, ToolbarState,
    UiCommand, UpdateBannerPayload, WindowAction, parse_ui_command,
};
use crate::url_util::{
    INTERNAL_BOOKMARKS_URL, INTERNAL_DOWNLOADS_URL, INTERNAL_EXTENSIONS_URL, INTERNAL_HISTORY_URL,
    INTERNAL_NEWTAB_URL, INTERNAL_SETTINGS_URL, SearchEngine, normalize_internal_url,
    resolve_omnibox_input,
};
use crate::youtube;
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Fullscreen, Icon, Theme, Window, WindowBuilder};
use url::Url;
use wry::http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use wry::http::{HeaderValue, Method, Request, Response};
use wry::{PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder};
#[cfg(target_os = "windows")]
use wry::Theme as WryTheme;

#[cfg(target_os = "windows")]
use tao::platform::windows::WindowBuilderExtWindows;
#[cfg(target_os = "windows")]
use wry::{WebViewBuilderExtWindows, WebViewExtWindows};

const TOOLBAR_HTML: &str = include_str!("assets/toolbar.html");
const SIDEBAR_HTML: &str = include_str!("assets/sidebar.html");
const OVERLAY_HTML: &str = include_str!("assets/overlay.html");
const NEWTAB_HTML: &str = include_str!("assets/newtab.html");
const ADBLOCK_TEST_HTML: &str = include_str!("assets/adblock_test.html");
const SETTINGS_HTML: &str = include_str!("assets/settings.html");
const HISTORY_HTML: &str = include_str!("assets/history.html");
const DOWNLOADS_HTML: &str = include_str!("assets/downloads.html");
const BOOKMARKS_HTML: &str = include_str!("assets/bookmarks.html");
const EXTENSIONS_HTML: &str = include_str!("assets/extensions.html");
const LUMEN_ICON_RGBA: &[u8] = include_bytes!("assets/lumen-icon-64.rgba");
const LUMEN_ICON_PNG: &[u8] = include_bytes!("assets/lumen-icon.png");
const LUMEN_ICON_ICO: &[u8] = include_bytes!("assets/lumen.ico");

#[cfg(target_os = "windows")]
const LOW_RESOURCE_BROWSER_ARGS: &str = "\
--disable-features=msWebOOUI,msPdfOOUI,msEdgeShoppingAssist,msEdgeSidebarV2,Translate,OptimizationHints \
--enable-gpu-rasterization \
--enable-zero-copy \
--ignore-gpu-blocklist \
--enable-accelerated-2d-canvas \
--disable-background-networking \
--disable-component-update \
--disable-domain-reliability \
--disable-breakpad \
--no-pings";

const TOOLBAR_HEIGHT_LOGICAL: f64 = 48.0;
const SIDEBAR_COLLAPSED_LOGICAL: f64 = 56.0;
const SIDEBAR_EXPANDED_LOGICAL: f64 = 244.0;

const PROBE_DIRTY_AND_SCROLL_JS: &str = r#"(function(){
  var dirty = false;
  var fields = document.querySelectorAll('input, textarea, select');
  for (var i = 0; i < fields.length; i++) {
    var el = fields[i];
    if (el.type === 'hidden' || el.disabled) continue;
    if (el.tagName === 'SELECT') {
      if (el.selectedIndex > 0) { dirty = true; break; }
    } else if (el.type === 'checkbox' || el.type === 'radio') {
      if (el.checked !== el.defaultChecked) { dirty = true; break; }
    } else if ((el.value || '') !== (el.defaultValue || '') && el.value.trim().length > 0) {
      dirty = true; break;
    }
  }
  if (!dirty && (document.designMode || '').toLowerCase() === 'on') {
    if (document.body && (document.body.innerText || '').trim().length > 0) dirty = true;
  }
  if (!dirty) {
    var eds = document.querySelectorAll('[contenteditable]:not([contenteditable="false"])');
    for (var j = 0; j < eds.length; j++) {
      if ((eds[j].innerText || '').trim().length > 0) { dirty = true; break; }
    }
  }
  return { dirty: dirty, x: window.scrollX || 0, y: window.scrollY || 0 };
})()"#;

const COLLECT_CLASSES_IDS_JS: &str = r#"(function(){
  var classes = new Set();
  var ids = new Set();
  var els = document.querySelectorAll('[class],[id]');
  for (var i = 0; i < els.length && i < 1500; i++) {
    var el = els[i];
    if (el.id) ids.add(el.id);
    if (el.classList) {
      for (var j = 0; j < el.classList.length; j++) {
        classes.add(el.classList[j]);
        if (classes.size >= 500) break;
      }
    }
  }
  return { classes: Array.from(classes), ids: Array.from(ids) };
})()"#;

#[derive(Debug)]
enum AppEvent {
    Ui(UiCommand),
    PageLoad {
        profile_id: String,
        tab_id: TabId,
        started: bool,
        url: String,
    },
    UrlChanged {
        profile_id: String,
        tab_id: TabId,
        url: String,
        can_go_back: bool,
        can_go_forward: bool,
        is_new_document: bool,
    },
    TitleChanged {
        profile_id: String,
        tab_id: TabId,
        title: String,
    },
    FaviconChanged {
        profile_id: String,
        tab_id: TabId,
        favicon: Option<String>,
    },
    AudioChanged {
        profile_id: String,
        tab_id: TabId,
        playing: bool,
    },
    OpenInNewTab {
        profile_id: String,
        url: String,
    },
    ExternalOpen {
        urls: Vec<String>,
    },
    FullscreenChanged {
        profile_id: String,
        tab_id: TabId,
        fullscreen: bool,
    },
    NavigationError {
        profile_id: String,
        tab_id: TabId,
        url: String,
        error: String,
    },
    ProcessFailed {
        profile_id: String,
        tab_id: TabId,
        reason: String,
    },
    DownloadEvent {
        profile_id: String,
        ev: PlatformDownloadEvent,
    },
    PermissionRequest {
        profile_id: String,
        tab_id: TabId,
        req: PermissionPromptRequest,
    },
    SettingsUpdated(BrowserSettings),
    DownloadsChanged,
    BookmarksChanged,
    ExtensionsSync,
    ExtensionsInstall { path: String },
    ExtensionsToggle { id: String, enabled: bool },
    ExtensionsRemove { id: String },
    ExtensionsUpdated(Result<Vec<ExtensionInfo>, String>),
    ExtensionsOpDone(Result<(), String>),
    ClearBrowsingData,
    SwitchProfile {
        id: String,
    },
    DeleteProfileRuntime {
        profile: BrowserProfile,
    },
    ProfilesChanged,
    ProfileTransitionEnd {
        seq: u64,
    },
    ProfileTransitionCleanup {
        seq: u64,
    },
    OnlineSuggestions {
        seq: u64,
        terms: Vec<String>,
    },
    Shortcut(BrowserShortcut),
    AdBlocked {
        profile_id: String,
        tab_id: TabId,
    },
    AdblockUpdated,
    CosmeticProbeResult {
        profile_id: String,
        tab_id: TabId,
        nav_seq: u64,
        url: String,
        raw_json: String,
    },
    YoutubeLogProbeResult {
        profile_id: String,
        tab_id: TabId,
        nav_seq: u64,
        raw_json: String,
    },
    SleepTick,
    SleepProbeResult {
        profile_id: String,
        tab_id: TabId,
        nav_seq: u64,
        raw_json: String,
    },
    UpdateReady {
        version: String,
    },
    DismissDownloadToastIfSeq {
        seq: u64,
    },
    FlushUi,
}

#[derive(Deserialize)]
struct SleepProbe {
    dirty: bool,
    x: f64,
    y: f64,
}

#[derive(Deserialize)]
struct CosmeticProbe {
    classes: Vec<String>,
    ids: Vec<String>,
}

struct AppUiState {
    sidebar_hovered: bool,
    context_menu: Option<ContextMenuPayload>,
    suggestions: Option<Vec<SuggestionItem>>,
    selected_sug_idx: Option<usize>,
    shield_panel_open: bool,
    find_bar_visible: bool,
    permission_queue: VecDeque<PermissionPromptPayload>,
    permission_owners: HashMap<u64, (String, TabId)>,
    profile_wheel_open: bool,
    profile_transition: Option<ProfileTransitionPayload>,
    profile_transition_fading: bool,
    update_banner: Option<UpdateBannerPayload>,
    download_toast: Option<DownloadToastPayload>,
    download_toast_seq: u64,
    address_bar_focused: bool,
    transition_seq: u64,
    is_fullscreen: bool,
    frame_hud_visible: bool,
    frame_samples: VecDeque<f64>,
    online_sug_seq: u64,
    online_sug_query: String,
    online_sug_terms: Vec<String>,
    last_toolbar_json: std::cell::RefCell<String>,
    last_sidebar_json: std::cell::RefCell<String>,
    last_overlay_json: std::cell::RefCell<String>,
    dirty_toolbar: bool,
    dirty_sidebar: bool,
    dirty_overlay: bool,
    dirty_downloads_tabs: bool,
    flush_scheduled: bool,
    target_fps: f64,
}

impl AppUiState {
    fn new() -> Self {
        Self {
            sidebar_hovered: false,
            context_menu: None,
            suggestions: None,
            selected_sug_idx: None,
            shield_panel_open: false,
            find_bar_visible: false,
            permission_queue: VecDeque::new(),
            permission_owners: HashMap::new(),
            profile_wheel_open: false,
            profile_transition: None,
            profile_transition_fading: false,
            update_banner: None,
            download_toast: None,
            download_toast_seq: 0,
            address_bar_focused: false,
            transition_seq: 0,
            is_fullscreen: false,
            frame_hud_visible: false,
            frame_samples: VecDeque::with_capacity(240),
            online_sug_seq: 0,
            online_sug_query: String::new(),
            online_sug_terms: Vec::new(),
            last_toolbar_json: std::cell::RefCell::new(String::new()),
            last_sidebar_json: std::cell::RefCell::new(String::new()),
            last_overlay_json: std::cell::RefCell::new(String::new()),
            dirty_toolbar: false,
            dirty_sidebar: false,
            dirty_overlay: false,
            dirty_downloads_tabs: false,
            flush_scheduled: false,
            target_fps: 60.0,
        }
    }

    fn is_sidebar_expanded(&self, tabs: &TabManager) -> bool {
        !self.is_fullscreen
            && (self.sidebar_hovered || tabs.active_tab().is_new_tab() || self.context_menu.is_some())
    }

    fn push_samples(&mut self, samples: Vec<f64>) {
        for s in samples {
            if s.is_finite() && s > 0.2 && s < 120.0 {
                if self.frame_samples.len() >= 240 {
                    self.frame_samples.pop_front();
                }
                self.frame_samples.push_back(s);
            }
        }
    }

    fn frame_stats(&self) -> FrameStatsPayload {
        let target_fps = self.target_fps.max(30.0);
        let budget_ms = 1000.0 / target_fps + 0.15;
        if self.frame_samples.is_empty() {
            return FrameStatsPayload {
                visible: self.frame_hud_visible,
                avg_ms: 0.0,
                p95_ms: 0.0,
                max_ms: 0.0,
                fps: 0.0,
                target_fps,
                budget_ms,
                under_budget_pct: 100.0,
                sample_count: 0,
                recent_ms: Vec::new(),
            };
        }
        let mut sorted: Vec<f64> = self.frame_samples.iter().copied().collect();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let sum: f64 = sorted.iter().sum();
        let avg_ms = sum / sorted.len() as f64;
        let p95_idx = ((sorted.len() as f64 * 0.95).ceil() as usize)
            .saturating_sub(1)
            .min(sorted.len() - 1);
        let p95_ms = sorted[p95_idx];
        let max_ms = *sorted.last().unwrap_or(&0.0);
        let under = sorted.iter().filter(|&&v| v <= budget_ms).count();
        let under_budget_pct = (under as f64 / sorted.len() as f64) * 100.0;
        let recent_start = self.frame_samples.len().saturating_sub(28);
        let recent_ms = self.frame_samples.iter().skip(recent_start).copied().collect();

        FrameStatsPayload {
            visible: self.frame_hud_visible,
            avg_ms,
            p95_ms,
            max_ms,
            fps: if avg_ms > 0.0 { 1000.0 / avg_ms } else { 0.0 },
            target_fps,
            budget_ms,
            under_budget_pct,
            sample_count: sorted.len(),
            recent_ms,
        }
    }

    fn has_modal_overlay(&self) -> bool {
        self.context_menu.is_some()
            || self.shield_panel_open
            || !self.permission_queue.is_empty()
            || self.profile_wheel_open
            || self.profile_transition.is_some()
            || self.profile_transition_fading
            || self.suggestions.as_ref().is_some_and(|s| !s.is_empty())
    }

    fn needs_overlay_visible(&self) -> bool {
        self.has_modal_overlay()
            || self.find_bar_visible
            || self.frame_hud_visible
            || self.update_banner.is_some()
            || self.download_toast.is_some()
    }
}

struct ProfileRuntime {
    storage: Arc<StorageService>,
    downloads: Arc<Mutex<DownloadManager>>,
    settings: BrowserSettings,
    block_popups: Arc<AtomicBool>,
    tabs: TabManager,
}

#[derive(Default)]
struct ExtensionCacheState {
    items: Vec<ExtensionInfo>,
    last_error: Option<String>,
}

struct BrowserEnv {
    is_private: bool,
    profiles: Arc<Mutex<ProfileManager>>,
    active_profile_id: String,
    inactive_profiles: HashMap<String, ProfileRuntime>,
    storage: Arc<StorageService>,
    settings: BrowserSettings,
    block_popups: Arc<AtomicBool>,
    downloads: Arc<Mutex<DownloadManager>>,
    adblock: Arc<AdblockService>,
    extensions_cache: Arc<Mutex<ExtensionCacheState>>,
    proxy: EventLoopProxy<AppEvent>,
}

impl BrowserEnv {
    fn is_effective_private(&self) -> bool {
        if self.is_private {
            return true;
        }
        self.profiles
            .lock()
            .ok()
            .and_then(|g| g.get(&self.active_profile_id).map(|p| p.is_incognito))
            .unwrap_or(false)
    }

    #[cfg(target_os = "windows")]
    fn active_profile_webview_name(&self) -> Option<String> {
        if self.is_private {
            return None;
        }
        self.profiles
            .lock()
            .ok()
            .and_then(|g| g.get(&self.active_profile_id).and_then(|p| p.webview_profile_name()))
    }

    fn active_profile_display_name(&self) -> Option<String> {
        if self.is_private {
            return Some("Private".to_string());
        }
        self.profiles.lock().ok().and_then(|g| {
            let p = g.get(&self.active_profile_id)?;
            if p.is_default {
                None
            } else {
                Some(p.name.clone())
            }
        })
    }

    fn tabs_for_profile_mut<'a>(
        &'a mut self,
        profile_id: &str,
        active_tabs: &'a mut TabManager,
    ) -> Option<&'a mut TabManager> {
        if profile_id == self.active_profile_id {
            Some(active_tabs)
        } else {
            self.inactive_profiles
                .get_mut(profile_id)
                .map(|r| &mut r.tabs)
        }
    }
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let is_private = std::env::args().any(|a| a == "--private");
    let event_loop = EventLoopBuilder::<AppEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let platform = current_backend();

    let profiles_mgr = ProfileManager::load(app_data_root());
    let active_profile = profiles_mgr.active_profile().clone();
    let active_profile_id = active_profile.id.clone();
    let profiles = Arc::new(Mutex::new(profiles_mgr));

    let effective_private = is_private || active_profile.is_incognito;
    let profile_dir = active_profile.storage_dir(&app_data_root());
    let storage = Arc::new(StorageService::open(profile_dir, effective_private)?);
    let settings = storage.load_settings();
    let block_popups = Arc::new(AtomicBool::new(settings.block_popups));

    let adblock = Arc::new(AdblockService::new(adblock_data_dir()));

    #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
    let mut window_builder = WindowBuilder::new()
        .with_title(if is_private { "Lumen (Private)" } else { "Lumen" })
        .with_window_icon(load_app_icon())
        .with_inner_size(LogicalSize::new(1200.0, 780.0))
        .with_min_inner_size(LogicalSize::new(640.0, 420.0))
        .with_decorations(false)
        .with_transparent(true);

    #[cfg(target_os = "windows")]
    {
        window_builder = window_builder.with_undecorated_shadow(true);
    }

    let window = window_builder.build(&event_loop)?;
    let mut os_theme = window.theme();
    let mut current_theme = resolve_effective_theme(os_theme, &settings.theme, effective_private);
    let accessibility = resolve_accessibility(platform.as_ref(), &settings);
    platform.configure_window(&window, current_theme, accessibility.reduce_transparency);

    let data_dir = webview_data_dir();
    let mut web_context = WebContext::new(Some(data_dir));

    let mut tabs = TabManager::new(INTERNAL_NEWTAB_URL.to_string());
    if !effective_private && settings.restore_session {
        let saved = storage.load_session();
        if !saved.is_empty() {
            tabs.restore_session_tabs(&saved);
        }
    }
    let startup_urls = collect_startup_urls();
    if !startup_urls.is_empty() {
        if tabs.tabs().len() == 1 && tabs.active_tab().is_new_tab() {
            tabs = TabManager::new(startup_urls[0].clone());
            for extra in startup_urls.iter().skip(1) {
                let _ = tabs.new_tab(extra.clone(), true);
            }
        } else {
            for u in startup_urls {
                let _ = tabs.new_tab(u, true);
            }
        }
    }

    let initial_downloads = Arc::new(Mutex::new(DownloadManager::load(storage.list_downloads())));
    let mut env = BrowserEnv {
        is_private,
        profiles,
        active_profile_id,
        inactive_profiles: HashMap::new(),
        storage,
        settings,
        block_popups,
        downloads: initial_downloads,
        adblock,
        extensions_cache: Arc::new(Mutex::new(ExtensionCacheState::default())),
        proxy: proxy.clone(),
    };

    let mut ui_state = AppUiState::new();
    ui_state.target_fps = f64::from(platform.display_refresh_hz(&window).max(30));
    let initial_expanded = ui_state.is_sidebar_expanded(&tabs);

    let toolbar_wv = build_ui_webview(
        &window,
        &mut web_context,
        "/__ui/toolbar",
        TOOLBAR_HTML,
        toolbar_rect(&window),
        &proxy,
        platform.as_ref(),
    )?;

    let active_id = tabs.active_id();
    let initial_url = tabs.active_tab().url.clone();
    let page_wv = create_page_webview(
        &window,
        &mut web_context,
        active_id,
        &initial_url,
        page_rect(&window, false),
        current_theme,
        &env,
        platform.as_ref(),
    )?;
    tabs.active_tab_mut().webview = Some(page_wv);

    let sidebar_wv = build_ui_webview(
        &window,
        &mut web_context,
        "/__ui/sidebar",
        SIDEBAR_HTML,
        sidebar_rect(&window, initial_expanded),
        &proxy,
        platform.as_ref(),
    )?;

    let overlay_wv = build_ui_webview(
        &window,
        &mut web_context,
        "/__ui/overlay",
        OVERLAY_HTML,
        overlay_modal_rect(&window),
        &proxy,
        platform.as_ref(),
    )?;
    let _ = overlay_wv.set_visible(false);

    let adb_proxy = proxy.clone();
    env.adblock.start_background_tasks(Arc::new(move || {
        let _ = adb_proxy.send_event(AppEvent::AdblockUpdated);
    }));

    if !is_private {
        start_instance_ipc_listener(&proxy);
    }

    let sleep_proxy = proxy.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(60));
            if sleep_proxy.send_event(AppEvent::SleepTick).is_err() {
                break;
            }
        }
    });

    let upd_proxy = proxy.clone();
    crate::updater::spawn_update_scheduler(move |version| {
        let _ = upd_proxy.send_event(AppEvent::UpdateReady { version });
    });

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                persist_session(&env, &tabs);
                *control_flow = ControlFlow::Exit;
            }
            Event::WindowEvent {
                event: WindowEvent::Resized(size),
                ..
            } => {
                if size.width == 0 || size.height == 0 {
                    platform.trim_process_memory();
                    return;
                }
                sync_all_bounds(
                    &window,
                    &tabs,
                    &ui_state,
                    &env.settings,
                    &toolbar_wv,
                    &sidebar_wv,
                    &overlay_wv,
                    platform.as_ref(),
                );
                push_all_ui(
                    &tabs,
                    &ui_state,
                    &env,
                    &toolbar_wv,
                    &sidebar_wv,
                    &overlay_wv,
                    current_theme,
                    platform.as_ref(),
                );
            }
            Event::WindowEvent {
                event: WindowEvent::Moved(_) | WindowEvent::ScaleFactorChanged { .. },
                ..
            } => {
                ui_state.target_fps = f64::from(platform.display_refresh_hz(&window).max(30));
            }
            Event::WindowEvent {
                event: WindowEvent::ThemeChanged(new_theme),
                ..
            } => {
                os_theme = new_theme;
                current_theme = resolve_effective_theme(os_theme, &env.settings.theme, env.is_effective_private());
                let acc = resolve_accessibility(platform.as_ref(), &env.settings);
                platform.update_window_theme(&window, current_theme, acc.reduce_transparency);
                #[cfg(target_os = "windows")]
                for tab in tabs.tabs() {
                    if let Some(wv) = tab.webview.as_ref() {
                        let _ = wv.set_theme(to_wry_theme(current_theme));
                    }
                }
                push_all_ui(
                    &tabs,
                    &ui_state,
                    &env,
                    &toolbar_wv,
                    &sidebar_wv,
                    &overlay_wv,
                    current_theme,
                    platform.as_ref(),
                );
            }
            Event::UserEvent(app_event) => match app_event {
                AppEvent::Ui(cmd) => {
                    handle_ui_command(
                        cmd,
                        &window,
                        &mut web_context,
                        &mut tabs,
                        &mut ui_state,
                        &mut env,
                        &toolbar_wv,
                        &sidebar_wv,
                        &overlay_wv,
                        &mut current_theme,
                        platform.as_ref(),
                        control_flow,
                    );
                }
                AppEvent::PageLoad {
                    profile_id,
                    tab_id,
                    started,
                    url,
                } => {
                    let norm_url = normalize_internal_url(&url);
                    if profile_id != env.active_profile_id {
                        if started
                            && !norm_url.is_empty()
                            && !norm_url.starts_with("data:")
                            && norm_url != "about:blank"
                        {
                            cancel_pending_permissions_for_tab(
                                &mut ui_state,
                                &profile_id,
                                tab_id,
                                platform.as_ref(),
                            );
                        }
                        if let Some(target_tabs) = env.tabs_for_profile_mut(&profile_id, &mut tabs)
                            && let Some(tab) = target_tabs.tab_mut(tab_id)
                        {
                            tab.is_loading = started;
                            if started && !norm_url.is_empty() && tab.url != norm_url {
                                tab.nav_seq = tab.nav_seq.wrapping_add(1);
                                tab.last_failed_url = None;
                            }
                            apply_committed_tab_url(tab, &norm_url, true);
                        }
                        return;
                    }

                    if started
                        && !norm_url.is_empty()
                        && !norm_url.starts_with("data:")
                        && norm_url != "about:blank"
                        && tabs.tab(tab_id).is_some_and(|t| t.url != norm_url)
                    {
                        cancel_pending_permissions_for_tab(
                            &mut ui_state,
                            &profile_id,
                            tab_id,
                            platform.as_ref(),
                        );
                    }

                    let mut restore_scroll: Option<(f64, f64)> = None;
                    let mut run_generic_cosmetic = false;
                    let mut finished_url = String::new();
                    let mut finished_title = String::new();
                    let mut apply_zoom: Option<f64> = None;
                    let mut tab_nav_seq = 0u64;
                    let can_clear_draft = tabs.active_id() != tab_id || !ui_state.address_bar_focused;

                    if let Some(tab) = tabs.tab_mut(tab_id) {
                        tab.is_loading = started;
                        if started && !norm_url.is_empty() && tab.url != norm_url {
                            tab.nav_seq = tab.nav_seq.wrapping_add(1);
                            tab.blocked_count = 0;
                            tab.youtube_logs.clear();
                            tab.last_failed_url = None;
                        }
                        apply_committed_tab_url(tab, &norm_url, can_clear_draft);
                        tab_nav_seq = tab.nav_seq;
                        if let Some(wv) = tab.webview.as_ref() {
                            tab.can_go_back = wv.can_go_back().unwrap_or(false);
                            tab.can_go_forward = wv.can_go_forward().unwrap_or(false);
                        }
                        if !started && !norm_url.starts_with("data:") && tab.last_failed_url.is_none() {
                            let host = host_from_url(&tab.url);
                            let target_zoom = env.storage.get_site_zoom(&host).unwrap_or(1.0);
                            if (tab.zoom_factor - target_zoom).abs() > 0.01 {
                                tab.zoom_factor = target_zoom;
                            }
                            apply_zoom = Some(tab.zoom_factor);

                            if tab.scroll_x != 0.0 || tab.scroll_y != 0.0 {
                                restore_scroll = Some((tab.scroll_x, tab.scroll_y));
                                tab.scroll_x = 0.0;
                                tab.scroll_y = 0.0;
                            }
                            if !tab.is_new_tab() {
                                run_generic_cosmetic = true;
                                finished_url = tab.url.clone();
                                finished_title = tab.title.clone();
                            }
                        }
                    }

                    if let Some(factor) = apply_zoom
                        && let Some(wv) = tabs.tab(tab_id).and_then(|t| t.webview.as_ref())
                    {
                        platform.set_zoom(wv, factor);
                    }

                    if !started && !finished_url.is_empty() {
                        env.storage.record_visit(&finished_url, &finished_title);
                        persist_session(&env, &tabs);
                    }

                    if let Some((sx, sy)) = restore_scroll
                        && let Some(wv) = tabs.tab(tab_id).and_then(|t| t.webview.as_ref())
                    {
                        let _ = wv.evaluate_script(&format!("window.scrollTo({sx}, {sy});"));
                    }

                    if run_generic_cosmetic {
                        let page_host = host_from_url(&finished_url);
                        if youtube::is_youtube_host(&page_host)
                            && let Some(wv) = tabs.tab(tab_id).and_then(|t| t.webview.as_ref())
                        {
                            probe_youtube_logs(&profile_id, tab_id, tab_nav_seq, wv, &env.proxy);
                        }
                        if let Some((res, _)) = env.adblock.cosmetic_for_url(&finished_url, &page_host)
                            && !res.generichide
                            && let Some(wv) = tabs.tab(tab_id).and_then(|t| t.webview.as_ref())
                        {
                            let p = env.proxy.clone();
                            let url_copy = finished_url.clone();
                            let pid = profile_id.clone();
                            let _ = wv.evaluate_script_with_callback(
                                COLLECT_CLASSES_IDS_JS,
                                move |raw_json| {
                                    let _ = p.send_event(AppEvent::CosmeticProbeResult {
                                        profile_id: pid.clone(),
                                        tab_id,
                                        nav_seq: tab_nav_seq,
                                        url: url_copy.clone(),
                                        raw_json,
                                    });
                                },
                            );
                        }
                    }

                    if tabs.active_id() == tab_id && ui_state.is_sidebar_expanded(&tabs) {
                        let _ = sidebar_wv.set_bounds(sidebar_rect(&window, true));
                        platform.bring_to_front(&sidebar_wv);
                    }
                    update_window_title(&window, tabs.active_tab(), env.active_profile_display_name().as_deref());
                    push_all_ui(
                        &tabs,
                        &ui_state,
                        &env,
                        &toolbar_wv,
                        &sidebar_wv,
                        &overlay_wv,
                        current_theme,
                        platform.as_ref(),
                    );
                }
                AppEvent::UrlChanged {
                    profile_id,
                    tab_id,
                    url,
                    can_go_back,
                    can_go_forward,
                    is_new_document,
                } => {
                    let norm_url = normalize_internal_url(&url);
                    if profile_id != env.active_profile_id {
                        if let Some(target_tabs) = env.tabs_for_profile_mut(&profile_id, &mut tabs)
                            && let Some(tab) = target_tabs.tab_mut(tab_id)
                        {
                            tab.can_go_back = can_go_back;
                            tab.can_go_forward = can_go_forward;
                            apply_committed_tab_url(tab, &norm_url, true);
                        }
                        return;
                    }

                    let can_clear_draft = tabs.active_id() != tab_id || !ui_state.address_bar_focused;
                    let mut spa_visit: Option<(String, String)> = None;
                    let mut url_changed = false;
                    if let Some(tab) = tabs.tab_mut(tab_id) {
                        tab.can_go_back = can_go_back;
                        tab.can_go_forward = can_go_forward;
                        url_changed = apply_committed_tab_url(tab, &norm_url, can_clear_draft);
                        if url_changed {
                            tab.last_failed_url = None;
                            if !is_new_document && !tab.is_new_tab() {
                                spa_visit = Some((tab.url.clone(), tab.title.clone()));
                            }
                        }
                    }

                    if let Some((u, t)) = spa_visit {
                        env.storage.record_visit(&u, &t);
                        persist_session(&env, &tabs);
                    } else if url_changed {
                        persist_session(&env, &tabs);
                    }

                    if tabs.active_id() == tab_id {
                        update_window_title(
                            &window,
                            tabs.active_tab(),
                            env.active_profile_display_name().as_deref(),
                        );
                    }
                    push_all_ui(
                        &tabs,
                        &ui_state,
                        &env,
                        &toolbar_wv,
                        &sidebar_wv,
                        &overlay_wv,
                        current_theme,
                        platform.as_ref(),
                    );
                }
                AppEvent::CosmeticProbeResult {
                    profile_id,
                    tab_id,
                    nav_seq,
                    url,
                    raw_json,
                } => {
                    if profile_id != env.active_profile_id {
                        return;
                    }
                    if tabs
                        .tab(tab_id)
                        .is_none_or(|t| t.nav_seq != nav_seq || t.url != url)
                    {
                        return;
                    }
                    let Ok(probe) = serde_json::from_str::<CosmeticProbe>(&raw_json) else {
                        return;
                    };
                    let page_host = host_from_url(&url);
                    let Some((res, _)) = env.adblock.cosmetic_for_url(&url, &page_host) else {
                        return;
                    };
                    if res.generichide {
                        return;
                    }
                    if let Some(css) = env.adblock.generic_cosmetic_css(
                        &probe.classes,
                        &probe.ids,
                        &res.exceptions,
                        &page_host,
                    )
                        && let Ok(css_json) = serde_json::to_string(&css)
                        && let Some(wv) = tabs.tab(tab_id).and_then(|t| t.webview.as_ref())
                    {
                        let script = format!(
                            "(function(){{var p=document.head||document.documentElement;if(!p)return;var s=document.querySelector('style[data-lumen-generic=\"1\"]');if(!s){{s=document.createElement('style');s.setAttribute('data-lumen-generic','1');p.appendChild(s);}}s.textContent={css_json};}})();"
                        );
                        let _ = wv.evaluate_script(&script);
                    }
                }
                AppEvent::YoutubeLogProbeResult {
                    profile_id,
                    tab_id,
                    nav_seq,
                    raw_json,
                } => {
                    if profile_id != env.active_profile_id {
                        return;
                    }
                    let Ok(entries) = serde_json::from_str::<Vec<String>>(&raw_json) else {
                        return;
                    };
                    if let Some(tab) = tabs.tab_mut(tab_id)
                        && tab.nav_seq == nav_seq
                    {
                        for entry in &entries {
                            if tab.youtube_logs.len() < 128 && !tab.youtube_logs.contains(entry) {
                                tab.youtube_logs.push(entry.clone());
                            }
                        }
                    }
                    if ui_state.shield_panel_open && tabs.active_id() == tab_id {
                        push_overlay_state(
                            &tabs,
                            &ui_state,
                            &env,
                            &overlay_wv,
                            current_theme,
                            platform.as_ref(),
                        );
                    }
                }
                AppEvent::TitleChanged {
                    profile_id,
                    tab_id,
                    title,
                } => {
                    if profile_id != env.active_profile_id {
                        if let Some(target_tabs) = env.tabs_for_profile_mut(&profile_id, &mut tabs)
                            && let Some(tab) = target_tabs.tab_mut(tab_id)
                            && !title.is_empty()
                        {
                            tab.title = title;
                        }
                        return;
                    }
                    let mut visit: Option<(String, String)> = None;
                    if let Some(tab) = tabs.tab_mut(tab_id) {
                        if !title.is_empty() {
                            tab.title = title;
                        }
                        if !tab.is_new_tab() && tab.last_failed_url.is_none() {
                            visit = Some((tab.url.clone(), tab.title.clone()));
                        }
                    }
                    if let Some((u, t)) = visit {
                        env.storage.update_history_title(&u, &t);
                    }
                    if tabs.active_id() == tab_id {
                        update_window_title(&window, tabs.active_tab(), env.active_profile_display_name().as_deref());
                    }
                    push_all_ui(
                        &tabs,
                        &ui_state,
                        &env,
                        &toolbar_wv,
                        &sidebar_wv,
                        &overlay_wv,
                        current_theme,
                        platform.as_ref(),
                    );
                }
                AppEvent::FaviconChanged {
                    profile_id,
                    tab_id,
                    favicon,
                } => {
                    let is_curr = profile_id == env.active_profile_id;
                    if let Some(target_tabs) = env.tabs_for_profile_mut(&profile_id, &mut tabs)
                        && let Some(tab) = target_tabs.tab_mut(tab_id) {
                            tab.favicon = favicon;
                        }
                    if is_curr {
                        push_sidebar_state(
                            &tabs,
                            &ui_state,
                            &env,
                            &sidebar_wv,
                            current_theme,
                            platform.as_ref(),
                        );
                    }
                }
                AppEvent::AudioChanged {
                    profile_id,
                    tab_id,
                    playing,
                } => {
                    let is_curr = profile_id == env.active_profile_id;
                    if let Some(target_tabs) = env.tabs_for_profile_mut(&profile_id, &mut tabs)
                        && let Some(tab) = target_tabs.tab_mut(tab_id) {
                            tab.is_playing_audio = playing;
                        }
                    if is_curr {
                        push_sidebar_state(
                            &tabs,
                            &ui_state,
                            &env,
                            &sidebar_wv,
                            current_theme,
                            platform.as_ref(),
                        );
                    }
                }
                AppEvent::AdBlocked { profile_id, tab_id } => {
                    let is_curr = profile_id == env.active_profile_id;
                    if let Some(target_tabs) = env.tabs_for_profile_mut(&profile_id, &mut tabs)
                        && let Some(tab) = target_tabs.tab_mut(tab_id) {
                            tab.blocked_count = tab.blocked_count.saturating_add(1);
                        }
                    if is_curr {
                        ui_state.dirty_sidebar = true;
                        if tabs.active_id() == tab_id {
                            ui_state.dirty_toolbar = true;
                            if ui_state.shield_panel_open {
                                ui_state.dirty_overlay = true;
                            }
                        }
                        schedule_ui_flush(&mut ui_state, &env.proxy);
                    }
                }
                AppEvent::AdblockUpdated => {
                    push_toolbar_state(
                        &tabs,
                        &ui_state,
                        &env,
                        &toolbar_wv,
                        current_theme,
                        platform.as_ref(),
                    );
                    push_sidebar_state(
                        &tabs,
                        &ui_state,
                        &env,
                        &sidebar_wv,
                        current_theme,
                        platform.as_ref(),
                    );
                    if ui_state.shield_panel_open {
                        push_overlay_state(
                            &tabs,
                            &ui_state,
                            &env,
                            &overlay_wv,
                            current_theme,
                            platform.as_ref(),
                        );
                    }
                }
                AppEvent::OpenInNewTab { profile_id, url } => {
                    if profile_id != env.active_profile_id {
                        if let Some(target_tabs) = env.tabs_for_profile_mut(&profile_id, &mut tabs) {
                            let _ = target_tabs.new_tab(url, true);
                        }
                        return;
                    }
                    exit_fullscreen_and_reset_wheel(
                        &window,
                        &tabs,
                        &mut ui_state,
                        &toolbar_wv,
                        &sidebar_wv,
                        platform.as_ref(),
                    );
                    let prev_id = tabs.active_id();
                    let new_id = tabs.new_tab(url, true);
                    switch_active_webview(
                        &window,
                        &mut web_context,
                        &mut tabs,
                        &ui_state,
                        &env,
                        Some(prev_id),
                        new_id,
                        &sidebar_wv,
                        &overlay_wv,
                        current_theme,
                        platform.as_ref(),
                    );
                    persist_session(&env, &tabs);
                    update_window_title(&window, tabs.active_tab(), env.active_profile_display_name().as_deref());
                    push_all_ui(
                        &tabs,
                        &ui_state,
                        &env,
                        &toolbar_wv,
                        &sidebar_wv,
                        &overlay_wv,
                        current_theme,
                        platform.as_ref(),
                    );
                }
                AppEvent::ExternalOpen { urls } => {
                    window.set_minimized(false);
                    window.set_focus();
                    if !urls.is_empty() {
                        exit_fullscreen_and_reset_wheel(
                            &window,
                            &tabs,
                            &mut ui_state,
                            &toolbar_wv,
                            &sidebar_wv,
                            platform.as_ref(),
                        );
                        let mut last_new = None;
                        let prev_id = tabs.active_id();
                        for raw in urls {
                            if let Some(resolved) = resolve_omnibox_input(&raw, env.settings.search_engine) {
                                last_new = Some(tabs.new_tab(resolved, true));
                            }
                        }
                        if let Some(new_id) = last_new {
                            switch_active_webview(
                                &window,
                                &mut web_context,
                                &mut tabs,
                                &ui_state,
                                &env,
                                Some(prev_id),
                                new_id,
                                &sidebar_wv,
                                &overlay_wv,
                                current_theme,
                                platform.as_ref(),
                            );
                            persist_session(&env, &tabs);
                            update_window_title(&window, tabs.active_tab(), env.active_profile_display_name().as_deref());
                            push_all_ui(
                                &tabs,
                                &ui_state,
                                &env,
                                &toolbar_wv,
                                &sidebar_wv,
                                &overlay_wv,
                                current_theme,
                                platform.as_ref(),
                            );
                        }
                    }
                }
                AppEvent::FullscreenChanged {
                    profile_id,
                    tab_id,
                    fullscreen,
                } => {
                    if profile_id == env.active_profile_id && tabs.active_id() == tab_id {
                        ui_state.is_fullscreen = fullscreen;
                        if fullscreen {
                            window.set_fullscreen(Some(Fullscreen::Borderless(None)));
                            let _ = toolbar_wv.set_visible(false);
                            let _ = sidebar_wv.set_visible(false);
                        } else {
                            window.set_fullscreen(None);
                            let _ = toolbar_wv.set_visible(true);
                            let _ = sidebar_wv.set_visible(true);
                        }
                        sync_all_bounds(
                            &window,
                            &tabs,
                            &ui_state,
                            &env.settings,
                            &toolbar_wv,
                            &sidebar_wv,
                            &overlay_wv,
                            platform.as_ref(),
                        );
                    }
                }
                AppEvent::NavigationError {
                    profile_id,
                    tab_id,
                    url,
                    error,
                } => {
                    let is_curr = profile_id == env.active_profile_id;
                    if let Some(target_tabs) = env.tabs_for_profile_mut(&profile_id, &mut tabs)
                        && let Some(tab) = target_tabs.tab_mut(tab_id) {
                            tab.is_loading = false;
                            tab.url = url.clone();
                            tab.last_failed_url = Some(url.clone());
                            if let Some(wv) = tab.webview.as_ref() {
                                let _ = wv.load_html(&render_error_html(&url, &error));
                            }
                        }
                    if is_curr && tabs.active_id() == tab_id {
                        push_all_ui(
                            &tabs,
                            &ui_state,
                            &env,
                            &toolbar_wv,
                            &sidebar_wv,
                            &overlay_wv,
                            current_theme,
                            platform.as_ref(),
                        );
                    }
                }
                AppEvent::ProcessFailed {
                    profile_id,
                    tab_id,
                    reason,
                } => {
                    let is_curr = profile_id == env.active_profile_id;
                    if let Some(target_tabs) = env.tabs_for_profile_mut(&profile_id, &mut tabs) {
                        let target_url = target_tabs
                            .tab(tab_id)
                            .map(|t| t.url.clone())
                            .unwrap_or_else(|| INTERNAL_NEWTAB_URL.to_string());
                        if let Some(tab) = target_tabs.tab_mut(tab_id) {
                            tab.is_loading = false;
                            if let Some(wv) = tab.webview.as_ref() {
                                let _ = wv.load_html(&render_crash_html(&target_url, &reason));
                            }
                        }
                    }
                    if is_curr {
                        push_all_ui(
                            &tabs,
                            &ui_state,
                            &env,
                            &toolbar_wv,
                            &sidebar_wv,
                            &overlay_wv,
                            current_theme,
                            platform.as_ref(),
                        );
                    }
                }
                AppEvent::DownloadEvent { profile_id, ev } => {
                    let is_progress = matches!(ev, PlatformDownloadEvent::Progress { .. });
                    let (target_storage, target_downloads) = if profile_id == env.active_profile_id {
                        (&env.storage, &env.downloads)
                    } else if let Some(rt) = env.inactive_profiles.get(&profile_id) {
                        (&rt.storage, &rt.downloads)
                    } else {
                        return;
                    };
                    let mut started_toast = None;
                    match ev {
                        PlatformDownloadEvent::Started(item) => {
                            if profile_id == env.active_profile_id {
                                started_toast = Some(item.clone());
                            }
                            target_storage.upsert_download(&item);
                            if let Ok(mut dl) = target_downloads.lock() {
                                dl.add_or_update(item);
                            }
                        }
                        PlatformDownloadEvent::Progress {
                            id,
                            received_bytes,
                            total_bytes,
                        } => {
                            if let Ok(mut dl) = target_downloads.lock() {
                                dl.update_progress(id, received_bytes, total_bytes);
                            }
                        }
                        PlatformDownloadEvent::Finished { id, status } => {
                            let finished_item = target_downloads
                                .lock()
                                .ok()
                                .and_then(|mut dl| dl.update_status(id, status));
                            if let Some(item) = finished_item {
                                target_storage.upsert_download(&item);
                            }
                        }
                    }
                    if profile_id == env.active_profile_id {
                        if is_progress {
                            ui_state.dirty_toolbar = true;
                            ui_state.dirty_downloads_tabs = true;
                            schedule_ui_flush(&mut ui_state, &env.proxy);
                        } else {
                            if let Some(item) = started_toast {
                                ui_state.download_toast_seq =
                                    ui_state.download_toast_seq.wrapping_add(1);
                                let seq = ui_state.download_toast_seq;
                                let (media_kind, _, _) = media_kind_and_mime(&item.filename);
                                ui_state.download_toast = Some(DownloadToastPayload {
                                    id: item.id,
                                    seq,
                                    filename: item.filename,
                                    media_kind: media_kind.to_string(),
                                    total_bytes: item.total_bytes,
                                });
                                sync_overlay_visibility(
                                    &window,
                                    &ui_state,
                                    &env.settings,
                                    &overlay_wv,
                                    platform.as_ref(),
                                );
                                push_overlay_state(
                                    &tabs,
                                    &ui_state,
                                    &env,
                                    &overlay_wv,
                                    current_theme,
                                    platform.as_ref(),
                                );
                                let p = env.proxy.clone();
                                std::thread::spawn(move || {
                                    std::thread::sleep(Duration::from_secs(5));
                                    let _ = p.send_event(AppEvent::DismissDownloadToastIfSeq { seq });
                                });
                            }
                            push_toolbar_state(
                                &tabs,
                                &ui_state,
                                &env,
                                &toolbar_wv,
                                current_theme,
                                platform.as_ref(),
                            );
                            refresh_downloads_tabs(&tabs);
                        }
                    }
                }
                AppEvent::DownloadsChanged => {
                    push_toolbar_state(
                        &tabs,
                        &ui_state,
                        &env,
                        &toolbar_wv,
                        current_theme,
                        platform.as_ref(),
                    );
                    refresh_downloads_tabs(&tabs);
                }
                AppEvent::BookmarksChanged => {
                    push_toolbar_state(
                        &tabs,
                        &ui_state,
                        &env,
                        &toolbar_wv,
                        current_theme,
                        platform.as_ref(),
                    );
                    refresh_bookmarks_tabs(&tabs);
                }
                AppEvent::ExtensionsSync => {
                    if let Some(wv) = tabs.active_tab().webview.as_ref() {
                        let p = env.proxy.clone();
                        platform.list_extensions(
                            wv,
                            Box::new(move |res| {
                                let _ = p.send_event(AppEvent::ExtensionsUpdated(res));
                            }),
                        );
                    }
                }
                AppEvent::ExtensionsInstall { path } => {
                    if let Some(wv) = tabs.active_tab().webview.as_ref() {
                        let p = env.proxy.clone();
                        platform.install_extension(
                            wv,
                            &path,
                            Box::new(move |res| {
                                let _ = p.send_event(AppEvent::ExtensionsOpDone(res.map(|_| ())));
                            }),
                        );
                    }
                }
                AppEvent::ExtensionsToggle { id, enabled } => {
                    if let Some(wv) = tabs.active_tab().webview.as_ref() {
                        let p = env.proxy.clone();
                        platform.set_extension_enabled(
                            wv,
                            &id,
                            enabled,
                            Box::new(move |res| {
                                let _ = p.send_event(AppEvent::ExtensionsOpDone(res));
                            }),
                        );
                    }
                }
                AppEvent::ExtensionsRemove { id } => {
                    if let Some(wv) = tabs.active_tab().webview.as_ref() {
                        let p = env.proxy.clone();
                        platform.remove_extension(
                            wv,
                            &id,
                            Box::new(move |res| {
                                let _ = p.send_event(AppEvent::ExtensionsOpDone(res));
                            }),
                        );
                    }
                }
                AppEvent::ExtensionsOpDone(res) => {
                    if let Err(err) = res {
                        if let Ok(mut g) = env.extensions_cache.lock() {
                            g.last_error = Some(err);
                        }
                        refresh_extensions_tabs(&tabs);
                    } else {
                        if let Ok(mut g) = env.extensions_cache.lock() {
                            g.last_error = None;
                        }
                        let _ = env.proxy.send_event(AppEvent::ExtensionsSync);
                    }
                }
                AppEvent::ExtensionsUpdated(res) => {
                    if let Ok(mut g) = env.extensions_cache.lock() {
                        match res {
                            Ok(items) => {
                                g.items = items;
                                g.last_error = None;
                            }
                            Err(err) => g.last_error = Some(err),
                        }
                    }
                    refresh_extensions_tabs(&tabs);
                }
                AppEvent::PermissionRequest {
                    profile_id,
                    tab_id,
                    req,
                } => {
                    if profile_id != env.active_profile_id || tabs.tab(tab_id).is_none() {
                        platform.resolve_permission(req.req_id, false);
                        return;
                    }
                    ui_state
                        .permission_owners
                        .insert(req.req_id, (profile_id, tab_id));
                    ui_state.permission_queue.push_back(PermissionPromptPayload {
                        req_id: req.req_id,
                        host: req.host,
                        kind: req.kind,
                    });
                    sync_overlay_visibility(
                        &window,
                        &ui_state,
                        &env.settings,
                        &overlay_wv,
                        platform.as_ref(),
                    );
                    push_overlay_state(
                        &tabs,
                        &ui_state,
                        &env,
                        &overlay_wv,
                        current_theme,
                        platform.as_ref(),
                    );
                }
                AppEvent::SettingsUpdated(new_settings) => {
                    env.block_popups
                        .store(new_settings.block_popups, Ordering::Relaxed);
                    env.settings = new_settings;
                    current_theme = resolve_effective_theme(os_theme, &env.settings.theme, env.is_effective_private());
                    let acc = resolve_accessibility(platform.as_ref(), &env.settings);
                    platform.update_window_theme(&window, current_theme, acc.reduce_transparency);
                    #[cfg(target_os = "windows")]
                    for tab in tabs.tabs() {
                        if let Some(wv) = tab.webview.as_ref() {
                            let _ = wv.set_theme(to_wry_theme(current_theme));
                        }
                    }
                    sync_all_bounds(
                        &window,
                        &tabs,
                        &ui_state,
                        &env.settings,
                        &toolbar_wv,
                        &sidebar_wv,
                        &overlay_wv,
                        platform.as_ref(),
                    );
                    push_all_ui(
                        &tabs,
                        &ui_state,
                        &env,
                        &toolbar_wv,
                        &sidebar_wv,
                        &overlay_wv,
                        current_theme,
                        platform.as_ref(),
                    );
                }
                AppEvent::ClearBrowsingData => {
                    if let Some(wv) = tabs.tabs().iter().find_map(|t| t.webview.as_ref()) {
                        platform.clear_browsing_data(wv);
                    } else if env.active_profile_id == "default" && !env.is_effective_private() {
                        platform.clear_browsing_data(&toolbar_wv);
                    }
                    push_all_ui(
                        &tabs,
                        &ui_state,
                        &env,
                        &toolbar_wv,
                        &sidebar_wv,
                        &overlay_wv,
                        current_theme,
                        platform.as_ref(),
                    );
                }
                AppEvent::OnlineSuggestions { seq, terms } => {
                    if seq == ui_state.online_sug_seq && ui_state.suggestions.is_some() {
                        ui_state.online_sug_terms = terms;
                        let q = ui_state.online_sug_query.clone();
                        ui_state.suggestions = Some(build_suggestions(
                            &q,
                            &tabs,
                            &env.storage,
                            env.settings.search_engine,
                            &ui_state.online_sug_terms,
                        ));
                        sync_overlay_visibility(
                            &window,
                            &ui_state,
                            &env.settings,
                            &overlay_wv,
                            platform.as_ref(),
                        );
                        push_overlay_state(
                            &tabs,
                            &ui_state,
                            &env,
                            &overlay_wv,
                            current_theme,
                            platform.as_ref(),
                        );
                    }
                }
                AppEvent::SwitchProfile { id } => {
                    switch_active_profile(
                        &id,
                        &window,
                        &mut web_context,
                        &mut tabs,
                        &mut ui_state,
                        &mut env,
                        &toolbar_wv,
                        &sidebar_wv,
                        &overlay_wv,
                        os_theme,
                        &mut current_theme,
                        platform.as_ref(),
                    );
                }
                AppEvent::UpdateReady { version } => {
                    ui_state.update_banner = Some(UpdateBannerPayload { version });
                    sync_overlay_visibility(
                        &window,
                        &ui_state,
                        &env.settings,
                        &overlay_wv,
                        platform.as_ref(),
                    );
                    push_overlay_state(
                        &tabs,
                        &ui_state,
                        &env,
                        &overlay_wv,
                        current_theme,
                        platform.as_ref(),
                    );
                }
                AppEvent::DeleteProfileRuntime { profile } => {
                    if profile.id != env.active_profile_id {
                        env.inactive_profiles.remove(&profile.id);
                        cleanup_deleted_profile_disk(&app_data_root(), &webview_data_dir(), &profile);
                        platform.trim_process_memory();
                    }
                    if ui_state.profile_wheel_open {
                        push_overlay_state(
                            &tabs,
                            &ui_state,
                            &env,
                            &overlay_wv,
                            current_theme,
                            platform.as_ref(),
                        );
                    }
                }
                AppEvent::ProfilesChanged => {
                    if ui_state.profile_wheel_open {
                        push_overlay_state(
                            &tabs,
                            &ui_state,
                            &env,
                            &overlay_wv,
                            current_theme,
                            platform.as_ref(),
                        );
                    }
                }
                AppEvent::ProfileTransitionEnd { seq } => {
                    if ui_state
                        .profile_transition
                        .as_ref()
                        .is_some_and(|t| t.seq == seq)
                    {
                        ui_state.profile_transition = None;
                        ui_state.profile_transition_fading = true;
                        push_overlay_state(
                            &tabs,
                            &ui_state,
                            &env,
                            &overlay_wv,
                            current_theme,
                            platform.as_ref(),
                        );
                        let p_clean = env.proxy.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(230));
                            let _ = p_clean.send_event(AppEvent::ProfileTransitionCleanup { seq });
                        });
                    }
                }
                AppEvent::ProfileTransitionCleanup { seq } => {
                    if seq == ui_state.transition_seq && ui_state.profile_transition.is_none() {
                        ui_state.profile_transition_fading = false;
                        sync_overlay_visibility(
                            &window,
                            &ui_state,
                            &env.settings,
                            &overlay_wv,
                            platform.as_ref(),
                        );
                        push_overlay_state(
                            &tabs,
                            &ui_state,
                            &env,
                            &overlay_wv,
                            current_theme,
                            platform.as_ref(),
                        );
                        if !ui_state.needs_overlay_visible()
                            && let Some(wv) = tabs.active_tab().webview.as_ref() {
                                let _ = wv.focus();
                            }
                    }
                }
                AppEvent::Shortcut(sc) => {
                    handle_shortcut(
                        sc,
                        &window,
                        &mut web_context,
                        &mut tabs,
                        &mut ui_state,
                        &mut env,
                        &toolbar_wv,
                        &sidebar_wv,
                        &overlay_wv,
                        os_theme,
                        &mut current_theme,
                        platform.as_ref(),
                        control_flow,
                    );
                }
                AppEvent::SleepTick => {
                    let timeout = Duration::from_secs(env.settings.tab_sleep_minutes.saturating_mul(60));
                    let candidates = tabs.sleep_candidates(Instant::now(), timeout);
                    let pid = env.active_profile_id.clone();
                    for id in candidates {
                        if let Some(tab) = tabs.tab_mut(id) {
                            let nav_seq = tab.nav_seq;
                            if let Some(wv) = tab.webview.as_ref() {
                                if platform.is_playing_audio(wv) {
                                    tab.is_playing_audio = true;
                                    continue;
                                }
                                let p = env.proxy.clone();
                                let pid_c = pid.clone();
                                let _ = wv.evaluate_script_with_callback(
                                    PROBE_DIRTY_AND_SCROLL_JS,
                                    move |raw_json| {
                                        let _ = p.send_event(AppEvent::SleepProbeResult {
                                            profile_id: pid_c.clone(),
                                            tab_id: id,
                                            nav_seq,
                                            raw_json,
                                        });
                                    },
                                );
                            }
                        }
                    }
                }
                AppEvent::SleepProbeResult {
                    profile_id,
                    tab_id,
                    nav_seq,
                    raw_json,
                } => {
                    if profile_id != env.active_profile_id || tab_id == tabs.active_id() {
                        return;
                    }
                    let Ok(probe) = serde_json::from_str::<SleepProbe>(&raw_json) else {
                        return;
                    };
                    if probe.dirty {
                        return;
                    }
                    if let Some(tab) = tabs.tab_mut(tab_id)
                        && tab.nav_seq == nav_seq
                        && !tab.is_playing_audio
                    {
                        tab.scroll_x = probe.x;
                        tab.scroll_y = probe.y;
                        tab.is_sleeping = true;
                        tab.webview = None;
                    }
                    platform.trim_process_memory();
                    push_sidebar_state(
                        &tabs,
                        &ui_state,
                        &env,
                        &sidebar_wv,
                        current_theme,
                        platform.as_ref(),
                    );
                }
                AppEvent::FlushUi => {
                    ui_state.flush_scheduled = false;
                    if ui_state.dirty_sidebar {
                        ui_state.dirty_sidebar = false;
                        push_sidebar_state(
                            &tabs,
                            &ui_state,
                            &env,
                            &sidebar_wv,
                            current_theme,
                            platform.as_ref(),
                        );
                    }
                    if ui_state.dirty_toolbar {
                        ui_state.dirty_toolbar = false;
                        push_toolbar_state(
                            &tabs,
                            &ui_state,
                            &env,
                            &toolbar_wv,
                            current_theme,
                            platform.as_ref(),
                        );
                    }
                    if ui_state.dirty_overlay {
                        ui_state.dirty_overlay = false;
                        if ui_state.shield_panel_open || ui_state.needs_overlay_visible() {
                            push_overlay_state(
                                &tabs,
                                &ui_state,
                                &env,
                                &overlay_wv,
                                current_theme,
                                platform.as_ref(),
                            );
                        }
                    }
                    if ui_state.dirty_downloads_tabs {
                        ui_state.dirty_downloads_tabs = false;
                        refresh_downloads_tabs(&tabs);
                    }
                }
                AppEvent::DismissDownloadToastIfSeq { seq } => {
                    if ui_state
                        .download_toast
                        .as_ref()
                        .is_some_and(|t| t.seq == seq)
                    {
                        ui_state.download_toast = None;
                        sync_overlay_visibility(
                            &window,
                            &ui_state,
                            &env.settings,
                            &overlay_wv,
                            platform.as_ref(),
                        );
                        push_overlay_state(
                            &tabs,
                            &ui_state,
                            &env,
                            &overlay_wv,
                            current_theme,
                            platform.as_ref(),
                        );
                    }
                }
            },
            _ => {}
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn handle_ui_command(
    cmd: UiCommand,
    window: &Window,
    web_context: &mut WebContext,
    tabs: &mut TabManager,
    ui_state: &mut AppUiState,
    env: &mut BrowserEnv,
    toolbar_wv: &WebView,
    sidebar_wv: &WebView,
    overlay_wv: &WebView,
    current_theme_ref: &mut Theme,
    platform: &dyn PlatformBackend,
    control_flow: &mut ControlFlow,
) {
    let current_theme = *current_theme_ref;
    match cmd {
        UiCommand::Ready => {
            ui_state.last_toolbar_json.borrow_mut().clear();
            push_all_ui(
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
            );
        }
        UiCommand::SidebarReady => {
            ui_state.last_sidebar_json.borrow_mut().clear();
            push_sidebar_state(tabs, ui_state, env, sidebar_wv, current_theme, platform);
        }
        UiCommand::OverlayReady => {
            ui_state.last_overlay_json.borrow_mut().clear();
            push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
        }
        UiCommand::Navigate { input } => {
            ui_state.address_bar_focused = false;
            ui_state.suggestions = None;
            ui_state.context_menu = None;
            ui_state.shield_panel_open = false;
            ui_state.profile_wheel_open = false;
            set_background_blur(tabs, sidebar_wv, false);
            if let Some(target) = resolve_omnibox_input(&input, env.settings.search_engine) {
                let tab = tabs.active_tab_mut();
                tab.omnibox_draft = None;
                tab.url = target.clone();
                tab.is_loading = true;
                tab.is_sleeping = false;
                tab.blocked_count = 0;
                tab.favicon = None;
                if let Some(wv) = tab.webview.as_ref() {
                    let _ = wv.load_url(&target);
                    let _ = wv.focus();
                }
                persist_session(env, tabs);
                sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
                push_all_ui(
                    tabs,
                    ui_state,
                    env,
                    toolbar_wv,
                    sidebar_wv,
                    overlay_wv,
                    current_theme,
                    platform,
                );
            }
        }
        UiCommand::Back => {
            tabs.active_tab_mut().omnibox_draft = None;
            if let Some(wv) = tabs.active_tab().webview.as_ref()
                && wv.can_go_back().unwrap_or(false) {
                    let _ = wv.go_back();
                }
        }
        UiCommand::Forward => {
            tabs.active_tab_mut().omnibox_draft = None;
            if let Some(wv) = tabs.active_tab().webview.as_ref()
                && wv.can_go_forward().unwrap_or(false) {
                    let _ = wv.go_forward();
                }
        }
        UiCommand::ReloadOrStop => {
            let tab = tabs.active_tab_mut();
            tab.omnibox_draft = None;
            let retry_url = tab.last_failed_url.take();
            if let Some(wv) = tab.webview.as_ref() {
                if tab.is_loading {
                    let _ = platform.stop_loading(wv);
                    tab.is_loading = false;
                } else {
                    tab.is_loading = true;
                    tab.blocked_count = 0;
                    if let Some(u) = retry_url {
                        tab.url = u.clone();
                        let _ = wv.load_url(&u);
                    } else {
                        let _ = wv.reload();
                    }
                }
            }
            push_all_ui(
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
            );
        }
        UiCommand::NewTab { url } => {
            exit_fullscreen_and_reset_wheel(
                window,
                tabs,
                ui_state,
                toolbar_wv,
                sidebar_wv,
                platform,
            );
            let prev_id = tabs.active_id();
            let target = url
                .filter(|u| is_safe_tab_url(u))
                .unwrap_or_else(|| INTERNAL_NEWTAB_URL.to_string());
            let new_id = tabs.new_tab(target, true);
            switch_active_webview(
                window,
                web_context,
                tabs,
                ui_state,
                env,
                Some(prev_id),
                new_id,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
            );
            persist_session(env, tabs);
            update_window_title(
                window,
                tabs.active_tab(),
                env.active_profile_display_name().as_deref(),
            );
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_all_ui(
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
            );
            if tabs.active_tab().is_new_tab() {
                let _ = toolbar_wv.focus();
                let _ = toolbar_wv.evaluate_script(
                    "window.__lumenFocusAddressBar && window.__lumenFocusAddressBar();",
                );
            }
        }
        UiCommand::SelectTab { id } => {
            if id == tabs.active_id() {
                return;
            }
            exit_fullscreen_and_reset_wheel(
                window,
                tabs,
                ui_state,
                toolbar_wv,
                sidebar_wv,
                platform,
            );
            if let Some((prev_id, next_id)) = tabs.select_tab(id) {
                switch_active_webview(
                    window,
                    web_context,
                    tabs,
                    ui_state,
                    env,
                    Some(prev_id),
                    next_id,
                    sidebar_wv,
                    overlay_wv,
                    current_theme,
                    platform,
                );
                persist_session(env, tabs);
                update_window_title(
                    window,
                    tabs.active_tab(),
                    env.active_profile_display_name().as_deref(),
                );
                sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
                push_all_ui(
                    tabs,
                    ui_state,
                    env,
                    toolbar_wv,
                    sidebar_wv,
                    overlay_wv,
                    current_theme,
                    platform,
                );
            }
        }
        UiCommand::CloseTab { id } => {
            close_tab_and_sync(
                id,
                false,
                window,
                web_context,
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
                control_flow,
            );
        }
        UiCommand::ReopenClosedTab => {
            exit_fullscreen_and_reset_wheel(
                window,
                tabs,
                ui_state,
                toolbar_wv,
                sidebar_wv,
                platform,
            );
            let prev_id = tabs.active_id();
            if let Some(new_id) = tabs.reopen_closed_tab() {
                switch_active_webview(
                    window,
                    web_context,
                    tabs,
                    ui_state,
                    env,
                    Some(prev_id),
                    new_id,
                    sidebar_wv,
                    overlay_wv,
                    current_theme,
                    platform,
                );
                persist_session(env, tabs);
                update_window_title(window, tabs.active_tab(), env.active_profile_display_name().as_deref());
                push_all_ui(
                    tabs,
                    ui_state,
                    env,
                    toolbar_wv,
                    sidebar_wv,
                    overlay_wv,
                    current_theme,
                    platform,
                );
            }
        }
        UiCommand::DuplicateTab { id } => {
            exit_fullscreen_and_reset_wheel(
                window,
                tabs,
                ui_state,
                toolbar_wv,
                sidebar_wv,
                platform,
            );
            let prev_id = tabs.active_id();
            if let Some(new_id) = tabs.duplicate_tab(id) {
                switch_active_webview(
                    window,
                    web_context,
                    tabs,
                    ui_state,
                    env,
                    Some(prev_id),
                    new_id,
                    sidebar_wv,
                    overlay_wv,
                    current_theme,
                    platform,
                );
                persist_session(env, tabs);
                update_window_title(window, tabs.active_tab(), env.active_profile_display_name().as_deref());
                push_all_ui(
                    tabs,
                    ui_state,
                    env,
                    toolbar_wv,
                    sidebar_wv,
                    overlay_wv,
                    current_theme,
                    platform,
                );
            }
        }
        UiCommand::TogglePinTab { id } => {
            tabs.toggle_pin(id);
            persist_session(env, tabs);
            push_sidebar_state(
                tabs,
                ui_state,
                env,
                sidebar_wv,
                current_theme,
                platform,
            );
        }
        UiCommand::CloseOtherTabs { id } => {
            let prev_active = tabs.active_id();
            let _dropped = tabs.close_other_tabs(id);
            if tabs.active_id() != prev_active {
                switch_active_webview(
                    window,
                    web_context,
                    tabs,
                    ui_state,
                    env,
                    None,
                    tabs.active_id(),
                    sidebar_wv,
                    overlay_wv,
                    current_theme,
                    platform,
                );
            }
            persist_session(env, tabs);
            update_window_title(
                window,
                tabs.active_tab(),
                env.active_profile_display_name().as_deref(),
            );
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_all_ui(
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
            );
        }
        UiCommand::ReorderTab { id, to_index } => {
            if tabs.reorder_tab(id, to_index) {
                persist_session(env, tabs);
                push_sidebar_state(
                    tabs,
                    ui_state,
                    env,
                    sidebar_wv,
                    current_theme,
                    platform,
                );
            }
        }
        UiCommand::SidebarHover { expanded } => {
            ui_state.sidebar_hovered = expanded;
            if ui_state.is_sidebar_expanded(tabs) {
                let _ = sidebar_wv.set_bounds(sidebar_rect(window, true));
                platform.bring_to_front(sidebar_wv);
                if ui_state.needs_overlay_visible() {
                    platform.bring_to_front(overlay_wv);
                }
            }
            push_sidebar_state(
                tabs,
                ui_state,
                env,
                sidebar_wv,
                current_theme,
                platform,
            );
            push_toolbar_state(
                tabs,
                ui_state,
                env,
                toolbar_wv,
                current_theme,
                platform,
            );
        }
        UiCommand::SidebarCollapseFinished => {
            if !ui_state.is_sidebar_expanded(tabs) {
                let _ = sidebar_wv.set_bounds(sidebar_rect(window, false));
            }
        }
        UiCommand::ShowTabContextMenu { id, x, y } => {
            if let Some(tab) = tabs.tab(id) {
                let can_close_others = tabs.tabs().iter().any(|t| t.id != id && !t.is_pinned);
                ui_state.suggestions = None;
                ui_state.shield_panel_open = false;
                    ui_state.profile_wheel_open = false;
                set_background_blur(tabs, sidebar_wv, false);
                ui_state.context_menu = Some(ContextMenuPayload {
                    tab_id: id,
                    x,
                    y,
                    is_pinned: tab.is_pinned,
                    can_close_others,
                    can_reopen_closed: tabs.can_reopen_closed(),
                });
                sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
                push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
            }
        }
        UiCommand::ToggleShieldPanel => {
            ui_state.context_menu = None;
            ui_state.suggestions = None;
            ui_state.profile_wheel_open = false;
            set_background_blur(tabs, sidebar_wv, false);
            ui_state.shield_panel_open = !ui_state.shield_panel_open;
            if ui_state.shield_panel_open {
                let tab = tabs.active_tab();
                if youtube::is_youtube_host(&host_from_url(&tab.url))
                    && let Some(wv) = tab.webview.as_ref()
                {
                    probe_youtube_logs(&env.active_profile_id, tab.id, tab.nav_seq, wv, &env.proxy);
                }
            }
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
        }
        UiCommand::SetShieldGlobal { enabled } => {
            env.adblock.set_global_enabled(enabled);
            push_all_ui(
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
            );
        }
        UiCommand::SetShieldSite { host, enabled } => {
            if !is_valid_shield_host(&host) {
                return;
            }
            env.adblock.set_site_enabled(host.trim(), enabled);
            push_all_ui(
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
            );
        }
        UiCommand::UpdateAdblockLists => {
            let p = env.proxy.clone();
            env.adblock.trigger_update_now(Arc::new(move || {
                let _ = p.send_event(AppEvent::AdblockUpdated);
            }));
            push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
        }
        UiCommand::SaveCustomRules { rules } => {
            let p = env.proxy.clone();
            env.adblock.save_custom_rules(
                rules,
                Arc::new(move || {
                    let _ = p.send_event(AppEvent::AdblockUpdated);
                }),
            );
            push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
        }
        UiCommand::ToggleDownloadsPanel => {
            open_or_navigate_internal(
                INTERNAL_DOWNLOADS_URL,
                window,
                web_context,
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
            );
        }
        UiCommand::ToggleBookmark => {
            let tab = tabs.active_tab();
            env.storage
                .toggle_bookmark(&tab.url, &tab.title, tab.favicon.as_deref());
            push_toolbar_state(
                tabs,
                ui_state,
                env,
                toolbar_wv,
                current_theme,
                platform,
            );
            refresh_bookmarks_tabs(tabs);
        }
        UiCommand::OpenBookmarks => {
            open_or_navigate_internal(
                INTERNAL_BOOKMARKS_URL,
                window,
                web_context,
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
            );
        }
        UiCommand::CancelDownload { id } => {
            platform.cancel_download(id);
            let cancelled = env
                .downloads
                .lock()
                .ok()
                .and_then(|mut dl| dl.update_status(id, DownloadStatus::Cancelled));
            if let Some(item) = cancelled {
                env.storage.upsert_download(&item);
            }
            push_toolbar_state(tabs, ui_state, env, toolbar_wv, current_theme, platform);
            push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
        }
        UiCommand::FindQuery { query, forward } => {
            if !query.is_empty()
                && let Some(wv) = tabs.active_tab().webview.as_ref()
                    && let Ok(q_json) = serde_json::to_string(&query) {
                        let backward = if forward { "false" } else { "true" };
                        let _ = wv.evaluate_script(&format!(
                            "window.find({q_json}, false, {backward}, true, false, false, false);"
                        ));
                    }
        }
        UiCommand::CloseFindBar => {
            ui_state.find_bar_visible = false;
            if let Some(wv) = tabs.active_tab().webview.as_ref() {
                let _ = wv.evaluate_script("window.getSelection && window.getSelection().removeAllRanges();");
                let _ = wv.focus();
            }
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
        }
        UiCommand::ZoomReset => {
            apply_zoom_action(
                ZoomAction::Reset,
                tabs,
                ui_state,
                env,
                toolbar_wv,
                current_theme,
                platform,
            );
        }
        UiCommand::RespondPermission {
            req_id,
            host: _,
            kind: _,
            allow,
        } => {
            let Some(pos) = ui_state.permission_queue.iter().position(|p| p.req_id == req_id) else {
                return;
            };
            let entry = ui_state.permission_queue.remove(pos).unwrap();
            ui_state.permission_owners.remove(&req_id);
            platform.resolve_permission(req_id, allow);
            env.storage.set_permission(&entry.host, &entry.kind, allow);
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
        }
        UiCommand::OpenPrivateWindow => {
            if let Ok(exe) = std::env::current_exe() {
                let _ = std::process::Command::new(exe).arg("--private").spawn();
            }
        }
        UiCommand::OpenSettings => {
            open_or_navigate_internal(
                INTERNAL_SETTINGS_URL,
                window,
                web_context,
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
            );
        }
        UiCommand::OpenHistory => {
            open_or_navigate_internal(
                INTERNAL_HISTORY_URL,
                window,
                web_context,
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
            );
        }
        UiCommand::OpenExtensions => {
            open_or_navigate_internal(
                INTERNAL_EXTENSIONS_URL,
                window,
                web_context,
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
            );
        }
        UiCommand::OpenTabShield { id } => {
            if id != tabs.active_id() {
                if let Some((prev_id, next_id)) = tabs.select_tab(id) {
                    switch_active_webview(
                        window,
                        web_context,
                        tabs,
                        ui_state,
                        env,
                        Some(prev_id),
                        next_id,
                        sidebar_wv,
                        overlay_wv,
                        current_theme,
                        platform,
                    );
                    persist_session(env, tabs);
                    update_window_title(
                        window,
                        tabs.active_tab(),
                        env.active_profile_display_name().as_deref(),
                    );
                }
                ui_state.shield_panel_open = true;
            } else {
                ui_state.shield_panel_open = !ui_state.shield_panel_open;
            }
            ui_state.context_menu = None;
            ui_state.suggestions = None;
            ui_state.profile_wheel_open = false;
            set_background_blur(tabs, sidebar_wv, false);
            if ui_state.shield_panel_open {
                let tab = tabs.active_tab();
                if youtube::is_youtube_host(&host_from_url(&tab.url))
                    && let Some(wv) = tab.webview.as_ref()
                {
                    probe_youtube_logs(&env.active_profile_id, tab.id, tab.nav_seq, wv, &env.proxy);
                }
            }
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_all_ui(
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
            );
        }
        UiCommand::OpenProfileWheel => {
            ui_state.profile_wheel_open = !ui_state.profile_wheel_open;
            ui_state.context_menu = None;
            ui_state.suggestions = None;
            ui_state.shield_panel_open = false;
            set_background_blur(tabs, sidebar_wv, ui_state.profile_wheel_open);
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
            if ui_state.profile_wheel_open {
                let _ = overlay_wv.focus();
            } else if let Some(wv) = tabs.active_tab().webview.as_ref() {
                let _ = wv.focus();
            }
        }
        UiCommand::SwitchProfile { id } => {
            ui_state.profile_wheel_open = false;
            set_background_blur(tabs, sidebar_wv, false);
            let _ = env.proxy.send_event(AppEvent::SwitchProfile { id });
        }
        UiCommand::CreateProfile {
            name,
            is_incognito,
            color_a,
            color_b,
        } => {
            let created_id = env
                .profiles
                .lock()
                .ok()
                .map(|mut g| g.create_profile(&name, color_a, color_b, is_incognito).id);
            ui_state.profile_wheel_open = false;
            set_background_blur(tabs, sidebar_wv, false);
            if let Some(new_id) = created_id {
                let _ = env.proxy.send_event(AppEvent::SwitchProfile { id: new_id });
            } else {
                sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
                push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
            }
        }
        UiCommand::DeleteProfile { id } => {
            let deleted = env
                .profiles
                .lock()
                .ok()
                .and_then(|mut g| g.delete_profile(&id));
            if let Some(removed) = deleted {
                if removed.id == env.active_profile_id {
                    let fallback_id = env
                        .profiles
                        .lock()
                        .ok()
                        .map(|g| g.active_id().to_string())
                        .unwrap_or_else(|| "default".to_string());
                    switch_active_profile(
                        &fallback_id,
                        window,
                        web_context,
                        tabs,
                        ui_state,
                        env,
                        toolbar_wv,
                        sidebar_wv,
                        overlay_wv,
                        window.theme(),
                        current_theme_ref,
                        platform,
                    );
                }
                let _ = env.proxy.send_event(AppEvent::DeleteProfileRuntime { profile: removed });
            }
        }
        UiCommand::DismissOverlay => {
            let had_wheel = ui_state.profile_wheel_open;
            ui_state.context_menu = None;
            ui_state.suggestions = None;
            ui_state.shield_panel_open = false;
            ui_state.profile_wheel_open = false;
            if had_wheel {
                set_background_blur(tabs, sidebar_wv, false);
            }
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
            if had_wheel && !ui_state.needs_overlay_visible()
                && let Some(wv) = tabs.active_tab().webview.as_ref() {
                    let _ = wv.focus();
                }
            if !ui_state.is_sidebar_expanded(tabs) {
                push_sidebar_state(
                    tabs,
                    ui_state,
                    env,
                    sidebar_wv,
                    current_theme,
                    platform,
                );
            }
        }
        UiCommand::AddressBarInput { query, focused } => {
            ui_state.address_bar_focused = focused;
            ui_state.context_menu = None;
            ui_state.shield_panel_open = false;
            if ui_state.profile_wheel_open {
                ui_state.profile_wheel_open = false;
                set_background_blur(tabs, sidebar_wv, false);
            }
            if !focused {
                ui_state.suggestions = None;
                ui_state.selected_sug_idx = None;
                ui_state.online_sug_terms.clear();
            } else {
                let (committed, _) = tabs.active_tab().display_url();
                tabs.active_tab_mut().omnibox_draft = if query == committed {
                    None
                } else {
                    Some(query.clone())
                };
                ui_state.selected_sug_idx = None;
                ui_state.online_sug_query = query.clone();
                ui_state.online_sug_terms.clear();
                ui_state.online_sug_seq = ui_state.online_sug_seq.wrapping_add(1);
                ui_state.suggestions = Some(build_suggestions(
                    &query,
                    tabs,
                    &env.storage,
                    env.settings.search_engine,
                    &[],
                ));
                let trimmed = query.trim().to_string();
                if env.settings.online_suggestions
                    && trimmed.len() >= 2
                    && trimmed.chars().count() <= 128
                    && !trimmed.contains("://")
                    && !trimmed.contains(':')
                    && !trimmed.contains('/')
                    && !trimmed.contains('.')
                {
                    let seq = ui_state.online_sug_seq;
                    let latest_seq = shared_latest_sug_seq();
                    latest_seq.store(seq, Ordering::Release);
                    let p = env.proxy.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(140));
                        if latest_seq.load(Ordering::Acquire) != seq {
                            return;
                        }
                        let terms = fetch_online_suggestions(&trimmed);
                        if !terms.is_empty() && latest_seq.load(Ordering::Acquire) == seq {
                            let _ = p.send_event(AppEvent::OnlineSuggestions { seq, terms });
                        }
                    });
                }
            }
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
            push_toolbar_state(tabs, ui_state, env, toolbar_wv, current_theme, platform);
        }
        UiCommand::ClearAddressDraft => {
            tabs.active_tab_mut().omnibox_draft = None;
            ui_state.address_bar_focused = false;
            ui_state.suggestions = None;
            ui_state.selected_sug_idx = None;
            ui_state.online_sug_terms.clear();
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
            push_toolbar_state(tabs, ui_state, env, toolbar_wv, current_theme, platform);
        }
        UiCommand::SuggestionStep { delta } => {
            if let Some(items) = ui_state.suggestions.as_ref().filter(|v| !v.is_empty()) {
                let len = items.len();
                let next_idx = match ui_state.selected_sug_idx {
                    None => {
                        if delta < 0 { len - 1 } else { 0 }
                    }
                    Some(cur) => {
                        if delta < 0 {
                            (cur + len - 1) % len
                        } else {
                            (cur + 1) % len
                        }
                    }
                };
                ui_state.selected_sug_idx = Some(next_idx);
                let _ = overlay_wv.evaluate_script(&format!(
                    "window.__lumenSelectSuggestion && window.__lumenSelectSuggestion({next_idx});"
                ));
                if let Some(item) = items.get(next_idx)
                    && let Ok(target_json) = serde_json::to_string(&item.target) {
                        let _ = toolbar_wv.evaluate_script(&format!(
                            "window.__lumenFillSuggestion && window.__lumenFillSuggestion({target_json});"
                        ));
                    }
            }
        }
        UiCommand::DragWindow => {
            let _ = window.drag_window();
        }
        UiCommand::WindowControl { action } => match action {
            WindowAction::Minimize => window.set_minimized(true),
            WindowAction::MaximizeToggle => {
                window.set_maximized(!window.is_maximized());
            }
            WindowAction::Close => {
                persist_session(env, tabs);
                *control_flow = ControlFlow::Exit;
            }
        },
        UiCommand::ReturnFocusToPage => {
            ui_state.address_bar_focused = false;
            if ui_state.profile_wheel_open {
                ui_state.profile_wheel_open = false;
                set_background_blur(tabs, sidebar_wv, false);
            }
            ui_state.suggestions = None;
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
            if let Some(wv) = tabs.active_tab().webview.as_ref() {
                let _ = wv.focus();
            }
        }
        UiCommand::ReportFrameSamples { samples_ms } => {
            ui_state.target_fps = f64::from(platform.display_refresh_hz(window).max(30));
            ui_state.push_samples(samples_ms);
            if ui_state.frame_hud_visible {
                push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
            }
        }
        UiCommand::CloseFrameOverlay => {
            ui_state.frame_hud_visible = false;
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
        }
        UiCommand::DismissUpdateBanner => {
            ui_state.update_banner = None;
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
        }
        UiCommand::DismissDownloadToast => {
            ui_state.download_toast = None;
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_overlay_state(tabs, ui_state, env, overlay_wv, current_theme, platform);
        }
        UiCommand::RestartToUpdate => {
            ui_state.update_banner = None;
            persist_session(env, tabs);
            let _ = crate::updater::consume_pending_update_and_launch(true);
            *control_flow = ControlFlow::Exit;
        }
    }
}

#[derive(Clone, Copy)]
enum ZoomAction {
    In,
    Out,
    Reset,
}

fn apply_zoom_action(
    action: ZoomAction,
    tabs: &mut TabManager,
    ui_state: &AppUiState,
    env: &BrowserEnv,
    toolbar_wv: &WebView,
    current_theme: Theme,
    platform: &dyn PlatformBackend,
) {
    let tab = tabs.active_tab_mut();
    let next = match action {
        ZoomAction::In => (tab.zoom_factor + 0.1).clamp(0.5, 3.0),
        ZoomAction::Out => (tab.zoom_factor - 0.1).clamp(0.5, 3.0),
        ZoomAction::Reset => 1.0,
    };
    let rounded = (next * 100.0).round() / 100.0;
    tab.zoom_factor = rounded;
    if let Some(wv) = tab.webview.as_ref() {
        platform.set_zoom(wv, rounded);
    }
    let host = host_from_url(&tab.url);
    env.storage.set_site_zoom(&host, rounded);
    push_toolbar_state(tabs, ui_state, env, toolbar_wv, current_theme, platform);
}

#[allow(clippy::too_many_arguments)]
fn open_or_navigate_internal(
    target_url: &str,
    window: &Window,
    web_context: &mut WebContext,
    tabs: &mut TabManager,
    ui_state: &mut AppUiState,
    env: &mut BrowserEnv,
    toolbar_wv: &WebView,
    sidebar_wv: &WebView,
    overlay_wv: &WebView,
    current_theme: Theme,
    platform: &dyn PlatformBackend,
) {
    ui_state.context_menu = None;
    ui_state.shield_panel_open = false;
    exit_fullscreen_and_reset_wheel(window, tabs, ui_state, toolbar_wv, sidebar_wv, platform);
    ui_state.suggestions = None;
    let norm_target = normalize_internal_url(target_url);
    if let Some(existing_id) = tabs
        .tabs()
        .iter()
        .find(|t| normalize_internal_url(&t.url) == norm_target)
        .map(|t| t.id)
    {
        if let Some((prev_id, next_id)) = tabs.select_tab(existing_id) {
            switch_active_webview(
                window,
                web_context,
                tabs,
                ui_state,
                env,
                Some(prev_id),
                next_id,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
            );
        }
    } else {
        let prev_id = tabs.active_id();
        let new_id = tabs.new_tab(target_url.to_string(), true);
        switch_active_webview(
            window,
            web_context,
            tabs,
            ui_state,
            env,
            Some(prev_id),
            new_id,
            sidebar_wv,
            overlay_wv,
            current_theme,
            platform,
        );
    }
    sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
    persist_session(env, tabs);
    update_window_title(window, tabs.active_tab(), env.active_profile_display_name().as_deref());
    push_all_ui(
        tabs,
        ui_state,
        env,
        toolbar_wv,
        sidebar_wv,
        overlay_wv,
        current_theme,
        platform,
    );
}

#[allow(clippy::too_many_arguments)]
fn handle_shortcut(
    sc: BrowserShortcut,
    window: &Window,
    web_context: &mut WebContext,
    tabs: &mut TabManager,
    ui_state: &mut AppUiState,
    env: &mut BrowserEnv,
    toolbar_wv: &WebView,
    sidebar_wv: &WebView,
    overlay_wv: &WebView,
    os_theme: Theme,
    current_theme: &mut Theme,
    platform: &dyn PlatformBackend,
    control_flow: &mut ControlFlow,
) {
    match sc {
        BrowserShortcut::FocusAddressBar => {
            let _ = toolbar_wv.focus();
            let _ = toolbar_wv.evaluate_script(
                "window.__lumenFocusAddressBar && window.__lumenFocusAddressBar();",
            );
        }
        BrowserShortcut::Reload => {
            let tab = tabs.active_tab_mut();
            tab.omnibox_draft = None;
            let retry_url = tab.last_failed_url.take();
            if let Some(wv) = tab.webview.as_ref() {
                tab.is_loading = true;
                tab.blocked_count = 0;
                if let Some(u) = retry_url {
                    tab.url = u.clone();
                    let _ = wv.load_url(&u);
                } else {
                    let _ = wv.reload();
                }
            }
            push_all_ui(
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                *current_theme,
                platform,
            );
        }
        BrowserShortcut::Back => {
            tabs.active_tab_mut().omnibox_draft = None;
            if let Some(wv) = tabs.active_tab().webview.as_ref()
                && wv.can_go_back().unwrap_or(false) {
                    let _ = wv.go_back();
                }
        }
        BrowserShortcut::Forward => {
            tabs.active_tab_mut().omnibox_draft = None;
            if let Some(wv) = tabs.active_tab().webview.as_ref()
                && wv.can_go_forward().unwrap_or(false) {
                    let _ = wv.go_forward();
                }
        }
        BrowserShortcut::NewTab => {
            handle_ui_command(
                UiCommand::NewTab { url: None },
                window,
                web_context,
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
                control_flow,
            );
        }
        BrowserShortcut::CloseTab => {
            let id = tabs.active_id();
            close_tab_and_sync(
                id,
                true,
                window,
                web_context,
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                *current_theme,
                platform,
                control_flow,
            );
        }
        BrowserShortcut::ReopenClosedTab => {
            handle_ui_command(
                UiCommand::ReopenClosedTab,
                window,
                web_context,
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
                control_flow,
            );
        }
        BrowserShortcut::PrivateWindow => {
            handle_ui_command(
                UiCommand::OpenPrivateWindow,
                window,
                web_context,
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
                control_flow,
            );
        }
        BrowserShortcut::FindInPage => {
            ui_state.context_menu = None;
            ui_state.shield_panel_open = false;
            if ui_state.profile_wheel_open {
                ui_state.profile_wheel_open = false;
                set_background_blur(tabs, sidebar_wv, false);
            }
            ui_state.suggestions = None;
            ui_state.find_bar_visible = true;
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_overlay_state(tabs, ui_state, env, overlay_wv, *current_theme, platform);
            let _ = overlay_wv.focus();
        }
        BrowserShortcut::ZoomIn => apply_zoom_action(
            ZoomAction::In,
            tabs,
            ui_state,
            env,
            toolbar_wv,
            *current_theme,
            platform,
        ),
        BrowserShortcut::ZoomOut => apply_zoom_action(
            ZoomAction::Out,
            tabs,
            ui_state,
            env,
            toolbar_wv,
            *current_theme,
            platform,
        ),
        BrowserShortcut::ZoomReset => apply_zoom_action(
            ZoomAction::Reset,
            tabs,
            ui_state,
            env,
            toolbar_wv,
            *current_theme,
            platform,
        ),
        BrowserShortcut::Print => {
            if let Some(wv) = tabs.active_tab().webview.as_ref() {
                platform.print_page(wv);
            }
        }
        BrowserShortcut::OpenSettings => {
            open_or_navigate_internal(
                INTERNAL_SETTINGS_URL,
                window,
                web_context,
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                *current_theme,
                platform,
            );
        }
        BrowserShortcut::OpenHistory => {
            open_or_navigate_internal(
                INTERNAL_HISTORY_URL,
                window,
                web_context,
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                *current_theme,
                platform,
            );
        }
        BrowserShortcut::OpenDownloads => {
            open_or_navigate_internal(
                INTERNAL_DOWNLOADS_URL,
                window,
                web_context,
                tabs,
                ui_state,
                env,
                toolbar_wv,
                sidebar_wv,
                overlay_wv,
                *current_theme,
                platform,
            );
        }
        BrowserShortcut::NextTab => {
            exit_fullscreen_and_reset_wheel(
                window,
                tabs,
                ui_state,
                toolbar_wv,
                sidebar_wv,
                platform,
            );
            if let Some((prev_id, next_id)) = tabs.cycle_tab(1) {
                switch_active_webview(
                    window,
                    web_context,
                    tabs,
                    ui_state,
                    env,
                    Some(prev_id),
                    next_id,
                    sidebar_wv,
                    overlay_wv,
                    *current_theme,
                    platform,
                );
                persist_session(env, tabs);
                update_window_title(
                    window,
                    tabs.active_tab(),
                    env.active_profile_display_name().as_deref(),
                );
                push_all_ui(
                    tabs,
                    ui_state,
                    env,
                    toolbar_wv,
                    sidebar_wv,
                    overlay_wv,
                    *current_theme,
                    platform,
                );
            }
        }
        BrowserShortcut::PrevTab => {
            exit_fullscreen_and_reset_wheel(
                window,
                tabs,
                ui_state,
                toolbar_wv,
                sidebar_wv,
                platform,
            );
            if let Some((prev_id, next_id)) = tabs.cycle_tab(-1) {
                switch_active_webview(
                    window,
                    web_context,
                    tabs,
                    ui_state,
                    env,
                    Some(prev_id),
                    next_id,
                    sidebar_wv,
                    overlay_wv,
                    *current_theme,
                    platform,
                );
                persist_session(env, tabs);
                update_window_title(
                    window,
                    tabs.active_tab(),
                    env.active_profile_display_name().as_deref(),
                );
                push_all_ui(
                    tabs,
                    ui_state,
                    env,
                    toolbar_wv,
                    sidebar_wv,
                    overlay_wv,
                    *current_theme,
                    platform,
                );
            }
        }
        BrowserShortcut::SelectTab(idx) => {
            exit_fullscreen_and_reset_wheel(
                window,
                tabs,
                ui_state,
                toolbar_wv,
                sidebar_wv,
                platform,
            );
            if let Some((prev_id, next_id)) = tabs.select_by_shortcut_index(idx)
                && prev_id != next_id {
                    switch_active_webview(
                        window,
                        web_context,
                        tabs,
                        ui_state,
                        env,
                        Some(prev_id),
                        next_id,
                        sidebar_wv,
                        overlay_wv,
                        *current_theme,
                        platform,
                    );
                    persist_session(env, tabs);
                    update_window_title(
                        window,
                        tabs.active_tab(),
                        env.active_profile_display_name().as_deref(),
                    );
                    push_all_ui(
                        tabs,
                        ui_state,
                        env,
                        toolbar_wv,
                        sidebar_wv,
                        overlay_wv,
                        *current_theme,
                        platform,
                    );
                }
        }
        BrowserShortcut::ToggleFrameOverlay => {
            ui_state.frame_hud_visible = !ui_state.frame_hud_visible;
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_overlay_state(tabs, ui_state, env, overlay_wv, *current_theme, platform);
        }
        BrowserShortcut::ToggleProfileWheel => {
            ui_state.profile_wheel_open = !ui_state.profile_wheel_open;
            ui_state.context_menu = None;
            ui_state.shield_panel_open = false;
            ui_state.suggestions = None;
            set_background_blur(tabs, sidebar_wv, ui_state.profile_wheel_open);
            sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
            push_overlay_state(tabs, ui_state, env, overlay_wv, *current_theme, platform);
            if ui_state.profile_wheel_open {
                let _ = overlay_wv.focus();
            } else if let Some(wv) = tabs.active_tab().webview.as_ref() {
                let _ = wv.focus();
            }
        }
    }
    let _ = os_theme;
}

#[allow(clippy::too_many_arguments)]
fn switch_active_profile(
    target_id: &str,
    window: &Window,
    web_context: &mut WebContext,
    tabs: &mut TabManager,
    ui_state: &mut AppUiState,
    env: &mut BrowserEnv,
    toolbar_wv: &WebView,
    sidebar_wv: &WebView,
    overlay_wv: &WebView,
    os_theme: Theme,
    current_theme: &mut Theme,
    platform: &dyn PlatformBackend,
) {
    exit_fullscreen_and_reset_wheel(window, tabs, ui_state, toolbar_wv, sidebar_wv, platform);
    ui_state.context_menu = None;
    ui_state.shield_panel_open = false;
    ui_state.find_bar_visible = false;
    ui_state.suggestions = None;

    if target_id == env.active_profile_id {
        sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
        push_overlay_state(tabs, ui_state, env, overlay_wv, *current_theme, platform);
        return;
    }

    let Some(target_profile) = env
        .profiles
        .lock()
        .ok()
        .and_then(|mgr| mgr.get(target_id).cloned())
    else {
        return;
    };

    ui_state.transition_seq = ui_state.transition_seq.wrapping_add(1);
    let tr_seq = ui_state.transition_seq;
    ui_state.profile_transition_fading = false;
    ui_state.profile_transition = Some(ProfileTransitionPayload {
        seq: tr_seq,
        name: target_profile.name.clone(),
        color_a: target_profile.color_a.clone(),
        color_b: target_profile.color_b.clone(),
        is_incognito: target_profile.is_incognito,
    });
    sync_overlay_visibility(window, ui_state, &env.settings, overlay_wv, platform);
    push_overlay_state(tabs, ui_state, env, overlay_wv, *current_theme, platform);

    persist_session(env, tabs);
    for tab in tabs.tabs() {
        if let Some(wv) = tab.webview.as_ref() {
            let _ = wv.set_visible(false);
            platform.set_low_memory_mode(wv, true);
            if !tab.is_playing_audio && !tab.is_loading {
                platform.set_suspended(wv, true);
            }
        }
    }

    let outgoing_id = env.active_profile_id.clone();
    let placeholder_tabs = TabManager::new(INTERNAL_NEWTAB_URL.to_string());
    let outgoing_tabs = std::mem::replace(tabs, placeholder_tabs);
    let placeholder_dl = Arc::new(Mutex::new(DownloadManager::load(Vec::new())));
    let outgoing_dl = std::mem::replace(&mut env.downloads, placeholder_dl);
    let outgoing_runtime = ProfileRuntime {
        storage: Arc::clone(&env.storage),
        downloads: outgoing_dl,
        settings: env.settings.clone(),
        block_popups: Arc::clone(&env.block_popups),
        tabs: outgoing_tabs,
    };
    env.inactive_profiles.insert(outgoing_id, outgoing_runtime);

    if let Some(incoming) = env.inactive_profiles.remove(target_id) {
        env.storage = incoming.storage;
        env.downloads = incoming.downloads;
        env.settings = incoming.settings;
        env.block_popups = incoming.block_popups;
        *tabs = incoming.tabs;
    } else {
        let profile_dir = target_profile.storage_dir(&app_data_root());
        let effective_private = env.is_private || target_profile.is_incognito;
        let storage = match StorageService::open(profile_dir.clone(), effective_private) {
            Ok(s) => Arc::new(s),
            Err(err) => {
                eprintln!("[Lumen] Failed opening profile storage ({target_id}): {err}");
                let mem = StorageService::open(profile_dir, true)
                    .expect("in-memory fallback storage");
                Arc::new(mem)
            }
        };
        let settings = storage.load_settings();
        let block_popups = Arc::new(AtomicBool::new(settings.block_popups));
        let incoming_tabs = build_tabs_for_profile(&storage, effective_private, settings.restore_session);
        let incoming_dl = Arc::new(Mutex::new(DownloadManager::load(storage.list_downloads())));
        env.storage = storage;
        env.downloads = incoming_dl;
        env.settings = settings;
        env.block_popups = block_popups;
        *tabs = incoming_tabs;
    }

    if let Ok(mut mgr) = env.profiles.lock() {
        mgr.set_active(target_id);
    }
    env.active_profile_id = target_id.to_string();

    *current_theme = resolve_effective_theme(os_theme, &env.settings.theme, env.is_effective_private());
    let acc = resolve_accessibility(platform, &env.settings);
    platform.update_window_theme(window, *current_theme, acc.reduce_transparency);

    let active_id = tabs.active_id();
    switch_active_webview(
        window,
        web_context,
        tabs,
        ui_state,
        env,
        None,
        active_id,
        sidebar_wv,
        overlay_wv,
        *current_theme,
        platform,
    );
    sync_all_bounds(
        window,
        tabs,
        ui_state,
        &env.settings,
        toolbar_wv,
        sidebar_wv,
        overlay_wv,
        platform,
    );
    platform.bring_to_front(overlay_wv);
    update_window_title(
        window,
        tabs.active_tab(),
        env.active_profile_display_name().as_deref(),
    );
    push_all_ui(
        tabs,
        ui_state,
        env,
        toolbar_wv,
        sidebar_wv,
        overlay_wv,
        *current_theme,
        platform,
    );

    let p_end = env.proxy.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(160));
        let _ = p_end.send_event(AppEvent::ProfileTransitionEnd { seq: tr_seq });
    });
}

fn build_tabs_for_profile(
    storage: &StorageService,
    effective_private: bool,
    restore_session: bool,
) -> TabManager {
    let mut mgr = TabManager::new(INTERNAL_NEWTAB_URL.to_string());
    if !effective_private && restore_session {
        let saved = storage.load_session();
        if !saved.is_empty() {
            mgr.restore_session_tabs(&saved);
        }
    }
    mgr
}

#[allow(clippy::too_many_arguments)]
fn close_tab_and_sync(
    id: TabId,
    close_window_if_last_empty: bool,
    window: &Window,
    web_context: &mut WebContext,
    tabs: &mut TabManager,
    ui_state: &mut AppUiState,
    env: &mut BrowserEnv,
    toolbar_wv: &WebView,
    sidebar_wv: &WebView,
    overlay_wv: &WebView,
    current_theme: Theme,
    platform: &dyn PlatformBackend,
    control_flow: &mut ControlFlow,
) {
    let Some((result, dropped)) = tabs.close_tab(id) else {
        return;
    };
    let pid = env.active_profile_id.clone();
    cancel_pending_permissions_for_tab(ui_state, &pid, id, platform);
    exit_fullscreen_and_reset_wheel(window, tabs, ui_state, toolbar_wv, sidebar_wv, platform);
    drop(dropped);
    platform.trim_process_memory();

    match result {
        CloseResult::LastEmptyTab => {
            if close_window_if_last_empty {
                persist_session(env, tabs);
                *control_flow = ControlFlow::Exit;
            }
        }
        CloseResult::ReplacedWithNewTab { tab_id } => {
            switch_active_webview(
                window,
                web_context,
                tabs,
                ui_state,
                env,
                None,
                tab_id,
                sidebar_wv,
                overlay_wv,
                current_theme,
                platform,
            );
        }
        CloseResult::Closed {
            previous_active,
            new_active,
        } => {
            if previous_active == id {
                switch_active_webview(
                    window,
                    web_context,
                    tabs,
                    ui_state,
                    env,
                    None,
                    new_active,
                    sidebar_wv,
                    overlay_wv,
                    current_theme,
                    platform,
                );
            }
        }
    }

    persist_session(env, tabs);
    update_window_title(window, tabs.active_tab(), env.active_profile_display_name().as_deref());
    push_all_ui(
        tabs,
        ui_state,
        env,
        toolbar_wv,
        sidebar_wv,
        overlay_wv,
        current_theme,
        platform,
    );
}

#[allow(clippy::too_many_arguments)]
fn switch_active_webview(
    window: &Window,
    web_context: &mut WebContext,
    tabs: &mut TabManager,
    ui_state: &AppUiState,
    env: &BrowserEnv,
    prev_id: Option<TabId>,
    next_id: TabId,
    sidebar_wv: &WebView,
    overlay_wv: &WebView,
    theme: Theme,
    platform: &dyn PlatformBackend,
) {
    if let Some(pid) = prev_id
        && pid != next_id
            && let Some(prev_tab) = tabs.tab(pid)
                && let Some(wv) = prev_tab.webview.as_ref() {
                    let _ = wv.set_visible(false);
                    platform.set_low_memory_mode(wv, true);
                    if !prev_tab.is_playing_audio && !prev_tab.is_loading {
                        platform.set_suspended(wv, true);
                    }
                }

    let pg_rect = page_rect(window, ui_state.is_fullscreen);
    let needs_create = tabs.tab(next_id).is_some_and(|t| t.webview.is_none());

    if needs_create {
        if let Some(tab) = tabs.tab_mut(next_id) {
            let url = tab.url.clone();
            match create_page_webview(
                window,
                web_context,
                next_id,
                &url,
                pg_rect,
                theme,
                env,
                platform,
            ) {
                Ok(wv) => {
                    tab.is_sleeping = false;
                    tab.webview = Some(wv);
                }
                Err(err) => {
                    eprintln!("[Lumen] Failed to create tab WebView: {err}");
                }
            }
        }
    } else if let Some(tab) = tabs.tab(next_id)
        && let Some(wv) = tab.webview.as_ref() {
            platform.set_suspended(wv, false);
            platform.set_low_memory_mode(wv, false);
            let _ = wv.set_bounds(pg_rect);
            let _ = wv.set_visible(true);
            let _ = wv.focus();
        }

    if ui_state.is_sidebar_expanded(tabs) {
        let _ = sidebar_wv.set_bounds(sidebar_rect(window, true));
    }
    if !ui_state.is_fullscreen {
        platform.bring_to_front(sidebar_wv);
    }
    if ui_state.needs_overlay_visible() {
        platform.bring_to_front(overlay_wv);
    }
}

fn build_ui_webview(
    window: &Window,
    web_context: &mut WebContext,
    ui_path: &'static str,
    html: &'static str,
    bounds: Rect,
    proxy: &EventLoopProxy<AppEvent>,
    platform: &dyn PlatformBackend,
) -> Result<WebView, Box<dyn std::error::Error>> {
    let ui_proxy = proxy.clone();
    let sc_proxy = proxy.clone();
    let expected_http = format!("http://lumen.localhost{ui_path}");
    let expected_custom = format!("lumen://localhost{ui_path}");

    #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
    let mut builder = WebViewBuilder::new_with_web_context(web_context)
        .with_bounds(bounds)
        .with_transparent(true)
        .with_custom_protocol("lumen".into(), move |_id, req| {
            let host_ok = req
                .uri()
                .host()
                .is_some_and(|h| h.eq_ignore_ascii_case("localhost"));
            if host_ok && req.uri().path() == ui_path {
                Response::builder()
                    .status(200)
                    .header(CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"))
                    .header("Content-Security-Policy", HeaderValue::from_static("frame-ancestors 'none'"))
                    .header("X-Frame-Options", HeaderValue::from_static("DENY"))
                    .body(Cow::Borrowed(html.as_bytes()))
                    .expect("valid ui webview response")
            } else {
                Response::builder()
                    .status(404)
                    .header(CONTENT_TYPE, HeaderValue::from_static("text/plain"))
                    .body(Cow::Borrowed(b"Not found".as_slice()))
                    .expect("valid 404")
            }
        })
        .with_url(&expected_custom)
        .with_navigation_handler(move |target_url| {
            target_url.eq_ignore_ascii_case(&expected_http)
                || target_url.eq_ignore_ascii_case(&expected_custom)
        })
        .with_ipc_handler(move |req| {
            let origin = req.uri().to_string();
            match parse_ui_command(&origin, req.body()) {
                Ok(cmd) => {
                    let _ = ui_proxy.send_event(AppEvent::Ui(cmd));
                }
                Err(err) => {
                    eprintln!("[Lumen IPC] {err}");
                }
            }
        })
        .with_devtools(cfg!(debug_assertions));

    #[cfg(target_os = "windows")]
    {
        builder = builder
            .with_additional_browser_args(LOW_RESOURCE_BROWSER_ARGS)
            .with_browser_extensions_enabled(true);
    }

    let wv = builder.build_as_child(window)?;
    platform.configure_chrome_webview(&wv);

    if let Err(err) = platform.install_shortcuts(
        &wv,
        Box::new(move |sc| {
            let _ = sc_proxy.send_event(AppEvent::Shortcut(sc));
        }),
    ) {
        eprintln!("[Lumen] UI shortcut hook warning: {err}");
    }

    Ok(wv)
}

#[allow(clippy::too_many_arguments)]
fn create_page_webview(
    window: &Window,
    web_context: &mut WebContext,
    tab_id: TabId,
    initial_url: &str,
    bounds: Rect,
    theme: Theme,
    env: &BrowserEnv,
    platform: &dyn PlatformBackend,
) -> Result<WebView, Box<dyn std::error::Error>> {
    #[cfg(not(target_os = "windows"))]
    let _ = theme;
    let load_proxy = env.proxy.clone();
    let url_proxy = env.proxy.clone();
    let title_proxy = env.proxy.clone();
    let sc_proxy = env.proxy.clone();
    let fav_proxy = env.proxy.clone();
    let audio_proxy = env.proxy.clone();
    let newtab_proxy = env.proxy.clone();
    let fs_proxy = env.proxy.clone();
    let err_proxy = env.proxy.clone();
    let crash_proxy = env.proxy.clone();
    let dl_proxy = env.proxy.clone();
    let perm_proxy = env.proxy.clone();
    let blk_proxy = env.proxy.clone();
    let proto_storage = Arc::clone(&env.storage);
    let proto_downloads = Arc::clone(&env.downloads);
    let proto_is_private = env.is_effective_private();
    let proto_profiles = Arc::clone(&env.profiles);
    let proto_exts = Arc::clone(&env.extensions_cache);
    let proto_proxy = env.proxy.clone();
    let pid_load = env.active_profile_id.clone();
    let pid_url = env.active_profile_id.clone();
    let pid_title = env.active_profile_id.clone();
    let pid_fav = env.active_profile_id.clone();
    let pid_audio = env.active_profile_id.clone();
    let pid_fs = env.active_profile_id.clone();
    let pid_err = env.active_profile_id.clone();
    let pid_crash = env.active_profile_id.clone();
    let pid_blk = env.active_profile_id.clone();

    #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
    let mut builder = WebViewBuilder::new_with_web_context(web_context)
        .with_bounds(bounds)
        .with_incognito(env.is_effective_private());

    #[cfg(target_os = "windows")]
    {
        builder = builder
            .with_theme(to_wry_theme(theme))
            .with_additional_browser_args(LOW_RESOURCE_BROWSER_ARGS)
            .with_browser_extensions_enabled(true);
        if let Some(pname) = env.active_profile_webview_name() {
            builder = builder.with_profile_name(pname);
        }
    }

    let webview = builder
        .with_custom_protocol("lumen".into(), move |_id, req| {
            serve_internal_page(
                req,
                &proto_storage,
                &proto_downloads,
                proto_is_private,
                &proto_profiles,
                &proto_exts,
                &proto_proxy,
            )
        })
        .with_url(initial_url)
        .with_navigation_handler(|target_url| {
            let lower = target_url.to_ascii_lowercase();
            lower.starts_with("https://")
                || lower.starts_with("http://")
                || lower.starts_with("lumen://")
                || lower.starts_with("chrome-extension://")
                || lower.starts_with("extension://")
                || lower.starts_with("file://")
                || lower == "about:blank"
                || lower == "about:srcdoc"
                || lower.starts_with("blob:")
        })
        .with_on_page_load_handler(move |event, url| {
            let started = matches!(event, PageLoadEvent::Started);
            let _ = load_proxy.send_event(AppEvent::PageLoad {
                profile_id: pid_load.clone(),
                tab_id,
                started,
                url,
            });
        })
        .with_document_title_changed_handler(move |title| {
            let _ = title_proxy.send_event(AppEvent::TitleChanged {
                profile_id: pid_title.clone(),
                tab_id,
                title,
            });
        })
        .with_devtools(cfg!(debug_assertions))
        .build_as_child(window)?;

    if let Err(err) = platform.install_shortcuts(
        &webview,
        Box::new(move |sc| {
            let _ = sc_proxy.send_event(AppEvent::Shortcut(sc));
        }),
    ) {
        eprintln!("[Lumen] Page shortcut hook warning: {err}");
    }

    let pid_newtab = env.active_profile_id.clone();
    let pid_dl = env.active_profile_id.clone();
    let pid_perm = env.active_profile_id.clone();
    let callbacks = PageLifecycleCallbacks {
        on_url_changed: Box::new(move |url, can_go_back, can_go_forward, is_new_document| {
            let _ = url_proxy.send_event(AppEvent::UrlChanged {
                profile_id: pid_url.clone(),
                tab_id,
                url,
                can_go_back,
                can_go_forward,
                is_new_document,
            });
        }),
        on_favicon: Box::new(move |favicon| {
            let _ = fav_proxy.send_event(AppEvent::FaviconChanged {
                profile_id: pid_fav.clone(),
                tab_id,
                favicon,
            });
        }),
        on_audio_changed: Box::new(move |playing| {
            let _ = audio_proxy.send_event(AppEvent::AudioChanged {
                profile_id: pid_audio.clone(),
                tab_id,
                playing,
            });
        }),
        on_open_in_new_tab: Box::new(move |url| {
            let _ = newtab_proxy.send_event(AppEvent::OpenInNewTab {
                profile_id: pid_newtab.clone(),
                url,
            });
        }),
        on_fullscreen_changed: Box::new(move |fullscreen| {
            let _ = fs_proxy.send_event(AppEvent::FullscreenChanged {
                profile_id: pid_fs.clone(),
                tab_id,
                fullscreen,
            });
        }),
        on_navigation_error: Box::new(move |url, error| {
            let _ = err_proxy.send_event(AppEvent::NavigationError {
                profile_id: pid_err.clone(),
                tab_id,
                url,
                error,
            });
        }),
        on_process_failed: Box::new(move |reason| {
            let _ = crash_proxy.send_event(AppEvent::ProcessFailed {
                profile_id: pid_crash.clone(),
                tab_id,
                reason,
            });
        }),
        on_download_event: Box::new(move |ev| {
            let _ = dl_proxy.send_event(AppEvent::DownloadEvent {
                profile_id: pid_dl.clone(),
                ev,
            });
        }),
        on_permission_request: Box::new(move |req| {
            let _ = perm_proxy.send_event(AppEvent::PermissionRequest {
                profile_id: pid_perm.clone(),
                tab_id,
                req,
            });
        }),
    };

    if let Err(err) = platform.install_page_hooks(
        &webview,
        Arc::clone(&env.adblock),
        Arc::clone(&env.storage),
        Arc::clone(&env.block_popups),
        Box::new(move || {
            let _ = blk_proxy.send_event(AppEvent::AdBlocked {
                profile_id: pid_blk.clone(),
                tab_id,
            });
        }),
        callbacks,
    ) {
        eprintln!("[Lumen] Page hook warning: {err}");
    }

    Ok(webview)
}

fn internal_session_token() -> &'static str {
    static TOKEN: OnceLock<String> = OnceLock::new();
    TOKEN.get_or_init(|| {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        let a = RandomState::new().build_hasher().finish();
        let b = RandomState::new().build_hasher().finish();
        format!("{a:016x}{b:016x}")
    })
}

fn tokens_match(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let mut diff = ab.len() ^ bb.len();
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

fn is_safe_tab_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 8192 {
        return false;
    }
    if trimmed.eq_ignore_ascii_case("about:blank") {
        return true;
    }
    Url::parse(trimmed).is_ok_and(|u| {
        matches!(
            u.scheme(),
            "https" | "http" | "file" | "lumen" | "chrome-extension" | "extension"
        )
    })
}

fn is_valid_shield_host(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 253
        && !trimmed.chars().any(char::is_whitespace)
        && url::Host::parse(trimmed).is_ok()
}

fn build_token_script(token: &str) -> String {
    format!(
        "<script>(function(){{var t=\"{token}\";var f=window.fetch;window.fetch=function(u,o){{try{{var r=new URL(typeof u==='string'?u:(u&&u.url||''),location.href);var h=r.hostname.toLowerCase();var ok=!r.port&&((r.protocol==='http:'||r.protocol==='https:')&&h==='lumen.localhost'||r.protocol==='lumen:'&&h==='localhost');if(ok){{o=Object.assign({{}},o);var hd=new Headers(o.headers||{{}});hd.set(\"X-Lumen-Token\",t);o.headers=hd;}}}}catch(_){{}}return f.call(this,u,o);}};}})();</script>"
    )
}

fn is_lumen_request_origin(req: &Request<Vec<u8>>) -> bool {
    let header_ok = |name: &str| -> bool {
        let Some(val) = req.headers().get(name).and_then(|v| v.to_str().ok()) else {
            return true;
        };
        let Ok(u) = Url::parse(val) else {
            return false;
        };
        if u.port().is_some() || !u.username().is_empty() || u.password().is_some() {
            return false;
        }
        match u.scheme() {
            "http" | "https" => u.host_str().is_some_and(|h| h.eq_ignore_ascii_case("lumen.localhost")),
            "lumen" => u.host_str().is_some_and(|h| h.eq_ignore_ascii_case("localhost")),
            _ => false,
        }
    };
    header_ok("origin") && header_ok("referer")
}

fn has_valid_api_token(req: &Request<Vec<u8>>, allow_query_token: bool) -> bool {
    let expected = internal_session_token();
    if let Some(hdr) = req.headers().get("x-lumen-token").and_then(|v| v.to_str().ok())
        && tokens_match(hdr, expected)
    {
        return true;
    }
    if allow_query_token
        && let Some(qs) = req.uri().query()
        && url::form_urlencoded::parse(qs.as_bytes())
            .any(|(k, v)| k == "token" && tokens_match(v.as_ref(), expected))
    {
        return true;
    }
    false
}

fn serve_internal_page(
    req: Request<Vec<u8>>,
    storage: &StorageService,
    downloads: &Arc<Mutex<DownloadManager>>,
    is_private: bool,
    profiles: &Arc<Mutex<ProfileManager>>,
    extensions_cache: &Arc<Mutex<ExtensionCacheState>>,
    proxy: &EventLoopProxy<AppEvent>,
) -> Response<Cow<'static, [u8]>> {
    if !req
        .uri()
        .host()
        .is_some_and(|h| h.eq_ignore_ascii_case("localhost"))
        || req.uri().port().is_some()
    {
        return Response::builder()
            .status(404)
            .header(CONTENT_TYPE, HeaderValue::from_static("text/plain"))
            .body(Cow::Borrowed(b"Not found".as_slice()))
            .expect("valid 404");
    }

    let path = req.uri().path();
    let method = req.method().clone();

    if path.starts_with("/api/") {
        let is_media = path == "/api/download-media" && method == Method::GET;
        if !is_lumen_request_origin(&req) || !has_valid_api_token(&req, is_media) {
            return json_response(403, br#"{"ok":false,"error":"forbidden"}"#.to_vec());
        }
    }

    if path == "/icon.png" && method == Method::GET {
        return Response::builder()
            .status(200)
            .header(CONTENT_TYPE, HeaderValue::from_static("image/png"))
            .header("X-Content-Type-Options", HeaderValue::from_static("nosniff"))
            .body(Cow::Borrowed(LUMEN_ICON_PNG))
            .expect("valid png icon response");
    }

    if path == "/favicon.ico" && method == Method::GET {
        return Response::builder()
            .status(200)
            .header(CONTENT_TYPE, HeaderValue::from_static("image/x-icon"))
            .header("X-Content-Type-Options", HeaderValue::from_static("nosniff"))
            .body(Cow::Borrowed(LUMEN_ICON_ICO))
            .expect("valid ico response");
    }

    if path == "/api/newtab-data" && method == Method::GET {
        let settings = storage.load_settings();
        let search_template = match settings.search_engine {
            SearchEngine::DuckDuckGo => "https://duckduckgo.com/?q=",
            SearchEngine::Google => "https://www.google.com/search?q=",
            SearchEngine::Brave => "https://search.brave.com/search?q=",
            SearchEngine::Bing => "https://www.bing.com/search?q=",
        };
        let payload = serde_json::json!({
            "searchTemplate": search_template,
            "favorites": settings.favorites,
        });
        return json_response(200, payload.to_string().into_bytes());
    }

    if path == "/api/settings" && method == Method::GET {
        let settings = storage.load_settings();
        let Ok(bytes) = serde_json::to_vec(&settings) else {
            return json_response(500, br#"{"ok":false}"#.to_vec());
        };
        return json_response(200, bytes);
    }

    if path == "/api/settings" && method == Method::POST {
        if req.body().len() > 256 * 1024 {
            return json_response(413, br#"{"ok":false,"error":"payload too large"}"#.to_vec());
        }
        return match serde_json::from_slice::<BrowserSettings>(req.body()) {
            Ok(mut parsed) => {
                parsed.favorites.truncate(8);
                parsed.tab_sleep_minutes = parsed.tab_sleep_minutes.clamp(1, 240);
                if let Err(err) = storage.save_settings(&parsed) {
                    return json_response(
                        500,
                        serde_json::json!({ "ok": false, "error": err })
                            .to_string()
                            .into_bytes(),
                    );
                }
                let _ = proxy.send_event(AppEvent::SettingsUpdated(parsed));
                json_response(200, br#"{"ok":true}"#.to_vec())
            }
            Err(_) => json_response(400, br#"{"ok":false,"error":"invalid json"}"#.to_vec()),
        };
    }

    if path == "/api/history" && method == Method::GET {
        let q: String = req
            .uri()
            .query()
            .and_then(|qs| {
                url::form_urlencoded::parse(qs.as_bytes())
                    .find(|(k, _)| k == "q")
                    .map(|(_, v)| v.into_owned())
            })
            .unwrap_or_default()
            .chars()
            .take(256)
            .collect();
        let rows = storage.search_history(&q, 150);
        let bytes = serde_json::to_vec(&rows).unwrap_or_else(|_| b"[]".to_vec());
        return json_response(200, bytes);
    }

    if path == "/api/history/delete" && method == Method::POST {
        let Some(entry_id) = req.uri().query().and_then(|qs| {
            url::form_urlencoded::parse(qs.as_bytes())
                .find(|(k, _)| k == "id")
                .and_then(|(_, v)| v.parse::<i64>().ok())
        }) else {
            return json_response(400, br#"{"ok":false,"error":"missing or invalid id"}"#.to_vec());
        };
        if storage.delete_history_entry(entry_id) {
            return json_response(200, br#"{"ok":true}"#.to_vec());
        }
        return json_response(404, br#"{"ok":false,"error":"not found"}"#.to_vec());
    }

    if path == "/api/clear-history-only" && method == Method::POST {
        storage.clear_history();
        return json_response(200, br#"{"ok":true}"#.to_vec());
    }

    if path == "/api/bookmarks" && method == Method::GET {
        let items = storage.list_bookmarks();
        let bytes = serde_json::to_vec(&items).unwrap_or_else(|_| b"[]".to_vec());
        return json_response(200, bytes);
    }

    if path == "/api/bookmarks/add" && method == Method::POST {
        #[derive(Deserialize)]
        struct AddBookmarkReq {
            url: String,
            #[serde(default)]
            title: String,
        }
        if req.body().len() > 8192 {
            return json_response(413, br#"{"ok":false,"error":"payload too large"}"#.to_vec());
        }
        let Ok(parsed) = serde_json::from_slice::<AddBookmarkReq>(req.body()) else {
            return json_response(400, br#"{"ok":false,"error":"invalid json"}"#.to_vec());
        };
        return match storage.upsert_bookmark(parsed.url.trim(), parsed.title.trim(), None) {
            Ok(()) => {
                let _ = proxy.send_event(AppEvent::BookmarksChanged);
                json_response(200, br#"{"ok":true}"#.to_vec())
            }
            Err(err) => json_response(
                400,
                serde_json::json!({ "ok": false, "error": err })
                    .to_string()
                    .into_bytes(),
            ),
        };
    }

    if path == "/api/bookmarks/delete" && method == Method::POST {
        #[derive(Deserialize)]
        struct DelBookmarkReq {
            id: i64,
        }
        let Ok(parsed) = serde_json::from_slice::<DelBookmarkReq>(req.body()) else {
            return json_response(400, br#"{"ok":false,"error":"invalid json"}"#.to_vec());
        };
        if storage.delete_bookmark(parsed.id) {
            let _ = proxy.send_event(AppEvent::BookmarksChanged);
            return json_response(200, br#"{"ok":true}"#.to_vec());
        }
        return json_response(404, br#"{"ok":false,"error":"not found"}"#.to_vec());
    }

    if path == "/api/clear-data" && method == Method::POST {
        storage.clear_history();
        let _ = proxy.send_event(AppEvent::ClearBrowsingData);
        return json_response(200, br#"{"ok":true}"#.to_vec());
    }

    if path == "/api/version" && method == Method::GET {
        let v = crate::updater::CURRENT_VERSION;
        let exempt = crate::updater::is_unreleased_or_demo_version(v);
        let bytes = serde_json::json!({
            "version": v,
            "autoUpdateExempt": exempt,
        })
        .to_string()
        .into_bytes();
        return json_response(200, bytes);
    }

    if path == "/api/extensions" && method == Method::GET {
        if req
            .uri()
            .query()
            .is_some_and(|qs| qs.contains("sync=1"))
        {
            let _ = proxy.send_event(AppEvent::ExtensionsSync);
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
        return json_response(200, bytes);
    }

    if path == "/api/extensions/install" && method == Method::POST {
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
        let _ = proxy.send_event(AppEvent::ExtensionsInstall { path: p });
        return json_response(200, br#"{"ok":true}"#.to_vec());
    }

    if path == "/api/extensions/install-edge" && method == Method::POST {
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
            Ok(dir) => {
                let _ = p.send_event(AppEvent::ExtensionsInstall {
                    path: dir.to_string_lossy().into_owned(),
                });
            }
            Err(err) => {
                let _ = p.send_event(AppEvent::ExtensionsOpDone(Err(err)));
            }
        });
        return json_response(200, br#"{"ok":true}"#.to_vec());
    }

    if path == "/api/extensions/toggle" && method == Method::POST {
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
        let _ = proxy.send_event(AppEvent::ExtensionsToggle {
            id: parsed.id,
            enabled: parsed.enabled,
        });
        return json_response(200, br#"{"ok":true}"#.to_vec());
    }

    if path == "/api/extensions/remove" && method == Method::POST {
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
        let _ = proxy.send_event(AppEvent::ExtensionsRemove { id: parsed.id });
        return json_response(200, br#"{"ok":true}"#.to_vec());
    }

    if path == "/api/import/browsers" && method == Method::GET {
        let browsers = crate::importer::detect_browsers();
        let bytes = serde_json::to_vec(&browsers).unwrap_or_else(|_| b"[]".to_vec());
        return json_response(200, bytes);
    }

    if path == "/api/import/run" && method == Method::POST {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct ImportReq {
            id: String,
            #[serde(default = "default_true")]
            import_history: bool,
            #[serde(default = "default_true")]
            import_favorites: bool,
        }
        fn default_true() -> bool {
            true
        }
        return match serde_json::from_slice::<ImportReq>(req.body()) {
            Ok(parsed) => match crate::importer::import_browser_data(
                &parsed.id,
                parsed.import_history,
                parsed.import_favorites,
                storage,
            ) {
                Ok(res) => {
                    if res.favorites_imported > 0 {
                        let _ = proxy.send_event(AppEvent::SettingsUpdated(storage.load_settings()));
                    }
                    let bytes = serde_json::to_vec(&res).unwrap_or_else(|_| b"{}".to_vec());
                    json_response(200, bytes)
                }
                Err(err) => {
                    let body = serde_json::json!({ "ok": false, "error": err })
                        .to_string()
                        .into_bytes();
                    json_response(400, body)
                }
            },
            Err(_) => json_response(400, br#"{"ok":false,"error":"invalid json"}"#.to_vec()),
        };
    }

    if path == "/api/profiles" && method == Method::GET {
        let Ok(mgr) = profiles.lock() else {
            return json_response(500, br#"{"ok":false}"#.to_vec());
        };
        let payload = serde_json::json!({
            "activeId": mgr.active_id(),
            "profiles": mgr.profiles(),
        });
        return json_response(200, payload.to_string().into_bytes());
    }

    if path == "/api/profiles" && method == Method::POST {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct CreateProfileReq {
            name: String,
            #[serde(default)]
            is_incognito: bool,
            #[serde(default)]
            color_a: Option<String>,
            #[serde(default)]
            color_b: Option<String>,
        }
        return match serde_json::from_slice::<CreateProfileReq>(req.body()) {
            Ok(parsed) => {
                let Ok(mut mgr) = profiles.lock() else {
                    return json_response(500, br#"{"ok":false}"#.to_vec());
                };
                let created = mgr.create_profile(
                    &parsed.name,
                    parsed.color_a,
                    parsed.color_b,
                    parsed.is_incognito,
                );
                let _ = proxy.send_event(AppEvent::ProfilesChanged);
                let bytes = serde_json::to_vec(&created).unwrap_or_else(|_| b"{}".to_vec());
                json_response(200, bytes)
            }
            Err(_) => json_response(400, br#"{"ok":false,"error":"invalid json"}"#.to_vec()),
        };
    }

    if path == "/api/profiles/switch" && method == Method::POST {
        let id = req
            .uri()
            .query()
            .and_then(|qs| {
                url::form_urlencoded::parse(qs.as_bytes())
                    .find(|(k, _)| k == "id")
                    .map(|(_, v)| v.into_owned())
            })
            .unwrap_or_default();
        if id.is_empty() {
            return json_response(400, br#"{"ok":false,"error":"missing id"}"#.to_vec());
        }
        let _ = proxy.send_event(AppEvent::SwitchProfile { id });
        return json_response(200, br#"{"ok":true}"#.to_vec());
    }

    if path == "/api/profiles/delete" && method == Method::POST {
        let id = req
            .uri()
            .query()
            .and_then(|qs| {
                url::form_urlencoded::parse(qs.as_bytes())
                    .find(|(k, _)| k == "id")
                    .map(|(_, v)| v.into_owned())
            })
            .unwrap_or_default();
        if id.is_empty() {
            return json_response(400, br#"{"ok":false,"error":"missing id"}"#.to_vec());
        }
        let Ok(mut mgr) = profiles.lock() else {
            return json_response(500, br#"{"ok":false}"#.to_vec());
        };
        let prev_active = mgr.active_id().to_string();
        let removed = mgr.delete_profile(&id);
        let next_active = mgr.active_id().to_string();
        drop(mgr);
        let ok = if let Some(prof) = removed {
            if prev_active == id && next_active != id {
                let _ = proxy.send_event(AppEvent::SwitchProfile { id: next_active });
            }
            let _ = proxy.send_event(AppEvent::DeleteProfileRuntime { profile: prof });
            true
        } else {
            false
        };
        return json_response(
            if ok { 200 } else { 400 },
            serde_json::json!({ "ok": ok }).to_string().into_bytes(),
        );
    }

    if path == "/api/downloads" && method == Method::GET {
        let items = downloads
            .lock()
            .map(|d| d.items().to_vec())
            .unwrap_or_default();
        let enriched: Vec<serde_json::Value> = items
            .into_iter()
            .map(|item| {
                let (media_kind, mime_type, ext_label) = media_kind_and_mime(&item.filename);
                let path_ref = Path::new(&item.path);
                let meta = std::fs::metadata(path_ref).ok();
                let file_exists = meta.as_ref().is_some_and(|m| m.is_file());
                let disk_bytes = meta.map(|m| m.len() as i64).unwrap_or(0);
                let host = host_from_url(&item.url);
                let is_completed = item.status == DownloadStatus::Completed;
                let media_url = if is_completed
                    && file_exists
                    && matches!(media_kind, "image" | "video" | "audio" | "pdf")
                {
                    Some(format!(
                        "/api/download-media?id={}&token={}",
                        item.id,
                        internal_session_token()
                    ))
                } else {
                    None
                };
                let cover_data_url = cached_download_cover(
                    path_ref,
                    media_kind,
                    file_exists,
                    is_completed,
                    disk_bytes,
                );
                serde_json::json!({
                    "id": item.id,
                    "filename": item.filename,
                    "url": item.url,
                    "host": host,
                    "path": item.path,
                    "receivedBytes": item.received_bytes,
                    "totalBytes": item.total_bytes,
                    "diskBytes": disk_bytes,
                    "status": item.status,
                    "createdAt": item.created_at,
                    "extLabel": ext_label,
                    "mediaKind": media_kind,
                    "mimeType": mime_type,
                    "fileExists": file_exists,
                    "mediaUrl": media_url,
                    "coverDataUrl": cover_data_url,
                })
            })
            .collect();
        let bytes = serde_json::to_vec(&enriched).unwrap_or_else(|_| b"[]".to_vec());
        return json_response(200, bytes);
    }

    if path == "/api/download-media" && method == Method::GET {
        let dl_id = req.uri().query().and_then(|qs| {
            url::form_urlencoded::parse(qs.as_bytes())
                .find(|(k, _)| k == "id")
                .and_then(|(_, v)| v.parse::<DownloadId>().ok())
        });
        let Some(target) = dl_id.and_then(|id| {
            downloads
                .lock()
                .ok()
                .and_then(|dl| dl.get(id).cloned())
        }).filter(|item| item.status == DownloadStatus::Completed) else {
            return Response::builder()
                .status(404)
                .header(CONTENT_TYPE, HeaderValue::from_static("text/plain"))
                .body(Cow::Borrowed(b"Download not found".as_slice()))
                .expect("valid 404");
        };
        let file_path = PathBuf::from(&target.path);
        let Ok(mut file) = std::fs::File::open(&file_path) else {
            return Response::builder()
                .status(404)
                .header(CONTENT_TYPE, HeaderValue::from_static("text/plain"))
                .body(Cow::Borrowed(b"File missing on disk".as_slice()))
                .expect("valid 404");
        };
        let Ok(meta) = file.metadata() else {
            return json_response(404, br#"{"ok":false}"#.to_vec());
        };
        let total_len = meta.len();
        let (kind, mime_type, _) = media_kind_and_mime(&target.filename);
        let inline_safe = matches!(kind, "image" | "video" | "audio" | "pdf")
            && mime_type != "image/svg+xml";
        let mime_hdr = if inline_safe {
            HeaderValue::from_str(mime_type)
                .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"))
        } else {
            HeaderValue::from_static("application/octet-stream")
        };
        let csp_val = if inline_safe && kind == "pdf" {
            HeaderValue::from_static("frame-ancestors 'self'")
        } else {
            HeaderValue::from_static("sandbox")
        };
        let disposition_val = if inline_safe {
            HeaderValue::from_static("inline")
        } else {
            HeaderValue::from_static("attachment")
        };

        let range_hdr = req.headers().get(RANGE).and_then(|v| v.to_str().ok());
        if let Some(range_str) = range_hdr
            && let Some(_) = range_str.strip_prefix("bytes=")
        {
            let Ok((start, requested_end)) = parse_http_range_spec(range_str, total_len) else {
                return Response::builder()
                    .status(416)
                    .header(CONTENT_RANGE, format!("bytes */{total_len}"))
                    .body(Cow::Borrowed(b"".as_slice()))
                    .expect("valid 416");
            };
            let chunk_len = (requested_end - start + 1).min(8 * 1024 * 1024);
            let actual_end = start + chunk_len - 1;
            let mut buf = vec![0u8; chunk_len as usize];
            if file.seek(SeekFrom::Start(start)).is_ok() && file.read_exact(&mut buf).is_ok() {
                return Response::builder()
                    .status(206)
                    .header(CONTENT_TYPE, mime_hdr)
                    .header("Content-Disposition", disposition_val)
                    .header(ACCEPT_RANGES, HeaderValue::from_static("bytes"))
                    .header("Content-Security-Policy", csp_val)
                    .header("X-Content-Type-Options", HeaderValue::from_static("nosniff"))
                    .header(CONTENT_LENGTH, buf.len().to_string())
                    .header(CONTENT_RANGE, format!("bytes {start}-{actual_end}/{total_len}"))
                    .body(Cow::Owned(buf))
                    .expect("valid 206");
            }
            return json_response(500, br#"{"ok":false}"#.to_vec());
        }

        if total_len > 64 * 1024 * 1024 {
            return Response::builder()
                .status(413)
                .header(CONTENT_TYPE, HeaderValue::from_static("text/plain"))
                .body(Cow::Borrowed(b"Media too large without range".as_slice()))
                .expect("valid 413");
        }

        let mut buf = Vec::with_capacity(total_len as usize);
        if file.read_to_end(&mut buf).is_ok() {
            return Response::builder()
                .status(200)
                .header(CONTENT_TYPE, mime_hdr)
                .header("Content-Disposition", disposition_val)
                .header(ACCEPT_RANGES, HeaderValue::from_static("bytes"))
                .header("Content-Security-Policy", csp_val)
                .header("X-Content-Type-Options", HeaderValue::from_static("nosniff"))
                .header(CONTENT_LENGTH, buf.len().to_string())
                .body(Cow::Owned(buf))
                .expect("valid media 200");
        }
        return json_response(500, br#"{"ok":false}"#.to_vec());
    }

    if path == "/api/downloads/open" && method == Method::POST {
        #[derive(Deserialize)]
        struct DlIdReq {
            id: DownloadId,
        }
        let Ok(parsed) = serde_json::from_slice::<DlIdReq>(req.body()) else {
            return json_response(400, br#"{"ok":false,"error":"invalid json"}"#.to_vec());
        };
        let Some(item) = downloads
            .lock()
            .ok()
            .and_then(|dl| dl.get(parsed.id).cloned())
        else {
            return json_response(404, br#"{"ok":false,"error":"not found"}"#.to_vec());
        };
        if item.status != DownloadStatus::Completed {
            return json_response(400, br#"{"ok":false,"error":"not completed"}"#.to_vec());
        }
        let p = PathBuf::from(&item.path);
        if !p.is_file() {
            return json_response(404, br#"{"ok":false,"error":"file missing"}"#.to_vec());
        }
        if is_executable_or_script(&item.filename) {
            reveal_in_folder(&item.path);
        } else {
            open_path_in_os(&p);
        }
        return json_response(200, br#"{"ok":true}"#.to_vec());
    }

    if path == "/api/downloads/reveal" && method == Method::POST {
        #[derive(Deserialize)]
        struct DlIdReq {
            id: DownloadId,
        }
        if let Ok(parsed) = serde_json::from_slice::<DlIdReq>(req.body())
            && let Some(item) = downloads
                .lock()
                .ok()
                .and_then(|dl| dl.get(parsed.id).cloned())
        {
            reveal_in_folder(&item.path);
        }
        return json_response(200, br#"{"ok":true}"#.to_vec());
    }

    if path == "/api/downloads/open-dir" && method == Method::POST {
        let dir = default_download_dir();
        let _ = std::fs::create_dir_all(&dir);
        open_path_in_os(&dir);
        return json_response(200, br#"{"ok":true}"#.to_vec());
    }

    if path == "/api/downloads/cancel" && method == Method::POST {
        #[derive(Deserialize)]
        struct DlIdReq {
            id: DownloadId,
        }
        if let Ok(parsed) = serde_json::from_slice::<DlIdReq>(req.body()) {
            let _ = proxy.send_event(AppEvent::Ui(UiCommand::CancelDownload { id: parsed.id }));
        }
        return json_response(200, br#"{"ok":true}"#.to_vec());
    }

    if path == "/api/downloads/remove" && method == Method::POST {
        #[derive(Deserialize)]
        struct DlIdReq {
            id: DownloadId,
        }
        if let Ok(parsed) = serde_json::from_slice::<DlIdReq>(req.body()) {
            let removed = downloads
                .lock()
                .ok()
                .and_then(|mut dl| dl.remove(parsed.id));
            if let Some(item) = removed {
                storage.delete_download(&item.path);
                let _ = proxy.send_event(AppEvent::DownloadsChanged);
            }
        }
        return json_response(200, br#"{"ok":true}"#.to_vec());
    }

    let (status_code, html): (u16, &str) = match (method == Method::GET, path) {
        (true, "/newtab" | "/" | "") => (200, NEWTAB_HTML),
        (true, "/adblock-test") => (200, ADBLOCK_TEST_HTML),
        (true, "/settings") => (200, SETTINGS_HTML),
        (true, "/history") => (200, HISTORY_HTML),
        (true, "/downloads") => (200, DOWNLOADS_HTML),
        (true, "/bookmarks") => (200, BOOKMARKS_HTML),
        (true, "/extensions") => (200, EXTENSIONS_HTML),
        _ => (
            404,
            "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"UTF-8\"></head><body><h2>404 - Page Not Found</h2></body></html>",
        ),
    };

    let token_script = build_token_script(internal_session_token());
    let mut rendered = html.replacen("<head>", &format!("<head>\n  {token_script}"), 1);
    if is_private {
        rendered = rendered.replacen("<html lang=\"en\">", "<html lang=\"en\" data-private=\"true\">", 1);
    }

    Response::builder()
        .status(status_code)
        .header(CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"))
        .header("Content-Security-Policy", HeaderValue::from_static("frame-ancestors 'none'"))
        .header("X-Frame-Options", HeaderValue::from_static("DENY"))
        .header("Referrer-Policy", HeaderValue::from_static("no-referrer"))
        .header("X-Content-Type-Options", HeaderValue::from_static("nosniff"))
        .body(Cow::Owned(rendered.into_bytes()))
        .expect("valid internal response")
}

fn json_response(status: u16, body: Vec<u8>) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, HeaderValue::from_static("application/json; charset=utf-8"))
        .header("X-Content-Type-Options", HeaderValue::from_static("nosniff"))
        .header("Cache-Control", HeaderValue::from_static("no-store"))
        .body(Cow::Owned(body))
        .expect("valid json response")
}

fn toolbar_rect(window: &Window) -> Rect {
    let size = window.inner_size();
    let scale = window.scale_factor();
    let toolbar_h =
        ((TOOLBAR_HEIGHT_LOGICAL * scale).round() as u32).min(size.height);
    Rect {
        position: PhysicalPosition::new(0, 0).into(),
        size: PhysicalSize::new(size.width, toolbar_h).into(),
    }
}

fn sidebar_rect(window: &Window, expanded: bool) -> Rect {
    let size = window.inner_size();
    let scale = window.scale_factor();
    let toolbar_h =
        ((TOOLBAR_HEIGHT_LOGICAL * scale).round() as u32).min(size.height);
    let logical_w = if expanded {
        SIDEBAR_EXPANDED_LOGICAL
    } else {
        SIDEBAR_COLLAPSED_LOGICAL
    };
    let sidebar_w = ((logical_w * scale).round() as u32).min(size.width);
    Rect {
        position: PhysicalPosition::new(0, toolbar_h as i32).into(),
        size: PhysicalSize::new(sidebar_w, size.height.saturating_sub(toolbar_h)).into(),
    }
}

fn page_rect(window: &Window, is_fullscreen: bool) -> Rect {
    let size = window.inner_size();
    if is_fullscreen {
        return Rect {
            position: PhysicalPosition::new(0, 0).into(),
            size: PhysicalSize::new(size.width, size.height).into(),
        };
    }
    let scale = window.scale_factor();
    let toolbar_h =
        ((TOOLBAR_HEIGHT_LOGICAL * scale).round() as u32).min(size.height);
    let rail_w = ((SIDEBAR_COLLAPSED_LOGICAL * scale).round() as u32).min(size.width);
    Rect {
        position: PhysicalPosition::new(rail_w as i32, toolbar_h as i32).into(),
        size: PhysicalSize::new(
            size.width.saturating_sub(rail_w),
            size.height.saturating_sub(toolbar_h),
        )
        .into(),
    }
}

fn overlay_modal_rect(window: &Window) -> Rect {
    let size = window.inner_size();
    let scale = window.scale_factor();
    let toolbar_h =
        ((TOOLBAR_HEIGHT_LOGICAL * scale).round() as u32).min(size.height);
    Rect {
        position: PhysicalPosition::new(0, toolbar_h as i32).into(),
        size: PhysicalSize::new(size.width, size.height.saturating_sub(toolbar_h)).into(),
    }
}

fn overlay_corner_rect(
    window: &Window,
    find_bar_visible: bool,
    frame_hud_visible: bool,
) -> Rect {
    let size = window.inner_size();
    let scale = window.scale_factor();
    let toolbar_h =
        ((TOOLBAR_HEIGHT_LOGICAL * scale).round() as u32).min(size.height);
    let logical_w = if find_bar_visible { 336.0 } else { 252.0 };
    let logical_h = if frame_hud_visible && find_bar_visible {
        220.0
    } else if frame_hud_visible {
        162.0
    } else {
        56.0
    };
    let hud_w = ((logical_w * scale).round() as u32).min(size.width);
    let hud_h = ((logical_h * scale).round() as u32).min(size.height.saturating_sub(toolbar_h));
    Rect {
        position: PhysicalPosition::new(size.width.saturating_sub(hud_w) as i32, toolbar_h as i32)
            .into(),
        size: PhysicalSize::new(hud_w, hud_h).into(),
    }
}

fn overlay_update_toast_rect(window: &Window) -> Rect {
    let size = window.inner_size();
    let scale = window.scale_factor();
    let toolbar_h =
        ((TOOLBAR_HEIGHT_LOGICAL * scale).round() as u32).min(size.height);
    let w = ((368.0 * scale).round() as u32).min(size.width);
    let h = ((148.0 * scale).round() as u32).min(size.height.saturating_sub(toolbar_h));
    Rect {
        position: PhysicalPosition::new(
            size.width.saturating_sub(w) as i32,
            size.height.saturating_sub(h) as i32,
        )
        .into(),
        size: PhysicalSize::new(w, h).into(),
    }
}

fn overlay_right_strip_rect(window: &Window) -> Rect {
    let size = window.inner_size();
    let scale = window.scale_factor();
    let toolbar_h =
        ((TOOLBAR_HEIGHT_LOGICAL * scale).round() as u32).min(size.height);
    let w = ((368.0 * scale).round() as u32).min(size.width);
    let h = size.height.saturating_sub(toolbar_h);
    Rect {
        position: PhysicalPosition::new(size.width.saturating_sub(w) as i32, toolbar_h as i32)
            .into(),
        size: PhysicalSize::new(w, h).into(),
    }
}

fn sync_overlay_visibility(
    window: &Window,
    ui_state: &AppUiState,
    _settings: &BrowserSettings,
    overlay_wv: &WebView,
    platform: &dyn PlatformBackend,
) {
    if !ui_state.needs_overlay_visible() {
        let _ = overlay_wv.set_visible(false);
        platform.set_low_memory_mode(overlay_wv, true);
        return;
    }
    platform.set_low_memory_mode(overlay_wv, false);
    let has_bottom_toast = ui_state.update_banner.is_some() || ui_state.download_toast.is_some();
    let both_bottom_toasts =
        ui_state.update_banner.is_some() && ui_state.download_toast.is_some();
    let rect = if ui_state.has_modal_overlay() {
        overlay_modal_rect(window)
    } else if has_bottom_toast
        && !both_bottom_toasts
        && !ui_state.find_bar_visible
        && !ui_state.frame_hud_visible
    {
        overlay_update_toast_rect(window)
    } else if has_bottom_toast {
        overlay_right_strip_rect(window)
    } else {
        overlay_corner_rect(
            window,
            ui_state.find_bar_visible,
            ui_state.frame_hud_visible,
        )
    };
    let _ = overlay_wv.set_bounds(rect);
    let _ = overlay_wv.set_visible(true);
    platform.bring_to_front(overlay_wv);
}

#[allow(clippy::too_many_arguments)]
fn sync_all_bounds(
    window: &Window,
    tabs: &TabManager,
    ui_state: &AppUiState,
    settings: &BrowserSettings,
    toolbar_wv: &WebView,
    sidebar_wv: &WebView,
    overlay_wv: &WebView,
    platform: &dyn PlatformBackend,
) {
    if !ui_state.is_fullscreen {
        let _ = toolbar_wv.set_bounds(toolbar_rect(window));
        let _ = sidebar_wv.set_bounds(sidebar_rect(
            window,
            ui_state.is_sidebar_expanded(tabs),
        ));
    }
    let pg = page_rect(window, ui_state.is_fullscreen);
    if let Some(wv) = tabs.active_tab().webview.as_ref() {
        let _ = wv.set_bounds(pg);
    }
    if !ui_state.is_fullscreen {
        platform.bring_to_front(sidebar_wv);
    }
    sync_overlay_visibility(window, ui_state, settings, overlay_wv, platform);
}

#[allow(clippy::too_many_arguments)]
fn push_all_ui(
    tabs: &TabManager,
    ui_state: &AppUiState,
    env: &BrowserEnv,
    toolbar_wv: &WebView,
    sidebar_wv: &WebView,
    overlay_wv: &WebView,
    theme: Theme,
    platform: &dyn PlatformBackend,
) {
    push_toolbar_state(tabs, ui_state, env, toolbar_wv, theme, platform);
    push_sidebar_state(tabs, ui_state, env, sidebar_wv, theme, platform);
    push_overlay_state(tabs, ui_state, env, overlay_wv, theme, platform);
}

fn push_toolbar_state(
    tabs: &TabManager,
    ui_state: &AppUiState,
    env: &BrowserEnv,
    toolbar_wv: &WebView,
    theme: Theme,
    platform: &dyn PlatformBackend,
) {
    let tab = tabs.active_tab();
    let (display_url, is_new_tab) = tab.display_url();
    let acc = resolve_accessibility(platform, &env.settings);
    let profile_name = env
        .profiles
        .lock()
        .ok()
        .and_then(|g| g.get(&env.active_profile_id).map(|p| p.name.clone()))
        .unwrap_or_else(|| "Personal".to_string());
    let state = ToolbarState {
        tab_id: tab.id,
        url: display_url,
        draft: tab.omnibox_draft.clone(),
        is_new_tab,
        is_loading: tab.is_loading,
        can_go_back: tab.can_go_back,
        can_go_forward: tab.can_go_forward,
        is_secure: tab.is_secure(),
        download_count: env.downloads.lock().map(|d| d.items().len()).unwrap_or(0),
        downloading_active: env.downloads.lock().map(|d| d.has_active()).unwrap_or(false),
        is_bookmarked: env.storage.is_bookmarked(&tab.url),
        bookmark_count: env.storage.bookmark_count(),
        is_private: env.is_effective_private(),
        zoom_pct: (tab.zoom_factor * 100.0).round() as u32,
        profile_id: env.active_profile_id.clone(),
        profile_name,
        theme: theme_str(theme),
        reduce_motion: acc.reduce_motion,
        reduce_transparency: acc.reduce_transparency,
        suggestions_open: ui_state.suggestions.as_ref().is_some_and(|v| !v.is_empty()),
    };

    if let Ok(json) = serde_json::to_string(&state) {
        let mut prev = ui_state.last_toolbar_json.borrow_mut();
        if *prev != json {
            let _ = toolbar_wv.evaluate_script(&format!(
                "window.__lumenApplyToolbar && window.__lumenApplyToolbar({json});"
            ));
            *prev = json;
        }
    }
}

fn push_sidebar_state(
    tabs: &TabManager,
    ui_state: &AppUiState,
    env: &BrowserEnv,
    sidebar_wv: &WebView,
    theme: Theme,
    platform: &dyn PlatformBackend,
) {
    let acc = resolve_accessibility(platform, &env.settings);
    let active_id = tabs.active_id();
    let snapshots = tabs
        .tabs()
        .iter()
        .map(|tab| tab_snapshot(tab, tab.id == active_id, &env.adblock))
        .collect();

    let state = SidebarState {
        tabs: snapshots,
        expanded: ui_state.is_sidebar_expanded(tabs),
        is_private: env.is_effective_private(),
        theme: theme_str(theme),
        reduce_motion: acc.reduce_motion,
        reduce_transparency: acc.reduce_transparency,
    };

    if let Ok(json) = serde_json::to_string(&state) {
        let mut prev = ui_state.last_sidebar_json.borrow_mut();
        if *prev != json {
            let _ = sidebar_wv.evaluate_script(&format!(
                "window.__lumenApplySidebar && window.__lumenApplySidebar({json});"
            ));
            *prev = json;
        }
    }
}

fn push_overlay_state(
    tabs: &TabManager,
    ui_state: &AppUiState,
    env: &BrowserEnv,
    overlay_wv: &WebView,
    theme: Theme,
    platform: &dyn PlatformBackend,
) {
    if !ui_state.needs_overlay_visible() && ui_state.last_overlay_json.borrow().is_empty() {
        return;
    }
    let acc = resolve_accessibility(platform, &env.settings);
    let shield_panel = if ui_state.shield_panel_open {
        let tab = tabs.active_tab();
        let site_host = host_from_url(&tab.url);
        let status = env.adblock.status();
        let site_enabled = site_host.is_empty() || !status.disabled_hosts.contains(&site_host);
        Some(ShieldPanelPayload {
            site_host,
            global_enabled: status.global_enabled,
            site_enabled,
            blocked_count: if platform.supports_request_counting() {
                Some(tab.blocked_count)
            } else {
                None
            },
            engine_ready: status.engine_ready,
            updating: status.updating,
            last_updated_secs: status.last_updated_secs,
            last_error: status.last_error,
            loaded_lists: status.loaded_lists,
            custom_rules: status.custom_rules,
            lists: FILTER_LISTS
                .iter()
                .map(|m| ShieldListInfo {
                    name: m.name,
                    license: m.license,
                })
                .collect(),
            youtube_logs: tab.youtube_logs.clone(),
        })
    } else {
        None
    };

    let find_bar = if ui_state.find_bar_visible {
        Some(FindBarPayload { visible: true })
    } else {
        None
    };

    let profile_wheel = if ui_state.profile_wheel_open {
        env.profiles.lock().ok().map(|mgr| ProfileWheelPayload {
            active_id: env.active_profile_id.clone(),
            profiles: mgr
                .profiles()
                .iter()
                .map(|p| {
                    let is_active = p.id == env.active_profile_id;
                    let open_tabs = if is_active {
                        tabs.tabs().len()
                    } else {
                        env.inactive_profiles
                            .get(&p.id)
                            .map(|r| r.tabs.tabs().len())
                            .unwrap_or(0)
                    };
                    ProfileCardPayload {
                        id: p.id.clone(),
                        name: p.name.clone(),
                        subtitle: p.subtitle.clone(),
                        color_a: p.color_a.clone(),
                        color_b: p.color_b.clone(),
                        is_incognito: p.is_incognito,
                        is_default: p.is_default,
                        is_active,
                        open_tabs,
                    }
                })
                .collect(),
        })
    } else {
        None
    };

    let state = OverlayState {
        is_private: env.is_effective_private(),
        theme: theme_str(theme),
        reduce_motion: acc.reduce_motion,
        reduce_transparency: acc.reduce_transparency,
        context_menu: ui_state.context_menu.clone(),
        suggestions: ui_state.suggestions.clone(),
        shield_panel,
        find_bar,
        permission_prompt: ui_state.permission_queue.front().cloned(),
        profile_wheel,
        profile_transition: ui_state.profile_transition.clone(),
        update_banner: ui_state.update_banner.clone(),
        download_toast: ui_state.download_toast.clone(),
        frame_stats: ui_state.frame_stats(),
    };

    if let Ok(json) = serde_json::to_string(&state) {
        let mut prev = ui_state.last_overlay_json.borrow_mut();
        if *prev != json {
            let _ = overlay_wv.evaluate_script(&format!(
                "window.__lumenApplyOverlay && window.__lumenApplyOverlay({json});"
            ));
            if ui_state.needs_overlay_visible() {
                *prev = json;
            } else {
                prev.clear();
            }
        }
    }
}

fn probe_youtube_logs(
    profile_id: &str,
    tab_id: TabId,
    nav_seq: u64,
    wv: &WebView,
    proxy: &EventLoopProxy<AppEvent>,
) {
    let p = proxy.clone();
    let pid = profile_id.to_string();
    let _ = wv.evaluate_script_with_callback("window.__lumenYtLog || []", move |raw_json| {
        let _ = p.send_event(AppEvent::YoutubeLogProbeResult {
            profile_id: pid.clone(),
            tab_id,
            nav_seq,
            raw_json,
        });
    });
}

fn cancel_pending_permissions_for_tab(
    ui_state: &mut AppUiState,
    profile_id: &str,
    tab_id: TabId,
    platform: &dyn PlatformBackend,
) {
    let mut cancelled_ids = Vec::new();
    ui_state.permission_owners.retain(|&req_id, owner| {
        if owner.0 == profile_id && owner.1 == tab_id {
            cancelled_ids.push(req_id);
            false
        } else {
            true
        }
    });
    if cancelled_ids.is_empty() {
        return;
    }
    ui_state
        .permission_queue
        .retain(|item| !cancelled_ids.contains(&item.req_id));
    for req_id in cancelled_ids {
        platform.resolve_permission(req_id, false);
    }
}

fn exit_fullscreen_and_reset_wheel(
    window: &Window,
    tabs: &TabManager,
    ui_state: &mut AppUiState,
    toolbar_wv: &WebView,
    sidebar_wv: &WebView,
    _platform: &dyn PlatformBackend,
) {
    if ui_state.is_fullscreen {
        ui_state.is_fullscreen = false;
        window.set_fullscreen(None);
        let _ = toolbar_wv.set_visible(true);
        let _ = sidebar_wv.set_visible(true);
    }
    if ui_state.profile_wheel_open {
        ui_state.profile_wheel_open = false;
        set_background_blur(tabs, sidebar_wv, false);
    }
    ui_state.address_bar_focused = false;
    ui_state.suggestions = None;
    ui_state.selected_sug_idx = None;
    ui_state.online_sug_terms.clear();
}

/// Applies a resolved/committed URL to a tab, skipping transient data/blank pages,
/// and clearing any stale omnibox draft when allowed. Returns true if `tab.url` changed.
fn apply_committed_tab_url(tab: &mut Tab, norm_url: &str, allow_clear_draft: bool) -> bool {
    if norm_url.is_empty()
        || norm_url.starts_with("data:")
        || (norm_url == "about:blank" && tab.url != "about:blank")
    {
        return false;
    }
    let changed = tab.url != norm_url;
    if changed {
        tab.url = norm_url.to_string();
        if allow_clear_draft {
            tab.omnibox_draft = None;
        }
    }
    changed
}

fn shared_latest_sug_seq() -> &'static AtomicU64 {
    static SEQ: OnceLock<AtomicU64> = OnceLock::new();
    SEQ.get_or_init(|| AtomicU64::new(0))
}

fn schedule_ui_flush(ui_state: &mut AppUiState, proxy: &EventLoopProxy<AppEvent>) {
    if ui_state.flush_scheduled {
        return;
    }
    ui_state.flush_scheduled = true;
    let p = proxy.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        let _ = p.send_event(AppEvent::FlushUi);
    });
}

fn is_safe_ipc_open_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 4096
        && Url::parse(trimmed).is_ok_and(|u| matches!(u.scheme(), "https" | "http" | "file"))
}

fn start_instance_ipc_listener(proxy: &EventLoopProxy<AppEvent>) {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::io::{BufRead, Read};
    let Ok(listener) = std::net::TcpListener::bind("127.0.0.1:0") else {
        return;
    };
    let Ok(addr) = listener.local_addr() else {
        return;
    };
    let token = format!(
        "{:016x}{:016x}",
        RandomState::new().build_hasher().finish(),
        RandomState::new().build_hasher().finish()
    );
    let root = app_data_root();
    let _ = std::fs::create_dir_all(&root);
    let _ = std::fs::write(
        root.join("instance.lock"),
        format!("{}\n{}\n", addr.port(), token),
    );
    let proxy = proxy.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let reader = std::io::BufReader::new(stream.take(64 * 1024));
            let mut lines = reader.lines();
            let Some(Ok(sent_token)) = lines.next() else {
                continue;
            };
            if !tokens_match(sent_token.trim(), &token) {
                continue;
            }
            let urls: Vec<String> = lines
                .map_while(Result::ok)
                .map(|l| l.trim().to_string())
                .filter(|l| is_safe_ipc_open_url(l))
                .take(16)
                .collect();
            if proxy.send_event(AppEvent::ExternalOpen { urls }).is_err() {
                break;
            }
        }
    });
}

fn build_suggestions(
    query: &str,
    tabs: &TabManager,
    storage: &StorageService,
    engine: SearchEngine,
    online_terms: &[String],
) -> Vec<SuggestionItem> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let q_lower = q.to_ascii_lowercase();
    let mut items = Vec::new();
    let mut seen_targets = std::collections::HashSet::new();

    for tab in tabs.tabs() {
        if tab.id == tabs.active_id() || tab.is_new_tab() {
            continue;
        }
        if tab.title.to_ascii_lowercase().contains(&q_lower)
            || tab.url.to_ascii_lowercase().contains(&q_lower)
        {
            seen_targets.insert(tab.url.clone());
            items.push(SuggestionItem {
                kind: "Tab",
                title: tab.title.clone(),
                subtitle: tab.display_url().0,
                target: tab.url.clone(),
                tab_id: Some(tab.id),
            });
            if items.len() >= 2 {
                break;
            }
        }
    }

    for hist in storage.search_history(q, 4) {
        if items.len() >= 7 {
            break;
        }
        if seen_targets.insert(hist.url.clone()) {
            items.push(SuggestionItem {
                kind: "History",
                title: hist.title,
                subtitle: hist.url.clone(),
                target: hist.url,
                tab_id: None,
            });
        }
    }

    if let Some(resolved) = resolve_omnibox_input(q, engine) {
        let is_search = resolved.contains("?q=");
        items.push(SuggestionItem {
            kind: if is_search { "Search" } else { "Go" },
            title: q.to_string(),
            subtitle: resolved,
            target: q.to_string(),
            tab_id: None,
        });
    }

    for term in online_terms {
        if items.len() >= 9 {
            break;
        }
        if !term.eq_ignore_ascii_case(q) {
            items.push(SuggestionItem {
                kind: "Search",
                title: term.clone(),
                subtitle: engine.search_url(term),
                target: term.clone(),
                tab_id: None,
            });
        }
    }

    items
}

fn set_background_blur(tabs: &TabManager, sidebar_wv: &WebView, blurred: bool) {
    let sidebar_script = if blurred {
        "(function(){var p=document.head||document.documentElement;if(!p)return;var s=document.getElementById('lumen-wheel-blur');if(!s){s=document.createElement('style');s.id='lumen-wheel-blur';p.appendChild(s);}s.textContent='#sidebar .sidebar-inner{filter:blur(10px) brightness(0.84)!important;transition:filter 180ms cubic-bezier(0.22,1,0.36,1)!important;}';})();"
    } else {
        "(function(){var s=document.getElementById('lumen-wheel-blur');if(s)s.remove();})();"
    };
    let page_script = if blurred {
        "(function(){var p=document.head||document.documentElement;if(!p)return;var s=document.getElementById('lumen-wheel-blur');if(!s){s=document.createElement('style');s.id='lumen-wheel-blur';p.appendChild(s);}s.textContent='html{overflow:hidden!important;}body{filter:blur(12px) saturate(1.12) brightness(0.86)!important;transition:filter 180ms cubic-bezier(0.22,1,0.36,1)!important;}';})();"
    } else {
        "(function(){var s=document.getElementById('lumen-wheel-blur');if(s)s.remove();})();"
    };
    let _ = sidebar_wv.evaluate_script(sidebar_script);
    if let Some(wv) = tabs.active_tab().webview.as_ref() {
        let _ = wv.evaluate_script(page_script);
    }
}

fn shared_suggestions_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(build_suggestions_agent)
}

fn fetch_online_suggestions(query: &str) -> Vec<String> {
    let encoded: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
    let req_url = format!("https://duckduckgo.com/ac/?q={encoded}&type=list");
    let agent = shared_suggestions_agent();
    let Ok(mut resp) = agent.get(&req_url).call() else {
        return Vec::new();
    };
    let Ok(body) = resp.body_mut().read_to_string() else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&body) else {
        return Vec::new();
    };
    val.get(1)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .take(4)
                .collect()
        })
        .unwrap_or_default()
}

fn tab_snapshot(tab: &Tab, is_active: bool, adblock: &AdblockService) -> TabSnapshot {
    let (clean_url, is_new_tab) = tab.display_url();
    let host = Url::parse(&clean_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| "New Tab".to_string());
    let stripped = host.strip_prefix("www.").unwrap_or(&host);
    let monogram = stripped
        .chars()
        .next()
        .map(|c| c.to_ascii_uppercase().to_string())
        .unwrap_or_else(|| "L".to_string());

    TabSnapshot {
        id: tab.id,
        title: tab.title.clone(),
        host_label: stripped.to_string(),
        monogram,
        favicon: tab.favicon.clone(),
        is_active,
        is_loading: tab.is_loading,
        is_pinned: tab.is_pinned,
        is_playing_audio: tab.is_playing_audio,
        is_sleeping: tab.is_sleeping,
        is_new_tab,
        blocked_count: tab.blocked_count,
        shield_active: is_new_tab || adblock.is_enabled_for_host(&host),
    }
}

fn persist_session(env: &BrowserEnv, tabs: &TabManager) {
    if env.is_effective_private() || !env.settings.restore_session {
        return;
    }
    let active_id = tabs.active_id();
    let snapshot: Vec<SavedSessionTab> = tabs
        .tabs()
        .iter()
        .map(|t| SavedSessionTab {
            url: t.url.clone(),
            title: t.title.clone(),
            is_pinned: t.is_pinned,
            is_active: t.id == active_id,
        })
        .collect();
    env.storage.save_session(&snapshot);
}

fn resolve_theme(os_theme: Theme, pref: &ThemePreference) -> Theme {
    match pref {
        ThemePreference::Light => Theme::Light,
        ThemePreference::Dark => Theme::Dark,
        ThemePreference::System => os_theme,
    }
}

fn resolve_effective_theme(os_theme: Theme, pref: &ThemePreference, is_private: bool) -> Theme {
    if is_private {
        Theme::Dark
    } else {
        resolve_theme(os_theme, pref)
    }
}

fn resolve_accessibility(
    platform: &dyn PlatformBackend,
    settings: &BrowserSettings,
) -> SystemAccessibility {
    let mut acc = platform.system_accessibility();
    if let Some(m) = settings.reduce_motion {
        acc.reduce_motion = m;
    }
    if let Some(t) = settings.reduce_transparency {
        acc.reduce_transparency = t;
    }
    acc
}

fn render_error_html(url: &str, error: &str) -> String {
    let esc_url = html_escape(url);
    let esc_err = html_escape(error);
    let safe_http_or_https = Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"));
    let retry_btn = if safe_http_or_https {
        format!(r#"<a class="btn" href="{esc_url}">Try Again</a>"#)
    } else {
        String::new()
    };
    let http_fallback = if safe_http_or_https
        && let Some(rest) = url.strip_prefix("https://")
    {
        let http_url = html_escape(&format!("http://{rest}"));
        format!(r#"<a class="btn" href="{http_url}">Open over HTTP</a>"#)
    } else {
        String::new()
    };
    format!(
        r#"<!DOCTYPE html><html lang="en"><head><meta charset="UTF-8"/><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline';"/><title>Can't Reach Page</title><style>
body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:#F5F5F7;color:#1D1D1F;font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif;padding:24px}}
@media(prefers-color-scheme:dark){{body{{background:#1E1E1E;color:#F5F5F7}}.card{{background:#2C2C2E}}}}
.card{{max-width:460px;width:100%;background:#FFF;border-radius:14px;padding:24px;box-shadow:0 4px 20px rgba(0,0,0,.1)}}
h1{{margin:0 0 8px;font-size:18px}}p{{margin:0 0 10px;color:#8E8E93;font-size:13px;word-break:break-word}}.actions{{display:flex;gap:8px;margin-top:16px}}
.btn{{display:inline-block;padding:8px 14px;border-radius:8px;background:#007AFF;color:#FFF;text-decoration:none;font-size:13px;font-weight:500}}
.btn.alt{{background:rgba(128,128,128,.2);color:inherit}}</style></head>
<body><div class="card"><h1>This page can't be reached</h1><p>{esc_url}</p><p>{esc_err}</p><div class="actions">{retry_btn}{http_fallback}</div></div></body></html>"#
    )
}

fn render_crash_html(url: &str, reason: &str) -> String {
    let esc_url = html_escape(url);
    let esc_reason = html_escape(reason);
    format!(
        r#"<!DOCTYPE html><html lang="en"><head><meta charset="UTF-8"/><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline';"/><title>Tab Crashed</title><style>
body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:#F5F5F7;color:#1D1D1F;font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif;padding:24px}}
@media(prefers-color-scheme:dark){{body{{background:#1E1E1E;color:#F5F5F7}}.card{{background:#2C2C2E}}}}
.card{{max-width:460px;width:100%;background:#FFF;border-radius:14px;padding:24px;box-shadow:0 4px 20px rgba(0,0,0,.1)}}
h1{{margin:0 0 8px;font-size:18px}}p{{margin:0 0 10px;color:#8E8E93;font-size:13px;word-break:break-word}}
.btn{{display:inline-block;margin-top:8px;padding:8px 14px;border-radius:8px;background:#007AFF;color:#FFF;text-decoration:none;font-size:13px;font-weight:500}}</style></head>
<body><div class="card"><h1>Aw, this tab stopped working</h1><p>{esc_reason}</p><a class="btn" href="{esc_url}">Reload Tab</a></div></body></html>"#
    )
}

fn html_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn update_window_title(window: &Window, tab: &Tab, profile_label: Option<&str>) {
    let suffix = match profile_label {
        Some(label) if !label.is_empty() => format!("Lumen ({label})"),
        _ => "Lumen".to_string(),
    };
    let title_text = if tab.title.is_empty() {
        suffix
    } else {
        format!("{} — {suffix}", tab.title)
    };
    window.set_title(&title_text);
}

fn theme_str(theme: Theme) -> &'static str {
    match theme {
        Theme::Dark => "dark",
        _ => "light",
    }
}

#[cfg(target_os = "windows")]
fn to_wry_theme(theme: Theme) -> WryTheme {
    match theme {
        Theme::Dark => WryTheme::Dark,
        Theme::Light => WryTheme::Light,
        _ => WryTheme::Auto,
    }
}

fn app_data_root() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Lumen")
}

fn load_app_icon() -> Option<Icon> {
    Icon::from_rgba(LUMEN_ICON_RGBA.to_vec(), 64, 64).ok()
}

fn webview_data_dir() -> PathBuf {
    app_data_root().join("WebView2")
}

fn build_suggestions_agent() -> ureq::Agent {
    let tls_config = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls_config)
        .timeout_connect(Some(Duration::from_millis(1500)))
        .timeout_global(Some(Duration::from_millis(2500)))
        .user_agent("Lumen/0.1")
        .build()
        .into()
}

fn collect_startup_urls() -> Vec<String> {
    let mut out = Vec::new();
    for arg in std::env::args().skip(1) {
        if arg.starts_with('-') {
            continue;
        }
        let lower = arg.to_ascii_lowercase();
        if lower.starts_with("https://")
            || lower.starts_with("http://")
            || lower.starts_with("file://")
        {
            out.push(arg);
        } else {
            let p = PathBuf::from(&arg);
            if p.is_file()
                && let Ok(url) = Url::from_file_path(&p) {
                    out.push(url.to_string());
                }
        }
    }
    out
}

fn adblock_data_dir() -> PathBuf {
    app_data_root().join("adblock")
}

fn refresh_downloads_tabs(tabs: &TabManager) {
    for tab in tabs.tabs() {
        if normalize_internal_url(&tab.url) == INTERNAL_DOWNLOADS_URL
            && let Some(wv) = tab.webview.as_ref()
        {
            let _ = wv.evaluate_script(
                "window.__lumenRefreshDownloads && window.__lumenRefreshDownloads();",
            );
        }
    }
}

fn refresh_bookmarks_tabs(tabs: &TabManager) {
    for tab in tabs.tabs() {
        if normalize_internal_url(&tab.url) == INTERNAL_BOOKMARKS_URL
            && let Some(wv) = tab.webview.as_ref()
        {
            let _ = wv.evaluate_script(
                "window.__lumenRefreshBookmarks && window.__lumenRefreshBookmarks();",
            );
        }
    }
}

fn refresh_extensions_tabs(tabs: &TabManager) {
    for tab in tabs.tabs() {
        if normalize_internal_url(&tab.url) == INTERNAL_EXTENSIONS_URL
            && let Some(wv) = tab.webview.as_ref()
        {
            let _ = wv.evaluate_script(
                "window.__lumenRefreshExtensions && window.__lumenRefreshExtensions();",
            );
        }
    }
}

fn cached_download_cover(
    path: &Path,
    media_kind: &str,
    file_exists: bool,
    is_completed: bool,
    disk_bytes: i64,
) -> Option<String> {
    if matches!(media_kind, "image" | "video") && file_exists {
        return None;
    }
    if !is_completed || !file_exists {
        return file_icon_data_url(path);
    }
    static COVER_CACHE: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    let cache = COVER_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = format!("{media_kind}:{}:{disk_bytes}", path.display());
    if let Ok(g) = cache.lock()
        && let Some(cached) = g.get(&key)
    {
        return cached.clone();
    }
    let computed = if media_kind == "audio" {
        extract_mp3_cover_data_url(path).or_else(|| file_icon_data_url(path))
    } else {
        file_icon_data_url(path)
    };
    if let Ok(mut g) = cache.lock() {
        if g.len() > 200 {
            g.clear();
        }
        g.insert(key, computed.clone());
    }
    computed
}

fn parse_http_range_spec(range_str: &str, total_len: u64) -> Result<(u64, u64), ()> {
    let spec = range_str.strip_prefix("bytes=").ok_or(())?;
    let first_range = spec.split(',').next().unwrap_or("");
    let (start_raw, end_raw) = first_range.split_once('-').ok_or(())?;
    let start_s = start_raw.trim();
    let end_s = end_raw.trim();
    if total_len == 0 {
        return Err(());
    }
    if start_s.is_empty() {
        let suffix = end_s.parse::<u64>().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        let s = total_len.saturating_sub(suffix);
        return Ok((s, total_len - 1));
    }
    let s = start_s.parse::<u64>().map_err(|_| ())?;
    if s >= total_len {
        return Err(());
    }
    let max_end = total_len - 1;
    let e = if end_s.is_empty() {
        (s + 4 * 1024 * 1024 - 1).min(max_end)
    } else {
        let parsed_e = end_s.parse::<u64>().map_err(|_| ())?;
        if parsed_e < s {
            return Err(());
        }
        parsed_e.min(max_end)
    };
    Ok((s, e))
}

fn is_crx_id_segment(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'a'..=b'p' | b'A'..=b'P'))
}

fn extract_edge_extension_id(raw: &str) -> Option<String> {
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

fn extension_launch_url(ext_id: &str) -> Option<String> {
    if !is_crx_id_segment(ext_id) {
        return None;
    }
    let manifest_path = app_data_root()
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

fn download_and_unpack_edge_crx(ext_id: &str, prefer_cws: bool) -> Result<PathBuf, String> {
    let edge_url = format!(
        "https://edge.microsoft.com/extensionwebstorebase/v1/crx?response=redirect&prod=edgecrx&prodchannel=&x=id%3D{ext_id}%26installsource%3Dondemand%26uc"
    );
    let cws_url = format!(
        "https://clients2.google.com/service/update2/crx?response=redirect&prodversion=131.0.0.0&acceptformat=crx2,crx3&x=id%3D{ext_id}%26uc"
    );
    let agent = build_suggestions_agent();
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

    let dest = app_data_root().join("extensions").join(ext_id);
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

fn unpack_crx_zip_to_dir(crx: &[u8], dest_dir: &Path) -> Result<(), String> {
    let zip_start = if crx.starts_with(b"Cr24") && crx.len() >= 12 {
        let ver = u32::from_le_bytes([crx[4], crx[5], crx[6], crx[7]]);
        if ver == 3 {
            let hdr_len = u32::from_le_bytes([crx[8], crx[9], crx[10], crx[11]]) as usize;
            12usize.saturating_add(hdr_len)
        } else {
            crx.windows(4)
                .position(|w| w == b"PK\x03\x04")
                .ok_or_else(|| "Invalid CRX archive".to_string())?
        }
    } else {
        crx.windows(4)
            .position(|w| w == b"PK\x03\x04")
            .ok_or_else(|| "Invalid CRX/ZIP archive".to_string())?
    };

    let zip = crx.get(zip_start..).ok_or_else(|| "Truncated CRX archive".to_string())?;
    let eocd_min = zip.len().saturating_sub(65_557);
    let eocd_pos = zip[eocd_min..]
        .windows(4)
        .rposition(|w| w == b"PK\x05\x06")
        .map(|p| eocd_min + p)
        .ok_or_else(|| "ZIP central directory missing".to_string())?;
    if eocd_pos + 22 > zip.len() {
        return Err("Truncated ZIP EOCD".to_string());
    }
    let cd_size = u32::from_le_bytes([zip[eocd_pos + 12], zip[eocd_pos + 13], zip[eocd_pos + 14], zip[eocd_pos + 15]]) as usize;
    let cd_off = u32::from_le_bytes([zip[eocd_pos + 16], zip[eocd_pos + 17], zip[eocd_pos + 18], zip[eocd_pos + 19]]) as usize;
    let cd_end = cd_off.checked_add(cd_size).filter(|&end| end <= zip.len()).ok_or_else(|| "Invalid ZIP central directory bounds".to_string())?;

    let mut pos = cd_off;
    while pos + 46 <= cd_end {
        if &zip[pos..pos + 4] != b"PK\x01\x02" {
            break;
        }
        let method = u16::from_le_bytes([zip[pos + 10], zip[pos + 11]]);
        let comp_size = u32::from_le_bytes([zip[pos + 20], zip[pos + 21], zip[pos + 22], zip[pos + 23]]) as usize;
        let name_len = u16::from_le_bytes([zip[pos + 28], zip[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([zip[pos + 30], zip[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([zip[pos + 32], zip[pos + 33]]) as usize;
        let local_off = u32::from_le_bytes([zip[pos + 42], zip[pos + 43], zip[pos + 44], zip[pos + 45]]) as usize;
        let name_start = pos + 46;
        let next_pos = name_start + name_len + extra_len + comment_len;
        if next_pos > cd_end {
            return Err("Truncated ZIP entry".to_string());
        }
        let raw_name = std::str::from_utf8(&zip[name_start..name_start + name_len]).unwrap_or("");
        pos = next_pos;

        if raw_name.is_empty() || raw_name.ends_with('/') {
            continue;
        }
        let rel = Path::new(raw_name);
        if rel.is_absolute() || rel.components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::RootDir | std::path::Component::Prefix(_))) {
            continue;
        }
        if local_off + 30 > zip.len() || &zip[local_off..local_off + 4] != b"PK\x03\x04" {
            return Err("Invalid local ZIP header".to_string());
        }
        let l_name_len = u16::from_le_bytes([zip[local_off + 26], zip[local_off + 27]]) as usize;
        let l_extra_len = u16::from_le_bytes([zip[local_off + 28], zip[local_off + 29]]) as usize;
        let data_start = local_off + 30 + l_name_len + l_extra_len;
        let data_end = data_start.checked_add(comp_size).filter(|&e| e <= zip.len()).ok_or_else(|| "Invalid ZIP payload bounds".to_string())?;
        let payload = &zip[data_start..data_end];

        let out_bytes = match method {
            0 => payload.to_vec(),
            8 => {
                let dec = flate2::read::DeflateDecoder::new(payload);
                let mut buf = Vec::new();
                dec.take(32 * 1024 * 1024)
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("Deflate unpack error: {e}"))?;
                buf
            }
            _ => return Err(format!("Unsupported ZIP compression method: {method}")),
        };
        let out_path = dest_dir.join(rel);
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Unpack mkdir error: {e}"))?;
        }
        std::fs::write(&out_path, &out_bytes).map_err(|e| format!("Unpack write error: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_agent_builds_with_native_tls() {
        let _agent = build_suggestions_agent();
    }

    #[test]
    fn private_theme_only_activates_in_private_mode() {
        assert_eq!(
            resolve_effective_theme(Theme::Light, &ThemePreference::Light, true),
            Theme::Dark
        );
        assert_eq!(
            resolve_effective_theme(Theme::Light, &ThemePreference::Light, false),
            Theme::Light
        );
    }

    #[test]
    fn api_origin_and_token_validation_enforced() {
        let evil = Request::builder()
            .method(Method::POST)
            .uri("http://lumen.localhost/api/clear-data")
            .header("origin", "https://evil.example")
            .header("x-lumen-token", internal_session_token())
            .body(Vec::new())
            .expect("req");
        assert!(!is_lumen_request_origin(&evil));

        let spoof_host = Request::builder()
            .method(Method::POST)
            .uri("http://lumen.localhost/api/clear-data")
            .header("origin", "http://lumen.localhost.evil.com")
            .header("x-lumen-token", internal_session_token())
            .body(Vec::new())
            .expect("req");
        assert!(!is_lumen_request_origin(&spoof_host));

        let missing_tok = Request::builder()
            .method(Method::POST)
            .uri("http://lumen.localhost/api/clear-data")
            .header("origin", "lumen://localhost/settings")
            .body(Vec::new())
            .expect("req");
        assert!(is_lumen_request_origin(&missing_tok));
        assert!(!has_valid_api_token(&missing_tok, false));

        let valid = Request::builder()
            .method(Method::POST)
            .uri("http://lumen.localhost/api/clear-data")
            .header("origin", "http://lumen.localhost")
            .header("x-lumen-token", internal_session_token())
            .body(Vec::new())
            .expect("req");
        assert!(is_lumen_request_origin(&valid));
        assert!(has_valid_api_token(&valid, false));
    }

    #[test]
    fn parses_http_range_specs_including_suffix_and_invalid() {
        assert_eq!(parse_http_range_spec("bytes=-500", 1000), Ok((500, 999)));
        assert_eq!(parse_http_range_spec("bytes=-5000", 1000), Ok((0, 999)));
        assert_eq!(parse_http_range_spec("bytes=100-199", 1000), Ok((100, 199)));
        assert_eq!(parse_http_range_spec("bytes=900-", 1000), Ok((900, 999)));
        assert!(parse_http_range_spec("bytes=-0", 1000).is_err());
        assert!(parse_http_range_spec("bytes=1000-1001", 1000).is_err());
        assert!(parse_http_range_spec("bytes=500-100", 1000).is_err());
        assert!(parse_http_range_spec("bytes=0-10", 0).is_err());
    }

    #[test]
    fn token_script_and_constant_time_checks_harden_api() {
        assert!(tokens_match("abc123", "abc123"));
        assert!(!tokens_match("abc123", "abc124"));
        assert!(!tokens_match("abc123", "abc1234"));

        let script = build_token_script("tok");
        assert!(!script.contains("__lumenToken"));
        assert!(!script.contains("startsWith('/')"));
        assert!(script.contains("new URL("));

        let with_port = Request::builder()
            .method(Method::POST)
            .uri("http://lumen.localhost/api/clear-data")
            .header("origin", "http://lumen.localhost:8080")
            .header("x-lumen-token", internal_session_token())
            .body(Vec::new())
            .expect("req");
        assert!(!is_lumen_request_origin(&with_port));
    }

    #[test]
    fn validates_tab_urls_ipc_urls_shield_hosts_and_error_hrefs() {
        assert!(is_safe_tab_url("https://example.com"));
        assert!(is_safe_tab_url("lumen://settings"));
        assert!(!is_safe_tab_url("javascript:alert(1)"));
        assert!(!is_safe_tab_url("data:text/html,<script>alert(1)</script>"));

        assert!(is_safe_ipc_open_url("https://example.com/path"));
        assert!(is_safe_ipc_open_url("file:///C:/test.html"));
        assert!(!is_safe_ipc_open_url("javascript:alert(1)"));
        assert!(!is_safe_ipc_open_url("lumen://settings"));

        assert!(is_valid_shield_host("example.com"));
        assert!(is_valid_shield_host("127.0.0.1"));
        assert!(!is_valid_shield_host("evil.com/path"));
        assert!(!is_valid_shield_host("host with space"));

        let bad_err = render_error_html("javascript:alert(1)", "blocked");
        assert!(!bad_err.contains("href=\"javascript:alert(1)\""));
        let good_err = render_error_html("https://example.com", "timeout");
        assert!(good_err.contains("href=\"https://example.com\""));
    }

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

    #[test]
    fn updates_committed_url_and_manages_omnibox_draft() {
        let mut tab = Tab::new(1, "https://www.instagram.com/direct/inbox/".to_string());
        tab.omnibox_draft = Some("partial query".to_string());

        // Same URL or transient data/blank URLs must not clobber URL or draft.
        assert!(!apply_committed_tab_url(
            &mut tab,
            "https://www.instagram.com/direct/inbox/",
            true
        ));
        assert_eq!(tab.omnibox_draft.as_deref(), Some("partial query"));
        assert!(!apply_committed_tab_url(&mut tab, "data:text/html,err", true));
        assert!(!apply_committed_tab_url(&mut tab, "about:blank", true));
        assert_eq!(tab.url, "https://www.instagram.com/direct/inbox/");
        assert_eq!(tab.omnibox_draft.as_deref(), Some("partial query"));

        // Navigating to a new SPA route updates tab.url while respecting allow_clear_draft.
        assert!(apply_committed_tab_url(
            &mut tab,
            "https://www.instagram.com/direct/t/12345/",
            false
        ));
        assert_eq!(tab.url, "https://www.instagram.com/direct/t/12345/");
        assert_eq!(tab.omnibox_draft.as_deref(), Some("partial query"));

        assert!(apply_committed_tab_url(
            &mut tab,
            "https://www.instagram.com/reels/",
            true
        ));
        assert_eq!(tab.url, "https://www.instagram.com/reels/");
        assert_eq!(tab.omnibox_draft, None);
    }
}
