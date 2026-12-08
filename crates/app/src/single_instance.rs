//! Cross-platform single-instance guard and activation IPC.
//!
//! Ensures only one StagePulse GUI instance runs at a time per user session.
//! Launching a second instance signals the running primary instance to unhide
//! from the system tray (if hidden) and focus its window, then exits cleanly.

use crossbeam_channel::{Receiver, Sender, unbounded};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

#[cfg(unix)]
use std::path::{Path, PathBuf};

/// Result of attempting to acquire the single-instance lock.
pub enum AcquireOutcome {
    /// This process is now the primary GUI instance.
    Primary(SingleInstanceGuard),
    /// Another instance was already running and has been asked to show & focus.
    ActivatedExisting,
}

/// Keeps the single-instance lock held and listens for activation requests from
/// subsequent launches until `shutdown()` or `Drop`.
pub struct SingleInstanceGuard {
    rx: Receiver<()>,
    egui_ctx: Arc<Mutex<Option<egui::Context>>>,
    stop: Arc<AtomicBool>,
    listener_thread: Option<JoinHandle<()>>,
    platform: PlatformGuard,
}

impl SingleInstanceGuard {
    /// Channel notified whenever a secondary launch asks the primary instance to show & focus.
    pub fn receiver(&self) -> &Receiver<()> {
        &self.rx
    }

    /// Registers or clears the active `egui::Context` so incoming activations wake the UI loop
    /// immediately (even when hidden to tray on Windows / X11).
    pub fn set_egui_ctx(&self, ctx: Option<egui::Context>) {
        if let Ok(mut guard) = self.egui_ctx.lock() {
            *guard = ctx;
        }
    }

    /// Stops the IPC listener thread and releases the OS single-instance resources.
    pub fn shutdown(&mut self) {
        if self.stop.swap(true, Ordering::AcqRel) {
            return;
        }
        self.set_egui_ctx(None);
        self.platform.wake_listener();
        if let Some(handle) = self.listener_thread.take() {
            let _ = handle.join();
        }
        self.platform.cleanup();
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn wake_egui(ctx_ref: &Arc<Mutex<Option<egui::Context>>>) {
    if let Ok(guard) = ctx_ref.lock()
        && let Some(ctx) = guard.as_ref()
    {
        ctx.request_repaint();
    }
}

/// Acquires the single-instance lock or signals the running primary instance to unhide and focus.
pub fn acquire_or_activate() -> std::io::Result<AcquireOutcome> {
    #[cfg(unix)]
    {
        let dir = unix::default_runtime_dir();
        unix::acquire_or_activate_in_dir(&dir)
    }
    #[cfg(windows)]
    {
        windows::acquire_or_activate_win()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let (_tx, rx) = unbounded();
        Ok(AcquireOutcome::Primary(SingleInstanceGuard {
            rx,
            egui_ctx: Arc::new(Mutex::new(None)),
            stop: Arc::new(AtomicBool::new(false)),
            listener_thread: None,
            platform: PlatformGuard,
        }))
    }
}

#[cfg(unix)]
struct PlatformGuard {
    lock_file: Option<std::fs::File>,
    sock_path: PathBuf,
}

#[cfg(unix)]
impl PlatformGuard {
    fn wake_listener(&self) {
        let _ = std::os::unix::net::UnixStream::connect(&self.sock_path);
    }

    fn cleanup(&mut self) {
        // Only remove the socket; keep the lock file inode intact so concurrent openers
        // never lock two distinct inodes during a rapid quit-and-relaunch.
        let _ = std::fs::remove_file(&self.sock_path);
        // Release the lock immediately on shutdown() even if the guard isn't dropped yet.
        self.lock_file = None;
    }
}

#[cfg(windows)]
struct PlatformGuard {
    mutex_handle: usize,
    pipe_handle: usize,
    pipe_name: Vec<u16>,
}

#[cfg(windows)]
impl PlatformGuard {
    fn wake_listener(&self) {
        windows::wake_pipe_server(&self.pipe_name);
    }

    fn cleanup(&mut self) {
        windows::close_handles(&mut self.pipe_handle, &mut self.mutex_handle);
    }
}

#[cfg(not(any(unix, windows)))]
struct PlatformGuard;

#[cfg(not(any(unix, windows)))]
impl PlatformGuard {
    fn wake_listener(&self) {}
    fn cleanup(&self) {}
}

#[cfg(unix)]
mod unix {
    use super::*;
    use directories::ProjectDirs;
    use std::fs::{self, File, OpenOptions, TryLockError};
    use std::io::{self, Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};

    const LOCK_FILE_NAME: &str = "stagepulse.lock";
    const SOCK_FILE_NAME: &str = "stagepulse.sock";

    pub fn default_runtime_dir() -> PathBuf {
        if let Some(dirs) = ProjectDirs::from("io", "Detoii", "StagePulse") {
            if let Some(rt) = dirs.runtime_dir() {
                return rt.to_path_buf();
            }
            return dirs.cache_dir().to_path_buf();
        }
        std::env::temp_dir().join("stagepulse")
    }

    pub fn acquire_or_activate_in_dir(dir: &Path) -> io::Result<AcquireOutcome> {
        fs::create_dir_all(dir)?;
        let lock_path = dir.join(LOCK_FILE_NAME);
        let sock_path = dir.join(SOCK_FILE_NAME);

        // Retry briefly if the existing primary is right in the middle of starting up
        // or shutting down.
        let mut last_err = None;
        for _ in 0..12 {
            let lock_file = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .open(&lock_path)?;

            match lock_file.try_lock() {
                Ok(()) => {
                    let _ = fs::remove_file(&sock_path);
                    let listener = UnixListener::bind(&sock_path)?;
                    let (tx, rx) = unbounded::<()>();
                    let egui_ctx = Arc::new(Mutex::new(None));
                    let stop = Arc::new(AtomicBool::new(false));
                    let handle =
                        spawn_unix_listener(listener, tx, Arc::clone(&egui_ctx), Arc::clone(&stop));
                    return Ok(AcquireOutcome::Primary(SingleInstanceGuard {
                        rx,
                        egui_ctx,
                        stop,
                        listener_thread: Some(handle),
                        platform: PlatformGuard {
                            lock_file: Some(lock_file),
                            sock_path,
                        },
                    }));
                }
                Err(TryLockError::WouldBlock) => {
                    drop(lock_file);
                    match try_activate_existing(&sock_path) {
                        Ok(()) => return Ok(AcquireOutcome::ActivatedExisting),
                        Err(e) => {
                            last_err = Some(e);
                            std::thread::sleep(Duration::from_millis(50));
                        }
                    }
                }
                Err(TryLockError::Error(e)) => return Err(e),
            }
        }

        Err(last_err.unwrap_or_else(|| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "Existing StagePulse instance did not respond on IPC socket",
            )
        }))
    }

    fn try_activate_existing(sock_path: &Path) -> io::Result<()> {
        let mut last_err = None;
        for _ in 0..25 {
            match UnixStream::connect(sock_path) {
                Ok(mut stream) => {
                    let timeout = Some(Duration::from_millis(500));
                    let _ = stream.set_read_timeout(timeout);
                    let _ = stream.set_write_timeout(timeout);
                    stream.write_all(b"SHOW\n")?;
                    stream.flush()?;

                    let mut ack = [0u8; 16];
                    let n = stream.read(&mut ack)?;
                    if ack[..n].starts_with(b"OK") {
                        return Ok(());
                    }
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "Primary instance closed connection before acknowledging",
                    ));
                }
                Err(e) => {
                    last_err = Some(e);
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
        Err(last_err.unwrap_or_else(|| {
            io::Error::new(io::ErrorKind::ConnectionRefused, "IPC socket unavailable")
        }))
    }

    fn spawn_unix_listener(
        listener: UnixListener,
        tx: Sender<()>,
        egui_ctx: Arc<Mutex<Option<egui::Context>>>,
        stop: Arc<AtomicBool>,
    ) -> JoinHandle<()> {
        std::thread::Builder::new()
            .name("stagepulse-instance-ipc".into())
            .spawn(move || {
                for conn in listener.incoming() {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(mut stream) = conn else {
                        continue;
                    };
                    let timeout = Some(Duration::from_millis(250));
                    let _ = stream.set_read_timeout(timeout);
                    let _ = stream.set_write_timeout(timeout);

                    let mut buf = [0u8; 64];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    if buf[..n].starts_with(b"SHOW") {
                        let _ = tx.send(());
                        wake_egui(&egui_ctx);
                        let _ = stream.write_all(b"OK\n");
                        let _ = stream.flush();
                    }
                }
            })
            .expect("spawn single-instance IPC listener")
    }

    #[allow(dead_code)]
    fn _assert_file_send_sync(_f: &File) {}
}

#[cfg(windows)]
mod windows {
    use super::*;
    use core::ffi::c_void;
    use std::io;
    use std::ptr::null_mut;

    type Handle = *mut c_void;
    type Bool = i32;
    type Dword = u32;

    const INVALID_HANDLE_VALUE: Handle = (-1isize) as Handle;
    const ERROR_ALREADY_EXISTS: Dword = 183;
    const ERROR_PIPE_BUSY: Dword = 231;
    const ERROR_PIPE_CONNECTED: Dword = 535;
    const PIPE_ACCESS_DUPLEX: Dword = 0x0000_0003;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: Dword = 0x0008_0000;
    const PIPE_TYPE_BYTE: Dword = 0x0000_0000;
    const PIPE_READMODE_BYTE: Dword = 0x0000_0000;
    const PIPE_WAIT: Dword = 0x0000_0000;
    const PIPE_REJECT_REMOTE_CLIENTS: Dword = 0x0000_0008;
    const GENERIC_READ: Dword = 0x8000_0000;
    const GENERIC_WRITE: Dword = 0x4000_0000;
    const OPEN_EXISTING: Dword = 3;
    const ASFW_ANY: Dword = 0xFFFF_FFFF;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMutexW(
            lp_mutex_attributes: *mut c_void,
            b_initial_owner: Bool,
            lp_name: *const u16,
        ) -> Handle;
        fn CreateNamedPipeW(
            lp_name: *const u16,
            dw_open_mode: Dword,
            dw_pipe_mode: Dword,
            n_max_instances: Dword,
            n_out_buffer_size: Dword,
            n_in_buffer_size: Dword,
            n_default_time_out: Dword,
            lp_security_attributes: *mut c_void,
        ) -> Handle;
        fn ConnectNamedPipe(h_named_pipe: Handle, lp_overlapped: *mut c_void) -> Bool;
        fn DisconnectNamedPipe(h_named_pipe: Handle) -> Bool;
        fn WaitNamedPipeW(lp_named_pipe_name: *const u16, n_time_out: Dword) -> Bool;
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: Dword,
            dw_share_mode: Dword,
            lp_security_attributes: *mut c_void,
            dw_creation_disposition: Dword,
            dw_flags_and_attributes: Dword,
            h_template_file: Handle,
        ) -> Handle;
        fn ReadFile(
            h_file: Handle,
            lp_buffer: *mut c_void,
            n_number_of_bytes_to_read: Dword,
            lp_number_of_bytes_read: *mut Dword,
            lp_overlapped: *mut c_void,
        ) -> Bool;
        fn WriteFile(
            h_file: Handle,
            lp_buffer: *const c_void,
            n_number_of_bytes_to_write: Dword,
            lp_number_of_bytes_written: *mut Dword,
            lp_overlapped: *mut c_void,
        ) -> Bool;
        fn FlushFileBuffers(h_file: Handle) -> Bool;
        fn CloseHandle(h_object: Handle) -> Bool;
        fn GetLastError() -> Dword;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn AllowSetForegroundWindow(dw_process_id: Dword) -> Bool;
    }

    fn encode_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn pipe_name_wide() -> Vec<u16> {
        let user: String = std::env::var("USERNAME")
            .unwrap_or_else(|_| "default".into())
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .take(32)
            .collect();
        let suffix = if user.is_empty() { "default" } else { &user };
        encode_wide(&format!(r"\\.\pipe\StagePulse.SingleInstance.{suffix}"))
    }

    pub fn acquire_or_activate_win() -> io::Result<AcquireOutcome> {
        let mutex_name = encode_wide(r"Local\StagePulse.SingleInstance");
        let pipe_name = pipe_name_wide();

        for _ in 0..12 {
            let mutex = unsafe { CreateMutexW(null_mut(), 0, mutex_name.as_ptr()) };
            if mutex.is_null() {
                return Err(io::Error::last_os_error());
            }
            let err = unsafe { GetLastError() };
            if err != ERROR_ALREADY_EXISTS {
                let pipe = unsafe {
                    CreateNamedPipeW(
                        pipe_name.as_ptr(),
                        PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                        PIPE_TYPE_BYTE
                            | PIPE_READMODE_BYTE
                            | PIPE_WAIT
                            | PIPE_REJECT_REMOTE_CLIENTS,
                        1,
                        256,
                        256,
                        500,
                        null_mut(),
                    )
                };
                if pipe == INVALID_HANDLE_VALUE {
                    let pipe_err = io::Error::last_os_error();
                    unsafe { CloseHandle(mutex) };
                    return Err(pipe_err);
                }

                let (tx, rx) = unbounded::<()>();
                let egui_ctx = Arc::new(Mutex::new(None));
                let stop = Arc::new(AtomicBool::new(false));
                let pipe_raw = pipe as usize;
                let tx_clone = tx.clone();
                let ctx_clone = Arc::clone(&egui_ctx);
                let stop_clone = Arc::clone(&stop);

                let handle = std::thread::Builder::new()
                    .name("stagepulse-instance-ipc".into())
                    .spawn(move || {
                        run_pipe_server(pipe_raw as Handle, tx_clone, ctx_clone, stop_clone);
                    })
                    .expect("spawn single-instance pipe server");

                return Ok(AcquireOutcome::Primary(SingleInstanceGuard {
                    rx,
                    egui_ctx,
                    stop,
                    listener_thread: Some(handle),
                    platform: PlatformGuard {
                        mutex_handle: mutex as usize,
                        pipe_handle: pipe_raw,
                        pipe_name,
                    },
                }));
            }

            // Another instance already owns the mutex in this session.
            unsafe { CloseHandle(mutex) };
            unsafe {
                AllowSetForegroundWindow(ASFW_ANY);
            }
            if try_activate_pipe(&pipe_name).is_ok() {
                return Ok(AcquireOutcome::ActivatedExisting);
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Existing StagePulse instance did not respond on named pipe",
        ))
    }

    fn run_pipe_server(
        pipe: Handle,
        tx: Sender<()>,
        egui_ctx: Arc<Mutex<Option<egui::Context>>>,
        stop: Arc<AtomicBool>,
    ) {
        while !stop.load(Ordering::Acquire) {
            let connected = unsafe { ConnectNamedPipe(pipe, null_mut()) } != 0
                || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
            if stop.load(Ordering::Acquire) {
                if connected {
                    unsafe { DisconnectNamedPipe(pipe) };
                }
                break;
            }
            if !connected {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }

            let mut buf = [0u8; 64];
            let mut read_len: Dword = 0;
            let ok = unsafe {
                ReadFile(
                    pipe,
                    buf.as_mut_ptr().cast(),
                    buf.len() as Dword,
                    &raw mut read_len,
                    null_mut(),
                )
            } != 0;

            if !stop.load(Ordering::Acquire) && ok && buf[..read_len as usize].starts_with(b"SHOW")
            {
                let _ = tx.send(());
                wake_egui(&egui_ctx);
                let ack = b"OK\n";
                let mut written: Dword = 0;
                unsafe {
                    WriteFile(
                        pipe,
                        ack.as_ptr().cast(),
                        ack.len() as Dword,
                        &raw mut written,
                        null_mut(),
                    );
                    FlushFileBuffers(pipe);
                }
            }

            unsafe { DisconnectNamedPipe(pipe) };
        }
    }

    fn try_activate_pipe(pipe_name: &[u16]) -> io::Result<()> {
        for _ in 0..25 {
            let h = unsafe {
                CreateFileW(
                    pipe_name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null_mut(),
                    OPEN_EXISTING,
                    0,
                    null_mut(),
                )
            };
            if h == INVALID_HANDLE_VALUE {
                let err = unsafe { GetLastError() };
                if err == ERROR_PIPE_BUSY {
                    unsafe { WaitNamedPipeW(pipe_name.as_ptr(), 200) };
                } else {
                    std::thread::sleep(Duration::from_millis(20));
                }
                continue;
            }

            let msg = b"SHOW\n";
            let mut written: Dword = 0;
            let write_ok = unsafe {
                WriteFile(
                    h,
                    msg.as_ptr().cast(),
                    msg.len() as Dword,
                    &raw mut written,
                    null_mut(),
                )
            } != 0;

            let mut ack = [0u8; 16];
            let mut read_len: Dword = 0;
            let read_ok = write_ok
                && unsafe {
                    ReadFile(
                        h,
                        ack.as_mut_ptr().cast(),
                        ack.len() as Dword,
                        &raw mut read_len,
                        null_mut(),
                    )
                } != 0;
            unsafe { CloseHandle(h) };

            if read_ok && ack[..read_len as usize].starts_with(b"OK") {
                return Ok(());
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Primary pipe closed before acknowledging",
            ));
        }

        Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            "Named pipe unavailable",
        ))
    }

    pub fn wake_pipe_server(pipe_name: &[u16]) {
        let h = unsafe {
            CreateFileW(
                pipe_name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            )
        };
        if h != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(h) };
        }
    }

    pub fn close_handles(pipe_handle: &mut usize, mutex_handle: &mut usize) {
        if *pipe_handle != 0 {
            unsafe { CloseHandle(*pipe_handle as Handle) };
            *pipe_handle = 0;
        }
        if *mutex_handle != 0 {
            unsafe { CloseHandle(*mutex_handle as Handle) };
            *mutex_handle = 0;
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "stagepulse-single-inst-test-{}-{}-{id}",
                label,
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn second_launch_signals_primary_and_reacquire_works_after_shutdown() {
        let tmp = TempDir::new("basic");

        let mut primary = match unix::acquire_or_activate_in_dir(&tmp.path).unwrap() {
            AcquireOutcome::Primary(g) => g,
            AcquireOutcome::ActivatedExisting => panic!("first instance must be primary"),
        };

        // Second launch activates the existing primary and exits without becoming primary.
        assert!(matches!(
            unix::acquire_or_activate_in_dir(&tmp.path).unwrap(),
            AcquireOutcome::ActivatedExisting
        ));
        assert_eq!(
            primary.receiver().recv_timeout(Duration::from_millis(500)),
            Ok(())
        );

        // Shutting down releases the lock so a subsequent launch becomes primary again.
        primary.shutdown();
        let primary2 = match unix::acquire_or_activate_in_dir(&tmp.path).unwrap() {
            AcquireOutcome::Primary(g) => g,
            AcquireOutcome::ActivatedExisting => panic!("relaunch after shutdown must be primary"),
        };
        drop(primary2);
    }

    #[test]
    fn stale_socket_without_lock_is_recovered_cleanly() {
        let tmp = TempDir::new("stale");
        let stale_sock = tmp.path.join("stagepulse.sock");
        // Bind then drop a listener without deleting the socket file, leaving a dead socket.
        {
            let _listener = std::os::unix::net::UnixListener::bind(&stale_sock).unwrap();
        }
        assert!(stale_sock.exists());
        assert!(UnixStream::connect(&stale_sock).is_err());

        let guard = match unix::acquire_or_activate_in_dir(&tmp.path).unwrap() {
            AcquireOutcome::Primary(g) => g,
            AcquireOutcome::ActivatedExisting => panic!("stale socket should not block primary"),
        };
        drop(guard);
    }

    #[test]
    fn concurrent_launches_elect_exactly_one_primary() {
        let tmp = TempDir::new("race");
        let dir_a = tmp.path.clone();
        let dir_b = tmp.path.clone();

        let barrier = Arc::new(std::sync::Barrier::new(2));
        let b_a = Arc::clone(&barrier);
        let b_b = Arc::clone(&barrier);

        let t1 = std::thread::spawn(move || {
            b_a.wait();
            unix::acquire_or_activate_in_dir(&dir_a).unwrap()
        });
        let t2 = std::thread::spawn(move || {
            b_b.wait();
            unix::acquire_or_activate_in_dir(&dir_b).unwrap()
        });

        let r1 = t1.join().unwrap();
        let r2 = t2.join().unwrap();

        let primary = match (r1, r2) {
            (AcquireOutcome::Primary(g), AcquireOutcome::ActivatedExisting)
            | (AcquireOutcome::ActivatedExisting, AcquireOutcome::Primary(g)) => g,
            _ => panic!("expected exactly one Primary and one ActivatedExisting"),
        };
        assert_eq!(
            primary.receiver().recv_timeout(Duration::from_millis(500)),
            Ok(())
        );
    }
}
