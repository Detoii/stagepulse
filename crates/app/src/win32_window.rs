//! Windows-specific window chrome (DWM dark mode, Win11 rounded corners, themed 1 px border)
//! and on-demand parent console attachment for CLI subcommands.

use core::ffi::c_void;
use egui::Color32;

type Bool = i32;
type Dword = u32;
type Hresult = i32;
type Hwnd = *mut c_void;

const ATTACH_PARENT_PROCESS: Dword = u32::MAX;

// Desktop Window Manager attributes (dwmapi.h)
const DWMWA_USE_IMMERSIVE_DARK_MODE: Dword = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: Dword = 33;
const DWMWA_BORDER_COLOR: Dword = 34;

// DWM_WINDOW_CORNER_PREFERENCE::DWMWCP_ROUND
const DWMWCP_ROUND: Dword = 2;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn AttachConsole(dw_process_id: Dword) -> Bool;
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: Hwnd,
        dw_attribute: Dword,
        pv_attribute: *const c_void,
        cb_attribute: Dword,
    ) -> Hresult;
}

/// Converts an `egui::Color32` into a Win32 `COLORREF` (`0x00BBGGRR`).
#[inline]
pub const fn to_colorref(c: Color32) -> Dword {
    (c.r() as Dword) | ((c.g() as Dword) << 8) | ((c.b() as Dword) << 16)
}

/// Returns `true` if the command-line arguments invoke a headless CLI diagnostic/HIL mode
/// (or explicitly request console attachment via `--console`).
pub fn cli_args_want_console(args: &[String]) -> bool {
    args.iter().skip(1).any(|a| {
        matches!(
            a.as_str(),
            "--self-check"
                | "--hil-characterize"
                | "--hil-fifo-probe"
                | "--hil-fifo-stability"
                | "--hil-replay"
                | "--console"
                | "-h"
                | "--help"
        )
    })
}

/// Attaches to the parent console (e.g., PowerShell / CMD / Windows Terminal) when invoked
/// from a terminal in CLI mode, without ever allocating a new console window for GUI launches.
pub fn attach_parent_console_if_needed(args: &[String]) {
    if cli_args_want_console(args) {
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// Configures Windows 10/11 DWM attributes for StagePulse's client-side decorated main window:
/// - Immersive dark mode (dark system menus and fallback chrome)
/// - Native Windows 11 rounded corners + drop shadow (`DWMWCP_ROUND`)
/// - Themed 1 px outer window border matching the StagePulse palette
///
/// Returns `true` when Windows 11 DWM rounded corners and custom border color both succeeded
/// (meaning DWM draws the rounded outer border natively and egui should not paint a square
/// border over it). Returns `false` on Windows 10 where egui should paint a 1 px fallback border.
pub fn configure_dwm_chrome(hwnd: isize, border_color: Color32) -> bool {
    let hwnd = hwnd as Hwnd;
    if hwnd.is_null() {
        return false;
    }

    let dark: Bool = 1;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            core::mem::size_of::<Bool>() as Dword,
        );
    }

    let corner_pref: Dword = DWMWCP_ROUND;
    let corners_ok = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner_pref).cast(),
            core::mem::size_of::<Dword>() as Dword,
        )
    } >= 0;

    let border_ok = set_dwm_border_color(hwnd as isize, border_color);
    corners_ok && border_ok
}

/// Updates the Windows 11 DWM 1 px outer border color (e.g., on window focus change).
pub fn set_dwm_border_color(hwnd: isize, border_color: Color32) -> bool {
    let hwnd = hwnd as Hwnd;
    if hwnd.is_null() {
        return false;
    }
    let colorref: Dword = to_colorref(border_color);
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&raw const colorref).cast(),
            core::mem::size_of::<Dword>() as Dword,
        ) >= 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colorref_packs_rgb_in_win32_bgr_order() {
        assert_eq!(
            to_colorref(Color32::from_rgb(0x12, 0x34, 0x56)),
            0x0056_3412
        );
        assert_eq!(to_colorref(Color32::from_rgb(35, 45, 64)), 0x0040_2D23);
        assert_eq!(to_colorref(Color32::from_rgb(56, 72, 100)), 0x0064_4838);
    }

    #[test]
    fn cli_console_detection_ignores_gui_launch_and_catches_cli_flags() {
        assert!(!cli_args_want_console(&["stagepulse.exe".into()]));
        assert!(cli_args_want_console(&[
            "stagepulse.exe".into(),
            "--self-check".into()
        ]));
        assert!(cli_args_want_console(&[
            "stagepulse.exe".into(),
            "--hil-replay".into(),
            "run.simrec".into()
        ]));
        assert!(cli_args_want_console(&[
            "stagepulse.exe".into(),
            "--console".into()
        ]));
    }
}
