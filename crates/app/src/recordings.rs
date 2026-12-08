//! Desktop file-manager integration. Paths are passed directly, without a shell.

use std::path::Path;
use std::process::{Command, Stdio};

pub fn open_folder(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let mut command = Command::new("explorer.exe");
    #[cfg(target_os = "linux")]
    let mut command = Command::new("xdg-open");
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let mut command = Command::new("open");

    let mut child = command
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
    // Reap the launcher without blocking the UI on the desktop file manager.
    std::thread::spawn(move || {
        if let Err(e) = child.wait() {
            tracing::warn!("File manager launcher failed: {e}");
        }
    });
    Ok(())
}
