//! Cross-platform Richard Burns Rally game window detection.
//!
//! Used by both the native Wayland layer-shell overlay (complementing `zwlr_foreign_toplevel_manager_v1`
//! and Zoolander IPC) and the `eframe` secondary viewport fallback (Windows / X11 / GNOME Wayland).

use std::time::{Duration, Instant};

const PROBE_INTERVAL: Duration = Duration::from_millis(400);

/// Returns `true` if the window metadata identifies the Richard Burns Rally game window
/// (excluding RSF Launcher and unrelated windows such as StagePulse or workspace folders).
pub fn is_rbr_game_window(app_id: &str, title: &str) -> bool {
    let app = app_id.to_ascii_lowercase();
    let ttl = title.to_ascii_lowercase();
    app.contains("richardburnsrally")
        || app.contains("rbr_sse")
        || ttl.contains("richard burns rally")
}

/// Throttled fallback probe for detecting whether RBR is currently open when native
/// compositor window events aren't available.
#[derive(Debug, Default)]
pub struct RbrWindowProbe {
    last_polled: Option<Instant>,
    last_result: bool,
}

impl RbrWindowProbe {
    pub fn is_present(&mut self, now: Instant) -> bool {
        let stale = self
            .last_polled
            .is_none_or(|t| now.saturating_duration_since(t) >= PROBE_INTERVAL);
        if stale {
            self.last_result = probe_now();
            self.last_polled = Some(now);
        }
        self.last_result
    }
}

pub fn probe_now() -> bool {
    #[cfg(target_os = "windows")]
    {
        detect_rbr_window_windows()
    }
    #[cfg(target_os = "linux")]
    {
        detect_rbr_process_linux()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        true
    }
}

#[cfg(target_os = "linux")]
fn detect_rbr_process_linux() -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let fname = entry.file_name();
        if !fname
            .to_str()
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        if raw.is_empty() {
            continue;
        }
        let lower = String::from_utf8_lossy(&raw).to_ascii_lowercase();
        if lower.contains("richardburnsrally") || lower.contains("rbr_sse") {
            return true;
        }
    }
    false
}

#[cfg(target_os = "windows")]
fn detect_rbr_window_windows() -> bool {
    use core::ffi::c_void;

    type Hwnd = *mut c_void;
    type Handle = *mut c_void;
    type Bool = i32;
    type Lparam = isize;
    type Dword = u32;

    const PROCESS_QUERY_LIMITED_INFORMATION: Dword = 0x1000;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(
            lp_enum_func: unsafe extern "system" fn(Hwnd, Lparam) -> Bool,
            l_param: Lparam,
        ) -> Bool;
        fn IsWindowVisible(h_wnd: Hwnd) -> Bool;
        fn GetWindowTextW(h_wnd: Hwnd, lp_string: *mut u16, n_max_count: i32) -> i32;
        fn GetWindowThreadProcessId(h_wnd: Hwnd, lpdw_process_id: *mut Dword) -> Dword;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(
            dw_desired_access: Dword,
            b_inherit_handle: Bool,
            dw_process_id: Dword,
        ) -> Handle;
        fn QueryFullProcessImageNameW(
            h_process: Handle,
            dw_flags: Dword,
            lp_exe_name: *mut u16,
            lpdw_size: *mut Dword,
        ) -> Bool;
        fn CloseHandle(h_object: Handle) -> Bool;
    }

    unsafe extern "system" fn enum_proc(hwnd: Hwnd, lparam: Lparam) -> Bool {
        if unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1;
        }

        let mut pid: Dword = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        let mut exe_name: Option<String> = None;
        if pid != 0 {
            let proc_handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if !proc_handle.is_null() {
                let mut buf = [0u16; 512];
                let mut len = buf.len() as Dword;
                if unsafe { QueryFullProcessImageNameW(proc_handle, 0, buf.as_mut_ptr(), &mut len) }
                    != 0
                {
                    exe_name = Some(String::from_utf16_lossy(&buf[..len as usize]));
                }
                unsafe { CloseHandle(proc_handle) };
            }
        }

        let matched = if let Some(exe) = exe_name {
            is_rbr_game_window(&exe, "")
        } else {
            let mut title_buf = [0u16; 256];
            let n = unsafe { GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32) };
            if n > 0 {
                let title = String::from_utf16_lossy(&title_buf[..n as usize]);
                is_rbr_game_window("", &title)
            } else {
                false
            }
        };

        if matched {
            let found = unsafe { &mut *(lparam as *mut bool) };
            *found = true;
            return 0;
        }
        1
    }

    let mut found = false;
    unsafe {
        EnumWindows(enum_proc, (&raw mut found) as Lparam);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_rbr_game_windows_and_rejects_launcher_and_tools() {
        assert!(is_rbr_game_window(
            "richardburnsrally_sse.exe",
            "Richard Burns Rally - DirectX9"
        ));
        assert!(is_rbr_game_window(
            "steam_app_default",
            "Richard Burns Rally - DirectX9"
        ));
        assert!(is_rbr_game_window(
            "C:\\Games\\RBR\\RichardBurnsRally_SSE.exe",
            ""
        ));

        assert!(!is_rbr_game_window("rsf_launcher.exe", "RSF Launcher"));
        assert!(!is_rbr_game_window("steam_app_default", "RSF Launcher"));
        assert!(!is_rbr_game_window("stagepulse", "StagePulse"));
        assert!(!is_rbr_game_window("antigravity", "RBR HUD Blink and Hide"));
    }
}
