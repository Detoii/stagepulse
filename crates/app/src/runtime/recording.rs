//! Recording lifecycle and persistent I/O diagnostics, independent of device workers.

use super::{ActiveRecording, ImuSample};
use sim_telemetry::RbrMemSample;
use std::path::Path;
use std::time::{Duration, Instant};
use tracing::{info, warn};

#[derive(Default)]
pub(super) struct Recorder {
    active: Option<ActiveRecording>,
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim_telemetry::{SimRecReader, SimRecWriter};
    use std::fs::File;
    use std::io::{BufWriter, Write};
    use std::path::PathBuf;

    struct Capture {
        recorder: Recorder,
        directory: PathBuf,
        now: Instant,
    }

    impl Capture {
        fn new() -> Self {
            let directory = std::env::temp_dir().join(format!(
                "stagepulse-recording-errors-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let now = Instant::now();
            let mut recorder = Recorder::default();
            assert!(recorder.start(Some(&directory), "capture.simrec", now, Some((1, 2)), true));
            Self {
                recorder,
                directory,
                now,
            }
        }

        // A read-only handle deterministically fails writes on Linux and Windows.
        fn unwritable_file(&self) -> File {
            File::open(self.directory.join("capture.simrec")).unwrap()
        }

        fn assert_failed(&self, operation: &str, filename: &str) {
            assert!(!self.recorder.is_active());
            let error = self.recorder.error.as_deref().unwrap();
            assert!(error.contains(operation), "{error}");
            assert!(error.contains(filename), "{error}");
            assert!(error.contains("incomplete"), "{error}");
            assert!(!self.recorder.needs_auto_start((1, 2)));
            assert!(!self.recorder.needs_auto_start((3, 4)));
        }
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            self.recorder.stop();
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    #[test]
    fn frame_write_failure_stops_capture_and_stays_latched_until_retry() {
        let mut capture = Capture::new();
        capture.recorder.active.as_mut().unwrap().writer =
            SimRecWriter::from_file(capture.unwritable_file()).unwrap();
        capture.recorder.write_frame(capture.now, &[0; 16_384]);
        capture.assert_failed("Cannot write", "capture.simrec");
        let error = capture.recorder.error.clone();
        capture.recorder.write_frame(capture.now, &[1; 664]);
        assert!(capture.recorder.stop());
        assert_eq!(capture.recorder.error, error);
        // Other streams are still flushed after the binary writer fails.
        assert!(
            std::fs::read_to_string(capture.directory.join("capture.imu.csv"))
                .unwrap()
                .starts_with("timestamp_ms,")
        );

        assert!(capture.recorder.start(
            Some(&capture.directory),
            "retry.simrec",
            capture.now,
            None,
            false
        ));
        assert!(capture.recorder.error.is_none());
        capture.recorder.write_frame(capture.now, &[1, 2, 3]);
        assert!(capture.recorder.stop());
        let frames = SimRecReader::open(capture.directory.join("retry.simrec"))
            .unwrap()
            .read_all()
            .unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].payload, [1, 2, 3]);
    }

    #[test]
    fn stop_reports_buffered_flush_failures_for_every_stream() {
        for extension in ["simrec", "imu.csv", "ffb.csv"] {
            let mut capture = Capture::new();
            let file = capture.unwritable_file();
            let rec = capture.recorder.active.as_mut().unwrap();
            match extension {
                "simrec" => rec.writer = SimRecWriter::from_file(file).unwrap(),
                "imu.csv" => {
                    rec.imu_writer = BufWriter::new(file);
                    writeln!(rec.imu_writer, "buffered IMU row").unwrap();
                }
                _ => {
                    let mut writer = BufWriter::new(file);
                    writeln!(writer, "buffered FFB row").unwrap();
                    rec.ffb_writer = Some(writer);
                }
            }
            assert!(!capture.recorder.stop());
            capture.assert_failed("Cannot flush", &format!("capture.{extension}"));
        }
    }

    #[test]
    fn sidecar_write_and_create_failures_stop_the_capture() {
        for extension in ["imu.csv", "ffb.csv", "late.ffb.csv"] {
            let mut capture = Capture::new();
            let file = capture.unwritable_file();
            let rec = capture.recorder.active.as_mut().unwrap();
            if extension == "imu.csv" {
                rec.imu_writer = BufWriter::with_capacity(1, file);
                capture.recorder.write_imu(&ImuSample {
                    captured_at: capture.now,
                    feedback: platform_io::InputFeedback::default(),
                    left_vcm: 0.0,
                    right_vcm: 0.0,
                });
            } else {
                if extension == "ffb.csv" {
                    rec.ffb_writer = Some(BufWriter::with_capacity(1, file));
                } else {
                    std::fs::create_dir(&rec.ffb_path).unwrap();
                }
                capture.recorder.write_ffb(&RbrMemSample::default(), 1);
            }
            capture.assert_failed(
                if extension == "late.ffb.csv" {
                    "Cannot create"
                } else {
                    "Cannot write"
                },
                if extension == "imu.csv" {
                    "capture.imu.csv"
                } else {
                    "capture.ffb.csv"
                },
            );
        }
    }
}

impl Recorder {
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn is_auto(&self) -> bool {
        self.active.as_ref().is_some_and(|rec| rec.is_auto)
    }

    pub fn needs_auto_start(&self, stage_car: (i32, i32)) -> bool {
        // A failed capture stays stopped, including across packets in the same batch.
        self.error.is_none()
            && self
                .active
                .as_ref()
                .is_none_or(|rec| rec.is_auto && rec.stage_car != Some(stage_car))
    }

    pub fn is_idle(&self, now: Instant) -> bool {
        self.active.as_ref().is_some_and(|rec| {
            rec.is_auto && now.duration_since(rec.last_pkt_at) > Duration::from_secs(5)
        })
    }

    pub fn start(
        &mut self,
        directory: Option<&Path>,
        filename: &str,
        now: Instant,
        stage_car: Option<(i32, i32)>,
        is_auto: bool,
    ) -> bool {
        match ActiveRecording::open(directory, filename, now, stage_car, is_auto) {
            Ok(rec) => {
                info!(
                    "Started {} recording to {} (+ .imu.csv)",
                    if is_auto { "auto" } else { "manual" },
                    rec.path.display()
                );
                self.active = Some(rec);
                self.error = None;
                true
            }
            Err(e) => {
                self.fail(e);
                false
            }
        }
    }

    /// Returns false if buffered data could not be saved. Every stop path uses this.
    pub fn stop(&mut self) -> bool {
        if let Some(mut rec) = self.active.take()
            && let Err(e) = rec.flush()
        {
            self.fail(e);
            return false;
        }
        true
    }

    pub fn write_frame(&mut self, now: Instant, raw: &[u8]) {
        self.write(|rec| {
            let ms = now.duration_since(rec.started_at).as_millis() as u64;
            rec.writer
                .write_frame(ms, raw)
                .map_err(|e| format!("Cannot write {}: {e}", rec.path.display()))?;
            rec.last_pkt_at = now;
            Ok(())
        });
    }

    pub fn write_imu(&mut self, sample: &ImuSample) {
        self.write(|rec| rec.write_imu(sample));
    }

    pub fn write_ffb(&mut self, sample: &RbrMemSample, total_steps: u32) {
        self.write(|rec| rec.write_ffb(sample, total_steps));
    }

    fn write(&mut self, operation: impl FnOnce(&mut ActiveRecording) -> Result<(), String>) {
        if let Some(rec) = self.active.as_mut()
            && let Err(e) = operation(rec)
        {
            self.fail(e);
        }
    }

    fn fail(&mut self, mut error: String) {
        // Salvage buffered data from all streams and close the failed capture.
        if let Some(mut rec) = self.active.take()
            && let Err(e) = rec.flush()
        {
            error.push_str(&format!("; {e}"));
        }
        let error = format!("Recording stopped; files may be incomplete. {error}");
        warn!("{error}");
        self.error = Some(error);
    }
}
