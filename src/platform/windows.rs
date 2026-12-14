use super::{
    BrowserShortcut, ExtensionInfo, PageLifecycleCallbacks, PermissionPromptRequest, PlatformBackend,
    PlatformDownloadEvent, SystemAccessibility,
};
use crate::adblock::{AdblockService, NetworkDecision, host_from_url, normalize_host};
use crate::adblock_resources::{encode_base64, parse_base64_data_url};
use crate::downloads::{
    DownloadId, DownloadItem, DownloadStatus, default_download_dir, now_epoch_i64,
};
use crate::storage::StorageService;
use crate::youtube;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tao::platform::windows::WindowExtWindows;
use tao::window::{Theme, Window};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND, COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED, COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED,
    COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED, COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG,
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_KIND_CAMERA,
    COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION, COREWEBVIEW2_PERMISSION_KIND_MICROPHONE,
    COREWEBVIEW2_PERMISSION_STATE_ALLOW, COREWEBVIEW2_PERMISSION_STATE_DENY,
    COREWEBVIEW2_PHYSICAL_KEY_STATUS,
    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED, COREWEBVIEW2_WEB_ERROR_STATUS,
    COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED, COREWEBVIEW2_WEB_RESOURCE_CONTEXT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_CSP_VIOLATION_REPORT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST,
    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL, ICoreWebView2, ICoreWebView2_4,
    ICoreWebView2_8, ICoreWebView2_11, ICoreWebView2_13, ICoreWebView2_15, ICoreWebView2_22,
    ICoreWebView2_3, ICoreWebView2_19, ICoreWebView2BrowserExtension, ICoreWebView2Deferral,
    ICoreWebView2DownloadOperation, ICoreWebView2Environment9,
    ICoreWebView2PermissionRequestedEventArgs, ICoreWebView2Profile7,
    ICoreWebView2Settings4, ICoreWebView2Settings6,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
    BytesReceivedChangedEventHandler, ContainsFullScreenElementChangedEventHandler,
    ContextMenuRequestedEventHandler, CustomItemSelectedEventHandler,
    DownloadStartingEventHandler, FaviconChangedEventHandler, GetFaviconCompletedHandler,
    HistoryChangedEventHandler, IsDocumentPlayingAudioChangedEventHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, PermissionRequestedEventHandler, ProcessFailedEventHandler,
    ProfileAddBrowserExtensionCompletedHandler, ProfileGetBrowserExtensionsCompletedHandler,
    SourceChangedEventHandler, StateChangedEventHandler, TrySuspendCompletedHandler,
    WebResourceRequestedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{ERROR_SUCCESS, HWND};
use windows::Win32::Graphics::Dwm::{
    DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DEVMODEW, DIB_RGB_COLORS, DeleteObject,
    ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetDC, GetDIBits, GetMonitorInfoW, GetObjectW,
    HGDIOBJ, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow, ReleaseDC,
};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
use windows::Win32::System::Com::IStream;
use windows::Win32::System::Memory::{SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_0, VK_1, VK_9, VK_ADD, VK_CONTROL, VK_F, VK_F5, VK_G, VK_H, VK_J, VK_L,
    VK_LEFT, VK_MENU, VK_N, VK_NUMPAD0, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PLUS, VK_P, VK_R,
    VK_RIGHT, VK_SHIFT, VK_SUBTRACT, VK_T, VK_TAB, VK_W,
};
use windows::Win32::UI::Shell::{
    SHCreateMemStream, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES,
    SHGetFileInfoW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, HWND_TOP, ICONINFO, SPI_GETCLIENTAREAANIMATION, SW_SHOWNORMAL,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetWindowPos,
    SystemParametersInfoW,
};
use windows_core::{BOOL, HSTRING, Interface, PWSTR, w};
use wry::{WebView, WebViewExtWindows};

pub struct WindowsBackend {
    downloads: Arc<Mutex<HashMap<DownloadId, ICoreWebView2DownloadOperation>>>,
    next_download_id: Arc<AtomicU64>,
    pending_permissions: Arc<
        Mutex<
            HashMap<
                u64,
                (
                    ICoreWebView2PermissionRequestedEventArgs,
                    ICoreWebView2Deferral,
                ),
            >,
        >,
    >,
    next_perm_id: Arc<AtomicU64>,
}

fn random_download_seed() -> u64 {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut h = RandomState::new().build_hasher();
    h.write_u32(std::process::id());
    // 51-bit positive seed above SQLite row IDs and well within JS MAX_SAFE_INTEGER.
    (h.finish() & ((1u64 << 50) - 1)).saturating_add(1_000_000_000)
}

impl WindowsBackend {
    // WebView2 COM handles in the maps are only ever accessed on the UI thread.
    #[allow(clippy::arc_with_non_send_sync)]
    pub fn new() -> Self {
        Self {
            downloads: Arc::new(Mutex::new(HashMap::new())),
            next_download_id: Arc::new(AtomicU64::new(random_download_seed())),
            pending_permissions: Arc::new(Mutex::new(HashMap::new())),
            next_perm_id: Arc::new(AtomicU64::new(1)),
        }
    }
}

impl PlatformBackend for WindowsBackend {
    fn configure_window(&self, window: &Window, theme: Theme, reduce_transparency: bool) {
        let hwnd = HWND(window.hwnd() as *mut _);
        unsafe {
            let margins = MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            };
            let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

            let corner_pref = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const corner_pref).cast(),
                std::mem::size_of_val(&corner_pref) as u32,
            );
        }

        self.update_window_theme(window, theme, reduce_transparency);
    }

    fn update_window_theme(&self, window: &Window, theme: Theme, reduce_transparency: bool) {
        let hwnd = HWND(window.hwnd() as *mut _);
        let is_dark = BOOL::from(matches!(theme, Theme::Dark));
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const is_dark).cast(),
                std::mem::size_of_val(&is_dark) as u32,
            );

            let backdrop = if reduce_transparency {
                DWMSBT_NONE
            } else {
                DWMSBT_MAINWINDOW
            };
            if DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&raw const backdrop).cast(),
                std::mem::size_of_val(&backdrop) as u32,
            )
            .is_err()
                && !reduce_transparency
            {
                let acrylic = DWMSBT_TRANSIENTWINDOW;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_SYSTEMBACKDROP_TYPE,
                    (&raw const acrylic).cast(),
                    std::mem::size_of_val(&acrylic) as u32,
                );
            }
        }
    }

    fn system_accessibility(&self) -> SystemAccessibility {
        let mut animations_enabled = BOOL::from(true);
        let reduce_motion = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some((&raw mut animations_enabled).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
            .is_ok()
                && !animations_enabled.as_bool()
        };

        let mut transparency_enabled: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                w!("EnableTransparency"),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut transparency_enabled).cast()),
                Some(&raw mut size),
            )
        };
        let reduce_transparency = status == ERROR_SUCCESS && transparency_enabled == 0;

        SystemAccessibility {
            reduce_motion,
            reduce_transparency,
        }
    }

    fn display_refresh_hz(&self, window: &Window) -> u32 {
        unsafe {
            let hwnd = HWND(window.hwnd() as _);
            let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFOEXW {
                monitorInfo: windows::Win32::Graphics::Gdi::MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32,
                    ..Default::default()
                },
                szDevice: [0; 32],
            };
            let mut dm = DEVMODEW {
                dmSize: std::mem::size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            let ok = if !hmon.is_invalid()
                && GetMonitorInfoW(hmon, (&raw mut mi).cast()).as_bool()
            {
                EnumDisplaySettingsW(
                    windows_core::PCWSTR(mi.szDevice.as_ptr()),
                    ENUM_CURRENT_SETTINGS,
                    &raw mut dm,
                )
                .as_bool()
            } else {
                EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &raw mut dm).as_bool()
            };
            if ok && (30..=500).contains(&dm.dmDisplayFrequency) {
                dm.dmDisplayFrequency
            } else {
                60
            }
        }
    }

    fn stop_loading(&self, webview: &WebView) -> Result<(), String> {
        unsafe { webview.webview().Stop() }.map_err(|e| format!("WebView2 Stop failed: {e}"))
    }

    fn bring_to_front(&self, webview: &WebView) {
        unsafe {
            let _ = SetWindowPos(
                webview.hwnd(),
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    fn is_playing_audio(&self, webview: &WebView) -> bool {
        let Ok(wv8) = webview.webview().cast::<ICoreWebView2_8>() else {
            return false;
        };
        let mut playing = BOOL::from(false);
        unsafe { wv8.IsDocumentPlayingAudio(&mut playing).is_ok() && playing.as_bool() }
    }

    fn supports_request_counting(&self) -> bool {
        true
    }

    fn set_zoom(&self, webview: &WebView, factor: f64) {
        let _ = webview.zoom(factor);
    }

    fn print_page(&self, webview: &WebView) {
        let _ = webview.print();
    }

    fn clear_browsing_data(&self, webview: &WebView) {
        let _ = webview.clear_all_browsing_data();
    }

    fn cancel_download(&self, id: DownloadId) {
        if let Ok(guard) = self.downloads.lock()
            && let Some(op) = guard.get(&id) {
                unsafe {
                    let _ = op.Cancel();
                }
            }
    }

    fn resolve_permission(&self, req_id: u64, allow: bool) {
        let entry = self
            .pending_permissions
            .lock()
            .ok()
            .and_then(|mut g| g.remove(&req_id));
        if let Some((args, deferral)) = entry {
            unsafe {
                let state = if allow {
                    COREWEBVIEW2_PERMISSION_STATE_ALLOW
                } else {
                    COREWEBVIEW2_PERMISSION_STATE_DENY
                };
                let _ = args.SetState(state);
                let _ = deferral.Complete();
            }
        }
    }

    fn configure_chrome_webview(&self, webview: &WebView) {
        let core = webview.webview();
        if let Ok(settings) = unsafe { core.Settings() } {
            unsafe {
                let _ = settings.SetIsStatusBarEnabled(false);
                let _ = settings.SetIsBuiltInErrorPageEnabled(false);
                if !cfg!(debug_assertions) {
                    let _ = settings.SetAreDefaultContextMenusEnabled(false);
                }
            }
            if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
                unsafe {
                    let _ = s4.SetIsPasswordAutosaveEnabled(false);
                    let _ = s4.SetIsGeneralAutofillEnabled(false);
                }
            }
            if let Ok(s6) = settings.cast::<ICoreWebView2Settings6>() {
                unsafe {
                    let _ = s6.SetIsSwipeNavigationEnabled(false);
                }
            }
        }
        self.set_low_memory_mode(webview, true);
    }

    fn set_low_memory_mode(&self, webview: &WebView, low: bool) {
        if let Ok(wv19) = webview.webview().cast::<ICoreWebView2_19>() {
            let level = if low {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
            } else {
                COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
            };
            unsafe {
                let _ = wv19.SetMemoryUsageTargetLevel(level);
            }
        }
    }

    fn set_suspended(&self, webview: &WebView, suspended: bool) {
        if let Ok(wv3) = webview.webview().cast::<ICoreWebView2_3>() {
            if suspended {
                let handler = TrySuspendCompletedHandler::create(Box::new(|_hr, _ok| Ok(())));
                unsafe {
                    let _ = wv3.TrySuspend(&handler);
                }
            } else {
                unsafe {
                    let _ = wv3.Resume();
                }
            }
        }
    }

    fn trim_process_memory(&self) {
        unsafe {
            let proc_handle = GetCurrentProcess();
            let _ = SetProcessWorkingSetSizeEx(
                proc_handle,
                usize::MAX,
                usize::MAX,
                SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
            );
        }
    }

    fn list_extensions(
        &self,
        webview: &WebView,
        on_done: Box<dyn FnOnce(Result<Vec<ExtensionInfo>, String>) + Send>,
    ) {
        let Some(profile) = profile7_from_webview(webview) else {
            on_done(Err("WebView2 profile extensions API unavailable".to_string()));
            return;
        };
        let cb = Arc::new(Mutex::new(Some(on_done)));
        let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list| {
            let res = if let Err(e) = hr {
                Err(format!("GetBrowserExtensions failed: {e}"))
            } else if let Some(list) = list {
                let mut count = 0u32;
                let _ = unsafe { list.Count(&mut count) };
                let mut items = Vec::with_capacity(count as usize);
                for i in 0..count {
                    if let Ok(ext) = unsafe { list.GetValueAtIndex(i) } {
                        items.push(read_extension_info(&ext));
                    }
                }
                Ok(items)
            } else {
                Ok(Vec::new())
            };
            if let Ok(mut g) = cb.lock()
                && let Some(f) = g.take()
            {
                f(res);
            }
            Ok(())
        }));
        if let Err(e) = unsafe { profile.GetBrowserExtensions(&handler) } {
            eprintln!("[Lumen Extensions] GetBrowserExtensions error: {e}");
        }
    }

    fn install_extension(
        &self,
        webview: &WebView,
        folder_path: &str,
        on_done: Box<dyn FnOnce(Result<ExtensionInfo, String>) + Send>,
    ) {
        let folder = folder_path.trim().trim_matches('"');
        let p = Path::new(folder);
        if !p.is_dir() || !p.join("manifest.json").is_file() {
            on_done(Err("Folder must be an unpacked Edge/Chrome extension containing manifest.json".to_string()));
            return;
        }
        let Some(profile) = profile7_from_webview(webview) else {
            on_done(Err("WebView2 profile extensions API unavailable".to_string()));
            return;
        };
        let folder_h = HSTRING::from(folder);
        let cb = Arc::new(Mutex::new(Some(on_done)));
        let handler = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |hr, ext| {
            let res = if let Err(e) = hr {
                Err(format!("Failed to load extension: {e}"))
            } else if let Some(ext) = ext {
                Ok(read_extension_info(&ext))
            } else {
                Err("No extension handle returned".to_string())
            };
            if let Ok(mut g) = cb.lock()
                && let Some(f) = g.take()
            {
                f(res);
            }
            Ok(())
        }));
        if let Err(e) = unsafe { profile.AddBrowserExtension(&folder_h, &handler) } {
            eprintln!("[Lumen Extensions] AddBrowserExtension error: {e}");
        }
    }

    fn set_extension_enabled(
        &self,
        webview: &WebView,
        id: &str,
        enabled: bool,
        on_done: Box<dyn FnOnce(Result<(), String>) + Send>,
    ) {
        mutate_extension_by_id(webview, id, ExtensionAction::Enable(enabled), on_done);
    }

    fn remove_extension(
        &self,
        webview: &WebView,
        id: &str,
        on_done: Box<dyn FnOnce(Result<(), String>) + Send>,
    ) {
        mutate_extension_by_id(webview, id, ExtensionAction::Remove, on_done);
    }

    fn install_shortcuts(
        &self,
        webview: &WebView,
        on_shortcut: Box<dyn Fn(BrowserShortcut) + Send + Sync>,
    ) -> Result<(), String> {
        let controller = webview.controller();
        let cb = Arc::new(on_shortcut);
        let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_sender, args| {
            let Some(args) = args else {
                return Ok(());
            };
            unsafe {
                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
                args.KeyEventKind(&mut kind)?;
                if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                    && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
                {
                    return Ok(());
                }

                let mut phys = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
                if args.PhysicalKeyStatus(&mut phys).is_ok() && phys.WasKeyDown.as_bool() {
                    return Ok(());
                }

                let mut vk: u32 = 0;
                args.VirtualKey(&mut vk)?;

                let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                let alt = GetKeyState(VK_MENU.0 as i32) < 0;
                let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;

                let shortcut = if ctrl && !alt && !shift && vk == VK_L.0 as u32 {
                    Some(BrowserShortcut::FocusAddressBar)
                } else if (ctrl && !alt && !shift && vk == VK_R.0 as u32)
                    || (!ctrl && !alt && !shift && vk == VK_F5.0 as u32)
                {
                    Some(BrowserShortcut::Reload)
                } else if ctrl && !alt && !shift && vk == VK_T.0 as u32 {
                    Some(BrowserShortcut::NewTab)
                } else if ctrl && !alt && !shift && vk == VK_W.0 as u32 {
                    Some(BrowserShortcut::CloseTab)
                } else if ctrl && !alt && shift && vk == VK_T.0 as u32 {
                    Some(BrowserShortcut::ReopenClosedTab)
                } else if ctrl && !alt && shift && vk == VK_N.0 as u32 {
                    Some(BrowserShortcut::PrivateWindow)
                } else if ctrl && !alt && shift && vk == VK_G.0 as u32 {
                    Some(BrowserShortcut::ToggleProfileWheel)
                } else if ctrl && !alt && !shift && vk == VK_F.0 as u32 {
                    Some(BrowserShortcut::FindInPage)
                } else if ctrl && !alt && shift && vk == VK_F.0 as u32 {
                    Some(BrowserShortcut::ToggleFrameOverlay)
                } else if ctrl && !alt && (vk == VK_OEM_PLUS.0 as u32 || vk == VK_ADD.0 as u32) {
                    Some(BrowserShortcut::ZoomIn)
                } else if ctrl && !alt && (vk == VK_OEM_MINUS.0 as u32 || vk == VK_SUBTRACT.0 as u32) {
                    Some(BrowserShortcut::ZoomOut)
                } else if ctrl && !alt && !shift && (vk == VK_0.0 as u32 || vk == VK_NUMPAD0.0 as u32) {
                    Some(BrowserShortcut::ZoomReset)
                } else if ctrl && !alt && !shift && vk == VK_P.0 as u32 {
                    Some(BrowserShortcut::Print)
                } else if ctrl && !alt && !shift && vk == VK_OEM_COMMA.0 as u32 {
                    Some(BrowserShortcut::OpenSettings)
                } else if ctrl && !alt && !shift && vk == VK_H.0 as u32 {
                    Some(BrowserShortcut::OpenHistory)
                } else if ctrl && !alt && !shift && vk == VK_J.0 as u32 {
                    Some(BrowserShortcut::OpenDownloads)
                } else if ctrl && !alt && !shift && vk == VK_TAB.0 as u32 {
                    Some(BrowserShortcut::NextTab)
                } else if ctrl && !alt && shift && vk == VK_TAB.0 as u32 {
                    Some(BrowserShortcut::PrevTab)
                } else if ctrl && !alt && !shift && vk >= VK_1.0 as u32 && vk <= VK_9.0 as u32 {
                    Some(BrowserShortcut::SelectTab((vk - VK_1.0 as u32) as usize))
                } else if alt && !ctrl && !shift && vk == VK_LEFT.0 as u32 {
                    Some(BrowserShortcut::Back)
                } else if alt && !ctrl && !shift && vk == VK_RIGHT.0 as u32 {
                    Some(BrowserShortcut::Forward)
                } else {
                    None
                };

                if let Some(sc) = shortcut {
                    args.SetHandled(true)?;
                    cb(sc);
                }
            }
            Ok(())
        }));

        let mut token = 0i64;
        unsafe { controller.add_AcceleratorKeyPressed(&handler, &mut token) }
            .map_err(|e| format!("Failed to attach accelerator key handler: {e}"))?;
        Ok(())
    }

    fn install_page_hooks(
        &self,
        webview: &WebView,
        adblock: Arc<AdblockService>,
        storage: Arc<StorageService>,
        block_popups: Arc<AtomicBool>,
        on_blocked: Box<dyn Fn() + Send + Sync>,
        callbacks: PageLifecycleCallbacks,
    ) -> Result<(), String> {
        let core = webview.webview();
        let env = webview.environment();

        // Register store compatibility at WebView creation so document-start scripts always
        // run on the initial navigation to Edge Add-ons / Chrome Web Store.
        {
            let compat_h = HSTRING::from(EDGE_ADDONS_COMPAT_JS);
            unsafe {
                let _ = core.AddScriptToExecuteOnDocumentCreated(&compat_h, None);
            }
        }

        // 1. Audio state observer
        if let Ok(wv8) = core.cast::<ICoreWebView2_8>() {
            let audio_cb = Arc::new(callbacks.on_audio_changed);
            let wv8_clone = wv8.clone();
            let handler = IsDocumentPlayingAudioChangedEventHandler::create(Box::new(
                move |_sender, _args| {
                    let mut playing = BOOL::from(false);
                    if unsafe { wv8_clone.IsDocumentPlayingAudio(&mut playing) }.is_ok() {
                        audio_cb(playing.as_bool());
                    }
                    Ok(())
                },
            ));
            let mut token = 0i64;
            let _ = unsafe { wv8.add_IsDocumentPlayingAudioChanged(&handler, &mut token) };
        }

        // 2. Favicon observer
        if let Ok(wv15) = core.cast::<ICoreWebView2_15>() {
            let fav_cb = Arc::new(callbacks.on_favicon);
            let wv15_clone = wv15.clone();
            let handler = FaviconChangedEventHandler::create(Box::new(move |_sender, _args| {
                let fav_cb_inner = Arc::clone(&fav_cb);
                let completed = GetFaviconCompletedHandler::create(Box::new(
                    move |hr, stream: Option<IStream>| {
                        if hr.is_err() {
                            fav_cb_inner(None);
                            return Ok(());
                        }
                        if let Some(stream) = stream
                            && let Some(bytes) = read_istream_bytes_exact(&stream, 256 * 1024)
                                && !bytes.is_empty()
                            {
                                let encoded = encode_base64(&bytes);
                                fav_cb_inner(Some(format!("data:image/png;base64,{encoded}")));
                                return Ok(());
                            }
                        fav_cb_inner(None);
                        Ok(())
                    },
                ));
                let _ = unsafe {
                    wv15_clone.GetFavicon(COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG, &completed)
                };
                Ok(())
            }));
            let mut token = 0i64;
            let _ = unsafe { wv15.add_FaviconChanged(&handler, &mut token) };
        }

        // 3. Fullscreen video support
        {
            let fs_cb = Arc::new(callbacks.on_fullscreen_changed);
            let handler = ContainsFullScreenElementChangedEventHandler::create(Box::new(
                move |sender, _args| {
                    if let Some(wv) = sender {
                        let mut fs = BOOL::from(false);
                        if unsafe { wv.ContainsFullScreenElement(&mut fs) }.is_ok() {
                            fs_cb(fs.as_bool());
                        }
                    }
                    Ok(())
                },
            ));
            let mut token = 0i64;
            let _ = unsafe { core.add_ContainsFullScreenElementChanged(&handler, &mut token) };
        }

        // 4. Right-click Context Menu: add "Open link in new tab" when target has a link URI
        let new_tab_cb = Arc::new(callbacks.on_open_in_new_tab);
        if let (Ok(wv11), Ok(env9)) = (
            core.cast::<ICoreWebView2_11>(),
            env.cast::<ICoreWebView2Environment9>(),
        ) {
            let new_tab_ctx = Arc::clone(&new_tab_cb);
            let handler = ContextMenuRequestedEventHandler::create(Box::new(move |_sender, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                unsafe {
                    let target = args.ContextMenuTarget()?;
                    let mut has_link = BOOL::from(false);
                    target.HasLinkUri(&mut has_link)?;
                    if !has_link.as_bool() {
                        return Ok(());
                    }
                    let mut link_pwstr = PWSTR::null();
                    target.LinkUri(&mut link_pwstr)?;
                    let link_uri = take_pwstr(link_pwstr);
                    if link_uri.is_empty() {
                        return Ok(());
                    }

                    if !is_allowed_link_scheme(&link_uri) {
                        return Ok(());
                    }

                    let item = env9.CreateContextMenuItem(
                        w!("Open link in new tab"),
                        None,
                        COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
                    )?;
                    let cb_item = Arc::clone(&new_tab_ctx);
                    let selected_handler =
                        CustomItemSelectedEventHandler::create(Box::new(move |_s, _a| {
                            cb_item(link_uri.clone());
                            Ok(())
                        }));
                    let mut item_token = 0i64;
                    item.add_CustomItemSelected(&selected_handler, &mut item_token)?;

                    let menu_items = args.MenuItems()?;
                    menu_items.InsertValueAtIndex(0, &item)?;
                }
                Ok(())
            }));
            let mut token = 0i64;
            let _ = unsafe { wv11.add_ContextMenuRequested(&handler, &mut token) };
        }

        // 5. NewWindowRequested: popup blocking & opening clicked links as new tabs
        {
            let new_tab_win = Arc::clone(&new_tab_cb);
            let handler = NewWindowRequestedEventHandler::create(Box::new(move |_sender, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                unsafe {
                let mut uri_pwstr = PWSTR::null();
                    args.Uri(&mut uri_pwstr)?;
                    let uri = take_pwstr(uri_pwstr);
                    let mut is_user = BOOL::from(false);
                    args.IsUserInitiated(&mut is_user)?;
                    if !is_user.as_bool() && block_popups.load(Ordering::Relaxed) {
                        let lower_uri = uri.to_ascii_lowercase();
                        let allow_auth_popup = lower_uri.starts_with("https://accounts.google.com/")
                            || lower_uri.starts_with("https://mail.google.com/");
                        if !allow_auth_popup {
                            args.SetHandled(true)?;
                            return Ok(());
                        }
                    }
                    let is_sized_popup = args.WindowFeatures().ok().is_some_and(|wf| {
                        let mut hp = BOOL::from(false);
                        let mut hs = BOOL::from(false);
                        let _ = wf.HasPosition(&mut hp);
                        let _ = wf.HasSize(&mut hs);
                        hp.as_bool() || hs.as_bool()
                    });
                    if is_sized_popup {
                        // Let user-triggered sized popups (OAuth/payments) open natively with window.opener intact.
                        return Ok(());
                    }
                    args.SetHandled(true)?;
                    if !uri.is_empty() && is_allowed_link_scheme(&uri) {
                        new_tab_win(uri);
                    }
                }
                Ok(())
            }));
            let mut token = 0i64;
            let _ = unsafe { core.add_NewWindowRequested(&handler, &mut token) };
        }

        // 6. Downloads with live progress and Cancel
        if let Ok(wv4) = core.cast::<ICoreWebView2_4>() {
            let dl_map = Arc::clone(&self.downloads);
            let dl_seq = Arc::clone(&self.next_download_id);
            let dl_cb = Arc::new(callbacks.on_download_event);
            let handler = DownloadStartingEventHandler::create(Box::new(move |_sender, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                unsafe {
                    let op = args.DownloadOperation()?;
                    let mut canceled = BOOL::from(false);
                    if args.Cancel(&mut canceled).is_ok() && canceled.as_bool() {
                        return Ok(());
                    }
                let mut uri_pwstr = PWSTR::null();
                    op.Uri(&mut uri_pwstr)?;
                    let url = take_pwstr(uri_pwstr);

                    let mut orig_path_pwstr = PWSTR::null();
                    args.ResultFilePath(&mut orig_path_pwstr)?;
                    let orig_path = take_pwstr(orig_path_pwstr);
                    let file_name = PathBuf::from(&orig_path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("download")
                        .to_string();

                    let dest_path = unique_download_path(&file_name);
                    let dest_str = dest_path.to_string_lossy().to_string();
                    let final_path = if args.SetResultFilePath(&HSTRING::from(dest_str.clone())).is_ok() {
                        let _ = args.SetHandled(true);
                        dest_str
                    } else {
                        orig_path
                    };

                    let mut total: i64 = -1;
                    let _ = op.TotalBytesToReceive(&mut total);

                    let id = dl_seq.fetch_add(1, Ordering::Relaxed);
                    if let Ok(mut g) = dl_map.lock() {
                        g.insert(id, op.clone());
                    }

                    dl_cb(PlatformDownloadEvent::Started(DownloadItem {
                        id,
                        filename: file_name,
                        url,
                        path: final_path,
                        received_bytes: 0,
                        total_bytes: total,
                        status: DownloadStatus::InProgress,
                        created_at: now_epoch_i64(),
                    }));

                    let dl_cb_prog = Arc::clone(&dl_cb);
                    let op_prog = op.clone();
                    let prog_handler = BytesReceivedChangedEventHandler::create(Box::new(
                        move |_s, _a| {
                            let mut rec: i64 = 0;
                            let mut tot: i64 = -1;
                            let _ = op_prog.BytesReceived(&mut rec);
                            let _ = op_prog.TotalBytesToReceive(&mut tot);
                            dl_cb_prog(PlatformDownloadEvent::Progress {
                                id,
                                received_bytes: rec,
                                total_bytes: tot,
                            });
                            Ok(())
                        },
                    ));
                    let mut ptok = 0i64;
                    let _ = op.add_BytesReceivedChanged(&prog_handler, &mut ptok);

                    let dl_cb_state = Arc::clone(&dl_cb);
                    let dl_map_done = Arc::clone(&dl_map);
                    let op_state = op.clone();
                    let state_handler =
                        StateChangedEventHandler::create(Box::new(move |_s, _a| {
                            let mut st = COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED;
                            if op_state.State(&mut st).is_ok() {
                                let mapped = if st == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED {
                                    Some(DownloadStatus::Completed)
                                } else if st == COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED {
                                    let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON(0);
                                    let _ = op_state.InterruptReason(&mut reason);
                                    if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED {
                                        Some(DownloadStatus::Cancelled)
                                    } else {
                                        Some(DownloadStatus::Failed)
                                    }
                                } else {
                                    None
                                };
                                if let Some(status) = mapped {
                                    if let Ok(mut g) = dl_map_done.lock() {
                                        g.remove(&id);
                                    }
                                    dl_cb_state(PlatformDownloadEvent::Finished { id, status });
                                }
                            }
                            Ok(())
                        }));
                    let mut stok = 0i64;
                    let _ = op.add_StateChanged(&state_handler, &mut stok);
                }
                Ok(())
            }));
            let mut token = 0i64;
            let _ = unsafe { wv4.add_DownloadStarting(&handler, &mut token) };
        }

        // 7. Permission prompts (Camera, Microphone, Location) with SQLite memory + async deferral
        {
            let perm_cb = Arc::new(callbacks.on_permission_request);
            let perm_map = Arc::clone(&self.pending_permissions);
            let perm_seq = Arc::clone(&self.next_perm_id);
            let storage_perm = Arc::clone(&storage);
            let handler = PermissionRequestedEventHandler::create(Box::new(move |_sender, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                unsafe {
                    let mut kind = COREWEBVIEW2_PERMISSION_KIND(0);
                    args.PermissionKind(&mut kind)?;
                    let Some(kind_str) = map_permission_kind(kind) else {
                        return Ok(());
                    };
                let mut uri_pwstr = PWSTR::null();
                    args.Uri(&mut uri_pwstr)?;
                    let uri = take_pwstr(uri_pwstr);
                    let Some(origin) = web_origin_from_url(&uri) else {
                        args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                        return Ok(());
                    };
                    if let Some(saved) = storage_perm.get_permission(&origin, kind_str) {
                        args.SetState(if saved {
                            COREWEBVIEW2_PERMISSION_STATE_ALLOW
                        } else {
                            COREWEBVIEW2_PERMISSION_STATE_DENY
                        })?;
                        return Ok(());
                    }
                    let deferral = args.GetDeferral()?;
                    let req_id = perm_seq.fetch_add(1, Ordering::Relaxed);
                    if let Ok(mut g) = perm_map.lock() {
                        g.insert(req_id, (args.clone(), deferral));
                    }
                    perm_cb(PermissionPromptRequest {
                        req_id,
                        host: origin,
                        kind: kind_str.to_string(),
                    });
                }
                Ok(())
            }));
            let mut token = 0i64;
            let _ = unsafe { core.add_PermissionRequested(&handler, &mut token) };
        }

        // 8. Navigation tracking, SPA URL/history tracking, Error pages, Process crash recovery, and Adblock/YouTube hooks
        let current_doc_url = Arc::new(RwLock::new(String::new()));
        let frame_scripts = Arc::new(Mutex::new(FrameScriptCache::default()));
        let url_cb = Arc::new(callbacks.on_url_changed);

        {
            let doc_url_src = Arc::clone(&current_doc_url);
            let url_cb_src = Arc::clone(&url_cb);
            let source_handler = SourceChangedEventHandler::create(Box::new(move |sender, args| {
                let Some(wv) = sender else {
                    return Ok(());
                };
                unsafe {
                    let mut is_new_doc = BOOL::from(false);
                    if let Some(args) = args {
                        let _ = args.IsNewDocument(&mut is_new_doc);
                    }
                    let mut uri_pwstr = PWSTR::null();
                    if wv.Source(&mut uri_pwstr).is_ok() {
                        let uri = take_pwstr(uri_pwstr);
                        if let Ok(mut w) = doc_url_src.write() {
                            *w = uri.clone();
                        }
                        let mut can_back = BOOL::from(false);
                        let mut can_fwd = BOOL::from(false);
                        let _ = wv.CanGoBack(&mut can_back);
                        let _ = wv.CanGoForward(&mut can_fwd);
                        url_cb_src(
                            uri,
                            can_back.as_bool(),
                            can_fwd.as_bool(),
                            is_new_doc.as_bool(),
                        );
                    }
                }
                Ok(())
            }));
            let mut token = 0i64;
            let _ = unsafe { core.add_SourceChanged(&source_handler, &mut token) };
        }

        {
            let doc_url_hist = Arc::clone(&current_doc_url);
            let url_cb_hist = Arc::clone(&url_cb);
            let history_handler = HistoryChangedEventHandler::create(Box::new(move |sender, _args| {
                let Some(wv) = sender else {
                    return Ok(());
                };
                unsafe {
                    let mut uri_pwstr = PWSTR::null();
                    if wv.Source(&mut uri_pwstr).is_ok() {
                        let uri = take_pwstr(uri_pwstr);
                        if let Ok(mut w) = doc_url_hist.write() {
                            *w = uri.clone();
                        }
                        let mut can_back = BOOL::from(false);
                        let mut can_fwd = BOOL::from(false);
                        let _ = wv.CanGoBack(&mut can_back);
                        let _ = wv.CanGoForward(&mut can_fwd);
                        url_cb_hist(uri, can_back.as_bool(), can_fwd.as_bool(), false);
                    }
                }
                Ok(())
            }));
            let mut token = 0i64;
            let _ = unsafe { core.add_HistoryChanged(&history_handler, &mut token) };
        }

        {
            let doc_url_lock = Arc::clone(&current_doc_url);
            let adblock_nav = Arc::clone(&adblock);
            let frame_scripts_nav = Arc::clone(&frame_scripts);
            let core_nav = core.clone();
            let nav_handler = NavigationStartingEventHandler::create(Box::new(move |_sender, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let mut canceled = BOOL::from(false);
                if unsafe { args.Cancel(&mut canceled) }.is_ok() && canceled.as_bool() {
                    return Ok(());
                }
                let mut uri_pwstr = PWSTR::null();
                if unsafe { args.Uri(&mut uri_pwstr) }.is_ok() {
                    let uri = take_pwstr(uri_pwstr);
                    if let Ok(mut w) = doc_url_lock.write() {
                        *w = uri.clone();
                    }
                    let host = host_from_url(&uri);
                    refresh_document_start_script(
                        &core_nav,
                        &adblock_nav,
                        &frame_scripts_nav,
                        &uri,
                        &host,
                        true,
                    );
                }
                Ok(())
            }));
            let mut token = 0i64;
            unsafe { core.add_NavigationStarting(&nav_handler, &mut token) }
                .map_err(|e| format!("add_NavigationStarting: {e}"))?;
        }

        {
            let doc_url_lock = Arc::clone(&current_doc_url);
            let err_cb = Arc::new(callbacks.on_navigation_error);
            let adblock_comp = Arc::clone(&adblock);
            let core_comp = core.clone();
            let comp_handler =
                NavigationCompletedEventHandler::create(Box::new(move |_sender, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let mut ok = BOOL::from(true);
                    if unsafe { args.IsSuccess(&mut ok) }.is_ok() && !ok.as_bool() {
                        let mut status = COREWEBVIEW2_WEB_ERROR_STATUS(0);
                        let _ = unsafe { args.WebErrorStatus(&mut status) };
                        if status != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                            let failed_url = doc_url_lock
                                .read()
                                .map(|s| s.clone())
                                .unwrap_or_default();
                            if !failed_url.starts_with("http://lumen.localhost/")
                                && !failed_url.starts_with("lumen://")
                                && !failed_url.is_empty()
                            {
                                err_cb(failed_url, format!("Network error (code {})", status.0));
                            }
                        }
                    } else if ok.as_bool() {
                        let committed_url = doc_url_lock
                            .read()
                            .map(|s| s.clone())
                            .unwrap_or_default();
                        let host = normalize_host(&host_from_url(&committed_url));
                        if youtube::is_youtube_host(&host) && adblock_comp.is_enabled_for_host(&host) {
                            let yt_js = HSTRING::from(youtube::build_youtube_document_start_script());
                            unsafe {
                                let _ = core_comp.ExecuteScript(&yt_js, None);
                            }
                        }
                    }
                    Ok(())
                }));
            let mut token = 0i64;
            let _ = unsafe { core.add_NavigationCompleted(&comp_handler, &mut token) };
        }

        {
            let fail_cb = Arc::new(callbacks.on_process_failed);
            let fail_handler =
                ProcessFailedEventHandler::create(Box::new(move |_sender, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED;
                    if unsafe { args.ProcessFailedKind(&mut kind) }.is_ok() {
                        let label = if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
                            Some("Browser process exited")
                        } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
                            Some("Page renderer crashed")
                        } else {
                            None
                        };
                        if let Some(msg) = label {
                            fail_cb(msg.to_string());
                        }
                    }
                    Ok(())
                }));
            let mut token = 0i64;
            let _ = unsafe { core.add_ProcessFailed(&fail_handler, &mut token) };
        }

        // 9. WebResourceRequested ad blocking + worker filtering
        unsafe {
            if let Ok(wv22) = core.cast::<ICoreWebView2_22>() {
                wv22.AddWebResourceRequestedFilterWithRequestSourceKinds(
                    w!("*"),
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
                )
                .map_err(|e| format!("AddWebResourceRequestedFilterWithRequestSourceKinds: {e}"))?;
            } else {
                core.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)
                    .map_err(|e| format!("AddWebResourceRequestedFilter: {e}"))?;
            }
        }

        let blocked_cb = Arc::new(on_blocked);
        {
            let doc_url_lock = Arc::clone(&current_doc_url);
            let adblock_req = Arc::clone(&adblock);
            let frame_scripts_req = Arc::clone(&frame_scripts);
            let core_req = core.clone();
            let req_handler =
                WebResourceRequestedEventHandler::create(Box::new(move |_sender, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let request = unsafe { args.Request() }?;
                let mut uri_pwstr = PWSTR::null();
                    unsafe { request.Uri(&mut uri_pwstr) }?;
                    let url = take_pwstr(uri_pwstr);

                    let lower = url.to_ascii_lowercase();
                    if lower.starts_with("http://lumen.localhost/")
                        || lower.starts_with("https://lumen.localhost/")
                        || lower.starts_with("lumen://")
                        || lower.starts_with("about:")
                        || lower.starts_with("data:")
                        || lower.starts_with("blob:")
                    {
                        return Ok(());
                    }

                    let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
                    let _ = unsafe { args.ResourceContext(&mut ctx) };
                    let mut req_type = map_resource_context(ctx);

                    let mut method_pwstr = PWSTR::null();
                    let method = if unsafe { request.Method(&mut method_pwstr) }.is_ok() {
                        take_pwstr(method_pwstr)
                    } else {
                        "GET".to_string()
                    };

                    let referer = unsafe { request.Headers() }.ok().and_then(|headers| {
                        let req_host = normalize_host(&host_from_url(&url));
                        if matches!(
                            req_host.as_str(),
                            "microsoftedge.microsoft.com"
                                | "edge.microsoft.com"
                                | "chromewebstore.google.com"
                        ) {
                            for hdr_name in [w!("Sec-CH-UA"), w!("Sec-CH-UA-Full-Version-List")] {
                                let mut ch = PWSTR::null();
                                if unsafe { headers.GetHeader(hdr_name, &mut ch) }.is_ok() {
                                    let val = take_pwstr(ch);
                                    if val.contains("Microsoft Edge WebView2") {
                                        let fixed = val.replace("Microsoft Edge WebView2", "Microsoft Edge");
                                        let fh = HSTRING::from(fixed);
                                        unsafe {
                                            let _ = headers.SetHeader(hdr_name, &fh);
                                        }
                                    }
                                }
                            }
                            let mut ua_h = PWSTR::null();
                            if unsafe { headers.GetHeader(w!("User-Agent"), &mut ua_h) }.is_ok() {
                                let ua_val = take_pwstr(ua_h);
                                if ua_val.contains("WebView2") {
                                    let cleaned = ua_val.replace(" WebView2", "").replace("WebView2", "");
                                    let uh = HSTRING::from(cleaned);
                                    unsafe {
                                        let _ = headers.SetHeader(w!("User-Agent"), &uh);
                                    }
                                }
                            }
                        }
                        let mut val = PWSTR::null();
                        unsafe { headers.GetHeader(w!("Referer"), &mut val) }
                            .ok()
                            .map(|()| take_pwstr(val))
                    });
                    let main_url = doc_url_lock
                        .read()
                        .map(|s| s.clone())
                        .unwrap_or_default();
                    let is_top_level_doc = ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT
                        && (main_url.is_empty() || main_url == url || referer.as_deref().is_none_or(str::is_empty));
                    if is_top_level_doc {
                        req_type = "main_frame";
                    }
                    let source_url = referer
                        .filter(|r| !r.is_empty())
                        .unwrap_or_else(|| {
                            if main_url.is_empty() {
                                url.clone()
                            } else {
                                main_url.clone()
                            }
                        });
                    let page_host = if main_url.is_empty() {
                        host_from_url(&source_url)
                    } else {
                        host_from_url(&main_url)
                    };

                    if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
                        refresh_document_start_script(
                            &core_req,
                            &adblock_req,
                            &frame_scripts_req,
                            &url,
                            &page_host,
                            false,
                        );
                    }

                    match adblock_req.check_network(
                        &url,
                        &source_url,
                        req_type,
                        &method,
                        &page_host,
                    ) {
                        NetworkDecision::Allow => {}
                        NetworkDecision::Block => {
                            let response = unsafe {
                                env.CreateWebResourceResponse(
                                    None,
                                    403,
                                    w!("Blocked by Lumen"),
                                    w!("Content-Length: 0\r\nAccess-Control-Allow-Origin: *"),
                                )
                            }?;
                            unsafe { args.SetResponse(&response) }?;
                            blocked_cb();
                        }
                        NetworkDecision::Redirect { data_url } => {
                            if let Some((mime, bytes)) = parse_base64_data_url(&data_url) {
                                let clean_mime = mime.replace(['\r', '\n'], "");
                                let stream = if bytes.is_empty() {
                                    None
                                } else {
                                    unsafe { SHCreateMemStream(Some(&bytes)) }
                                };
                                let headers = HSTRING::from(format!(
                                    "Content-Type: {clean_mime}\r\nAccess-Control-Allow-Origin: *"
                                ));
                                let response = unsafe {
                                    env.CreateWebResourceResponse(
                                        stream.as_ref(),
                                        200,
                                        w!("OK"),
                                        &headers,
                                    )
                                }?;
                                unsafe { args.SetResponse(&response) }?;
                                blocked_cb();
                            } else {
                                let response = unsafe {
                                    env.CreateWebResourceResponse(
                                        None,
                                        403,
                                        w!("Blocked by Lumen"),
                                        w!("Content-Length: 0\r\nAccess-Control-Allow-Origin: *"),
                                    )
                                }?;
                                unsafe { args.SetResponse(&response) }?;
                                blocked_cb();
                            }
                        }
                    }

                    Ok(())
                }));

            let mut token = 0i64;
            unsafe { core.add_WebResourceRequested(&req_handler, &mut token) }
                .map_err(|e| format!("add_WebResourceRequested: {e}"))?;
        }

        Ok(())
    }
}

pub(super) fn open_path_in_shell(path: &Path) {
    let path_h = HSTRING::from(path.to_string_lossy().as_ref());
    unsafe {
        let _ = ShellExecuteW(None, w!("open"), &path_h, None, None, SW_SHOWNORMAL);
    }
}

pub(super) fn extract_shell_icon_bmp_data_url(path: &Path) -> Option<String> {
    let path_h = HSTRING::from(path.to_string_lossy().as_ref());
    let flags = if path.exists() {
        SHGFI_ICON | SHGFI_LARGEICON
    } else {
        SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES
    };
    let mut sfi = SHFILEINFOW::default();
    let res = unsafe {
        SHGetFileInfoW(
            &path_h,
            FILE_ATTRIBUTE_NORMAL,
            Some(&mut sfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    if res == 0 || sfi.hIcon.is_invalid() {
        return None;
    }

    let mut ii = ICONINFO::default();
    let got_info = unsafe { GetIconInfo(sfi.hIcon, &mut ii) }.is_ok();
    unsafe {
        let _ = DestroyIcon(sfi.hIcon);
    }
    if !got_info {
        return None;
    }

    let result = if !ii.hbmColor.is_invalid() {
        let mut bm = BITMAP::default();
        let got_obj = unsafe {
            GetObjectW(
                HGDIOBJ(ii.hbmColor.0),
                std::mem::size_of::<BITMAP>() as i32,
                Some((&raw mut bm).cast()),
            )
        };
        if got_obj > 0 && bm.bmWidth > 0 && bm.bmHeight > 0 && bm.bmWidth <= 128 && bm.bmHeight <= 128
        {
            let w = bm.bmWidth;
            let h = bm.bmHeight;
            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let pixel_bytes_len = (w as usize) * (h as usize) * 4;
            let mut pixels = vec![0u8; pixel_bytes_len];
            let hdc = unsafe { GetDC(None) };
            let lines = unsafe {
                GetDIBits(
                    hdc,
                    ii.hbmColor,
                    0,
                    h as u32,
                    Some(pixels.as_mut_ptr().cast()),
                    &mut bi,
                    DIB_RGB_COLORS,
                )
            };
            unsafe {
                let _ = ReleaseDC(None, hdc);
            }
            if lines > 0 {
                // Flip top-down pixels to standard bottom-up DIB for universal BMP image/bmp decoding
                let row_stride = (w as usize) * 4;
                let total_size = 54 + pixel_bytes_len;
                let mut bmp = Vec::with_capacity(total_size);
                bmp.extend_from_slice(b"BM");
                bmp.extend_from_slice(&(total_size as u32).to_le_bytes());
                bmp.extend_from_slice(&0u32.to_le_bytes());
                bmp.extend_from_slice(&54u32.to_le_bytes());
                bmp.extend_from_slice(&40u32.to_le_bytes());
                bmp.extend_from_slice(&w.to_le_bytes());
                bmp.extend_from_slice(&h.to_le_bytes());
                bmp.extend_from_slice(&1u16.to_le_bytes());
                bmp.extend_from_slice(&32u16.to_le_bytes());
                bmp.extend_from_slice(&0u32.to_le_bytes());
                bmp.extend_from_slice(&(pixel_bytes_len as u32).to_le_bytes());
                bmp.extend_from_slice(&[0u8; 16]);
                for row in (0..h as usize).rev() {
                    let start = row * row_stride;
                    bmp.extend_from_slice(&pixels[start..start + row_stride]);
                }
                let b64 = encode_base64(&bmp);
                Some(format!("data:image/bmp;base64,{b64}"))
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    unsafe {
        if !ii.hbmColor.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
        }
        if !ii.hbmMask.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
        }
    }
    result
}

fn map_permission_kind(kind: COREWEBVIEW2_PERMISSION_KIND) -> Option<&'static str> {
    if kind == COREWEBVIEW2_PERMISSION_KIND_CAMERA {
        Some("camera")
    } else if kind == COREWEBVIEW2_PERMISSION_KIND_MICROPHONE {
        Some("microphone")
    } else if kind == COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION {
        Some("location")
    } else {
        None
    }
}

fn unique_download_path(file_name: &str) -> PathBuf {
    let dir = default_download_dir();
    let _ = std::fs::create_dir_all(&dir);
    let safe_name = crate::downloads::sanitize_download_filename(file_name);
    let candidate = dir.join(&safe_name);
    if !candidate.exists() {
        return candidate;
    }
    let stem = candidate
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("download")
        .to_string();
    let ext = candidate
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    for i in 1..1000 {
        let next = dir.join(format!("{stem} ({i}){ext}"));
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{stem}_{}{ext}", now_epoch_i64()))
}

fn web_origin_from_url(raw: &str) -> Option<String> {
    let parsed = url::Url::parse(raw).ok()?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    Some(match parsed.port() {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    })
}

fn is_allowed_link_scheme(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("chrome-extension://")
        || lower.starts_with("extension://")
        || lower == "about:blank"
}

#[derive(Default)]
struct FrameScriptCache {
    registered_id: Option<String>,
    latest_seq: u64,
    host_scripts: HashMap<String, String>,
    order: Vec<String>,
}

fn refresh_document_start_script(
    core: &ICoreWebView2,
    adblock: &AdblockService,
    cache: &Arc<Mutex<FrameScriptCache>>,
    frame_url: &str,
    page_host: &str,
    reset_frames: bool,
) {
    let frame_host = normalize_host(&host_from_url(frame_url));
    if frame_host.is_empty() {
        return;
    }

    let mut script_for_frame = String::new();
    if let Some((_, base_script)) = adblock.cosmetic_for_url(frame_url, page_host) {
        script_for_frame.push_str(&base_script);
    }
    if youtube::is_youtube_host(&frame_host) && adblock.is_enabled_for_host(page_host) {
        if !script_for_frame.is_empty() {
            script_for_frame.push('\n');
        }
        script_for_frame.push_str(&youtube::build_youtube_document_start_script());
    }

    let (combined, seq) = {
        let Ok(mut guard) = cache.lock() else {
            return;
        };
        if !reset_frames && guard.host_scripts.contains_key(&frame_host) {
            return;
        }
        if !reset_frames && script_for_frame.is_empty() && guard.registered_id.is_none() {
            return;
        }
        if reset_frames {
            guard.host_scripts.clear();
            guard.order.clear();
        }
        if !script_for_frame.is_empty() {
            if !guard.host_scripts.contains_key(&frame_host) {
                if guard.order.len() >= 8 {
                    let oldest = guard.order.remove(0);
                    guard.host_scripts.remove(&oldest);
                }
                guard.order.push(frame_host.clone());
            }
            guard.host_scripts.insert(frame_host, script_for_frame);
        }

        guard.latest_seq = guard.latest_seq.wrapping_add(1);
        let seq = guard.latest_seq;
        if let Some(old_id) = guard.registered_id.take() {
            let old_h = HSTRING::from(old_id);
            unsafe {
                let _ = core.RemoveScriptToExecuteOnDocumentCreated(&old_h);
            }
        }

        if guard.host_scripts.is_empty() {
            return;
        }

        let mut js = String::from("(function(){\nvar h=(location.hostname||'').toLowerCase().replace(/^www\\./,'');\nvar m={\n");
        for (host, body) in &guard.host_scripts {
            if let Ok(key_json) = serde_json::to_string(host) {
                js.push_str(&format!("{key_json}:function(){{\n{body}\n}},\n"));
            }
        }
        js.push_str("};\nvar fn=m[h];\nif(fn){try{fn();}catch(_){}}\n})();");
        (js, seq)
    };

    let cache_for_cb = Arc::clone(cache);
    let core_cb = core.clone();
    let completed = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
        move |hr, id| {
            if hr.is_ok() {
                let id_str = id.to_string();
                if !id_str.is_empty() {
                    let stale = if let Ok(mut guard) = cache_for_cb.lock() {
                        if seq < guard.latest_seq {
                            true
                        } else {
                            if let Some(prev) = guard.registered_id.replace(id_str.clone()) {
                                let prev_h = HSTRING::from(prev);
                                unsafe {
                                    let _ = core_cb.RemoveScriptToExecuteOnDocumentCreated(&prev_h);
                                }
                            }
                            false
                        }
                    } else {
                        true
                    };
                    if stale {
                        let stale_h = HSTRING::from(id_str);
                        unsafe {
                            let _ = core_cb.RemoveScriptToExecuteOnDocumentCreated(&stale_h);
                        }
                    }
                }
            }
            Ok(())
        },
    ));
    let js_h = HSTRING::from(combined);
    unsafe {
        let _ = core.AddScriptToExecuteOnDocumentCreated(&js_h, &completed);
    }
}

fn map_resource_context(ctx: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> &'static str {
    if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
        "sub_frame"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET {
        "stylesheet"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT {
        "script"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE {
        "image"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA {
        "media"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT {
        "font"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST {
        "xmlhttprequest"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH {
        "fetch"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING {
        "ping"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET {
        "websocket"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_CSP_VIOLATION_REPORT {
        "csp_report"
    } else {
        "other"
    }
}

fn read_istream_bytes_exact(stream: &IStream, max_bytes: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let mut read = 0u32;
        let hr = unsafe { stream.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut read)) };
        if hr.is_err() || read == 0 {
            break;
        }
        if out.len() + (read as usize) > max_bytes {
            return None;
        }
        out.extend_from_slice(&buf[..read as usize]);
    }
    Some(out)
}

fn profile7_from_webview(webview: &WebView) -> Option<ICoreWebView2Profile7> {
    let wv13 = webview.webview().cast::<ICoreWebView2_13>().ok()?;
    let profile = unsafe { wv13.Profile() }.ok()?;
    profile.cast::<ICoreWebView2Profile7>().ok()
}

fn read_extension_info(ext: &ICoreWebView2BrowserExtension) -> ExtensionInfo {
    let mut id_pwstr = PWSTR::null();
    let _ = unsafe { ext.Id(&mut id_pwstr) };
    let id = take_pwstr(id_pwstr);

    let mut name_pwstr = PWSTR::null();
    let _ = unsafe { ext.Name(&mut name_pwstr) };
    let name = take_pwstr(name_pwstr);

    let mut enabled_b = BOOL::from(true);
    let _ = unsafe { ext.IsEnabled(&mut enabled_b) };

    ExtensionInfo {
        id,
        name,
        enabled: enabled_b.as_bool(),
    }
}

const EDGE_ADDONS_COMPAT_JS: &str = r#"(function(){
  try {
    var host = (location.hostname || '').toLowerCase();
    if (host !== 'microsoftedge.microsoft.com' && host !== 'chromewebstore.google.com') return;

    var rawUa = navigator.userAgent || '';
    var edgMatch = rawUa.match(/(?:Edg|Chrome)\/([\d.]+)/);
    var fullVer = (edgMatch && edgMatch[1]) ? edgMatch[1] : '131.0.0.0';
    var major = fullVer.split('.')[0] || '131';
    if (rawUa.indexOf('WebView2') !== -1 || rawUa.indexOf('Edg/') === -1) {
      var cleanUa = rawUa.replace(/\s*WebView2\b/g, '');
      if (cleanUa.indexOf('Edg/') === -1) cleanUa += ' Edg/' + fullVer;
      try {
        Object.defineProperty(navigator, 'userAgent', { configurable: true, get: function(){ return cleanUa; } });
      } catch(_) {}
    }

    var origUad = navigator.userAgentData;
    var mapBrand = function(b) {
      if (!b) return b;
      return b.brand === 'Microsoft Edge WebView2' ? { brand: 'Microsoft Edge', version: b.version || major } : b;
    };
    var fixedBrands = (origUad && Array.isArray(origUad.brands) && origUad.brands.length)
      ? origUad.brands.map(mapBrand)
      : [
          { brand: 'Microsoft Edge', version: major },
          { brand: 'Chromium', version: major },
          { brand: 'Not_A Brand', version: '24' }
        ];
    if (!fixedBrands.some(function(b){ return b && b.brand === 'Microsoft Edge'; })) {
      fixedBrands.unshift({ brand: 'Microsoft Edge', version: major });
    }
    var fullList = [
      { brand: 'Microsoft Edge', version: fullVer },
      { brand: 'Chromium', version: fullVer },
      { brand: 'Not_A Brand', version: '24.0.0.0' }
    ];
    var proxyUad = {
      brands: fixedBrands,
      mobile: false,
      platform: (origUad && origUad.platform) ? origUad.platform : 'Windows',
      getHighEntropyValues: function(hints) {
        if (origUad && typeof origUad.getHighEntropyValues === 'function') {
          return origUad.getHighEntropyValues(hints).then(function(vals) {
            var out = Object.assign({}, vals || {});
            out.brands = fixedBrands;
            out.fullVersionList = (Array.isArray(out.fullVersionList) && out.fullVersionList.length)
              ? out.fullVersionList.map(mapBrand)
              : fullList;
            if (!out.uaFullVersion) out.uaFullVersion = fullVer;
            if (!out.platform) out.platform = 'Windows';
            if (!out.platformVersion) out.platformVersion = '15.0.0';
            if (!out.architecture) out.architecture = 'x86';
            if (!out.bitness) out.bitness = '64';
            return out;
          }).catch(function() {
            return { brands: fixedBrands, mobile: false, platform: 'Windows', platformVersion: '15.0.0', architecture: 'x86', bitness: '64', model: '', uaFullVersion: fullVer, fullVersionList: fullList };
          });
        }
        return Promise.resolve({
          brands: fixedBrands, mobile: false, platform: 'Windows', platformVersion: '15.0.0',
          architecture: 'x86', bitness: '64', model: '', uaFullVersion: fullVer, fullVersionList: fullList
        });
      },
      toJSON: function() { return { brands: fixedBrands, mobile: false, platform: 'Windows' }; }
    };
    try {
      Object.defineProperty(navigator, 'userAgentData', { configurable: true, get: function(){ return proxyUad; } });
    } catch(_) {}

    if (!window.chrome) window.chrome = {};
    if (!window.chrome.webstorePrivate) {
      window.chrome.webstorePrivate = {
        getBrowserLogin: function(cb){ if (cb) cb(''); },
        getStoreLogin: function(cb){ if (cb) cb(''); },
        getIsLauncherEnabled: function(cb){ if (cb) cb(false); },
        isInIncognitoMode: function(cb){ if (cb) cb(false); },
        beginInstallWithManifest3: function(details, cb){ if (cb) cb('success'); },
        completeInstall: function(id, cb){ if (cb) cb(); },
        getExtensionStatus: function(id, manifest, cb){ if (cb) cb('installable'); }
      };
    }
    if (!window.chrome.edgeMarketingPagePrivate) {
      window.chrome.edgeMarketingPagePrivate = {
        getFeatureFlags: function(cb){ if (cb) cb({}); }
      };
    }

    var currentExtId = function() {
      var m = (location.pathname || '').match(/\/([a-p]{32})(?:\/|$)/i);
      return m ? m[1].toLowerCase() : null;
    };
    var triggerLumenInstall = function(extId) {
      if (!extId) return;
      location.href = 'lumen://localhost/extensions?install=' + encodeURIComponent(location.href);
    };

    var enhanceStoreUi = function() {
      var extId = currentExtId();
      var pill = document.getElementById('lumen-store-install-pill');
      if (!extId) {
        if (pill) pill.remove();
        return;
      }
      var btns = document.querySelectorAll('button, [role="button"]');
      for (var i = 0; i < btns.length; i++) {
        var b = btns[i];
        if (!b || b.id === 'lumen-store-install-pill') continue;
        var txt = (b.innerText || b.textContent || '').trim().toLowerCase();
        if (txt === 'get' || txt === 'add extension' || txt === 'add to chrome' || txt === 'add to edge') {
          if (b.disabled) b.disabled = false;
          b.removeAttribute('disabled');
          b.setAttribute('aria-disabled', 'false');
          b.style.pointerEvents = 'auto';
          b.style.opacity = '1';
          b.style.cursor = 'pointer';
          if (txt === 'get' && !b.dataset.lumenLabeled) {
            b.dataset.lumenLabeled = '1';
            b.title = 'Install extension directly in Lumen';
          }
        }
      }
      if (!pill && document.body) {
        pill = document.createElement('button');
        pill.id = 'lumen-store-install-pill';
        pill.type = 'button';
        pill.textContent = 'Install in Lumen';
        pill.style.cssText = 'position:fixed;right:20px;bottom:20px;z-index:2147483647;padding:10px 16px;border:none;border-radius:999px;background:#0a84ff;color:#fff;font:600 13px/1 system-ui,-apple-system,Segoe UI,sans-serif;box-shadow:0 8px 24px rgba(0,0,0,0.32);cursor:pointer;';
        pill.addEventListener('click', function(e) {
          e.preventDefault();
          e.stopPropagation();
          triggerLumenInstall(currentExtId());
        });
        document.body.appendChild(pill);
      }
    };

    var handleStoreTrigger = function(e) {
      var extId = currentExtId();
      if (!extId) return;
      var btn = e.target && e.target.closest && e.target.closest('button, [role="button"]');
      if (!btn || btn.id === 'lumen-store-install-pill') return;
      var txt = (btn.innerText || btn.textContent || '').trim().toLowerCase();
      if (txt === 'get' || txt === 'add extension' || txt === 'add to chrome' || txt === 'add to edge') {
        e.preventDefault();
        e.stopPropagation();
        triggerLumenInstall(extId);
      }
    };
    document.addEventListener('pointerdown', handleStoreTrigger, true);
    document.addEventListener('click', handleStoreTrigger, true);

    var obsTimer = 0;
    var scheduleEnhance = function() {
      if (obsTimer) return;
      obsTimer = setTimeout(function() {
        obsTimer = 0;
        enhanceStoreUi();
      }, 120);
    };
    if (document.readyState === 'loading') {
      document.addEventListener('DOMContentLoaded', function() {
        enhanceStoreUi();
        if (document.body && typeof MutationObserver === 'function') {
          new MutationObserver(scheduleEnhance).observe(document.body, { childList: true, subtree: true });
        }
      });
    } else {
      enhanceStoreUi();
      if (document.body && typeof MutationObserver === 'function') {
        new MutationObserver(scheduleEnhance).observe(document.body, { childList: true, subtree: true });
      }
    }
  } catch(_) {}
})();"#;

enum ExtensionAction {
    Enable(bool),
    Remove,
}

fn mutate_extension_by_id(
    webview: &WebView,
    target_id: &str,
    action: ExtensionAction,
    on_done: Box<dyn FnOnce(Result<(), String>) + Send>,
) {
    let Some(profile) = profile7_from_webview(webview) else {
        on_done(Err("WebView2 profile extensions API unavailable".to_string()));
        return;
    };
    let target = target_id.trim().to_string();
    let cb = Arc::new(Mutex::new(Some(on_done)));
    let list_handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |hr, list| {
        if let Err(e) = hr {
            if let Ok(mut g) = cb.lock()
                && let Some(f) = g.take()
            {
                f(Err(format!("GetBrowserExtensions failed: {e}")));
            }
            return Ok(());
        }
        let Some(list) = list else {
            if let Ok(mut g) = cb.lock()
                && let Some(f) = g.take()
            {
                f(Err("Extension not found".to_string()));
            }
            return Ok(());
        };
        let mut count = 0u32;
        let _ = unsafe { list.Count(&mut count) };
        let mut matched: Option<ICoreWebView2BrowserExtension> = None;
        for i in 0..count {
            if let Ok(ext) = unsafe { list.GetValueAtIndex(i) } {
                let info = read_extension_info(&ext);
                if info.id == target {
                    matched = Some(ext);
                    break;
                }
            }
        }
        let Some(ext) = matched else {
            if let Ok(mut g) = cb.lock()
                && let Some(f) = g.take()
            {
                f(Err("Extension not found".to_string()));
            }
            return Ok(());
        };
        let cb_inner = Arc::clone(&cb);
        match action {
            ExtensionAction::Enable(en) => {
                let h = BrowserExtensionEnableCompletedHandler::create(Box::new(move |err| {
                    if let Ok(mut g) = cb_inner.lock()
                        && let Some(f) = g.take()
                    {
                        f(err.map_err(|e| format!("Enable failed: {e}")));
                    }
                    Ok(())
                }));
                let _ = unsafe { ext.Enable(en, &h) };
            }
            ExtensionAction::Remove => {
                let h = BrowserExtensionRemoveCompletedHandler::create(Box::new(move |err| {
                    if let Ok(mut g) = cb_inner.lock()
                        && let Some(f) = g.take()
                    {
                        f(err.map_err(|e| format!("Remove failed: {e}")));
                    }
                    Ok(())
                }));
                let _ = unsafe { ext.Remove(&h) };
            }
        }
        Ok(())
    }));
    if let Err(e) = unsafe { profile.GetBrowserExtensions(&list_handler) } {
        eprintln!("[Lumen Extensions] mutate GetBrowserExtensions error: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_strict_http_https_permission_origins_only() {
        assert_eq!(
            web_origin_from_url("https://Meet.Example:8443/room?a=1"),
            Some("https://meet.example:8443".to_string())
        );
        assert_eq!(
            web_origin_from_url("http://localhost/test"),
            Some("http://localhost".to_string())
        );
        assert_eq!(web_origin_from_url("file:///C:/secret.html"), None);
        assert_eq!(web_origin_from_url("javascript:alert(1)"), None);
        assert_eq!(web_origin_from_url("lumen://settings"), None);
        assert_eq!(web_origin_from_url("data:text/html,hi"), None);
    }
}
