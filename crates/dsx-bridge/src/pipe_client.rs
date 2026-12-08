//! `DSX.Mod.v1` length-prefixed JSON stream client.
//!
//! - Linux: connects to `$XDG_RUNTIME_DIR/dsx-linux/DSX.Mod.v1.sock` and verifies peer UID via `SO_PEERCRED`.
//! - Windows: connects to `\\.\pipe\DSX.Mod.v1` (with `FILE_FLAG_OVERLAPPED`/standard pipe I/O).

use crate::{
    DEFAULT_MOD_ID, DsxError, MAX_PAYLOAD_LEN,
    models::{Instruction, Packet, ServerResponse, build_reset, build_status},
};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::net::UnixStream;

/// Returns the DSX Linux beta `DSX.Mod.v1` Unix socket path if present on disk.
pub fn detect_dsx_linux_socket() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
            let p = PathBuf::from(runtime_dir)
                .join("dsx-linux")
                .join("DSX.Mod.v1.sock");
            if p.exists() {
                return Some(p);
            }
        }
        None
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Returns `true` when the DSX Windows Named Pipe (`\\.\pipe\DSX.Mod.v1`) exists.
pub fn detect_dsx_windows_pipe() -> bool {
    #[cfg(windows)]
    {
        win_pipe::pipe_exists(r"\\.\pipe\DSX.Mod.v1")
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Returns `true` when the OS-native `DSX.Mod.v1` endpoint (Unix socket or Windows Named Pipe) is present.
pub fn detect_dsx_endpoint_available() -> bool {
    detect_dsx_linux_socket().is_some() || detect_dsx_windows_pipe()
}

/// Returns true if the DSX Linux proxy driver (`/run/dsx-proxy/active`) is currently hiding raw HID nodes.
pub fn detect_dsx_proxy_active() -> bool {
    #[cfg(unix)]
    {
        std::path::Path::new("/run/dsx-proxy/active").exists()
    }
    #[cfg(not(unix))]
    {
        false
    }
}

fn is_dsx_process_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "dsx.exe"
            | "dualsensex.exe"
            | "dsx"
            | "dsx-linux"
            | "dsx_linux"
            | "dsxlinux.gui"
            | "dsx-proxy"
            | "dualsensex"
    )
}

/// Returns `true` when a DSX desktop process (`DSX.exe`, `DualSenseX.exe`, or Linux `dsx`)
/// is running locally, even if its `DSX.Mod.v1` pipe or Legacy UDP server is disabled.
pub fn detect_dsx_process_running() -> bool {
    #[cfg(windows)]
    {
        win_pipe::dsx_process_running()
    }
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return false;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let pid_str = file_name.to_string_lossy();
            if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            if let Ok(comm) = std::fs::read_to_string(entry.path().join("comm"))
                && is_dsx_process_name(&comm)
            {
                return true;
            }
        }
        false
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

/// Returns `true` when DSX is active locally via mod pipe/socket, Linux proxy, or process.
pub fn detect_dsx_running() -> bool {
    detect_dsx_endpoint_available() || detect_dsx_proxy_active() || detect_dsx_process_running()
}

/// Writes a `DSX.Mod.v1` length-prefixed JSON frame (`u32 LE` + UTF-8 JSON bytes).
pub fn write_frame<W: Write>(writer: &mut W, payload: &[u8]) -> Result<(), DsxError> {
    if payload.is_empty() || payload.len() > MAX_PAYLOAD_LEN {
        return Err(DsxError::InvalidFrameLength(payload.len()));
    }
    let len = payload.len() as u32;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(payload)?;
    writer.flush()?;
    Ok(())
}

/// Reads a `DSX.Mod.v1` length-prefixed JSON frame, tolerating fragmented reads.
pub fn read_frame<R: Read>(reader: &mut R) -> Result<Vec<u8>, DsxError> {
    let mut hdr = [0u8; 4];
    reader.read_exact(&mut hdr)?;
    let len = u32::from_le_bytes(hdr) as usize;
    if len == 0 || len > MAX_PAYLOAD_LEN {
        return Err(DsxError::InvalidFrameLength(len));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    Ok(buf)
}

#[cfg(unix)]
enum Transport {
    Unix(UnixStream),
}

#[cfg(windows)]
enum Transport {
    Pipe(win_pipe::WindowsPipe),
}

#[cfg(not(any(unix, windows)))]
enum Transport {}

/// Persistent `DSX.Mod.v1` client with built-in 50 Hz haptics/rumble pacing and lease tracking.
pub struct DsxV3Client {
    transport: Transport,
    pub mod_id: String,
    pub app_id: Option<u32>,
    last_packet_sent: Instant,
    last_haptic_or_rumble: Instant,
}

impl DsxV3Client {
    /// Connects to the local `DSX.Mod.v1` endpoint (Unix socket on Linux, Named Pipe on Windows).
    pub fn connect_default() -> Result<Self, DsxError> {
        #[cfg(unix)]
        {
            let path = detect_dsx_linux_socket().ok_or_else(|| {
                DsxError::Unavailable(
                    "$XDG_RUNTIME_DIR/dsx-linux/DSX.Mod.v1.sock not found (is DSX running?)"
                        .to_string(),
                )
            })?;
            Self::connect_unix(path)
        }
        #[cfg(windows)]
        {
            Self::connect_windows_pipe(r"\\.\pipe\DSX.Mod.v1")
        }
    }

    #[cfg(unix)]
    pub fn connect_unix(path: PathBuf) -> Result<Self, DsxError> {
        use std::os::unix::io::AsRawFd;

        let stream = UnixStream::connect(&path)?;
        stream.set_read_timeout(Some(Duration::from_millis(800)))?;
        stream.set_write_timeout(Some(Duration::from_millis(800)))?;

        // Verify peer UID matches our own UID via SO_PEERCRED on Linux.
        #[cfg(target_os = "linux")]
        {
            let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
            let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
            let rc = unsafe {
                libc::getsockopt(
                    stream.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_PEERCRED,
                    &mut cred as *mut _ as *mut libc::c_void,
                    &mut len,
                )
            };
            if rc != 0 {
                return Err(DsxError::AuthenticationFailed(
                    "SO_PEERCRED failed on DSX.Mod.v1.sock".to_string(),
                ));
            }
            let my_uid = unsafe { libc::getuid() };
            if cred.uid != my_uid {
                return Err(DsxError::AuthenticationFailed(format!(
                    "DSX socket owned by uid {}, expected {}",
                    cred.uid, my_uid
                )));
            }
        }

        let now = Instant::now();
        Ok(Self {
            transport: Transport::Unix(stream),
            mod_id: DEFAULT_MOD_ID.to_string(),
            app_id: None,
            last_packet_sent: now,
            last_haptic_or_rumble: now - Duration::from_secs(1),
        })
    }

    #[cfg(windows)]
    pub fn connect_windows_pipe(pipe_path: &str) -> Result<Self, DsxError> {
        let pipe = win_pipe::WindowsPipe::open(pipe_path, Duration::from_millis(800))?;
        let now = Instant::now();
        Ok(Self {
            transport: Transport::Pipe(pipe),
            mod_id: DEFAULT_MOD_ID.to_string(),
            app_id: None,
            last_packet_sent: now,
            last_haptic_or_rumble: now - Duration::from_secs(1),
        })
    }

    /// Returns true if the 20 ms (50 Hz) DSX rate-limit window for `Rumble`/`Haptics` has elapsed.
    pub fn can_send_haptic_or_rumble(&self) -> bool {
        self.last_haptic_or_rumble.elapsed() >= Duration::from_millis(22)
    }

    /// Returns true if a keepalive should be sent to renew the 60 s DSX mod lease.
    pub fn needs_keepalive(&self) -> bool {
        self.last_packet_sent.elapsed() >= Duration::from_secs(3)
    }

    pub fn send_instructions(
        &mut self,
        instructions: Vec<Instruction>,
    ) -> Result<ServerResponse, DsxError> {
        let touches_haptic = instructions
            .iter()
            .any(|i| i.instruction_type == 9 || i.instruction_type == 10);

        let packet = Packet {
            mod_id: Some(self.mod_id.clone()),
            app_id: self.app_id,
            instructions,
        };
        let bytes = serde_json::to_vec(&packet)?;

        let resp_bytes = match &mut self.transport {
            #[cfg(unix)]
            Transport::Unix(s) => {
                write_frame(s, &bytes)?;
                read_frame(s)?
            }
            #[cfg(windows)]
            Transport::Pipe(f) => {
                write_frame(f, &bytes)?;
                read_frame(f)?
            }
        };

        let now = Instant::now();
        self.last_packet_sent = now;
        if touches_haptic {
            self.last_haptic_or_rumble = now;
        }

        let resp: ServerResponse = serde_json::from_slice(&resp_bytes)?;
        Ok(resp)
    }

    pub fn get_status(&mut self) -> Result<ServerResponse, DsxError> {
        self.send_instructions(vec![build_status()])
    }

    pub fn reset_to_user_settings(
        &mut self,
        controller_index: i32,
    ) -> Result<ServerResponse, DsxError> {
        self.send_instructions(vec![build_reset(controller_index)])
    }
}

#[cfg(windows)]
mod win_pipe {
    use core::ffi::c_void;
    use std::ffi::OsStr;
    use std::io::{self, Read, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use std::time::Duration;

    type Handle = *mut c_void;
    type Bool = i32;
    type Dword = u32;

    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
    const GENERIC_READ: Dword = 0x8000_0000;
    const GENERIC_WRITE: Dword = 0x4000_0000;
    const OPEN_EXISTING: Dword = 3;
    const FILE_FLAG_OVERLAPPED: Dword = 0x4000_0000;
    const WAIT_OBJECT_0: Dword = 0;
    const ERROR_SEM_TIMEOUT: Dword = 121;
    const ERROR_IO_PENDING: Dword = 997;
    const TH32CS_SNAPPROCESS: Dword = 0x0000_0002;
    const MAX_PATH: usize = 260;

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: Dword,
        cnt_usage: Dword,
        th32_process_id: Dword,
        th32_default_heap_id: usize,
        th32_module_id: Dword,
        cnt_threads: Dword,
        th32_parent_process_id: Dword,
        pc_pri_class_base: i32,
        dw_flags: Dword,
        sz_exe_file: [u16; MAX_PATH],
    }

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: Dword,
        offset_high: Dword,
        h_event: Handle,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: Dword,
            dw_share_mode: Dword,
            lp_security_attributes: *const c_void,
            dw_creation_disposition: Dword,
            dw_flags_and_attributes: Dword,
            h_template_file: Handle,
        ) -> Handle;
        fn WaitNamedPipeW(lp_named_pipe_name: *const u16, n_time_out: Dword) -> Bool;
        fn CreateEventW(
            lp_event_attributes: *const c_void,
            b_manual_reset: Bool,
            b_initial_state: Bool,
            lp_name: *const u16,
        ) -> Handle;
        fn ResetEvent(h_event: Handle) -> Bool;
        fn ReadFile(
            h_file: Handle,
            lp_buffer: *mut c_void,
            n_number_of_bytes_to_read: Dword,
            lp_number_of_bytes_read: *mut Dword,
            lp_overlapped: *mut Overlapped,
        ) -> Bool;
        fn WriteFile(
            h_file: Handle,
            lp_buffer: *const c_void,
            n_number_of_bytes_to_write: Dword,
            lp_number_of_bytes_written: *mut Dword,
            lp_overlapped: *mut Overlapped,
        ) -> Bool;
        fn WaitForSingleObject(h_handle: Handle, dw_milliseconds: Dword) -> Dword;
        fn GetOverlappedResult(
            h_file: Handle,
            lp_overlapped: *const Overlapped,
            lp_number_of_bytes_transferred: *mut Dword,
            b_wait: Bool,
        ) -> Bool;
        fn CancelIoEx(h_file: Handle, lp_overlapped: *const Overlapped) -> Bool;
        fn CloseHandle(h_object: Handle) -> Bool;
        fn GetLastError() -> Dword;
        fn CreateToolhelp32Snapshot(dw_flags: Dword, th32_process_id: Dword) -> Handle;
        fn Process32FirstW(h_snapshot: Handle, lppe: *mut ProcessEntry32W) -> Bool;
        fn Process32NextW(h_snapshot: Handle, lppe: *mut ProcessEntry32W) -> Bool;
    }

    pub fn dsx_process_running() -> bool {
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return false;
        }
        let mut entry = ProcessEntry32W {
            dw_size: std::mem::size_of::<ProcessEntry32W>() as Dword,
            cnt_usage: 0,
            th32_process_id: 0,
            th32_default_heap_id: 0,
            th32_module_id: 0,
            cnt_threads: 0,
            th32_parent_process_id: 0,
            pc_pri_class_base: 0,
            dw_flags: 0,
            sz_exe_file: [0; MAX_PATH],
        };
        let mut found = false;
        if unsafe { Process32FirstW(snap, &raw mut entry) } != 0 {
            loop {
                let len = entry
                    .sz_exe_file
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(MAX_PATH);
                let exe = String::from_utf16_lossy(&entry.sz_exe_file[..len]);
                if super::is_dsx_process_name(&exe) {
                    found = true;
                    break;
                }
                if unsafe { Process32NextW(snap, &raw mut entry) } == 0 {
                    break;
                }
            }
        }
        unsafe { CloseHandle(snap) };
        found
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    pub fn pipe_exists(pipe_path: &str) -> bool {
        let wide = to_wide(pipe_path);
        let ok = unsafe { WaitNamedPipeW(wide.as_ptr(), 0) };
        if ok != 0 {
            return true;
        }
        unsafe { GetLastError() == ERROR_SEM_TIMEOUT }
    }

    pub struct WindowsPipe {
        handle: Handle,
        event: Handle,
        timeout_ms: Dword,
    }

    unsafe impl Send for WindowsPipe {}

    impl WindowsPipe {
        pub fn open(pipe_path: &str, timeout: Duration) -> io::Result<Self> {
            let wide = to_wide(pipe_path);
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    null_mut(),
                )
            };
            if handle == INVALID_HANDLE_VALUE || handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let event = unsafe { CreateEventW(null(), 1, 0, null()) };
            if event.is_null() {
                let err = io::Error::last_os_error();
                unsafe { CloseHandle(handle) };
                return Err(err);
            }
            Ok(Self {
                handle,
                event,
                timeout_ms: timeout.as_millis().clamp(1, u32::MAX as u128) as Dword,
            })
        }

        fn finish_overlapped(&self, ok: Bool, ov: &Overlapped) -> io::Result<usize> {
            let mut done: Dword = 0;
            if ok != 0 {
                if unsafe { GetOverlappedResult(self.handle, ov, &raw mut done, 0) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                return Ok(done as usize);
            }
            let err = unsafe { GetLastError() };
            if err != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(err as i32));
            }
            let wait = unsafe { WaitForSingleObject(self.event, self.timeout_ms) };
            if wait == WAIT_OBJECT_0 {
                if unsafe { GetOverlappedResult(self.handle, ov, &raw mut done, 0) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                return Ok(done as usize);
            }
            // Cancel and drain before returning so the kernel never touches stack `ov` or `buf`.
            unsafe {
                CancelIoEx(self.handle, ov);
                GetOverlappedResult(self.handle, ov, &raw mut done, 1);
            }
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Windows DSX named pipe I/O timed out",
            ))
        }
    }

    impl Drop for WindowsPipe {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.event);
                CloseHandle(self.handle);
            }
        }
    }

    impl Read for WindowsPipe {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            unsafe { ResetEvent(self.event) };
            let mut ov = Overlapped {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: self.event,
            };
            let len = buf.len().min(u32::MAX as usize) as Dword;
            let ok = unsafe {
                ReadFile(
                    self.handle,
                    buf.as_mut_ptr().cast(),
                    len,
                    null_mut(),
                    &raw mut ov,
                )
            };
            self.finish_overlapped(ok, &ov)
        }
    }

    impl Write for WindowsPipe {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            unsafe { ResetEvent(self.event) };
            let mut ov = Overlapped {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: self.event,
            };
            let len = buf.len().min(u32::MAX as usize) as Dword;
            let ok = unsafe {
                WriteFile(
                    self.handle,
                    buf.as_ptr().cast(),
                    len,
                    null_mut(),
                    &raw mut ov,
                )
            };
            self.finish_overlapped(ok, &ov)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn frame_roundtrip_and_limits() {
        let mut wire = Vec::new();
        let body = br#"{"Instructions":[{"Type":0,"Parameters":[]}]}"#;
        write_frame(&mut wire, body).unwrap();
        assert_eq!(
            u32::from_le_bytes([wire[0], wire[1], wire[2], wire[3]]) as usize,
            body.len()
        );

        let mut cursor = Cursor::new(wire);
        let decoded = read_frame(&mut cursor).unwrap();
        assert_eq!(decoded, body);
    }

    #[test]
    fn rejects_empty_and_oversized_frames() {
        let mut wire = Vec::new();
        assert!(matches!(
            write_frame(&mut wire, &[]),
            Err(DsxError::InvalidFrameLength(0))
        ));
        let huge = vec![b'a'; MAX_PAYLOAD_LEN + 1];
        assert!(matches!(
            write_frame(&mut wire, &huge),
            Err(DsxError::InvalidFrameLength(_))
        ));
    }

    #[test]
    fn dsx_process_name_matcher_recognizes_known_binaries() {
        assert!(is_dsx_process_name("DSX.exe"));
        assert!(is_dsx_process_name("dsx.exe"));
        assert!(is_dsx_process_name("DualSenseX.exe"));
        assert!(is_dsx_process_name("dsx-linux\n"));
        assert!(is_dsx_process_name("dsx_linux\n"));
        assert!(is_dsx_process_name("DSXLinux.Gui\n"));
        assert!(is_dsx_process_name("dsx-proxy\n"));
        assert!(!is_dsx_process_name("stagepulse.exe"));
        assert!(!is_dsx_process_name("notepad.exe"));
    }
}
