//! Blocking device operations live here; the engine only exchanges snapshots and tries channels.

use super::{AppConfig, HighResTimerGuard};
use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use haptics_dsp::HapticConfig;
use platform_io::{
    AudioDeviceInfo, AudioEngine, AudioHealth, AudioMetersAtomic, ControllerConfig,
    ControllerRuntime, ControllerStatus, InputFeedback,
};
use sim_telemetry::TelemetrySnapshot;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::warn;

const DEVICE_POLL_INTERVAL: Duration = Duration::from_millis(2);
const CTRL_TICK_INTERVAL: Duration = Duration::from_millis(14);
const AUDIO_HEALTH_POLL_INTERVAL: Duration = Duration::from_millis(500);
const AUDIO_RETRY_INTERVAL: Duration = Duration::from_secs(3);

#[derive(Clone)]
pub(super) struct ControllerFrame {
    pub telemetry: TelemetrySnapshot,
    pub config: Arc<ControllerConfig>,
    pub haptics: HapticConfig,
    pub audio_connected: bool,
    pub record_imu: bool,
}

#[derive(Clone)]
pub(super) struct AudioRequest {
    pub preferred: Option<String>,
    pub reconnect: u64,
    pub refresh: u64,
    pub haptics: HapticConfig,
}

#[derive(Clone, Default)]
pub(super) struct AudioSnapshot {
    pub health: AudioHealth,
    pub devices: Arc<Vec<AudioDeviceInfo>>,
}

pub(super) struct AudioDspInputs {
    pub telemetry: triple_buffer::Input<TelemetrySnapshot>,
    pub config: triple_buffer::Input<HapticConfig>,
}

pub(super) struct ImuSample {
    pub captured_at: Instant,
    pub feedback: InputFeedback,
    pub left_vcm: f32,
    pub right_vcm: f32,
}

pub(super) struct ControllerWorker {
    pub frames: triple_buffer::Output<ControllerFrame>,
    pub status: triple_buffer::Input<ControllerStatus>,
    pub imu: Sender<ImuSample>,
    meters: Arc<AudioMetersAtomic>,
    shutdown: Arc<AtomicBool>,
    start_time: Instant,
}

pub(super) struct AudioWorker {
    pub requests: triple_buffer::Output<AudioRequest>,
    pub status: triple_buffer::Input<AudioSnapshot>,
    pub sessions: Sender<AudioDspInputs>,
    // The producer can discard a superseded, unconsumed session without waiting for the engine.
    pending_sessions: Receiver<AudioDspInputs>,
    meters: Arc<AudioMetersAtomic>,
    shutdown: Arc<AtomicBool>,
}

pub(super) struct DeviceIo {
    pub controller_tx: triple_buffer::Input<ControllerFrame>,
    pub controller_rx: triple_buffer::Output<ControllerStatus>,
    pub audio_tx: triple_buffer::Input<AudioRequest>,
    pub audio_rx: triple_buffer::Output<AudioSnapshot>,
    pub sessions: Receiver<AudioDspInputs>,
    pub imu: Receiver<ImuSample>,
    pub meters: Arc<AudioMetersAtomic>,
    shutdown: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
}

impl DeviceIo {
    pub fn spawn(config: &AppConfig, shutdown: Arc<AtomicBool>, start_time: Instant) -> Self {
        Self::spawn_with(config, shutdown, start_time, run_controller, run_audio)
    }

    pub fn spawn_with(
        config: &AppConfig,
        shutdown: Arc<AtomicBool>,
        start_time: Instant,
        controller: impl FnOnce(ControllerWorker) + Send + 'static,
        audio: impl FnOnce(AudioWorker) + Send + 'static,
    ) -> Self {
        let meters = Arc::new(AudioMetersAtomic::default());
        let (controller_tx, frames) = triple_buffer::triple_buffer(&ControllerFrame {
            telemetry: TelemetrySnapshot::default(),
            config: Arc::new(config.controller.clone()),
            haptics: config.haptics,
            audio_connected: false,
            record_imu: false,
        });
        let (status, controller_rx) = triple_buffer::triple_buffer(&ControllerStatus::default());
        let (imu_tx, imu) = bounded(1024);
        let controller_ports = ControllerWorker {
            frames,
            status,
            imu: imu_tx,
            meters: Arc::clone(&meters),
            shutdown: Arc::clone(&shutdown),
            start_time,
        };
        let (audio_tx, requests) = triple_buffer::triple_buffer(&AudioRequest {
            preferred: (!config.preferred_audio_device.is_empty())
                .then(|| config.preferred_audio_device.clone()),
            reconnect: 0,
            refresh: 0,
            haptics: config.haptics,
        });
        let (status, audio_rx) = triple_buffer::triple_buffer(&AudioSnapshot::default());
        let (sessions_tx, sessions) = bounded(1);
        let audio_ports = AudioWorker {
            requests,
            status,
            sessions: sessions_tx,
            pending_sessions: sessions.clone(),
            meters: Arc::clone(&meters),
            shutdown: Arc::clone(&shutdown),
        };
        let mut devices = Self {
            controller_tx,
            controller_rx,
            audio_tx,
            audio_rx,
            sessions,
            imu,
            meters,
            shutdown,
            workers: Vec::with_capacity(2),
        };
        // Keep ownership as each thread starts so a later spawn failure also stops/joins it.
        devices.workers.push(
            thread::Builder::new()
                .name("stagepulse-controller".into())
                .spawn(move || controller(controller_ports))
                .expect("spawn stagepulse-controller thread"),
        );
        devices.workers.push(
            thread::Builder::new()
                .name("stagepulse-audio-manager".into())
                .spawn(move || audio(audio_ports))
                .expect("spawn stagepulse-audio-manager thread"),
        );
        devices
    }
}

impl Drop for DeviceIo {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

fn run_controller(mut ports: ControllerWorker) {
    let _timer = HighResTimerGuard::acquire_1ms();
    let mut controller = ControllerRuntime::default();
    let mut last_tick = Instant::now() - CTRL_TICK_INTERVAL;
    let mut batch = Vec::with_capacity(16);
    let mut imu_overflow = false;
    while !ports.shutdown.load(Ordering::Relaxed) {
        let frame = ports.frames.read();
        // Drain before tick, whose latest-feedback read would otherwise consume recording samples.
        batch.clear();
        controller.poll_imu_batch(&mut batch);
        let captured_at = Instant::now();
        let (left_vcm, right_vcm, _) = ports.meters.load();
        for feedback in batch.drain(..) {
            if frame.record_imu {
                let full = ports
                    .imu
                    .try_send(ImuSample {
                        captured_at,
                        feedback,
                        left_vcm,
                        right_vcm,
                    })
                    .is_err();
                if full && !imu_overflow {
                    warn!("IMU recording queue full; dropping samples until the engine catches up");
                }
                imu_overflow = full;
            }
        }
        controller.pump_usb_audio_keepalive(frame.audio_connected);
        if last_tick.elapsed() >= CTRL_TICK_INTERVAL {
            last_tick = Instant::now();
            let flash_on = ((ports.start_time.elapsed().as_secs_f64() * 12.0) as u64) % 2 == 0;
            controller.tick(
                &frame.telemetry,
                &frame.config,
                &frame.haptics,
                frame.audio_connected,
                flash_on,
            );
        }
        ports.status.write(controller.status.clone());
        thread::sleep(DEVICE_POLL_INTERVAL);
    }
    controller.disconnect_cleanly();
}

fn run_audio(mut ports: AudioWorker) {
    // Construct on this thread: CPAL stream handles need not be Send on every platform.
    let mut engine = AudioEngine::new(Arc::clone(&ports.meters));
    let mut snapshot = AudioSnapshot::default();
    let mut reconnect = None;
    let mut refresh = 0;
    let mut last_health = Instant::now();
    let mut last_retry = Instant::now();
    while !ports.shutdown.load(Ordering::Relaxed) {
        let request = ports.requests.read().clone();
        if last_health.elapsed() >= AUDIO_HEALTH_POLL_INTERVAL {
            let now = Instant::now();
            last_health = now;
            if engine.health.connected && !engine.check_health() {
                last_retry = now - (AUDIO_RETRY_INTERVAL - Duration::from_secs(1));
            }
        }
        let retry_due = last_retry.elapsed() >= AUDIO_RETRY_INTERVAL;
        if reconnect != Some(request.reconnect) || (retry_due && !engine.health.connected) {
            reconnect = Some(request.reconnect);
            last_retry = Instant::now();
            // Publish disconnected before a potentially slow stop / low-FIFO bounce / start.
            snapshot.health.connected = false;
            ports.status.write(snapshot.clone());
            let (telemetry, telem_rx) = triple_buffer::triple_buffer(&TelemetrySnapshot::default());
            let (config, cfg_rx) = triple_buffer::triple_buffer(&request.haptics);
            if engine
                .start(request.preferred.as_deref(), telem_rx, cfg_rx)
                .is_ok()
            {
                let inputs = AudioDspInputs { telemetry, config };
                if let Err(TrySendError::Full(inputs)) = ports.sessions.try_send(inputs) {
                    let _ = ports.pending_sessions.try_recv();
                    let _ = ports.sessions.try_send(inputs);
                }
            }
            // Restore keepalive/fallback state before a potentially slow device scan.
            snapshot.health = engine.health.clone();
            ports.status.write(snapshot.clone());
            snapshot.devices = Arc::new(AudioEngine::enumerate_devices());
        } else if retry_due {
            last_retry = Instant::now();
            engine.refresh_loopback_status();
        }
        if refresh != request.refresh {
            refresh = request.refresh;
            snapshot.devices = Arc::new(AudioEngine::enumerate_devices());
            engine.refresh_loopback_status();
        }
        snapshot.health = engine.health.clone();
        ports.status.write(snapshot.clone());
        thread::sleep(DEVICE_POLL_INTERVAL);
    }
    engine.stop();
}
