//! Cross-platform RBR and ReRBR game window detection.
//!
//! Used by both the native Wayland layer-shell overlay (complementing `zwlr_foreign_toplevel_manager_v1`
//! and Zoolander IPC) and the `eframe` secondary viewport fallback (Windows / X11 / GNOME Wayland).

use std::time::{Duration, Instant};

const PROBE_INTERVAL: Duration = Duration::from_millis(400);

fn app_basename(app_id: &str) -> &str {
    app_id.rsplit(['/', '\\']).next().unwrap_or(app_id).trim()
}

fn is_wrapper_or_empty(base_lower: &str) -> bool {
    base_lower.is_empty()
        || base_lower.starts_with("steam_app_")
        || base_lower == "steam"
        || base_lower == "wine"
        || base_lower.starts_with("wine-")
        || base_lower.starts_with("wine64")
        || base_lower.starts_with("proton")
        || base_lower == "gamescope"
        || base_lower == "explorer.exe"
        || base_lower == "lutris"
        || base_lower == "heroic"
}

fn is_classic_rbr_binary(base_lower: &str) -> bool {
    (base_lower.contains("richardburnsrally") || base_lower.contains("rbr_sse"))
        && !base_lower.contains("launcher")
}

fn is_rerbr_binary(base_lower: &str) -> bool {
    matches!(
        base_lower,
        "rerbr"
            | "rerbr.exe"
            | "rerbr.appimage"
            | "viewer"
            | "viewer.exe"
            | "rbr_render"
            | "rbr_render.exe"
    )
}

fn is_rerbr_game_title(ttl_lower: &str) -> bool {
    // ReRBR's launcher and viewer share the Wayland app ID (`rerbr`). Only the launcher
    // appends a version to the title (`ReRBR 0.1.0-alpha.9`); the driving window uses `ReRBR`.
    ttl_lower.trim() == "rerbr"
}

fn is_classic_rbr_title(ttl_lower: &str) -> bool {
    let ttl = ttl_lower.trim();
    if ttl == "richard burns rally" {
        return true;
    }
    if let Some(rest) = ttl.strip_prefix("richard burns rally") {
        let is_delim = rest.starts_with([' ', '-', '(', ':']);
        let looks_like_browser_or_tool = rest.contains("zen browser")
            || rest.contains("firefox")
            || rest.contains("chrome")
            || rest.contains("chromium")
            || rest.contains("microsoft edge")
            || rest.contains("brave")
            || rest.contains("vivaldi")
            || rest.contains("opera")
            || rest.contains("librewolf")
            || rest.contains("youtube")
            || rest.contains("github")
            || rest.contains("google search")
            || rest.contains("antigravity")
            || rest.contains("visual studio");
        return is_delim && !looks_like_browser_or_tool;
    }
    false
}

/// Returns `true` if the window metadata identifies a Richard Burns Rally or ReRBR game window
/// (excluding RSF Launcher, ReRBR Launcher, browsers, editors, and unrelated tools).
pub fn is_rbr_game_window(app_id: &str, title: &str) -> bool {
    let base = app_basename(app_id).to_ascii_lowercase();
    let ttl = title.to_ascii_lowercase();
    if is_classic_rbr_binary(&base) {
        return true;
    }
    if (is_rerbr_binary(&base) || is_wrapper_or_empty(&base)) && is_rerbr_game_title(&ttl) {
        return true;
    }
    is_wrapper_or_empty(&base) && is_classic_rbr_title(&ttl)
}

/// Returns `true` if the window metadata identifies the RSF Launcher or ReRBR Launcher window
/// (used for low-priority monitor placement fallback, never treated as an active game window).
pub fn is_rbr_launcher_window(app_id: &str, title: &str) -> bool {
    let base = app_basename(app_id).to_ascii_lowercase();
    let ttl = title.trim().to_ascii_lowercase();
    let is_rsf = base.contains("rsf_launcher")
        || (is_wrapper_or_empty(&base) && ttl.starts_with("rsf launcher"));
    let is_rerbr = matches!(base.as_str(), "rerbr" | "rerbr.exe" | "rerbr.appimage")
        && ttl.starts_with("rerbr ");
    is_rsf || is_rerbr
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

#[cfg(any(target_os = "linux", test))]
fn is_rbr_process_cmdline(raw: &[u8]) -> bool {
    if raw.is_empty() {
        return false;
    }
    let mut parts = raw
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).to_ascii_lowercase());
    let Some(argv0) = parts.next() else {
        return false;
    };
    let base = app_basename(&argv0);
    if is_classic_rbr_binary(base) {
        return true;
    }
    // ReRBR launches `viewer ... --live <path>/rbr-standalone ...`.
    // Avoid matching the launcher, headless tools, or unrelated viewers.
    if matches!(
        base,
        "viewer" | "viewer.exe" | "rbr_render" | "rbr_render.exe"
    ) {
        return parts.any(|arg| arg == "--live")
            && parts.next().is_some_and(|path| {
                matches!(app_basename(&path), "rbr-standalone" | "rbr_standalone")
            });
    }
    false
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
        if is_rbr_process_cmdline(&raw) {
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

        let mut title_buf = [0u16; 256];
        let n = unsafe { GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32) };
        let title = if n > 0 {
            String::from_utf16_lossy(&title_buf[..n as usize]).into_owned()
        } else {
            String::new()
        };

        let matched = is_rbr_game_window(exe_name.as_deref().unwrap_or(""), &title);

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
    fn rerbr_viewer_is_distinct_from_launcher_and_tools() {
        assert!(is_rbr_game_window("rerbr", "ReRBR"));
        assert!(is_rbr_game_window(r"C:\Games\ReRBR\viewer.exe", "ReRBR"));
        assert!(is_rbr_game_window("", "ReRBR"));
        assert!(!is_rbr_game_window("rerbr", "ReRBR 0.1.0-alpha.9"));
        assert!(!is_rbr_game_window(
            r"C:\Games\ReRBR\rerbr.exe",
            "ReRBR 0.1.0-alpha.9"
        ));
        assert!(!is_rbr_game_window("rerbr", ""));
        assert!(!is_rbr_game_window("viewer.exe", "Photo Viewer"));
        assert!(!is_rbr_game_window("editor", "ReRBR"));

        assert!(is_rbr_launcher_window("rerbr", "ReRBR 0.1.0-alpha.9"));
        assert!(!is_rbr_launcher_window("rerbr", "ReRBR"));
        assert!(!is_rbr_launcher_window(
            "zen",
            "JodusNodus/rerbr: Richard Burns Rally — Zen Browser"
        ));

        assert!(is_rbr_process_cmdline(
            b"/games/viewer\0--stage\0track-11_O\0--live\0/games/rbr-standalone\0--live\0"
        ));
        assert!(is_rbr_process_cmdline(
            b"/tmp/.mount_rerbr/usr/bin/viewer\0--car\0IMPREZA03\0--live\0/tmp/.mount_rerbr/usr/bin/rbr-standalone\0"
        ));
        assert!(!is_rbr_process_cmdline(b"/games/rerbr\0"));
        assert!(!is_rbr_process_cmdline(b"viewer\0--live\0other\0"));
        assert!(!is_rbr_process_cmdline(b"rbr-standalone\0--live\0"));
    }

    #[test]
    fn matches_rbr_game_windows_and_rejects_launchers_browsers_and_tools() {
        // Classic RBR / RSF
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

        // Launchers & unrelated apps/browsers
        assert!(!is_rbr_game_window("rsf_launcher.exe", "RSF Launcher"));
        assert!(!is_rbr_game_window(
            "C:\\Games\\RichardBurnsRally\\RSF_Launcher.exe",
            "RSF Launcher"
        ));
        assert!(!is_rbr_game_window("steam_app_default", "RSF Launcher"));
        assert!(!is_rbr_game_window("stagepulse", "StagePulse"));
        assert!(!is_rbr_game_window("antigravity", "RBR HUD Blink and Hide"));
        assert!(!is_rbr_game_window(
            "zen",
            "Richard Burns Rally - YouTube — Zen Browser"
        ));
        assert!(!is_rbr_game_window(
            "",
            "Richard Burns Rally - YouTube — Zen Browser"
        ));

        // Launcher helper
        assert!(is_rbr_launcher_window("rsf_launcher.exe", "RSF Launcher"));
        assert!(!is_rbr_launcher_window(
            "zen",
            "Richard Burns Rally — Zen Browser"
        ));
    }

    #[test]
    fn linux_cmdline_probe_distinguishes_game_from_launcher_and_tools() {
        assert!(is_rbr_process_cmdline(
            b"Z:\\Games\\RBR\\RichardBurnsRally_SSE.exe\0"
        ));
        assert!(!is_rbr_process_cmdline(
            b"Z:\\Games\\RBR\\RSF_Launcher.exe\0"
        ));
        assert!(!is_rbr_process_cmdline(
            b"cat\0/home/detoi/RichardBurnsRally/notes.txt\0"
        ));
    }
}
