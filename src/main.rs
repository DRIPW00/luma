#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

mod adblock;
mod adblock_resources;
mod app;
mod downloads;
mod importer;
mod platform;
mod profiles;
mod storage;
mod tabs;
mod ui_bridge;
mod updater;
mod url_util;
mod youtube;

fn lumen_root_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("Lumen")
}

#[cfg(target_os = "windows")]
struct SingleInstanceGuard(windows::Win32::Foundation::HANDLE);

#[cfg(target_os = "windows")]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(lumen_root_dir().join("instance.lock"));
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(target_os = "windows")]
fn try_forward_to_running_instance() -> Option<SingleInstanceGuard> {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows_core::w;

    let handle = unsafe { CreateMutexW(None, false, w!("Local\\LumenBrowserSingleInstanceV1")) }.ok()?;
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if !already_exists {
        return Some(SingleInstanceGuard(handle));
    }

    // Another normal instance is already running: forward any CLI URLs and focus it.
    let lock_path = lumen_root_dir().join("instance.lock");
    if let Ok(content) = std::fs::read_to_string(&lock_path) {
        let mut lines = content.lines();
        if let (Some(port_str), Some(token)) = (lines.next(), lines.next())
            && let Ok(port) = port_str.trim().parse::<u16>()
            && let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port))
        {
            let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(2)));
            let mut payload = format!("{}\n", token.trim());
            for arg in std::env::args().skip(1) {
                if !arg.starts_with('-') {
                    payload.push_str(&arg);
                    payload.push('\n');
                }
            }
            let _ = stream.write_all(payload.as_bytes());
        }
    }
    unsafe {
        let _ = windows::Win32::Foundation::CloseHandle(handle);
    }
    None
}

fn show_startup_error(msg: &str) {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        use windows_core::{HSTRING, w};
        let body = HSTRING::from(msg);
        unsafe {
            let _ = MessageBoxW(None, &body, w!("Lumen Browser"), MB_OK | MB_ICONERROR);
        }
    }
    #[cfg(not(target_os = "windows"))]
    eprintln!("Lumen fatal error: {msg}");
}

fn main() {
    if updater::consume_pending_update_and_launch(true) {
        return;
    }

    #[cfg(target_os = "windows")]
    let is_private = std::env::args().any(|a| a == "--private");
    #[cfg(target_os = "windows")]
    let _instance_guard = if !is_private {
        match try_forward_to_running_instance() {
            Some(g) => Some(g),
            None => return,
        }
    } else {
        None
    };

    std::panic::set_hook(Box::new(|info| {
        let log_dir = lumen_root_dir();
        let _ = std::fs::create_dir_all(&log_dir);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let bt = std::backtrace::Backtrace::force_capture();
        let msg = format!("[{ts}] [Lumen panic] {info}\n{bt}\n\n");
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_dir.join("last_panic.log"))
        {
            let _ = f.write_all(msg.as_bytes());
        }
        eprintln!("{msg}");
    }));

    if let Err(err) = app::run() {
        let msg = format!("Lumen failed to start: {err}");
        show_startup_error(&msg);
        std::process::exit(1);
    }
}
