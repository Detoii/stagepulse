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
    Pipe(std::fs::File),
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
        use std::fs::OpenOptions;
        let file = OpenOptions::new().read(true).write(true).open(pipe_path)?;
        let now = Instant::now();
        Ok(Self {
            transport: Transport::Pipe(file),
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
}
