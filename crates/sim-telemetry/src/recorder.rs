//! Binary `.simrec` session recorder and real-time replayer for offline DSP & trigger tuning.
//!
//! Format: 8-byte magic `b"STGPULSE"`, `u32 LE` version (1), followed by frames:
//! `[timestamp_ms: u64 LE][payload_len: u32 LE][raw_bytes...]`.

use crate::games::rbr_mem::{RbrMemSample, load_ffb_csv};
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
    /// Creates a new recording, failing if the path already exists.
    pub fn create(path: impl AsRef<Path>) -> Result<Self, RecorderError> {
        Self::from_file(File::create_new(path)?)
    }

    /// Starts a recording on an already opened file.
    pub fn from_file(file: File) -> Result<Self, RecorderError> {
        let mut writer = BufWriter::new(file);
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
    pub loading_file: Option<String>,
    pub load_error: Option<String>,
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
    ffb_rows: Vec<(u32, RbrMemSample)>,
    ffb_cursor: usize,
    cursor: usize,
    parser: NgpTelemetryState,
    last_snap: TelemetrySnapshot,
    pub state: ReplayUiState,
}

impl Default for SimRecPlayer {
    fn default() -> Self {
        Self {
            frames: Vec::new(),
            ffb_rows: Vec::new(),
            ffb_cursor: 0,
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

    fn ffb_sample_for_steps(&mut self, steps: u32) -> Option<RbrMemSample> {
        if self.ffb_rows.is_empty() {
            return None;
        }
        while self.ffb_cursor + 1 < self.ffb_rows.len()
            && self.ffb_rows[self.ffb_cursor + 1].0 <= steps
        {
            self.ffb_cursor += 1;
        }
        let (row_steps, sample) = self.ffb_rows[self.ffb_cursor];
        if steps.abs_diff(row_steps) <= 60 {
            Some(sample)
        } else {
            None
        }
    }

    /// `Load` reads the recording and FFB sidecar synchronously. The app runtime calls it
    /// on its replay loader worker, then hands the prepared player to the engine.
    pub fn apply_control(&mut self, ctrl: ReplayControl) -> Result<(), RecorderError> {
        match ctrl {
            ReplayControl::Load(path) => {
                let frames = SimRecReader::open(&path)?.read_all()?;
                let ffb_path = path.with_extension("ffb.csv");
                self.ffb_rows = load_ffb_csv(&ffb_path).unwrap_or_default();
                self.ffb_cursor = 0;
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
                    ..Default::default()
                };
            }
            ReplayControl::Play => {
                if !self.frames.is_empty() {
                    if self.cursor == self.frames.len() {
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
        // The target frame is parsed below while priming; resume with the following packet.
        self.cursor = idx + 1;
        self.ffb_cursor = 0;
        self.state.position_s = self.frames[idx].timestamp_ms as f64 / 1000.0;
        let surf = self.parser.surface_override;
        self.parser = NgpTelemetryState::default();
        self.parser.surface_override = surf;
        // Prime estimator with up to 40 preceding frames (~55 ms) so wheel speeds are immediately warm
        let warm_start = idx.saturating_sub(40);
        for i in warm_start..=idx {
            let mem = self.frames[i]
                .payload
                .get(..4)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .and_then(|steps| self.ffb_sample_for_steps(steps));
            if let Some(mut s) = self
                .parser
                .update_with_mem(&self.frames[i].payload, mem.as_ref())
            {
                s.game_id = GameId::ReplayFile;
                self.last_snap = s;
            }
        }
    }

    /// Advances playback by `dt_s`, feeding every intermediate 720 Hz frame into the NGP parser.
    /// Returns the final batch before a later call pauses or restarts playback.
    pub fn step(&mut self, dt_s: f64) -> TelemetrySnapshot {
        if self.frames.is_empty() || !self.state.playing {
            let mut s = self.last_snap;
            s.paused = true;
            s.active = false;
            return s;
        }

        // Defer looping until the previous call has returned the recording's final batch.
        if self.cursor == self.frames.len() && self.state.looping {
            self.seek_internal(0.0);
        }

        self.state.position_s = (self.state.position_s + dt_s).min(self.state.duration_s);
        let reached_end = self.state.position_s >= self.state.duration_s;
        let target_ms = (self.state.position_s * 1000.0) as u64;
        let mut step_peak_impact = [0.0f32; 4];
        let mut step_peak_crash = [0.0f32; 2];
        // At EOF, drain every remaining packet even if converting seconds to ms rounds down.
        while self.cursor < self.frames.len()
            && (reached_end || self.frames[self.cursor].timestamp_ms <= target_ms)
        {
            let mem = self.frames[self.cursor]
                .payload
                .get(..4)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .and_then(|steps| self.ffb_sample_for_steps(steps));
            if let Some(mut s) = self
                .parser
                .update_with_mem(&self.frames[self.cursor].payload, mem.as_ref())
            {
                for i in 0..4 {
                    step_peak_impact[i] = step_peak_impact[i].max(s.impact_intensity[i]);
                }
                for side in 0..2 {
                    step_peak_crash[side] = step_peak_crash[side].max(s.chassis_crash[side]);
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
        for side in 0..2 {
            self.last_snap.chassis_crash[side] =
                self.last_snap.chassis_crash[side].max(step_peak_crash[side]);
        }

        if reached_end && !self.state.looping {
            self.state.playing = false;
        }
        self.last_snap
    }
}

/// Lists available `.simrec` files in the supplied recording directory.
pub fn list_simrec_files(dir: impl AsRef<Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_file() && p.extension().is_some_and(|ext| ext == "simrec") {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::rbr_ngp::{NGP_PACKET_SIZE, RawTelemetryData};
    use std::mem::offset_of;

    fn replay_player(timestamps_ms: &[u64], looping: bool) -> SimRecPlayer {
        let frames = timestamps_ms
            .iter()
            .enumerate()
            .map(|(i, &timestamp_ms)| {
                let mut payload = vec![0; NGP_PACKET_SIZE];
                payload[..4].copy_from_slice(&(i as u32 + 1).to_le_bytes());
                let throttle_offset = offset_of!(RawTelemetryData, control.throttle);
                let throttle = (i + 1) as f32 / timestamps_ms.len() as f32;
                payload[throttle_offset..throttle_offset + 4]
                    .copy_from_slice(&throttle.to_le_bytes());
                SimRecFrame {
                    timestamp_ms,
                    payload,
                }
            })
            .collect();
        SimRecPlayer {
            frames,
            state: ReplayUiState {
                playing: !timestamps_ms.is_empty(),
                looping,
                duration_s: timestamps_ms.last().copied().unwrap_or(0) as f64 / 1000.0,
                frame_count: timestamps_ms.len(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn replay_returns_final_batch_before_stopping() {
        for final_dt in [0.002, 0.01] {
            let mut player = replay_player(&[0, 1, 2, 3, 4], false);
            // A collision in the final batch must survive even though the last packet is calm.
            let shock_offset = offset_of!(RawTelemetryData, car.accelerations.sway);
            player.frames[3].payload[shock_offset..shock_offset + 4]
                .copy_from_slice(&100.0f32.to_le_bytes());
            assert_eq!(player.step(0.002).frame_counter, 3);

            let final_snap = player.step(final_dt);
            assert_eq!(final_snap.frame_counter, 5);
            assert_eq!(final_snap.throttle, 1.0);
            assert!(final_snap.active && !final_snap.paused);
            assert!(final_snap.chassis_crash[0] > 0.0);
            assert!(final_snap.impact_intensity[0] > 0.0);
            assert_eq!(player.state.position_s, player.state.duration_s);
            assert!(!player.state.playing);

            let stopped = player.step(0.004);
            assert_eq!(stopped.frame_counter, final_snap.frame_counter);
            assert_eq!(stopped.throttle, final_snap.throttle);
            assert!(stopped.paused && !stopped.active);
        }
    }

    #[test]
    fn replay_returns_final_batch_before_looping() {
        for final_dt in [0.002, 0.01] {
            let mut player = replay_player(&[0, 1, 2, 3, 4], true);
            assert_eq!(player.step(0.002).frame_counter, 3);

            let final_snap = player.step(final_dt);
            assert_eq!(final_snap.frame_counter, 5);
            assert_eq!(final_snap.throttle, 1.0);
            assert!(final_snap.active && !final_snap.paused);
            assert_eq!(player.state.position_s, player.state.duration_s);
            assert!(player.state.playing);

            let restarted = player.step(0.0);
            assert_eq!(restarted.frame_counter, 1);
            assert_eq!(restarted.throttle, 0.2);
            assert!(restarted.active && !restarted.paused);
            assert_eq!(player.state.position_s, 0.0);
            assert_eq!(player.step(0.004).frame_counter, 5);
        }
    }

    #[test]
    fn replay_drains_final_timestamp_despite_float_rounding() {
        let mut player = replay_player(&[0, 1000, 1001], false);
        let final_snap = player.step(player.state.duration_s);
        assert_eq!(final_snap.frame_counter, 3);
        assert_eq!(final_snap.throttle, 1.0);
    }

    #[test]
    fn replay_handles_zero_duration_recordings() {
        for timestamps in [&[0][..], &[0, 0, 0][..]] {
            for looping in [false, true] {
                let mut player = replay_player(timestamps, looping);
                for iteration in 0..2 {
                    let snap = player.step(0.004);
                    assert_eq!(snap.frame_counter, timestamps.len() as u64);
                    assert_eq!(snap.throttle, 1.0);
                    assert_eq!(snap.active, iteration == 0 || looping);
                    assert_eq!(snap.paused, iteration > 0 && !looping);
                    assert_eq!(player.state.playing, looping);
                }
            }
        }
    }

    #[test]
    fn replay_resumes_near_end_without_skipping_remaining_frames() {
        let mut player = replay_player(&[0, 50, 99, 100], false);
        assert_eq!(player.step(0.099).frame_counter, 3);
        player.apply_control(ReplayControl::Pause).unwrap();
        player.apply_control(ReplayControl::Play).unwrap();
        assert_eq!(player.state.position_s, 0.099);
        let final_snap = player.step(0.001);
        assert_eq!(final_snap.frame_counter, 4);
        assert_eq!(final_snap.throttle, 1.0);

        player.apply_control(ReplayControl::Play).unwrap();
        assert_eq!(player.state.position_s, 0.0);
        assert!(player.step(0.0).active);
    }

    #[test]
    fn replay_discovery_only_lists_files_in_selected_directory() {
        let root =
            std::env::temp_dir().join(format!("stagepulse_discovery_{}", std::process::id()));
        let selected = root.join("custom recordings");
        std::fs::create_dir_all(selected.join("directory.simrec")).unwrap();
        File::create(root.join("outside.simrec")).unwrap();
        File::create(selected.join("b.simrec")).unwrap();
        File::create(selected.join("a.simrec")).unwrap();
        File::create(selected.join("a.imu.csv")).unwrap();
        assert_eq!(
            list_simrec_files(&selected),
            vec![selected.join("a.simrec"), selected.join("b.simrec")]
        );
        assert!(list_simrec_files(root.join("missing")).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn simrec_roundtrip() {
        let path = std::env::temp_dir().join(format!(
            "stagepulse_test_roundtrip_{}_{}.simrec",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        {
            let mut w = SimRecWriter::create(&path).unwrap();
            w.write_frame(100, &[1, 2, 3, 4]).unwrap();
            w.write_frame(116, &[9, 8, 7]).unwrap();
            w.flush().unwrap();
        }
        assert!(matches!(
            SimRecWriter::create(&path),
            Err(RecorderError::Io(e)) if e.kind() == std::io::ErrorKind::AlreadyExists
        ));
        let frames = SimRecReader::open(&path).unwrap().read_all().unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].timestamp_ms, 100);
        assert_eq!(frames[0].payload, vec![1, 2, 3, 4]);
        assert_eq!(frames[1].timestamp_ms, 116);
        assert_eq!(frames[1].payload, vec![9, 8, 7]);
    }
}
