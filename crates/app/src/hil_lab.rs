//! Hardware-in-the-Loop (HIL) DualSense VCM Characterization Lab.
//!
//! Runs 4 automated physical tests against a stationary DualSense / DualSense Edge
//! (Adaptive Triggers forced OFF, 48 kHz 4-ch PipeWire VCM output, 1 kHz USB IMU capture):
//! 1. `freq_sweep.csv`        — Independent Left (`ch2`) & Right (`ch3`) transfer function (30..240 Hz)
//! 2. `step_latency.csv`      — End-to-end command->IMU latency, mechanical rise time, & coil ring-down
//! 3. `linearity.csv`         — Amplitude linearity, stiction deadzone & physical saturation knee (65 & 120 Hz)
//! 4. `masking_doubletap.csv` — Busy-feed impact-over-slip contrast & double-tap temporal resolution

use crate::config::AppConfig;
use haptics_dsp::HapticConfig;
use platform_io::{AudioEngine, AudioMetersAtomic, ControllerRuntime};
use sim_telemetry::{GameId, SurfaceType, TelemetrySnapshot};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct LabRig {
    cfg: AppConfig,
    meters: Arc<AudioMetersAtomic>,
    audio: AudioEngine,
    dsp_telem_tx: triple_buffer::Input<TelemetrySnapshot>,
    dsp_cfg_tx: triple_buffer::Input<HapticConfig>,
    controller: ControllerRuntime,
    last_ctrl_tick: Instant,
    imu_buf: Vec<platform_io::InputFeedback>,
}

impl LabRig {
    fn open() -> Self {
        let mut cfg = AppConfig::load();
        cfg.controller.triggers.enabled = false;

        let meters = Arc::new(AudioMetersAtomic::default());
        let mut audio = AudioEngine::new(Arc::clone(&meters));
        let (dsp_telem_tx, dsp_telem_rx) =
            triple_buffer::triple_buffer(&TelemetrySnapshot::default());
        let (dsp_cfg_tx, dsp_cfg_rx) = triple_buffer::triple_buffer(&cfg.haptics);
        let pref = if cfg.preferred_audio_device.is_empty() {
            None
        } else {
            Some(cfg.preferred_audio_device.as_str())
        };
        audio
            .start(pref, dsp_telem_rx, dsp_cfg_rx)
            .expect("start 4ch PipeWire haptic sink");

        let mut controller = ControllerRuntime::default();
        let idle = TelemetrySnapshot::default();
        for _ in 0..8 {
            controller.tick(&idle, &cfg.controller, &cfg.haptics, true, false);
            std::thread::sleep(Duration::from_millis(45));
        }
        let mut imu_buf = Vec::with_capacity(64);
        controller.poll_imu_batch(&mut imu_buf);
        imu_buf.clear();

        println!(
            "HIL Lab Rig Ready: backend={:?}, audio={} ({} Hz, {} ch)",
            controller.status.backend,
            audio.health.device_name,
            audio.health.sample_rate,
            audio.health.channels
        );

        Self {
            cfg,
            meters,
            audio,
            dsp_telem_tx,
            dsp_cfg_tx,
            controller,
            last_ctrl_tick: Instant::now(),
            imu_buf,
        }
    }

    fn keepalive(&mut self) {
        self.controller.pump_usb_audio_keepalive(true);
        if self.last_ctrl_tick.elapsed() >= Duration::from_millis(100) {
            self.last_ctrl_tick = Instant::now();
            let idle = TelemetrySnapshot::default();
            self.controller
                .tick(&idle, &self.cfg.controller, &self.cfg.haptics, true, false);
        }
    }

    fn set_tone(&mut self, tone: Option<(f32, f32, f32)>) {
        let mut h = self.cfg.haptics;
        h.lab_tone = tone;
        self.dsp_cfg_tx.write(h);
    }

    fn silence(&mut self, ms: u64) {
        self.set_tone(None);
        self.dsp_telem_tx.write(TelemetrySnapshot::default());
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_millis(ms) {
            self.keepalive();
            self.imu_buf.clear();
            self.controller.poll_imu_batch(&mut self.imu_buf);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn capture_window<F: FnMut(u64, &platform_io::InputFeedback, f32, f32)>(
        &mut self,
        dur_ms: u64,
        epoch: Instant,
        mut on_sample: F,
    ) {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_millis(dur_ms) {
            self.keepalive();
            self.imu_buf.clear();
            self.controller.poll_imu_batch(&mut self.imu_buf);
            if !self.imu_buf.is_empty() {
                let t_us = epoch.elapsed().as_micros() as u64;
                let (lv, rv, _) = self.meters.load();
                let n = self.imu_buf.len() as u64;
                for (k, fb) in self.imu_buf.iter().enumerate() {
                    // Spread batched 1 kHz HID reports by 1000 us backwards from drain time
                    let sample_us = t_us.saturating_sub((n - 1 - k as u64) * 1000);
                    on_sample(sample_us, fb, lv, rv);
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn shutdown(mut self) {
        self.silence(100);
        self.audio.stop();
        self.controller.disconnect_cleanly();
    }
}

pub fn run_characterization_suite(out_dir: &str) {
    fs::create_dir_all(out_dir).expect("create out_dir");
    let mut rig = LabRig::open();

    // -------------------------------------------------------------------------
    // EXPERIMENT 1: Independent Left (ch2) & Right (ch3) Frequency Transfer Function
    // -------------------------------------------------------------------------
    {
        let path = Path::new(out_dir).join("freq_sweep.csv");
        let mut bw = BufWriter::new(File::create(&path).expect("freq_sweep.csv"));
        writeln!(
            bw,
            "side,hz,t_us,gyro_x,gyro_y,gyro_z,accel_x,accel_y,accel_z,accel_mag"
        )
        .unwrap();

        let mut freqs: Vec<f32> = (30..=160).step_by(5).map(|v| v as f32).collect();
        freqs.extend((170..=240).step_by(10).map(|v| v as f32));

        println!(
            "[Exp 1/4] Frequency Transfer Function: {} freqs x 2 sides (amp=0.75)...",
            freqs.len()
        );
        // Capture quiet noise floor first
        rig.silence(250);
        let epoch = Instant::now();
        rig.capture_window(300, epoch, |t_us, fb, _, _| {
            let _ = writeln!(
                bw,
                "FLOOR,0,{t_us},{},{},{},{},{},{},{:.2}",
                fb.gyro[0],
                fb.gyro[1],
                fb.gyro[2],
                fb.accel[0],
                fb.accel[1],
                fb.accel[2],
                fb.accel_magnitude()
            );
        });

        for (side_lbl, l_amp, r_amp) in [("LEFT", 0.75f32, 0.0f32), ("RIGHT", 0.0f32, 0.75f32)] {
            for &hz in &freqs {
                rig.set_tone(Some((hz, l_amp, r_amp)));
                // 45 ms settle, 150 ms steady-state measurement
                let settle = Instant::now();
                while settle.elapsed() < Duration::from_millis(45) {
                    rig.imu_buf.clear();
                    rig.controller.poll_imu_batch(&mut rig.imu_buf);
                    std::thread::sleep(Duration::from_millis(1));
                }
                let ep = Instant::now();
                rig.capture_window(150, ep, |t_us, fb, _, _| {
                    let _ = writeln!(
                        bw,
                        "{side_lbl},{hz:.0},{t_us},{},{},{},{},{},{},{:.2}",
                        fb.gyro[0],
                        fb.gyro[1],
                        fb.gyro[2],
                        fb.accel[0],
                        fb.accel[1],
                        fb.accel[2],
                        fb.accel_magnitude()
                    );
                });
            }
            rig.silence(150);
        }
        let _ = bw.flush();
        println!("  -> wrote {}", path.display());
    }

    // -------------------------------------------------------------------------
    // EXPERIMENT 2: End-to-End Impulse Latency, Mechanical Rise & Ring-Down
    // -------------------------------------------------------------------------
    {
        let path = Path::new(out_dir).join("step_latency.csv");
        let mut bw = BufWriter::new(File::create(&path).expect("step_latency.csv"));
        writeln!(
            bw,
            "kind,trial,cmd_on,t_us,accel_x,accel_y,accel_z,accel_mag,gyro_z,left_vcm,right_vcm"
        )
        .unwrap();

        println!("[Exp 2/4] End-to-End Latency & Rise/Ring-Down (10x 65Hz step + 10x 120Hz 16ms click)...");
        rig.silence(200);

        for (kind, hz, on_ms, off_ms) in [
            ("STEP65", 65.0f32, 85u64, 150u64),
            ("CLICK120", 120.0f32, 16u64, 130u64),
        ] {
            for trial in 0..10u32 {
                let ep = Instant::now();
                // 30 ms pre-trigger silence
                rig.set_tone(None);
                rig.capture_window(30, ep, |t_us, fb, lv, rv| {
                    let _ = writeln!(
                        bw,
                        "{kind},{trial},0,{t_us},{},{},{},{:.2},{},{:.4},{:.4}",
                        fb.accel[0], fb.accel[1], fb.accel[2], fb.accel_magnitude(), fb.gyro[2], lv, rv
                    );
                });
                // Command ON at t ~ 30_000 us
                rig.set_tone(Some((hz, 0.90, 0.90)));
                rig.capture_window(on_ms, ep, |t_us, fb, lv, rv| {
                    let _ = writeln!(
                        bw,
                        "{kind},{trial},1,{t_us},{},{},{},{:.2},{},{:.4},{:.4}",
                        fb.accel[0], fb.accel[1], fb.accel[2], fb.accel_magnitude(), fb.gyro[2], lv, rv
                    );
                });
                // Command OFF -> observe mechanical ring-down
                rig.set_tone(None);
                rig.capture_window(off_ms, ep, |t_us, fb, lv, rv| {
                    let _ = writeln!(
                        bw,
                        "{kind},{trial},0,{t_us},{},{},{},{:.2},{},{:.4},{:.4}",
                        fb.accel[0], fb.accel[1], fb.accel[2], fb.accel_magnitude(), fb.gyro[2], lv, rv
                    );
                });
            }
        }
        let _ = bw.flush();
        println!("  -> wrote {}", path.display());
    }

    // -------------------------------------------------------------------------
    // EXPERIMENT 3: Amplitude Linearity, Stiction Deadzone & Saturation Knee
    // -------------------------------------------------------------------------
    {
        let path = Path::new(out_dir).join("linearity.csv");
        let mut bw = BufWriter::new(File::create(&path).expect("linearity.csv"));
        writeln!(bw, "hz,amp,t_us,accel_mag,gyro_z").unwrap();

        let amps = [0.00f32, 0.03, 0.06, 0.10, 0.15, 0.22, 0.30, 0.42, 0.55, 0.70, 0.82, 0.94];
        println!("[Exp 3/4] Amplitude Linearity & Stiction Deadzone (65 Hz & 120 Hz)...");
        rig.silence(200);

        for &hz in &[65.0f32, 120.0f32] {
            for &amp in &amps {
                if amp <= 0.0 {
                    rig.set_tone(None);
                } else {
                    rig.set_tone(Some((hz, amp, amp)));
                }
                let settle = Instant::now();
                while settle.elapsed() < Duration::from_millis(45) {
                    rig.imu_buf.clear();
                    rig.controller.poll_imu_batch(&mut rig.imu_buf);
                    std::thread::sleep(Duration::from_millis(1));
                }
                let ep = Instant::now();
                rig.capture_window(150, ep, |t_us, fb, _, _| {
                    let _ = writeln!(
                        bw,
                        "{hz:.0},{amp:.2},{t_us},{:.2},{}",
                        fb.accel_magnitude(),
                        fb.gyro[2]
                    );
                });
            }
            rig.silence(150);
        }
        let _ = bw.flush();
        println!("  -> wrote {}", path.display());
    }

    // -------------------------------------------------------------------------
    // EXPERIMENT 4: Production DSP Busy-Feed Masking & Double-Tap Resolution
    // -------------------------------------------------------------------------
    {
        let path = Path::new(out_dir).join("masking_doubletap.csv");
        let mut bw = BufWriter::new(File::create(&path).expect("masking_doubletap.csv"));
        writeln!(bw, "case,t_us,cmd_imp,accel_mag,left_vcm,right_vcm").unwrap();

        println!("[Exp 4/4] Busy-Feed Masking (Gravel + 0/45/80% slip) & Double-Tap Separation...");
        rig.set_tone(None);
        rig.silence(200);

        // 4A: Double-tap separation at spacings [25, 40, 60, 90, 140] ms on light gravel
        for &gap_ms in &[25u64, 40, 60, 90, 140] {
            let label = format!("DTAP_{gap_ms}ms");
            let mut base = TelemetrySnapshot {
                game_id: GameId::SyntheticBench,
                active: true,
                paused: false,
                ground_speed_kmh: 95.0,
                wheel_speed_kmh: [95.0; 4],
                surface: [SurfaceType::Gravel; 4],
                surface_roughness: [0.55; 4],
                susp_deflection_norm: [0.5; 4],
                ..Default::default()
            };
            let ep = Instant::now();
            rig.dsp_telem_tx.write(base);
            rig.capture_window(120, ep, |t_us, fb, lv, rv| {
                let _ = writeln!(bw, "{label},{t_us},0.00,{:.2},{lv:.4},{rv:.4}", fb.accel_magnitude());
            });
            // Tap 1 (imp=0.80 on FL)
            base.impact_intensity = [0.80, 0.0, 0.0, 0.0];
            rig.meters.latch_impacts(base.impact_intensity);
            rig.dsp_telem_tx.write(base);
            rig.capture_window(12, ep, |t_us, fb, lv, rv| {
                let _ = writeln!(bw, "{label},{t_us},0.80,{:.2},{lv:.4},{rv:.4}", fb.accel_magnitude());
            });
            // Gap
            base.impact_intensity = [0.0; 4];
            rig.dsp_telem_tx.write(base);
            rig.capture_window(gap_ms.saturating_sub(12).max(8), ep, |t_us, fb, lv, rv| {
                let _ = writeln!(bw, "{label},{t_us},0.00,{:.2},{lv:.4},{rv:.4}", fb.accel_magnitude());
            });
            // Tap 2 (imp=0.80 on FL)
            base.impact_intensity = [0.80, 0.0, 0.0, 0.0];
            rig.meters.latch_impacts(base.impact_intensity);
            rig.dsp_telem_tx.write(base);
            rig.capture_window(12, ep, |t_us, fb, lv, rv| {
                let _ = writeln!(bw, "{label},{t_us},0.80,{:.2},{lv:.4},{rv:.4}", fb.accel_magnitude());
            });
            base.impact_intensity = [0.0; 4];
            rig.dsp_telem_tx.write(base);
            rig.capture_window(220, ep, |t_us, fb, lv, rv| {
                let _ = writeln!(bw, "{label},{t_us},0.00,{:.2},{lv:.4},{rv:.4}", fb.accel_magnitude());
            });
        }

        // 4B: Impact contrast over busy slip feeds (0%, 45%, 80% slip on Gravel!)
        for &slip in &[0.0f32, 45.0, 80.0] {
            let label = format!("MASK_SLIP_{slip:.0}");
            let mut base = TelemetrySnapshot {
                game_id: GameId::SyntheticBench,
                active: true,
                paused: false,
                ground_speed_kmh: 95.0,
                wheel_speed_kmh: [95.0 * (1.0 + slip / 100.0); 4],
                slip_pct: [slip, slip, slip, slip],
                surface: [SurfaceType::Gravel; 4],
                surface_roughness: [0.65; 4],
                susp_deflection_norm: [0.5; 4],
                throttle: if slip > 0.0 { 0.9 } else { 0.2 },
                ..Default::default()
            };
            let ep = Instant::now();
            rig.dsp_telem_tx.write(base);
            rig.capture_window(220, ep, |t_us, fb, lv, rv| {
                let _ = writeln!(bw, "{label},{t_us},0.00,{:.2},{lv:.4},{rv:.4}", fb.accel_magnitude());
            });
            // Fire medium rut (0.65)
            base.impact_intensity = [0.65, 0.0, 0.65, 0.0];
            rig.meters.latch_impacts(base.impact_intensity);
            rig.dsp_telem_tx.write(base);
            rig.capture_window(16, ep, |t_us, fb, lv, rv| {
                let _ = writeln!(bw, "{label},{t_us},0.65,{:.2},{lv:.4},{rv:.4}", fb.accel_magnitude());
            });
            base.impact_intensity = [0.0; 4];
            rig.dsp_telem_tx.write(base);
            rig.capture_window(220, ep, |t_us, fb, lv, rv| {
                let _ = writeln!(bw, "{label},{t_us},0.00,{:.2},{lv:.4},{rv:.4}", fb.accel_magnitude());
            });
            // Fire hard slam (1.00)
            base.impact_intensity = [1.0, 1.0, 0.85, 0.85];
            rig.meters.latch_impacts(base.impact_intensity);
            rig.dsp_telem_tx.write(base);
            rig.capture_window(16, ep, |t_us, fb, lv, rv| {
                let _ = writeln!(bw, "{label},{t_us},1.00,{:.2},{lv:.4},{rv:.4}", fb.accel_magnitude());
            });
            base.impact_intensity = [0.0; 4];
            rig.dsp_telem_tx.write(base);
            rig.capture_window(250, ep, |t_us, fb, lv, rv| {
                let _ = writeln!(bw, "{label},{t_us},0.00,{:.2},{lv:.4},{rv:.4}", fb.accel_magnitude());
            });
        }

        let _ = bw.flush();
        println!("  -> wrote {}", path.display());
    }

    rig.shutdown();
    println!("HIL Characterization Suite complete!");
}
