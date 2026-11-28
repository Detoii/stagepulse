//! Binary `.simrec` session recorder and real-time replayer for offline DSP & trigger tuning.
//!
//! Format: 8-byte magic `b"STGPULSE"`, `u32 LE` version (1), followed by frames:
//! `[timestamp_ms: u64 LE][payload_len: u32 LE][raw_bytes...]`.

use crate::games::rbr_ngp::NgpTelemetryState;
use crate::snapshot::{GameId, SurfaceType, TelemetrySnapshot};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use thiserror::Error;

const MAGIC: &[u8; 8] = b"STGPULSE";
const VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum RecorderError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Invalid .simrec file header")]
    InvalidHeader,
}

pub struct SimRecWriter {
    writer: BufWriter<File>,
}

impl SimRecWriter {
    pub fn create(path: impl AsRef<Path>) -> Result<Self, RecorderError> {
        let mut writer = BufWriter::new(File::create(path)?);
        writer.write_all(MAGIC)?;
        writer.write_all(&VERSION.to_le_bytes())?;
        Ok(Self { writer })
    }

    pub fn write_frame(&mut self, timestamp_ms: u64, payload: &[u8]) -> Result<(), RecorderError> {
        self.writer.write_all(&timestamp_ms.to_le_bytes())?;
        self.writer
            .write_all(&(payload.len() as u32).to_le_bytes())?;
        self.writer.write_all(payload)?;
        Ok(())
    }

    pub fn flush(&mut self) -> Result<(), RecorderError> {
        self.writer.flush()?;
        Ok(())
    }
}

pub struct SimRecFrame {
    pub timestamp_ms: u64,
    pub payload: Vec<u8>,
}

pub struct SimRecReader {
    reader: BufReader<File>,
}

impl SimRecReader {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, RecorderError> {
        let mut reader = BufReader::new(File::open(path)?);
        let mut magic = [0u8; 8];
        reader.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(RecorderError::InvalidHeader);
        }
        let mut ver = [0u8; 4];
        reader.read_exact(&mut ver)?;
        if u32::from_le_bytes(ver) != VERSION {
            return Err(RecorderError::InvalidHeader);
        }
        Ok(Self { reader })
    }

    pub fn read_all(mut self) -> Result<Vec<SimRecFrame>, RecorderError> {
        let mut frames = Vec::new();
        loop {
            let mut ts_buf = [0u8; 8];
            match self.reader.read_exact(&mut ts_buf) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(RecorderError::Io(e)),
            }
            let mut len_buf = [0u8; 4];
            self.reader.read_exact(&mut len_buf)?;
            let len = u32::from_le_bytes(len_buf) as usize;
            let mut payload = vec![0u8; len];
            self.reader.read_exact(&mut payload)?;
            frames.push(SimRecFrame {
                timestamp_ms: u64::from_le_bytes(ts_buf),
                payload,
            });
        }
        Ok(frames)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ReplayUiState {
    pub loaded_file: String,
    pub playing: bool,
    pub looping: bool,
    pub position_s: f64,
    pub duration_s: f64,
    pub frame_count: usize,
}

#[derive(Debug, Clone)]
pub enum ReplayControl {
    Load(PathBuf),
    Play,
    Pause,
    Seek(f64),
    SetLoop(bool),
}

/// Real-time `.simrec` replayer that feeds recorded 720 Hz NGP packets sequentially through
/// [`NgpTelemetryState`] so offline haptics/trigger tuning is 100% identical to live driving.
pub struct SimRecPlayer {
    frames: Vec<SimRecFrame>,
    cursor: usize,
    parser: NgpTelemetryState,
    last_snap: TelemetrySnapshot,
    pub state: ReplayUiState,
}

impl Default for SimRecPlayer {
    fn default() -> Self {
        Self {
            frames: Vec::new(),
            cursor: 0,
            parser: NgpTelemetryState::default(),
            last_snap: TelemetrySnapshot {
                game_id: GameId::ReplayFile,
                ..Default::default()
            },
            state: ReplayUiState {
                looping: true,
                ..Default::default()
            },
        }
    }
}

impl SimRecPlayer {
    pub fn set_surface(&mut self, surface: Option<SurfaceType>) {
        self.parser.surface_override = surface;
    }

    pub fn apply_control(&mut self, ctrl: ReplayControl) -> Result<(), RecorderError> {
        match ctrl {
            ReplayControl::Load(path) => {
                let frames = SimRecReader::open(&path)?.read_all()?;
                let duration_s = frames
                    .last()
                    .map(|f| f.timestamp_ms as f64 / 1000.0)
                    .unwrap_or(0.0);
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("recording.simrec")
                    .to_string();
                let count = frames.len();
                self.frames = frames;
                self.cursor = 0;
                let surf = self.parser.surface_override;
                self.parser = NgpTelemetryState::default();
                self.parser.surface_override = surf;
                self.state = ReplayUiState {
                    loaded_file: name,
                    playing: count > 0,
                    looping: self.state.looping,
                    position_s: 0.0,
                    duration_s,
                    frame_count: count,
                };
            }
            ReplayControl::Play => {
                if !self.frames.is_empty() {
                    if self.state.position_s >= self.state.duration_s - 0.05 {
                        self.seek_internal(0.0);
                    }
                    self.state.playing = true;
                }
            }
            ReplayControl::Pause => {
                self.state.playing = false;
            }
            ReplayControl::Seek(sec) => {
                self.seek_internal(sec);
            }
            ReplayControl::SetLoop(l) => {
                self.state.looping = l;
            }
        }
        Ok(())
    }

    fn seek_internal(&mut self, sec: f64) {
        if self.frames.is_empty() {
            return;
        }
        let target_ms = (sec.clamp(0.0, self.state.duration_s) * 1000.0) as u64;
        let idx = self
            .frames
            .partition_point(|f| f.timestamp_ms < target_ms)
            .min(self.frames.len().saturating_sub(1));
        self.cursor = idx;
        self.state.position_s = self.frames[idx].timestamp_ms as f64 / 1000.0;
        let surf = self.parser.surface_override;
        self.parser = NgpTelemetryState::default();
        self.parser.surface_override = surf;
        // Prime estimator with up to 40 preceding frames (~55 ms) so wheel speeds are immediately warm
        let warm_start = idx.saturating_sub(40);
        for f in &self.frames[warm_start..=idx] {
            if let Some(mut s) = self.parser.update(&f.payload) {
                s.game_id = GameId::ReplayFile;
                self.last_snap = s;
            }
        }
    }

    /// Advances playback by `dt_s`, feeding every intermediate 720 Hz frame into the NGP parser.
    pub fn step(&mut self, dt_s: f64) -> TelemetrySnapshot {
        if self.frames.is_empty() || !self.state.playing {
            let mut s = self.last_snap;
            s.paused = true;
            s.active = false;
            return s;
        }

        self.state.position_s += dt_s;
        if self.state.position_s >= self.state.duration_s {
            if self.state.looping {
                self.seek_internal(0.0);
            } else {
                self.state.position_s = self.state.duration_s;
                self.state.playing = false;
                let mut s = self.last_snap;
                s.paused = true;
                s.active = false;
                return s;
            }
        }

        let target_ms = (self.state.position_s * 1000.0) as u64;
        let mut step_peak_impact = [0.0f32; 4];
        while self.cursor < self.frames.len() && self.frames[self.cursor].timestamp_ms <= target_ms
        {
            if let Some(mut s) = self.parser.update(&self.frames[self.cursor].payload) {
                for i in 0..4 {
                    step_peak_impact[i] = step_peak_impact[i].max(s.impact_intensity[i]);
                }
                s.game_id = GameId::ReplayFile;
                self.last_snap = s;
            }
            self.cursor += 1;
        }
        for i in 0..4 {
            self.last_snap.impact_intensity[i] =
                self.last_snap.impact_intensity[i].max(step_peak_impact[i]);
        }

        self.last_snap
    }
}

/// Lists available `.simrec` files inside `recordings/` (or current directory).
pub fn list_simrec_files() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in [Path::new("recordings"), Path::new(".")] {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|ext| ext == "simrec") {
                    out.push(p);
                }
            }
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simrec_roundtrip() {
        let path = std::env::temp_dir().join("stagepulse_test_roundtrip.simrec");
        {
            let mut w = SimRecWriter::create(&path).unwrap();
            w.write_frame(100, &[1, 2, 3, 4]).unwrap();
            w.write_frame(116, &[9, 8, 7]).unwrap();
            w.flush().unwrap();
        }
        let frames = SimRecReader::open(&path).unwrap().read_all().unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].timestamp_ms, 100);
        assert_eq!(frames[0].payload, vec![1, 2, 3, 4]);
        assert_eq!(frames[1].timestamp_ms, 116);
        assert_eq!(frames[1].payload, vec![9, 8, 7]);
    }
}
