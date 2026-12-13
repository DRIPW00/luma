#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use flate2::read::ZlibDecoder;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Icon, WindowBuilder};
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS, HWND, RPC_E_CHANGED_MODE};
use windows::Win32::Graphics::Dwm::{
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DwmSetWindowAttribute,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize, IPersistFile,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_EXPAND_SZ,
    REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW,
    RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_LocalAppData, FOLDERID_Programs, FOS_FORCEFILESYSTEM,
    FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem, IShellLinkW, KF_FLAG_DEFAULT,
    SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, SHGetKnownFolderPath, SIGDN_FILESYSPATH,
    ShellExecuteW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW, SW_SHOWNORMAL};
use windows_core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w};
use wry::http::{HeaderValue, Method, Response, header::CONTENT_TYPE};
use wry::{WebContext, WebViewBuilder};

const LUMEN_ZLIB_PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/lumen_payload.zlib"));
const LUMEN_ICO: &[u8] = include_bytes!("../../src/assets/lumen.ico");
const LUMEN_ICON_PNG: &[u8] = include_bytes!("../../src/assets/lumen-icon.png");
const LUMEN_ICON_RGBA: &[u8] = include_bytes!("../../src/assets/lumen-icon-64.rgba");
const SETUP_HTML: &str = include_str!("assets/setup.html");

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

struct ComGuard(bool);

impl ComGuard {
    fn new() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(hr.is_ok() && hr != RPC_E_CHANGED_MODE)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

const UNINSTALL_REG_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Lumen";
const CLIENTS_REG_PATH: &str = r"Software\Clients\StartMenuInternet\Lumen";
const CAPABILITIES_REG_PATH: &str = r"Software\Clients\StartMenuInternet\Lumen\Capabilities";
const PROGID_REG_PATH: &str = r"Software\Classes\LumenHTML";
const REGISTERED_APPS_REG_PATH: &str = r"Software\RegisteredApplications";

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum SetupIpc {
    Ready,
    Close,
    Minimize,
    Drag,
    BrowseFolder {
        #[serde(default)]
        current: String,
    },
    Install {
        install_dir: String,
        search_engine: String,
        set_default_browser: bool,
    },
    Uninstall,
    Launch,
}

#[derive(Debug)]
enum SetupEvent {
    Ipc(SetupIpc),
    Progress {
        pct: u32,
        message: String,
    },
    InstallDone(Result<InstallSummary, String>),
    UninstallDone(Result<(), String>),
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct InstallSummary {
    exe_path: String,
    opened_default_apps: bool,
}

#[derive(Debug, Clone)]
struct InstallOptions {
    install_dir: PathBuf,
    search_engine: Option<String>,
    register_default_browser: bool,
    open_default_apps_ui: bool,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let silent = args.iter().any(|a| a == "--silent" || a == "/S");
    let relaunch = args.iter().any(|a| a == "--relaunch");
    let uninstall = args.iter().any(|a| a == "--uninstall" || a == "/U");
    let cli_dir = arg_value(&args, "--dir=").map(PathBuf::from);
    let cli_engine = arg_value(&args, "--engine=");
    let cli_default_browser = args.iter().any(|a| a == "--default-browser");

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let res = if uninstall {
        run_uninstall()
    } else if silent {
        let dir = cli_dir.unwrap_or_else(resolve_default_or_existing_dir);
        install_lumen(
            &InstallOptions {
                install_dir: dir,
                search_engine: cli_engine,
                register_default_browser: cli_default_browser,
                open_default_apps_ui: false,
            },
            |_, _| {},
        )
        .map(|summary| {
            if relaunch {
                let _ = Command::new(&summary.exe_path).spawn();
            }
        })
    } else {
        run_gui()
    };

    if let Err(err) = res {
        if silent {
            eprintln!("Lumen Setup error: {err}");
        } else {
            show_error(&err);
        }
        unsafe { CoUninitialize() };
        std::process::exit(1);
    }

    unsafe { CoUninitialize() };
}

fn arg_value(args: &[String], prefix: &str) -> Option<String> {
    args.iter()
        .find_map(|a| a.strip_prefix(prefix))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn run_gui() -> Result<(), String> {
    let event_loop = EventLoopBuilder::<SetupEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let mut builder = WindowBuilder::new()
        .with_title("Lumen Setup")
        .with_window_icon(Icon::from_rgba(LUMEN_ICON_RGBA.to_vec(), 64, 64).ok())
        .with_inner_size(LogicalSize::new(860.0, 616.0))
        .with_resizable(false)
        .with_decorations(false);

    builder = builder.with_undecorated_shadow(true);
    let window = builder
        .build(&event_loop)
        .map_err(|e| format!("Failed creating setup window: {e}"))?;

    unsafe {
        let hwnd = HWND(window.hwnd() as *mut _);
        let dark = BOOL::from(true);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            std::mem::size_of_val(&dark) as u32,
        );
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const round).cast(),
            std::mem::size_of_val(&round) as u32,
        );
    }

    let temp_wv_dir = std::env::temp_dir().join("LumenSetupWV2");
    let mut web_context = WebContext::new(Some(temp_wv_dir));

    let ipc_proxy = proxy.clone();
    let webview = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_custom_protocol("lumensetup".into(), |_id, req| {
            let path = req.uri().path();
            if path == "/icon.png" && req.method() == Method::GET {
                Response::builder()
                    .status(200)
                    .header(CONTENT_TYPE, HeaderValue::from_static("image/png"))
                    .body(Cow::Borrowed(LUMEN_ICON_PNG))
                    .expect("valid png")
            } else {
                Response::builder()
                    .status(200)
                    .header(CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"))
                    .body(Cow::Borrowed(SETUP_HTML.as_bytes()))
                    .expect("valid html")
            }
        })
        .with_url("lumensetup://localhost/")
        .with_ipc_handler(move |req| {
            let origin = req.uri().to_string();
            let lower = origin.to_ascii_lowercase();
            if !lower.starts_with("http://lumensetup.localhost/")
                && !lower.starts_with("https://lumensetup.localhost/")
                && !lower.starts_with("lumensetup://")
            {
                return;
            }
            if let Ok(cmd) = serde_json::from_str::<SetupIpc>(req.body()) {
                let _ = ipc_proxy.send_event(SetupEvent::Ipc(cmd));
            }
        })
        .build(&window)
        .map_err(|e| format!("Failed creating WebView2 setup canvas: {e}"))?;

    let mut busy = false;
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if !busy {
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::UserEvent(ev) => match ev {
                SetupEvent::Ipc(cmd) => match cmd {
                    SetupIpc::Ready => {
                        let dir = resolve_default_or_existing_dir();
                        let already = dir.join("lumen.exe").exists();
                        let engine = read_current_search_engine().unwrap_or_else(|| "duck_duck_go".to_string());
                        let state = serde_json::json!({
                            "installDir": dir.to_string_lossy(),
                            "searchEngine": engine,
                            "alreadyInstalled": already,
                        });
                        let _ = webview.evaluate_script(&format!(
                            "window.__setupApplyState && window.__setupApplyState({state});"
                        ));
                    }
                    SetupIpc::Close => {
                        if !busy {
                            *control_flow = ControlFlow::Exit;
                        }
                    }
                    SetupIpc::Minimize => {
                        window.set_minimized(true);
                    }
                    SetupIpc::Drag => {
                        let _ = window.drag_window();
                    }
                    SetupIpc::BrowseFolder { current } => {
                        let hwnd = HWND(window.hwnd() as *mut _);
                        if let Some(chosen) = pick_install_folder(hwnd, &current)
                            && let Ok(json) = serde_json::to_string(&chosen) {
                                let _ = webview.evaluate_script(&format!(
                                    "window.__setupSetFolder && window.__setupSetFolder({json});"
                                ));
                            }
                    }
                    SetupIpc::Install {
                        install_dir,
                        search_engine,
                        set_default_browser,
                    } => {
                        if busy {
                            return;
                        }
                        busy = true;
                        let p = proxy.clone();
                        std::thread::spawn(move || {
                            let _com = ComGuard::new();
                            let opts = InstallOptions {
                                install_dir: PathBuf::from(install_dir.trim()),
                                search_engine: Some(search_engine),
                                register_default_browser: set_default_browser,
                                open_default_apps_ui: set_default_browser,
                            };
                            let res = install_lumen(&opts, |pct, msg| {
                                let _ = p.send_event(SetupEvent::Progress {
                                    pct,
                                    message: msg.to_string(),
                                });
                            });
                            let _ = p.send_event(SetupEvent::InstallDone(res));
                        });
                    }
                    SetupIpc::Uninstall => {
                        if busy {
                            return;
                        }
                        busy = true;
                        let p = proxy.clone();
                        std::thread::spawn(move || {
                            let _com = ComGuard::new();
                            let res = run_uninstall();
                            let _ = p.send_event(SetupEvent::UninstallDone(res));
                        });
                    }
                    SetupIpc::Launch => {
                        let exe = resolve_default_or_existing_dir().join("lumen.exe");
                        if !exe.is_file() {
                            let payload = serde_json::json!({
                                "ok": false,
                                "error": format!("Installed executable not found at {}", exe.display()),
                            });
                            let _ = webview.evaluate_script(&format!(
                                "window.__setupDone && window.__setupDone({payload});"
                            ));
                            return;
                        }
                        match Command::new(&exe).spawn() {
                            Ok(_) => *control_flow = ControlFlow::Exit,
                            Err(e) => {
                                let payload = serde_json::json!({
                                    "ok": false,
                                    "error": format!("Failed to launch Lumen: {e}"),
                                });
                                let _ = webview.evaluate_script(&format!(
                                    "window.__setupDone && window.__setupDone({payload});"
                                ));
                            }
                        }
                    }
                },
                SetupEvent::Progress { pct, message } => {
                    if let Ok(msg_json) = serde_json::to_string(&message) {
                        let _ = webview.evaluate_script(&format!(
                            "window.__setupProgress && window.__setupProgress({pct}, {msg_json});"
                        ));
                    }
                }
                SetupEvent::InstallDone(res) => {
                    busy = false;
                    let payload = match res {
                        Ok(summary) => serde_json::json!({
                            "ok": true,
                            "uninstalled": false,
                            "exePath": summary.exe_path,
                            "openedDefaultApps": summary.opened_default_apps,
                        }),
                        Err(err) => serde_json::json!({
                            "ok": false,
                            "error": err,
                        }),
                    };
                    let _ = webview.evaluate_script(&format!(
                        "window.__setupDone && window.__setupDone({payload});"
                    ));
                }
                SetupEvent::UninstallDone(res) => {
                    busy = false;
                    let payload = match res {
                        Ok(()) => serde_json::json!({
                            "ok": true,
                            "uninstalled": true,
                        }),
                        Err(err) => serde_json::json!({
                            "ok": false,
                            "error": err,
                        }),
                    };
                    let _ = webview.evaluate_script(&format!(
                        "window.__setupDone && window.__setupDone({payload});"
                    ));
                }
            },
            _ => {}
        }
    });
}

fn pick_install_folder(hwnd: HWND, current: &str) -> Option<String> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let _ = dialog.SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);
        let _ = dialog.SetTitle(&HSTRING::from("Choose Lumen Install Folder"));
        if dialog.Show(Some(hwnd)).is_err() {
            return None;
        }
        let item: IShellItem = dialog.GetResult().ok()?;
        let pwstr: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let chosen_raw = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        let chosen = chosen_raw?;
        let p = PathBuf::from(&chosen);
        let tail_lower = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let final_path = if tail_lower == "lumen" || tail_lower == "app" || chosen.eq_ignore_ascii_case(current.trim()) {
            p
        } else {
            p.join("Lumen")
        };
        Some(final_path.to_string_lossy().to_string())
    }
}

fn validate_install_dir(dir: &Path) -> Result<(), String> {
    if dir.as_os_str().is_empty() {
        return Err("Install folder cannot be empty.".to_string());
    }
    if !dir.is_absolute() {
        return Err("Please choose an absolute install folder path.".to_string());
    }
    if dir.parent().is_none() {
        return Err("Cannot install directly to a drive root.".to_string());
    }
    fs::create_dir_all(dir)
        .map_err(|e| format!("Failed to create {}: {e}", dir.display()))?;
    let probe = dir.join(".lumen_write_probe");
    fs::write(&probe, b"ok")
        .map_err(|e| format!("Cannot write to {}: {e}", dir.display()))?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

fn install_lumen<F>(opts: &InstallOptions, mut on_progress: F) -> Result<InstallSummary, String>
where
    F: FnMut(u32, &str),
{
    let install_dir = &opts.install_dir;
    validate_install_dir(install_dir)?;

    on_progress(15, "Stopping any running Lumen instances…");
    kill_running_browser();

    let exe_path = install_dir.join("lumen.exe");
    let ico_path = install_dir.join("lumen.ico");
    let uninst_path = install_dir.join("lumen-uninstall.exe");

    on_progress(45, "Extracting Lumen browser binary…");
    let tmp_exe = install_dir.join("lumen.exe.tmp");
    {
        let mut decoder = ZlibDecoder::new(LUMEN_ZLIB_PAYLOAD);
        let mut out = File::create(&tmp_exe)
            .map_err(|e| format!("Failed to create {}: {e}", tmp_exe.display()))?;
        if let Err(e) = io::copy(&mut decoder, &mut out) {
            drop(out);
            let _ = fs::remove_file(&tmp_exe);
            return Err(format!("Failed to decompress Lumen payload: {e}"));
        }
        if let Err(e) = out.flush() {
            drop(out);
            let _ = fs::remove_file(&tmp_exe);
            return Err(format!("Flush error: {e}"));
        }
    }

    let backup_exe = install_dir.join("lumen.exe.bak");
    let _ = fs::remove_file(&backup_exe);
    let mut had_backup = false;
    if exe_path.exists() {
        let mut last_err = None;
        for _ in 0..30 {
            match fs::rename(&exe_path, &backup_exe) {
                Ok(()) => {
                    last_err = None;
                    had_backup = true;
                    break;
                }
                Err(e) => {
                    last_err = Some(e);
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
        if let Some(e) = last_err {
            let _ = fs::remove_file(&tmp_exe);
            return Err(format!("Cannot replace {}: {e}", exe_path.display()));
        }
    }
    if let Err(e) = fs::rename(&tmp_exe, &exe_path) {
        let _ = fs::remove_file(&tmp_exe);
        if had_backup {
            let _ = fs::rename(&backup_exe, &exe_path);
        }
        return Err(format!("Failed to finalize {}: {e}", exe_path.display()));
    }
    if had_backup {
        let _ = fs::remove_file(&backup_exe);
    }

    fs::write(&ico_path, LUMEN_ICO).map_err(|e| format!("Failed to write icon: {e}"))?;

    if let Ok(self_exe) = std::env::current_exe()
        && self_exe != uninst_path {
            fs::copy(&self_exe, &uninst_path)
                .map_err(|e| format!("Failed to write uninstaller: {e}"))?;
        }

    on_progress(70, "Saving search engine preference & shortcuts…");
    if let Some(ref engine) = opts.search_engine {
        save_search_engine_preference(engine);
    }

    if let Some(desktop) = known_folder(FOLDERID_Desktop) {
        create_shortcut(&desktop.join("Lumen.lnk"), &exe_path, &ico_path)?;
    }
    if let Some(programs) = known_folder(FOLDERID_Programs) {
        create_shortcut(&programs.join("Lumen.lnk"), &exe_path, &ico_path)?;
    }

    register_uninstall_entry(install_dir, &ico_path, &uninst_path, &exe_path)?;

    let mut opened_default_apps = false;
    if opts.register_default_browser {
        on_progress(88, "Registering Lumen as a Windows Web Browser…");
        register_default_browser_capabilities(&exe_path, &ico_path)?;
        if opts.open_default_apps_ui {
            opened_default_apps = open_windows_default_apps();
        }
    }

    on_progress(100, "Complete");
    Ok(InstallSummary {
        exe_path: exe_path.to_string_lossy().to_string(),
        opened_default_apps,
    })
}

fn run_uninstall() -> Result<(), String> {
    kill_running_browser();
    let install_dir = resolve_default_or_existing_dir();
    let exe_path = install_dir.join("lumen.exe");
    if exe_path.exists() {
        fs::remove_file(&exe_path)
            .map_err(|e| format!("Failed to remove {}: {e}", exe_path.display()))?;
    }
    let ico_path = install_dir.join("lumen.ico");
    if ico_path.exists() {
        fs::remove_file(&ico_path)
            .map_err(|e| format!("Failed to remove {}: {e}", ico_path.display()))?;
    }
    let uninst = install_dir.join("lumen-uninstall.exe");
    let mut schedule_self_delete = false;
    if let Ok(self_exe) = std::env::current_exe() {
        if self_exe == uninst {
            schedule_self_delete = true;
        } else if uninst.exists() {
            fs::remove_file(&uninst)
                .map_err(|e| format!("Failed to remove {}: {e}", uninst.display()))?;
        }
    }

    if let Some(desktop) = known_folder(FOLDERID_Desktop) {
        let _ = fs::remove_file(desktop.join("Lumen.lnk"));
    }
    if let Some(programs) = known_folder(FOLDERID_Programs) {
        let _ = fs::remove_file(programs.join("Lumen.lnk"));
    }

    unsafe {
        for sub_str in [UNINSTALL_REG_PATH, CLIENTS_REG_PATH, PROGID_REG_PATH] {
            let sub = to_wide(sub_str);
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()));
        }
        let mut hkey = HKEY::default();
        let reg_apps = to_wide(REGISTERED_APPS_REG_PATH);
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(reg_apps.as_ptr()), None, KEY_WRITE, &mut hkey).0 == 0 {
            let val = to_wide("Lumen");
            let _ = RegDeleteValueW(hkey, PCWSTR(val.as_ptr()));
            let _ = RegCloseKey(hkey);
        }
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }

    if schedule_self_delete {
        let cmd_script = format!(
            "ping 127.0.0.1 -n 3 > nul & del /F /Q \"{}\" & rmdir \"{}\"",
            uninst.display(),
            install_dir.display()
        );
        let _ = Command::new("cmd.exe")
            .args(["/C", &cmd_script])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    } else if install_dir.exists() {
        let _ = fs::remove_dir(&install_dir);
    }
    Ok(())
}

fn register_default_browser_capabilities(exe_path: &Path, ico_path: &Path) -> Result<(), String> {
    let exe_str = exe_path.to_string_lossy().to_string();
    let ico_str = format!("{},0", ico_path.to_string_lossy());
    let open_cmd = format!("\"{exe_str}\" \"%1\"");

    // 1. ProgID for URL & HTML file associations
    let hk_prog = reg_create_key(PROGID_REG_PATH)?;
    set_reg_sz(hk_prog, "", "Lumen HTML Document");
    set_reg_sz(hk_prog, "FriendlyTypeName", "Lumen Web Document");
    set_reg_sz(hk_prog, "URL Protocol", "");
    close_reg_key(hk_prog);
    if let Ok(hk_icon) = reg_create_key(&format!(r"{PROGID_REG_PATH}\DefaultIcon")) {
        set_reg_sz(hk_icon, "", &ico_str);
        close_reg_key(hk_icon);
    }
    if let Ok(hk_app) = reg_create_key(&format!(r"{PROGID_REG_PATH}\Application")) {
        set_reg_sz(hk_app, "ApplicationName", "Lumen Browser");
        set_reg_sz(hk_app, "ApplicationIcon", &ico_str);
        set_reg_sz(hk_app, "ApplicationDescription", "Fast, minimal desktop browser with built-in ad blocking");
        close_reg_key(hk_app);
    }
    let hk_cmd = reg_create_key(&format!(r"{PROGID_REG_PATH}\shell\open\command"))?;
    set_reg_sz(hk_cmd, "", &open_cmd);
    close_reg_key(hk_cmd);

    // 2. StartMenuInternet browser registration & Capabilities
    if let Ok(hk_client) = reg_create_key(CLIENTS_REG_PATH) {
        set_reg_sz(hk_client, "", "Lumen Browser");
        close_reg_key(hk_client);
    }
    if let Ok(hk_cicon) = reg_create_key(&format!(r"{CLIENTS_REG_PATH}\DefaultIcon")) {
        set_reg_sz(hk_cicon, "", &ico_str);
        close_reg_key(hk_cicon);
    }
    if let Ok(hk_ccmd) = reg_create_key(&format!(r"{CLIENTS_REG_PATH}\shell\open\command")) {
        set_reg_sz(hk_ccmd, "", &format!("\"{exe_str}\""));
        close_reg_key(hk_ccmd);
    }
    if let Ok(hk_cap) = reg_create_key(CAPABILITIES_REG_PATH) {
        set_reg_sz(hk_cap, "ApplicationName", "Lumen Browser");
        set_reg_sz(hk_cap, "ApplicationIcon", &ico_str);
        set_reg_sz(hk_cap, "ApplicationDescription", "Fast, minimal desktop browser with built-in ad blocking");
        close_reg_key(hk_cap);
    }
    if let Ok(hk_urls) = reg_create_key(&format!(r"{CAPABILITIES_REG_PATH}\URLAssociations")) {
        set_reg_sz(hk_urls, "http", "LumenHTML");
        set_reg_sz(hk_urls, "https", "LumenHTML");
        close_reg_key(hk_urls);
    }
    if let Ok(hk_files) = reg_create_key(&format!(r"{CAPABILITIES_REG_PATH}\FileAssociations")) {
        set_reg_sz(hk_files, ".htm", "LumenHTML");
        set_reg_sz(hk_files, ".html", "LumenHTML");
        close_reg_key(hk_files);
    }
    if let Ok(hk_start) = reg_create_key(&format!(r"{CAPABILITIES_REG_PATH}\Startmenu")) {
        set_reg_sz(hk_start, "StartMenuInternet", "Lumen");
        close_reg_key(hk_start);
    }
    let hk_regapps = reg_create_key(REGISTERED_APPS_REG_PATH)?;
    set_reg_sz(hk_regapps, "Lumen", CAPABILITIES_REG_PATH);
    close_reg_key(hk_regapps);

    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
    }
    Ok(())
}

fn open_windows_default_apps() -> bool {
    let deep_uri = HSTRING::from("ms-settings:defaultapps?registeredAppUser=Lumen");
    let res = unsafe { ShellExecuteW(None, w!("open"), &deep_uri, None, None, SW_SHOWNORMAL) };
    if (res.0 as isize) > 32 {
        return true;
    }
    let fallback_uri = HSTRING::from("ms-settings:defaultapps");
    let res2 = unsafe { ShellExecuteW(None, w!("open"), &fallback_uri, None, None, SW_SHOWNORMAL) };
    (res2.0 as isize) > 32
}

fn lumen_data_root() -> Option<PathBuf> {
    known_folder(FOLDERID_LocalAppData).map(|d| d.join("Lumen"))
}

fn read_current_search_engine() -> Option<String> {
    let root = lumen_data_root()?;
    let path = root.join("settings.json");
    let raw = fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.get("searchEngine")
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

fn save_search_engine_preference(engine: &str) {
    let normalized = match engine {
        "duck_duck_go" | "google" | "brave" | "bing" => engine,
        _ => "duck_duck_go",
    };
    let Some(root) = lumen_data_root() else {
        return;
    };
    let _ = fs::create_dir_all(&root);
    write_engine_to_settings_file(&root.join("settings.json"), normalized);

    // Also update any active non-default profile's settings.json if present.
    if let Ok(raw) = fs::read_to_string(root.join("profiles.json"))
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
            && let Some(active_id) = val.get("activeId").and_then(|v| v.as_str())
                && active_id != "default" && !active_id.is_empty() {
                    let prof_dir = root.join("profiles").join(active_id);
                    if prof_dir.exists() {
                        write_engine_to_settings_file(&prof_dir.join("settings.json"), normalized);
                    }
                }
}

fn write_engine_to_settings_file(path: &Path, engine: &str) {
    let mut map = fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&s).ok())
        .unwrap_or_default();
    map.insert(
        "searchEngine".to_string(),
        serde_json::Value::String(engine.to_string()),
    );
    if let Ok(pretty) = serde_json::to_string_pretty(&map) {
        let _ = fs::write(path, pretty.as_bytes());
    }
}

fn resolve_default_or_existing_dir() -> PathBuf {
    if let Some(existing) = read_registered_install_location()
        && !existing.as_os_str().is_empty() {
            return existing;
        }
    known_folder(FOLDERID_LocalAppData)
        .unwrap_or_else(std::env::temp_dir)
        .join("Lumen")
        .join("App")
}

fn read_registered_install_location() -> Option<PathBuf> {
    let sub = to_wide(UNINSTALL_REG_PATH);
    let name = to_wide("InstallLocation");
    let mut hkey = HKEY::default();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), None, KEY_READ, &mut hkey).0 != 0 {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut ty = REG_SZ;
        let result = loop {
            let mut bytes = (buf.len() * 2) as u32;
            let status = RegQueryValueExW(
                hkey,
                PCWSTR(name.as_ptr()),
                None,
                Some(&raw mut ty),
                Some(buf.as_mut_ptr().cast()),
                Some(&raw mut bytes),
            );
            if status == ERROR_MORE_DATA && bytes > (buf.len() * 2) as u32 {
                buf.resize((bytes as usize).div_ceil(2) + 1, 0);
                continue;
            }
            if status != ERROR_SUCCESS || bytes < 2 || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
                break None;
            }
            let u16_len = (bytes as usize) / 2;
            let raw = String::from_utf16_lossy(&buf[..u16_len]);
            let trimmed = raw.trim_end_matches('\0').trim();
            break if trimmed.is_empty() {
                None
            } else {
                Some(PathBuf::from(trimmed))
            };
        };
        let _ = RegCloseKey(hkey);
        result
    }
}

fn kill_running_browser() {
    let _ = Command::new("taskkill.exe")
        .args(["/F", "/IM", "lumen.exe"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    std::thread::sleep(std::time::Duration::from_millis(250));
}

fn known_folder(id: windows_core::GUID) -> Option<PathBuf> {
    unsafe {
        let pwstr = SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None).ok()?;
        let text = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        text.map(PathBuf::from)
    }
}

fn create_shortcut(lnk_path: &Path, target: &Path, icon: &Path) -> Result<(), String> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("CoCreateInstance ShellLink: {e}"))?;
        let target_h = HSTRING::from(target.as_os_str());
        let dir_h = HSTRING::from(target.parent().unwrap_or(target).as_os_str());
        let icon_h = HSTRING::from(icon.as_os_str());
        let desc_h = HSTRING::from("Lumen Web Browser");

        link.SetPath(&target_h).map_err(|e| format!("SetPath: {e}"))?;
        link.SetWorkingDirectory(&dir_h)
            .map_err(|e| format!("SetWorkingDirectory: {e}"))?;
        link.SetIconLocation(&icon_h, 0)
            .map_err(|e| format!("SetIconLocation: {e}"))?;
        link.SetDescription(&desc_h)
            .map_err(|e| format!("SetDescription: {e}"))?;

        let file: IPersistFile = link.cast().map_err(|e| format!("IPersistFile: {e}"))?;
        let lnk_h = HSTRING::from(lnk_path.as_os_str());
        file.Save(&lnk_h, true)
            .map_err(|e| format!("IPersistFile::Save: {e}"))?;
    }
    Ok(())
}

fn register_uninstall_entry(
    install_dir: &Path,
    icon_path: &Path,
    uninst_exe: &Path,
    exe_path: &Path,
) -> Result<(), String> {
    let hkey = reg_create_key(UNINSTALL_REG_PATH)?;
    let size_kb = fs::metadata(exe_path)
        .map(|m| (m.len() / 1024) as u32)
        .unwrap_or(6300);
    let uninst_cmd = format!("\"{}\" --uninstall", uninst_exe.display());

    set_reg_sz(hkey, "DisplayName", "Lumen Browser");
    set_reg_sz(hkey, "DisplayVersion", APP_VERSION);
    set_reg_sz(hkey, "Publisher", "Lumen");
    set_reg_sz(hkey, "DisplayIcon", &icon_path.to_string_lossy());
    set_reg_sz(hkey, "InstallLocation", &install_dir.to_string_lossy());
    set_reg_sz(hkey, "UninstallString", &uninst_cmd);
    set_reg_dword(hkey, "EstimatedSize", size_kb);
    set_reg_dword(hkey, "NoModify", 1);
    set_reg_dword(hkey, "NoRepair", 1);

    close_reg_key(hkey);
    Ok(())
}

fn reg_create_key(path: &str) -> Result<HKEY, String> {
    let sub = to_wide(path);
    let mut hkey = HKEY::default();
    let err = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if err.0 != 0 {
        return Err(format!("RegCreateKeyExW({path}) failed: {}", err.0));
    }
    Ok(hkey)
}

fn close_reg_key(hkey: HKEY) {
    unsafe {
        let _ = RegCloseKey(hkey);
    }
}

fn set_reg_sz(hkey: HKEY, name: &str, val: &str) {
    let name_w = if name.is_empty() { None } else { Some(to_wide(name)) };
    let val_w = to_wide(val);
    let bytes: &[u8] =
        unsafe { std::slice::from_raw_parts(val_w.as_ptr().cast(), val_w.len() * 2) };
    let name_ptr = name_w
        .as_ref()
        .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr()));
    unsafe {
        let _ = RegSetValueExW(hkey, name_ptr, None, REG_SZ, Some(bytes));
    }
}

fn set_reg_dword(hkey: HKEY, name: &str, val: u32) {
    let name_w = to_wide(name);
    let bytes = val.to_le_bytes();
    unsafe {
        let _ = RegSetValueExW(hkey, PCWSTR(name_w.as_ptr()), None, REG_DWORD, Some(&bytes));
    }
}

fn show_error(msg: &str) {
    let title = to_wide("Lumen Browser Setup — Error");
    let body = to_wide(msg);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(body.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_install_dir_safety() {
        assert!(validate_install_dir(Path::new("")).is_err());
        assert!(validate_install_dir(Path::new("relative\\Lumen")).is_err());
        assert!(validate_install_dir(Path::new(r"C:\")).is_err());

        let temp_dir = std::env::temp_dir().join(format!("lumen_setup_test_{}", std::process::id()));
        assert!(validate_install_dir(&temp_dir).is_ok());
        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn version_matches_cargo_package() {
        assert_eq!(APP_VERSION, "0.3.5");
    }
}
