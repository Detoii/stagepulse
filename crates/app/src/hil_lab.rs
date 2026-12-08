//! Hardware-in-the-Loop (HIL) DualSense VCM Characterization Lab.
//!
//! Runs 4 automated physical tests against a stationary DualSense / DualSense Edge
//! (Adaptive Triggers forced OFF, 48 kHz 4-ch PipeWire VCM output, 1 kHz USB IMU capture):
//! 1. `freq_sweep.csv`        — Independent Left (`ch2`) & Right (`ch3`) transfer function (30..240 Hz)
//! 2. `step_latency.csv`      — End-to-end command->IMU latency, mechanical rise time, & coil ring-down
//! 3. `linearity.csv`         — Amplitude linearity, stiction deadzone & physical saturation knee (65 & 120 Hz)
//! 4. `masking_doubletap.csv` — Busy-feed impact-over-slip contrast & double-tap temporal resolution

use crate::config::AppConfig;
use dsx_bridge::{
    DsxHapticPreset, DsxLegacyUdpClient, DsxV3Client, HapticsWaveform, TriggerSide,
    build_haptics_preset, build_haptics_stop, build_player_led, build_rgb, build_rumble,
    build_trigger_effect,
};
use dualsense_proto::{PlayerLeds, RgbColor, TriggerEffect};
use haptics_dsp::HapticConfig;
use platform_io::{AudioEngine, AudioMetersAtomic, BackendPreference, ControllerRuntime};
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
    fn open(backend_override: Option<BackendPreference>) -> Self {
        let mut cfg = AppConfig::load();
        cfg.controller.triggers.enabled = false;
        if let Some(pref) = backend_override {
            cfg.controller.preference = pref;
        }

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
            "HIL Lab Rig Ready: backend={:?}, audio={} ({} Hz, {} ch, {})",
            controller.status.backend,
            audio.health.device_name,
            audio.health.sample_rate,
            audio.health.channels,
            audio.health.format_label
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

pub fn run_characterization_suite(out_dir: &str, backend_override: Option<BackendPreference>) {
    fs::create_dir_all(out_dir).expect("create out_dir");
    let mut rig = LabRig::open(backend_override);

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

        println!(
            "[Exp 2/4] End-to-End Latency & Rise/Ring-Down (10x 65Hz step + 10x 120Hz 16ms click)..."
        );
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
                        fb.accel[0],
                        fb.accel[1],
                        fb.accel[2],
                        fb.accel_magnitude(),
                        fb.gyro[2],
                        lv,
                        rv
                    );
                });
                // Command ON at t ~ 30_000 us
                rig.set_tone(Some((hz, 0.90, 0.90)));
                rig.capture_window(on_ms, ep, |t_us, fb, lv, rv| {
                    let _ = writeln!(
                        bw,
                        "{kind},{trial},1,{t_us},{},{},{},{:.2},{},{:.4},{:.4}",
                        fb.accel[0],
                        fb.accel[1],
                        fb.accel[2],
                        fb.accel_magnitude(),
                        fb.gyro[2],
                        lv,
                        rv
                    );
                });
                // Command OFF -> observe mechanical ring-down
                rig.set_tone(None);
                rig.capture_window(off_ms, ep, |t_us, fb, lv, rv| {
                    let _ = writeln!(
                        bw,
                        "{kind},{trial},0,{t_us},{},{},{},{:.2},{},{:.4},{:.4}",
                        fb.accel[0],
                        fb.accel[1],
                        fb.accel[2],
                        fb.accel_magnitude(),
                        fb.gyro[2],
                        lv,
                        rv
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

        let amps = [
            0.00f32, 0.03, 0.06, 0.10, 0.15, 0.22, 0.30, 0.42, 0.55, 0.70, 0.82, 0.94,
        ];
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
                let _ = writeln!(
                    bw,
                    "{label},{t_us},0.00,{:.2},{lv:.4},{rv:.4}",
                    fb.accel_magnitude()
                );
            });
            // Tap 1 (imp=0.80 on FL)
            base.impact_intensity = [0.80, 0.0, 0.0, 0.0];
            rig.meters.latch_impacts(base.impact_intensity);
            rig.dsp_telem_tx.write(base);
            rig.capture_window(12, ep, |t_us, fb, lv, rv| {
                let _ = writeln!(
                    bw,
                    "{label},{t_us},0.80,{:.2},{lv:.4},{rv:.4}",
                    fb.accel_magnitude()
                );
            });
            // Gap
            base.impact_intensity = [0.0; 4];
            rig.dsp_telem_tx.write(base);
            rig.capture_window(gap_ms.saturating_sub(12).max(8), ep, |t_us, fb, lv, rv| {
                let _ = writeln!(
                    bw,
                    "{label},{t_us},0.00,{:.2},{lv:.4},{rv:.4}",
                    fb.accel_magnitude()
                );
            });
            // Tap 2 (imp=0.80 on FL)
            base.impact_intensity = [0.80, 0.0, 0.0, 0.0];
            rig.meters.latch_impacts(base.impact_intensity);
            rig.dsp_telem_tx.write(base);
            rig.capture_window(12, ep, |t_us, fb, lv, rv| {
                let _ = writeln!(
                    bw,
                    "{label},{t_us},0.80,{:.2},{lv:.4},{rv:.4}",
                    fb.accel_magnitude()
                );
            });
            base.impact_intensity = [0.0; 4];
            rig.dsp_telem_tx.write(base);
            rig.capture_window(220, ep, |t_us, fb, lv, rv| {
                let _ = writeln!(
                    bw,
                    "{label},{t_us},0.00,{:.2},{lv:.4},{rv:.4}",
                    fb.accel_magnitude()
                );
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
                let _ = writeln!(
                    bw,
                    "{label},{t_us},0.00,{:.2},{lv:.4},{rv:.4}",
                    fb.accel_magnitude()
                );
            });
            // Fire medium rut (0.65)
            base.impact_intensity = [0.65, 0.0, 0.65, 0.0];
            rig.meters.latch_impacts(base.impact_intensity);
            rig.dsp_telem_tx.write(base);
            rig.capture_window(16, ep, |t_us, fb, lv, rv| {
                let _ = writeln!(
                    bw,
                    "{label},{t_us},0.65,{:.2},{lv:.4},{rv:.4}",
                    fb.accel_magnitude()
                );
            });
            base.impact_intensity = [0.0; 4];
            rig.dsp_telem_tx.write(base);
            rig.capture_window(220, ep, |t_us, fb, lv, rv| {
                let _ = writeln!(
                    bw,
                    "{label},{t_us},0.00,{:.2},{lv:.4},{rv:.4}",
                    fb.accel_magnitude()
                );
            });
            // Fire hard slam (1.00)
            base.impact_intensity = [1.0, 1.0, 0.85, 0.85];
            rig.meters.latch_impacts(base.impact_intensity);
            rig.dsp_telem_tx.write(base);
            rig.capture_window(16, ep, |t_us, fb, lv, rv| {
                let _ = writeln!(
                    bw,
                    "{label},{t_us},1.00,{:.2},{lv:.4},{rv:.4}",
                    fb.accel_magnitude()
                );
            });
            base.impact_intensity = [0.0; 4];
            rig.dsp_telem_tx.write(base);
            rig.capture_window(250, ep, |t_us, fb, lv, rv| {
                let _ = writeln!(
                    bw,
                    "{label},{t_us},0.00,{:.2},{lv:.4},{rv:.4}",
                    fb.accel_magnitude()
                );
            });
        }

        let _ = bw.flush();
        println!("  -> wrote {}", path.display());
    }

    rig.shutdown();
    println!("HIL Characterization Suite complete!");
}

#[derive(Debug, Default, Clone, Copy)]
struct AlsaStatusSample {
    running: bool,
    closed: bool,
    delay_frames: i64,
    avail_frames: i64,
}

fn find_dualsense_alsa_card() -> Option<u32> {
    for card in 0..16u32 {
        let p = format!("/proc/asound/card{card}/stream0");
        if let Ok(txt) = fs::read_to_string(&p) {
            let lower = txt.to_ascii_lowercase();
            if lower.contains("dualsense") || lower.contains("wireless control") {
                return Some(card);
            }
        }
    }
    None
}

fn read_alsa_status(card: u32) -> AlsaStatusSample {
    let p = format!("/proc/asound/card{card}/pcm0p/sub0/status");
    let Ok(txt) = fs::read_to_string(&p) else {
        return AlsaStatusSample {
            closed: true,
            ..Default::default()
        };
    };
    let trimmed = txt.trim();
    if trimmed == "closed" {
        return AlsaStatusSample {
            closed: true,
            ..Default::default()
        };
    }
    let mut out = AlsaStatusSample::default();
    for line in trimmed.lines() {
        if let Some(rest) = line.strip_prefix("state:") {
            out.running = rest.trim() == "RUNNING";
        } else if let Some(rest) = line.strip_prefix("delay") {
            if let Some((_, v)) = rest.split_once(':') {
                out.delay_frames = v.trim().parse().unwrap_or(0);
            }
        } else if let Some(rest) = line.strip_prefix("avail") {
            if let Some((_, v)) = rest.split_once(':') {
                out.avail_frames = v.trim().parse().unwrap_or(0);
            }
        }
    }
    out
}

/// Experiment 1/2B: PipeWire Cold->Fast-Bounce Reliability (10 trials) + 20-second Active Stability Test.
///
/// Proves whether a single deterministic fast PipeWire bounce (`stop -> suspend_node -> immediate start`)
/// reliably drains the DualSense Edge's ~46 ms cold USB FIFO down to the safe ~20-28 ms low-FIFO zone
/// (~32-40 ms total end-to-end latency) and holds that lock with zero drift/underrun over 20 s of
/// continuous active rally haptics.
pub fn run_fifo_bounce_stability_test(
    trials: usize,
    pre_suspend_sleep_ms: u64,
    out_csv: &str,
    backend_override: Option<BackendPreference>,
) {
    let mut cfg = AppConfig::load();
    cfg.controller.triggers.enabled = false;
    if let Some(pref) = backend_override {
        cfg.controller.preference = pref;
    }

    let alsa_card = find_dualsense_alsa_card();
    println!(
        "HIL FIFO Bounce + Stability Test: trials={trials}, pre_suspend_sleep={pre_suspend_sleep_ms}ms, alsa_card={alsa_card:?}"
    );

    let mut controller = ControllerRuntime::default();
    let idle = TelemetrySnapshot::default();
    for _ in 0..8 {
        controller.tick(&idle, &cfg.controller, &cfg.haptics, true, false);
        std::thread::sleep(Duration::from_millis(45));
    }
    let mut imu_buf = Vec::with_capacity(64);
    controller.poll_imu_batch(&mut imu_buf);
    imu_buf.clear();

    let pref = if cfg.preferred_audio_device.is_empty() {
        None
    } else {
        Some(cfg.preferred_audio_device.as_str())
    };

    if let Some(parent) = Path::new(out_csv).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let mut bw = BufWriter::new(File::create(out_csv).expect("create stability csv"));
    writeln!(
        bw,
        "phase,trial,t_s,t_aud_ms,asound_delay_ms,asound_avail_fr,t_mech_ms,peak_delta_lsb,residual_ms"
    )
    .unwrap();

    let mut last_ctrl_tick = Instant::now();
    let keepalive = |controller: &mut ControllerRuntime,
                     last_ctrl_tick: &mut Instant,
                     imu_buf: &mut Vec<platform_io::InputFeedback>,
                     cfg: &AppConfig| {
        controller.pump_usb_audio_keepalive(true);
        if last_ctrl_tick.elapsed() >= Duration::from_millis(100) {
            *last_ctrl_tick = Instant::now();
            let idle = TelemetrySnapshot::default();
            controller.tick(&idle, &cfg.controller, &cfg.haptics, true, false);
        }
        imu_buf.clear();
        controller.poll_imu_batch(imu_buf);
    };

    let measure_one = |controller: &mut ControllerRuntime,
                       imu_buf: &mut Vec<platform_io::InputFeedback>,
                       meters: &Arc<AudioMetersAtomic>,
                       dsp_telem_tx: &mut triple_buffer::Input<TelemetrySnapshot>,
                       dsp_cfg_tx: &mut triple_buffer::Input<HapticConfig>,
                       cfg: &AppConfig,
                       alsa_card: Option<u32>|
     -> (f64, f64, i64, f64, f64, f64) {
        let mut h_off = cfg.haptics;
        h_off.lab_tone = None;
        dsp_cfg_tx.write(h_off);
        dsp_telem_tx.write(TelemetrySnapshot::default());

        // Quiet settle (140 ms so any prior active gravel + 44 ms pipeline + coil ringdown fully decays)
        let settle = Instant::now();
        while settle.elapsed() < Duration::from_millis(140) {
            controller.pump_usb_audio_keepalive(true);
            imu_buf.clear();
            controller.poll_imu_batch(imu_buf);
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut sum_x = 0.0f64;
        let mut sum_y = 0.0f64;
        let mut sum_z = 0.0f64;
        let mut n_base = 0usize;
        let base_t0 = Instant::now();
        while base_t0.elapsed() < Duration::from_millis(45) {
            controller.pump_usb_audio_keepalive(true);
            imu_buf.clear();
            controller.poll_imu_batch(imu_buf);
            for fb in imu_buf.iter() {
                sum_x += fb.accel[0] as f64;
                sum_y += fb.accel[1] as f64;
                sum_z += fb.accel[2] as f64;
                n_base += 1;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let (ax0, ay0, az0) = if n_base > 0 {
            (
                sum_x / n_base as f64,
                sum_y / n_base as f64,
                sum_z / n_base as f64,
            )
        } else {
            (0.0, 0.0, 0.0)
        };

        let st = alsa_card.map(read_alsa_status).unwrap_or_default();
        let asound_delay_ms = st.delay_frames as f64 / 48.0;

        let mut h_on = cfg.haptics;
        h_on.lab_tone = Some((120.0, 0.90, 0.90));
        let t_cmd = Instant::now();
        dsp_cfg_tx.write(h_on);

        let mut t_aud_ms: Option<f64> = None;
        let mut samples: Vec<(u64, f64)> = Vec::with_capacity(200);
        let mut turned_off = false;
        while t_cmd.elapsed() < Duration::from_millis(140) {
            if !turned_off && t_cmd.elapsed() >= Duration::from_millis(16) {
                dsp_cfg_tx.write(h_off);
                turned_off = true;
            }
            controller.pump_usb_audio_keepalive(true);
            let (lv, rv, _) = meters.load();
            if t_aud_ms.is_none() && (lv > 0.05 || rv > 0.05) {
                t_aud_ms = Some(t_cmd.elapsed().as_secs_f64() * 1000.0);
            }
            imu_buf.clear();
            controller.poll_imu_batch(imu_buf);
            if !imu_buf.is_empty() {
                let t_us = t_cmd.elapsed().as_micros() as u64;
                let n = imu_buf.len() as u64;
                for (k, fb) in imu_buf.iter().enumerate() {
                    let sample_us = t_us.saturating_sub((n - 1 - k as u64) * 1000);
                    let dx = fb.accel[0] as f64 - ax0;
                    let dy = fb.accel[1] as f64 - ay0;
                    let dz = fb.accel[2] as f64 - az0;
                    let delta = (dx * dx + dy * dy + dz * dz).sqrt();
                    samples.push((sample_us, delta));
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        if !turned_off {
            dsp_cfg_tx.write(h_off);
        }

        let t_aud = t_aud_ms.unwrap_or(-1.0);
        let pre_max = samples
            .iter()
            .filter(|(t, _)| *t < 15_000)
            .map(|(_, d)| *d)
            .fold(0.0f64, f64::max);
        let (t_peak_us, peak_delta) = samples
            .iter()
            .filter(|(t, _)| *t >= 15_000 && *t <= 125_000)
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .copied()
            .unwrap_or((0, 0.0));
        let t_mech = samples
            .iter()
            .find(|(t, d)| *t >= 15_000 && *d >= 180.0)
            .map(|(t, _)| *t as f64 / 1000.0)
            .unwrap_or(-1.0);
        let resid = if t_mech > 0.0 && t_aud >= 0.0 {
            t_mech - t_aud - asound_delay_ms
        } else {
            -1.0
        };
        if pre_max > 80.0 || t_mech < 32.0 {
            let (lv_now, rv_now, _) = meters.load();
            let first10: Vec<String> = samples
                .iter()
                .take(10)
                .map(|(t, d)| format!("{:.0}:{:.0}", *t as f64 / 1000.0, d))
                .collect();
            println!(
                "      [diag: pre_max={pre_max:.0} t_onset={t_mech:.2}ms t_peak={:.2}ms pk={peak_delta:.0} vcm=({lv_now:.3},{rv_now:.3}) first10={}]",
                t_peak_us as f64 / 1000.0,
                first10.join(" ")
            );
        }
        (
            t_aud,
            asound_delay_ms,
            st.avail_frames,
            t_mech,
            peak_delta,
            resid,
        )
    };

    println!("\n--- Part 1: {trials}x Production Start (bounce={pre_suspend_sleep_ms}ms) ---");

    let mut hit_safe_low = 0usize;
    let mut last_running: Option<(
        Arc<AudioMetersAtomic>,
        AudioEngine,
        triple_buffer::Input<TelemetrySnapshot>,
        triple_buffer::Input<HapticConfig>,
    )> = None;

    for trial in 0..trials {
        // Ensure cold state (>250 ms ALSA closed)
        if let Some((_m, mut a, _t, _c)) = last_running.take() {
            let nn = a.health.node_name.clone();
            a.stop();
            std::thread::sleep(Duration::from_millis(10));
            let _ = AudioEngine::suspend_node(&nn);
        }
        if let Some(card) = alsa_card {
            let t0 = Instant::now();
            while !read_alsa_status(card).closed && t0.elapsed() < Duration::from_secs(6) {
                keepalive(&mut controller, &mut last_ctrl_tick, &mut imu_buf, &cfg);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let cold_wait = Instant::now();
        while cold_wait.elapsed() < Duration::from_millis(260) {
            keepalive(&mut controller, &mut last_ctrl_tick, &mut imu_buf, &cfg);
            std::thread::sleep(Duration::from_millis(2));
        }

        // 1. Production `audio.start()` (includes automatic silent low-FIFO fast-bounce!)
        let meters = Arc::new(AudioMetersAtomic::default());
        let mut audio = AudioEngine::new(Arc::clone(&meters));
        let (mut t_tx, t_rx) = triple_buffer::triple_buffer(&TelemetrySnapshot::default());
        let (mut c_tx, c_rx) = triple_buffer::triple_buffer(&cfg.haptics);
        if pre_suspend_sleep_ms == 0 {
            audio.start_raw(pref, t_rx, c_rx).expect("raw start");
        } else {
            audio
                .start_with_bounce(pref, t_rx, c_rx, pre_suspend_sleep_ms)
                .expect("production low-fifo start");
        }
        if let Some(card) = alsa_card {
            let w = Instant::now();
            while !read_alsa_status(card).running && w.elapsed() < Duration::from_secs(2) {
                keepalive(&mut controller, &mut last_ctrl_tick, &mut imu_buf, &cfg);
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        let s = Instant::now();
        while s.elapsed() < Duration::from_millis(140) {
            keepalive(&mut controller, &mut last_ctrl_tick, &mut imu_buf, &cfg);
            std::thread::sleep(Duration::from_millis(2));
        }

        let (b_aud, b_as, b_av, b_tm, b_pk, b_res) = measure_one(
            &mut controller,
            &mut imu_buf,
            &meters,
            &mut t_tx,
            &mut c_tx,
            &cfg,
            alsa_card,
        );
        let _ = writeln!(
            bw,
            "prod_start,{trial},0.0,{b_aud:.2},{b_as:.2},{b_av},{b_tm:.2},{b_pk:.1},{b_res:.2}"
        );

        if (15.0..=33.0).contains(&b_res) {
            hit_safe_low += 1;
        }
        println!(
            "{trial:>5} | asound={b_as:>5.2}ms | t_aud={b_aud:>4.2}ms | t_mech={b_tm:>6.2}ms | pk={b_pk:>5.0} | resid={b_res:>6.2}ms {}",
            if (15.0..=33.0).contains(&b_res) {
                "[SAFE LOW-FIFO]"
            } else if b_res < 15.0 {
                "[TOO LOW]"
            } else {
                "[HIGH-FIFO]"
            }
        );

        last_running = Some((meters, audio, t_tx, c_tx));
    }

    println!(
        "  Safe LOW-FIFO (16..32 ms resid) hit rate: {hit_safe_low}/{trials} ({:.0}%)",
        100.0 * hit_safe_low as f64 / trials.max(1) as f64
    );

    // Part 2: 20-second active rally haptics stability test on the final bounced stream!
    if let Some((meters, mut audio, mut t_tx, mut c_tx)) = last_running.take() {
        println!("\n--- Part 2: 30-second Active Rally Haptics Stability Test ---");
        println!(
            "{:>5} | {:>6} {:>7} {:>6} | {:>7} {:>7} | {:>7}",
            "t_s", "t_aud", "asound", "avail", "t_mech", "pk_lsb", "resid"
        );
        let stab_t0 = Instant::now();
        for &target_s in &[0.0f64, 5.0, 10.0, 15.0, 20.0, 25.0, 30.0] {
            // Drive realistic busy gravel + slip + occasional impacts until target_s
            let mut next_imp = Instant::now() + Duration::from_millis(600);
            while stab_t0.elapsed().as_secs_f64() < target_s {
                let mut h = cfg.haptics;
                h.lab_tone = None;
                c_tx.write(h);
                let mut telem = TelemetrySnapshot {
                    game_id: GameId::SyntheticBench,
                    active: true,
                    paused: false,
                    ground_speed_kmh: 105.0,
                    wheel_speed_kmh: [135.0; 4],
                    slip_pct: [28.0, 28.0, 35.0, 35.0],
                    surface: [SurfaceType::Gravel; 4],
                    surface_roughness: [0.6; 4],
                    susp_deflection_norm: [0.5; 4],
                    throttle: 0.85,
                    ..Default::default()
                };
                if Instant::now() >= next_imp {
                    telem.impact_intensity = [0.75, 0.4, 0.65, 0.3];
                    meters.latch_impacts(telem.impact_intensity);
                    next_imp = Instant::now() + Duration::from_millis(750);
                }
                t_tx.write(telem);
                keepalive(&mut controller, &mut last_ctrl_tick, &mut imu_buf, &cfg);
                std::thread::sleep(Duration::from_millis(4));
            }
            let elapsed = stab_t0.elapsed().as_secs_f64();
            let (aud, asd, av, tm, pk, res) = measure_one(
                &mut controller,
                &mut imu_buf,
                &meters,
                &mut t_tx,
                &mut c_tx,
                &cfg,
                alsa_card,
            );
            let _ = writeln!(
                bw,
                "stability,0,{elapsed:.2},{aud:.2},{asd:.2},{av},{tm:.2},{pk:.1},{res:.2}"
            );
            println!(
                "{elapsed:>5.1} | {aud:>6.2} {asd:>7.2} {av:>6} | {tm:>7.2} {pk:>7.0} | {res:>7.2}"
            );
        }
        let nn = audio.health.node_name.clone();
        audio.stop();
        let _ = AudioEngine::suspend_node(&nn);
    }

    let _ = bw.flush();
    controller.disconnect_cleanly();
    println!("Wrote CSV -> {out_csv}");
}

/// Experiment 1: Stream-Reopen Bi-Modal USB FIFO Histogram.
///
/// Opens and closes the PipeWire 4-ch DualSense sink `opens` times — verifying ALSA closes
/// (`SET_INTERFACE 1 -> 0`) between each open via `AudioEngine::suspend_node` — and fires
/// 3 `CLICK120` (120 Hz, 16 ms) probes per open to verify both across-open distribution and
/// within-stream latency invariance.
pub fn run_fifo_reopen_probe(opens: usize, out_csv: &str) {
    let mut cfg = AppConfig::load();
    cfg.controller.triggers.enabled = false;

    let alsa_card = find_dualsense_alsa_card();
    println!("HIL FIFO Reopen Probe: opens={opens}, out={out_csv}, alsa_card={alsa_card:?}");

    // Connect controller HID once and keep triggers OFF + USB keepalive running.
    let mut controller = ControllerRuntime::default();
    let idle = TelemetrySnapshot::default();
    for _ in 0..8 {
        controller.tick(&idle, &cfg.controller, &cfg.haptics, true, false);
        std::thread::sleep(Duration::from_millis(45));
    }
    let mut imu_buf = Vec::with_capacity(64);
    controller.poll_imu_batch(&mut imu_buf);
    imu_buf.clear();

    let pref = if cfg.preferred_audio_device.is_empty() {
        None
    } else {
        Some(cfg.preferred_audio_device.as_str())
    };

    if let Some(parent) = Path::new(out_csv).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let mut bw = BufWriter::new(File::create(out_csv).expect("create fifo probe csv"));
    writeln!(
        bw,
        "open_idx,probe_idx,t_aud_ms,asound_delay_ms,asound_avail_fr,t_mech_150_ms,t_mech_10pct_ms,peak_delta_lsb,residual_ms,suspend_wait_ms"
    )
    .unwrap();

    println!(
        "{:>4} {:>5} | {:>7} {:>8} {:>6} | {:>9} {:>9} {:>7} | {:>8} | {:>7}",
        "open",
        "probe",
        "t_aud",
        "asound",
        "avail",
        "t_m(150)",
        "t_m(10%)",
        "pk_lsb",
        "resid",
        "susp_ms"
    );

    let mut open_means: Vec<(usize, f64, f64, f64)> = Vec::new();
    let mut last_ctrl_tick = Instant::now();
    let mut last_node_name = String::new();

    let keepalive_and_drain = |controller: &mut ControllerRuntime,
                               last_ctrl_tick: &mut Instant,
                               imu_buf: &mut Vec<platform_io::InputFeedback>,
                               cfg: &AppConfig| {
        controller.pump_usb_audio_keepalive(true);
        if last_ctrl_tick.elapsed() >= Duration::from_millis(100) {
            *last_ctrl_tick = Instant::now();
            let idle = TelemetrySnapshot::default();
            controller.tick(&idle, &cfg.controller, &cfg.haptics, true, false);
        }
        imu_buf.clear();
        controller.poll_imu_batch(imu_buf);
    };

    let wait_and_probes: &[(u64, usize)] = &[
        (100, 2), // cold -> expect HIGH
        (0, 1),   // fast reopen 0ms -> test if flips to LOW!
        (0, 4),   // fast reopen 0ms after 1 probe -> test if flips to HIGH!
        (0, 2),   // fast reopen 0ms after 4 probes -> test if flips to LOW!
        (0, 3),   // fast reopen 0ms -> test if flips to HIGH!
        (2, 2),   // 2ms wait -> test!
        (5, 2),   // 5ms wait -> test!
        (10, 2),  // 10ms wait -> test!
        (15, 2),  // 15ms wait -> test!
        (0, 2),   // 0ms wait after HIGH -> test if flips to LOW!
        (0, 2),   // 0ms wait after LOW -> test if flips to HIGH!
        (0, 5),   // 0ms wait after HIGH -> test if flips to LOW and stays LOW for 5 probes!
    ];

    let total_opens = opens.min(wait_and_probes.len());
    for open_idx in 0..total_opens {
        let (extra_wait, n_probes) = wait_and_probes[open_idx];
        // Ensure sink is actually closed in ALSA before opening
        let susp_t0 = Instant::now();
        let mut pre_stream0_stopped = true;
        if let Some(card) = alsa_card {
            if !read_alsa_status(card).closed {
                if !last_node_name.is_empty() {
                    let _ = AudioEngine::suspend_node(&last_node_name);
                }
                while !read_alsa_status(card).closed && susp_t0.elapsed() < Duration::from_secs(7) {
                    keepalive_and_drain(&mut controller, &mut last_ctrl_tick, &mut imu_buf, &cfg);
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            if extra_wait > 0 {
                let settle = Instant::now();
                while settle.elapsed() < Duration::from_millis(extra_wait) {
                    keepalive_and_drain(&mut controller, &mut last_ctrl_tick, &mut imu_buf, &cfg);
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            if let Ok(s0) = fs::read_to_string(format!("/proc/asound/card{card}/stream0")) {
                pre_stream0_stopped = s0.contains("Status: Stop");
            }
        }
        let suspend_wait_ms = susp_t0.elapsed().as_secs_f64() * 1000.0;

        let meters = Arc::new(AudioMetersAtomic::default());
        let mut audio = AudioEngine::new(Arc::clone(&meters));
        let (mut dsp_telem_tx, dsp_telem_rx) =
            triple_buffer::triple_buffer(&TelemetrySnapshot::default());
        let (mut dsp_cfg_tx, dsp_cfg_rx) = triple_buffer::triple_buffer(&cfg.haptics);
        audio
            .start_raw(pref, dsp_telem_rx, dsp_cfg_rx)
            .expect("start 4ch PipeWire haptic sink");
        last_node_name = audio.health.node_name.clone();

        // Wait for ALSA RUNNING + 120 ms settle
        let wait_run = Instant::now();
        if let Some(card) = alsa_card {
            while !read_alsa_status(card).running && wait_run.elapsed() < Duration::from_secs(2) {
                keepalive_and_drain(&mut controller, &mut last_ctrl_tick, &mut imu_buf, &cfg);
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        if let Some(card) = alsa_card {
            let sw = fs::read_to_string(format!("/proc/asound/card{card}/pcm0p/sub0/sw_params"))
                .unwrap_or_default()
                .replace('\n', " ");
            let hw = fs::read_to_string(format!("/proc/asound/card{card}/pcm0p/sub0/hw_params"))
                .unwrap_or_default()
                .replace('\n', " ");
            println!(
                "  [open {open_idx}: wait={extra_wait}ms pre_stop={pre_stream0_stopped} n_probes={n_probes}] hw=({hw}) sw=({sw})"
            );
        }
        let settle = Instant::now();
        while settle.elapsed() < Duration::from_millis(120) {
            keepalive_and_drain(&mut controller, &mut last_ctrl_tick, &mut imu_buf, &cfg);
            std::thread::sleep(Duration::from_millis(2));
        }

        let mut probe_resids = Vec::new();
        let mut probe_tmechs = Vec::new();

        for probe_idx in 0..n_probes {
            // Ensure tone is OFF and measure quiet 3-axis baseline over 45 ms
            let mut h_off = cfg.haptics;
            h_off.lab_tone = None;
            dsp_cfg_tx.write(h_off);
            dsp_telem_tx.write(TelemetrySnapshot::default());

            let mut sum_x = 0.0f64;
            let mut sum_y = 0.0f64;
            let mut sum_z = 0.0f64;
            let mut n_base = 0usize;
            let base_t0 = Instant::now();
            while base_t0.elapsed() < Duration::from_millis(45) {
                controller.pump_usb_audio_keepalive(true);
                imu_buf.clear();
                controller.poll_imu_batch(&mut imu_buf);
                for fb in &imu_buf {
                    sum_x += fb.accel[0] as f64;
                    sum_y += fb.accel[1] as f64;
                    sum_z += fb.accel[2] as f64;
                    n_base += 1;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let (ax0, ay0, az0) = if n_base > 0 {
                (
                    sum_x / n_base as f64,
                    sum_y / n_base as f64,
                    sum_z / n_base as f64,
                )
            } else {
                (0.0, 0.0, 0.0)
            };

            let st = alsa_card.map(read_alsa_status).unwrap_or_default();
            let asound_delay_ms = st.delay_frames as f64 / 48.0;

            // Fire 16 ms 120 Hz click
            let mut h_on = cfg.haptics;
            h_on.lab_tone = Some((120.0, 0.90, 0.90));
            let t_cmd = Instant::now();
            dsp_cfg_tx.write(h_on);

            let mut t_aud_ms: Option<f64> = None;
            let mut samples: Vec<(u64, f64)> = Vec::with_capacity(200);
            let mut turned_off = false;

            while t_cmd.elapsed() < Duration::from_millis(145) {
                if !turned_off && t_cmd.elapsed() >= Duration::from_millis(16) {
                    dsp_cfg_tx.write(h_off);
                    turned_off = true;
                }
                controller.pump_usb_audio_keepalive(true);
                let (lv, rv, _) = meters.load();
                if t_aud_ms.is_none() && (lv > 0.05 || rv > 0.05) {
                    t_aud_ms = Some(t_cmd.elapsed().as_secs_f64() * 1000.0);
                }
                imu_buf.clear();
                controller.poll_imu_batch(&mut imu_buf);
                if !imu_buf.is_empty() {
                    let t_us = t_cmd.elapsed().as_micros() as u64;
                    let n = imu_buf.len() as u64;
                    for (k, fb) in imu_buf.iter().enumerate() {
                        let sample_us = t_us.saturating_sub((n - 1 - k as u64) * 1000);
                        let dx = fb.accel[0] as f64 - ax0;
                        let dy = fb.accel[1] as f64 - ay0;
                        let dz = fb.accel[2] as f64 - az0;
                        let delta = (dx * dx + dy * dy + dz * dz).sqrt();
                        samples.push((sample_us, delta));
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            if !turned_off {
                dsp_cfg_tx.write(h_off);
            }

            let t_aud = t_aud_ms.unwrap_or(-1.0);
            let peak_delta = samples
                .iter()
                .filter(|(t, _)| *t >= 15_000 && *t <= 125_000)
                .map(|(_, d)| *d)
                .fold(0.0f64, f64::max);
            let thresh_10pct = (peak_delta * 0.10).max(120.0);
            let t_mech_150 = samples
                .iter()
                .find(|(t, d)| *t >= 15_000 && *d >= 150.0)
                .map(|(t, _)| *t as f64 / 1000.0)
                .unwrap_or(-1.0);
            let t_mech_10pct = samples
                .iter()
                .find(|(t, d)| *t >= 15_000 && *d >= thresh_10pct)
                .map(|(t, _)| *t as f64 / 1000.0)
                .unwrap_or(-1.0);
            let residual = if t_mech_150 > 0.0 && t_aud >= 0.0 {
                t_mech_150 - t_aud - asound_delay_ms
            } else {
                -1.0
            };

            if residual > 0.0 {
                probe_resids.push(residual);
                probe_tmechs.push(t_mech_150);
            }

            let _ = writeln!(
                bw,
                "{open_idx},{probe_idx},{t_aud:.2},{asound_delay_ms:.2},{},{t_mech_150:.2},{t_mech_10pct:.2},{peak_delta:.1},{residual:.2},{suspend_wait_ms:.1}",
                st.avail_frames
            );
            println!(
                "{open_idx:>4} {probe_idx:>5} | {t_aud:>7.2} {asound_delay_ms:>8.2} {:>6} | {t_mech_150:>9.2} {t_mech_10pct:>9.2} {peak_delta:>7.0} | {residual:>8.2} | {suspend_wait_ms:>7.1}",
                st.avail_frames
            );
        }

        if !probe_resids.is_empty() {
            let mean_r = probe_resids.iter().sum::<f64>() / probe_resids.len() as f64;
            let mean_m = probe_tmechs.iter().sum::<f64>() / probe_tmechs.len() as f64;
            let spread_r = probe_resids
                .iter()
                .copied()
                .fold(f64::NEG_INFINITY, f64::max)
                - probe_resids.iter().copied().fold(f64::INFINITY, f64::min);
            open_means.push((open_idx, mean_m, mean_r, spread_r));
        }

        // Stop our PipeWire stream and immediately suspend the DualSense ALSA sink node
        audio.stop();
        std::thread::sleep(Duration::from_millis(20));
        let _ = AudioEngine::suspend_node(&last_node_name);
    }

    let _ = bw.flush();
    controller.disconnect_cleanly();

    // Summary histogram
    let low: Vec<_> = open_means.iter().filter(|(_, _, r, _)| *r < 32.0).collect();
    let high: Vec<_> = open_means
        .iter()
        .filter(|(_, _, r, _)| *r >= 32.0)
        .collect();
    let max_within_spread = open_means
        .iter()
        .map(|(_, _, _, s)| *s)
        .fold(0.0f64, f64::max);

    println!(
        "\n=== FIFO Reopen Summary ({} valid opens) ===",
        open_means.len()
    );
    if !low.is_empty() {
        let m_mech = low.iter().map(|x| x.1).sum::<f64>() / low.len() as f64;
        let m_res = low.iter().map(|x| x.2).sum::<f64>() / low.len() as f64;
        println!(
            "  LOW-FIFO  (<32 ms resid): {:>2}/{} ({:>5.1}%) | mean t_mech={:.2} ms | mean resid={:.2} ms",
            low.len(),
            open_means.len(),
            100.0 * low.len() as f64 / open_means.len() as f64,
            m_mech,
            m_res
        );
    }
    if !high.is_empty() {
        let m_mech = high.iter().map(|x| x.1).sum::<f64>() / high.len() as f64;
        let m_res = high.iter().map(|x| x.2).sum::<f64>() / high.len() as f64;
        println!(
            "  HIGH-FIFO (>=32ms resid): {:>2}/{} ({:>5.1}%) | mean t_mech={:.2} ms | mean resid={:.2} ms",
            high.len(),
            open_means.len(),
            100.0 * high.len() as f64 / open_means.len() as f64,
            m_mech,
            m_res
        );
    }
    println!("  Max within-open residual spread across 3 probes: {max_within_spread:.2} ms");
    println!("  Wrote CSV -> {out_csv}");
}

fn measure_imu_window_delta(
    rig: &mut LabRig,
    base_accel: (f64, f64, f64),
    dur_ms: u64,
    bw: &mut BufWriter<File>,
    trial_label: &str,
    cmd_on: u8,
) -> (usize, f64, f64) {
    let ep = Instant::now();
    let mut count = 0usize;
    let mut peak_delta = 0.0f64;
    let mut sum_sq = 0.0f64;
    rig.capture_window(dur_ms, ep, |t_us, fb, lv, rv| {
        let dx = fb.accel[0] as f64 - base_accel.0;
        let dy = fb.accel[1] as f64 - base_accel.1;
        let dz = fb.accel[2] as f64 - base_accel.2;
        let delta = (dx * dx + dy * dy + dz * dz).sqrt();
        peak_delta = peak_delta.max(delta);
        sum_sq += delta * delta;
        count += 1;
        let _ = writeln!(
            bw,
            "{trial_label},{cmd_on},{t_us},{},{},{},{delta:.2},{},{lv:.4},{rv:.4}",
            fb.accel[0], fb.accel[1], fb.accel[2], fb.gyro[2]
        );
    });
    let rms = if count > 0 {
        (sum_sq / count as f64).sqrt()
    } else {
        0.0
    };
    (count, peak_delta, rms)
}

fn sample_resting_accel(rig: &mut LabRig, ms: u64) -> (f64, f64, f64) {
    let mut sx = 0.0f64;
    let mut sy = 0.0f64;
    let mut sz = 0.0f64;
    let mut n = 0usize;
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_millis(ms) {
        rig.imu_buf.clear();
        rig.controller.poll_imu_batch(&mut rig.imu_buf);
        for fb in &rig.imu_buf {
            sx += fb.accel[0] as f64;
            sy += fb.accel[1] as f64;
            sz += fb.accel[2] as f64;
            n += 1;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    if n > 0 {
        (sx / n as f64, sy / n as f64, sz / n as f64)
    } else {
        (0.0, 0.0, 0.0)
    }
}

/// Comprehensive DSX v3 verification + IMU-backed haptic comparison suite.
///
/// Verifies:
/// 1. `DSX.Mod.v1` handshake, device capabilities, and `DSX_Persistent` loopback status.
/// 2. Trigger modes (`20..=26`), RGB lightbar, Player LEDs, and `ResetToUserSettings`.
/// 3. `Type=10` Haptics presets (`Sine 60Hz`, `Sine 110Hz`, `PinkNoise 140Hz`) & `Type=9` Rumble
///    measured via read-only `hidraw` IMU (when passthrough/virtual HID is readable).
/// 4. `ControllerRuntime` `DsxV3` + `ImuTap` + 4-ch PipeWire PCM concurrent `CLICK120` probe.
/// 5. `DsxLegacyUdp` (`:6969`) probe.
pub fn run_dsx_verification_suite(out_csv: &str) {
    if let Some(parent) = Path::new(out_csv).parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = fs::create_dir_all(parent);
    }

    println!("=== DSX v3 End-to-End Verification Suite ===");
    println!(
        "DSX proxy active     : {}",
        dsx_bridge::detect_dsx_proxy_active()
    );
    println!(
        "DSX endpoint present : {}",
        dsx_bridge::detect_dsx_endpoint_available()
    );
    println!(
        "DSX audio loopback   : {}",
        AudioEngine::detect_dsx_audio_loopback()
    );

    // 1. Direct DSX.Mod.v1 protocol verification (triggers, LEDs, Type=10, Type=9, reset)
    let mut client = DsxV3Client::connect_default().expect("connect to DSX.Mod.v1");
    let status = client.get_status().expect("GetDSXStatus");
    println!(
        "[1/5] GetDSXStatus OK: status='{}', connected={}, battery={}%, devices={}, diags={}",
        status.status,
        status.is_controller_connected,
        status.battery_level,
        status.devices.len(),
        status.diagnostics.len()
    );
    for d in &status.devices {
        println!(
            "      Device #{}: mac={} type={} conn={} bat={}% AT={} LB={} PLED={} Rumble={} Haptics={} Speaker={}",
            d.index,
            d.mac_address,
            d.device_type,
            d.connection_type,
            d.battery_level,
            d.is_support_at,
            d.is_support_lightbar,
            d.is_support_player_led,
            d.is_support_rumble,
            d.is_support_haptics,
            d.is_support_speaker
        );
    }

    let trigger_cases: &[(&str, TriggerEffect)] = &[
        ("Off", TriggerEffect::Off),
        (
            "Feedback",
            TriggerEffect::Feedback {
                start: 2,
                strength: 3,
            },
        ),
        (
            "SlopeFeedback",
            TriggerEffect::SlopeFeedback {
                start: 1,
                end: 8,
                start_strength: 1,
                end_strength: 4,
            },
        ),
        (
            "Weapon",
            TriggerEffect::Weapon {
                start: 2,
                end: 5,
                strength: 3,
            },
        ),
        (
            "Vibration",
            TriggerEffect::Vibration {
                start: 1,
                amplitude: 3,
                frequency: 24,
            },
        ),
        (
            "MultiPosFeedback",
            TriggerEffect::MultiPosFeedback {
                zones: [0, 1, 2, 2, 3, 3, 2, 2, 1, 1],
            },
        ),
        (
            "MultiPosVibration",
            TriggerEffect::MultiPosVibration {
                frequency: 28,
                zones: [0, 0, 2, 3, 4, 4, 3, 2, 1, 1],
            },
        ),
    ];

    let mut trigger_diag_count = 0usize;
    for (name, eff) in trigger_cases {
        let resp = client
            .send_instructions(vec![
                build_trigger_effect(-1, TriggerSide::Left, *eff),
                build_trigger_effect(-1, TriggerSide::Right, *eff),
                build_rgb(-1, RgbColor::new(0, 180, 255), 140),
                build_player_led(-1, PlayerLeds::Three),
            ])
            .expect("send trigger/led instruction");
        if !resp.diagnostics.is_empty() {
            trigger_diag_count += resp.diagnostics.len();
            for diag in &resp.diagnostics {
                println!("      [WARN] {name}: {}", diag.user_hint());
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    let _ = client.reset_to_user_settings(-1);
    println!(
        "[2/5] Trigger modes (7 variants) + RGB + PlayerLED + ResetToUserSettings: diags={trigger_diag_count}"
    );
    drop(client);

    // 2. Open LabRig explicitly forced to DsxV3 (uses read-only ImuTap + 4-ch audio)
    let mut rig = LabRig::open(Some(BackendPreference::DsxV3));
    rig.silence(250);
    let base_accel = sample_resting_accel(&mut rig, 120);
    println!(
        "[3/5] ControllerRuntime DsxV3 + ImuTap baseline: accel=({:.1}, {:.1}, {:.1}), battery={}%",
        base_accel.0, base_accel.1, base_accel.2, rig.controller.status.battery_pct
    );

    let mut bw = BufWriter::new(File::create(out_csv).expect("create dsx verify csv"));
    writeln!(
        bw,
        "case,cmd_on,t_us,accel_x,accel_y,accel_z,delta_lsb,gyro_z,left_vcm,right_vcm"
    )
    .unwrap();

    // Silence baseline window
    let (n_floor, pk_floor, rms_floor) =
        measure_imu_window_delta(&mut rig, base_accel, 200, &mut bw, "FLOOR", 0);
    println!("      IMU Noise Floor: n={n_floor}, peak={pk_floor:.1} LSB, rms={rms_floor:.1} LSB");

    // 3. Test DSX Type=10 Haptics presets & Type=9 Rumble directly over LabRig's active DSX.Mod.v1
    // connection while 4-ch audio is silent (DSX.Mod.v1 services one persistent client at a time).
    let mut dsx_haptic_diags = Vec::new();

    for (label, instr) in [
        (
            "DSX_TYPE10_SINE60",
            build_haptics_preset(
                -1,
                DsxHapticPreset {
                    waveform: HapticsWaveform::Sine,
                    frequency_hz: 60,
                    intensity: 220,
                    duration_ms: 250,
                },
            ),
        ),
        (
            "DSX_TYPE10_SINE110",
            build_haptics_preset(
                -1,
                DsxHapticPreset {
                    waveform: HapticsWaveform::Sine,
                    frequency_hz: 110,
                    intensity: 220,
                    duration_ms: 250,
                },
            ),
        ),
        (
            "DSX_TYPE10_PINK140",
            build_haptics_preset(
                -1,
                DsxHapticPreset {
                    waveform: HapticsWaveform::PinkNoise,
                    frequency_hz: 140,
                    intensity: 180,
                    duration_ms: 250,
                },
            ),
        ),
        ("DSX_TYPE9_RUMBLE", build_rumble(-1, 200, 160, 250)),
    ] {
        // Pre-trigger quiet
        let _ = measure_imu_window_delta(&mut rig, base_accel, 50, &mut bw, label, 0);
        let t_cmd = Instant::now();
        let resp = rig
            .controller
            .send_dsx_instructions(vec![instr])
            .expect("DsxV3 active")
            .expect("send DSX haptic/rumble");
        let ipc_ms = t_cmd.elapsed().as_secs_f64() * 1000.0;
        for d in &resp.diagnostics {
            dsx_haptic_diags.push(format!("{label}: {}", d.user_hint()));
        }
        let (n_on, pk_on, rms_on) =
            measure_imu_window_delta(&mut rig, base_accel, 260, &mut bw, label, 1);
        let _ = rig
            .controller
            .send_dsx_instructions(vec![build_haptics_stop(-1)]);
        let _ = measure_imu_window_delta(&mut rig, base_accel, 120, &mut bw, label, 0);
        println!(
            "      {label:<20}: ipc={ipc_ms:.2} ms, n={n_on}, peak={pk_on:.1} LSB, rms={rms_on:.1} LSB, diags={}",
            resp.diagnostics.len()
        );
    }

    // 4. Test 4-ch PipeWire PCM CLICK120 (16 ms, 120 Hz) while DsxV3 runtime is active (no 8ms 0x00 keepalive)
    println!("[4/5] DsxV3 + 4-ch PipeWire PCM 10x CLICK120 (16 ms @ 120 Hz) probe:");
    let mut hits = 0usize;
    let mut t_mechs = Vec::new();
    let mut peaks = Vec::new();
    for trial in 0..10u32 {
        let lbl = format!("DSX_4CH_CLICK120_T{trial}");
        rig.silence(120);
        let _ = measure_imu_window_delta(&mut rig, base_accel, 30, &mut bw, &lbl, 0);
        let t_cmd = Instant::now();
        rig.set_tone(Some((120.0, 0.90, 0.90)));
        let (_, pk1, _) = measure_imu_window_delta(&mut rig, base_accel, 16, &mut bw, &lbl, 1);
        rig.set_tone(None);
        let (_, pk2, _) = measure_imu_window_delta(&mut rig, base_accel, 110, &mut bw, &lbl, 0);
        let pk = pk1.max(pk2);
        peaks.push(pk);
        if pk >= 350.0 {
            hits += 1;
        }
        // Estimate onset by checking elapsed time when capture ran? Detailed onset is in step_latency.csv
        let _ = t_cmd;
        t_mechs.push(pk);
    }
    let mean_pk = peaks.iter().sum::<f64>() / peaks.len().max(1) as f64;
    let min_pk = peaks.iter().copied().fold(f64::INFINITY, f64::min);
    let max_pk = peaks.iter().copied().fold(0.0f64, f64::max);
    println!(
        "      CLICK120 hits (>=350 LSB): {hits}/10 | peak mean={mean_pk:.0} LSB (min={min_pk:.0}, max={max_pk:.0})"
    );

    // 5. Legacy DSX UDP (:6969) smoke probe
    let udp_status = match DsxLegacyUdpClient::new("127.0.0.1", 6969) {
        Ok(mut udp) => match udp.get_status() {
            Ok(Some(r)) => format!(
                "responded (status='{}', connected={})",
                r.status, r.is_controller_connected
            ),
            Ok(None) => {
                "no UDP reply within 60 ms (DSX v3 uses DSX.Mod.v1 socket, not :6969)".to_string()
            }
            Err(e) => format!("send/recv error: {e}"),
        },
        Err(e) => format!("bind error: {e}"),
    };
    println!("[5/5] DSX Legacy UDP (:6969) probe: {udp_status}");
    if !dsx_haptic_diags.is_empty() {
        println!("      DSX diagnostics observed:");
        for d in dsx_haptic_diags {
            println!("        - {d}");
        }
    }

    let _ = bw.flush();
    rig.shutdown();
    println!("Wrote DSX verification trace -> {out_csv}");
}
