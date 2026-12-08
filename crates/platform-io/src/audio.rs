//! Cross-platform 4-channel 48 kHz procedural audio output engine:
//! - Linux: native `pipewire-rs` (`F32LE`, 4 ch `[FL, FR, RL, RR]`, `channelmix.disable=true`,
//!   128-frame quantum, direct `target.object` routing — zero ALSA header dependency!).
//! - Windows (and other OSes): native `cpal 0.18` (WASAPI shared 4-ch Quadraphonic).

use haptics_dsp::HapticConfig;
use sim_telemetry::TelemetrySnapshot;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use thiserror::Error;
use tracing::warn;

const STREAM_STALL_TIMEOUT: Duration = Duration::from_secs(3);

/// Shared wait-free/lightweight liveness state between the audio callback thread and `AudioEngine`.
#[derive(Default)]
pub(crate) struct StreamWatchdog {
    exited: AtomicBool,
    streaming: AtomicBool,
    process_count: AtomicU64,
    fault_reason: Mutex<Option<String>>,
}

impl StreamWatchdog {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn record_process(&self) {
        self.process_count.fetch_add(1, Ordering::Relaxed);
    }

    fn set_streaming(&self, active: bool) {
        self.streaming.store(active, Ordering::Release);
    }

    fn set_fault(&self, reason: String) {
        self.streaming.store(false, Ordering::Release);
        if let Ok(mut slot) = self.fault_reason.lock()
            && slot.is_none()
        {
            *slot = Some(reason);
        }
    }

    fn mark_exited(&self) {
        self.streaming.store(false, Ordering::Release);
        self.exited.store(true, Ordering::Release);
    }

    fn take_fault(&self) -> Option<String> {
        self.fault_reason.lock().ok().and_then(|mut s| s.take())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum WatchdogVerdict {
    Healthy {
        process_count: u64,
        progressed: bool,
    },
    Faulted(String),
}

fn evaluate_watchdog(
    watchdog: &StreamWatchdog,
    last_process_count: u64,
    elapsed_since_progress: Duration,
    stall_timeout: Duration,
) -> WatchdogVerdict {
    if watchdog.exited.load(Ordering::Acquire) {
        let reason = watchdog
            .take_fault()
            .unwrap_or_else(|| "Audio haptic stream disconnected unexpectedly".to_string());
        return WatchdogVerdict::Faulted(reason);
    }

    let count = watchdog.process_count.load(Ordering::Acquire);
    if count != last_process_count {
        return WatchdogVerdict::Healthy {
            process_count: count,
            progressed: true,
        };
    }

    if elapsed_since_progress >= stall_timeout {
        let reason = watchdog.take_fault().unwrap_or_else(|| {
            if watchdog.streaming.load(Ordering::Acquire) {
                "4-ch haptic audio stream stalled — reconnecting...".to_string()
            } else {
                "4-ch haptic audio stream suspended/paused — reconnecting...".to_string()
            }
        });
        return WatchdogVerdict::Faulted(reason);
    }

    WatchdogVerdict::Healthy {
        process_count: count,
        progressed: false,
    }
}

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("No suitable 4-channel DualSense / DSX audio output device found")]
    DeviceNotFound,
    #[error("Audio device query error: {0}")]
    DeviceError(String),
    #[error("Audio stream build error: {0}")]
    StreamError(String),
}

#[derive(Debug, Clone)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub display_name: String,
    pub supports_4ch_48k: bool,
    pub max_channels: u16,
    pub is_likely_dualsense: bool,
}

#[derive(Debug, Clone, Default)]
pub struct AudioHealth {
    pub connected: bool,
    pub node_name: String,
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub format_label: String,
    pub diagnostic_hint: Option<String>,
    /// True on Linux when `DSX_Persistent` has an active `Stream/Input/Audio` loopback capture node
    /// (DSX Audio-to-Haptics mixing desktop audio into the DualSense haptic channels).
    pub dsx_audio_loopback_active: bool,
}

/// Wait-free atomic peak meters + zero-loss impact peak latch between telemetry & audio threads.
#[derive(Default)]
pub struct AudioMetersAtomic {
    left_bits: AtomicU32,
    right_bits: AtomicU32,
    duck_bits: AtomicU32,
    /// Monotonic non-negative f32 bits (`0.0..=1.0`) latched by telemetry and drained by audio DSP
    /// so brief 1-tick rut/curb/crash spikes can NEVER decay away between audio callbacks.
    impact_latch: [AtomicU32; 4],
    /// Dedicated `[left, right]` chassis collision severity latch (`0.0..=1.0`) so 1-tick
    /// 100+ km/h rock/tree/wall hits always trigger the coherent dual-grip crash synth.
    crash_latch: [AtomicU32; 2],
}

impl AudioMetersAtomic {
    pub fn store(&self, left: f32, right: f32, duck: f32) {
        self.left_bits.store(left.to_bits(), Ordering::Relaxed);
        self.right_bits.store(right.to_bits(), Ordering::Relaxed);
        self.duck_bits.store(duck.to_bits(), Ordering::Relaxed);
    }

    pub fn load(&self) -> (f32, f32, f32) {
        (
            f32::from_bits(self.left_bits.load(Ordering::Relaxed)),
            f32::from_bits(self.right_bits.load(Ordering::Relaxed)),
            f32::from_bits(self.duck_bits.load(Ordering::Relaxed)),
        )
    }

    pub fn latch_impacts(&self, impacts: [f32; 4]) {
        for i in 0..4 {
            let bits = impacts[i].clamp(0.0, 1.0).to_bits();
            if bits > 0 {
                self.impact_latch[i].fetch_max(bits, Ordering::AcqRel);
            }
        }
    }

    pub fn latch_chassis_crash(&self, crash: [f32; 2]) {
        for i in 0..2 {
            let bits = crash[i].clamp(0.0, 1.0).to_bits();
            if bits > 0 {
                self.crash_latch[i].fetch_max(bits, Ordering::AcqRel);
            }
        }
    }

    pub fn take_latched_impacts(&self) -> [f32; 4] {
        let mut out = [0.0f32; 4];
        for i in 0..4 {
            out[i] = f32::from_bits(self.impact_latch[i].swap(0, Ordering::AcqRel));
        }
        out
    }

    pub fn take_latched_chassis_crash(&self) -> [f32; 2] {
        let mut out = [0.0f32; 2];
        for i in 0..2 {
            out[i] = f32::from_bits(self.crash_latch[i].swap(0, Ordering::AcqRel));
        }
        out
    }
}

#[cfg(target_os = "linux")]
mod backend {
    use super::*;
    use haptics_dsp::DualSenseHapticSynth;
    use pipewire as pw;
    use pw::{properties::properties, spa, types::ObjectType};
    use spa::pod::Pod;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::{self, JoinHandle};
    use tracing::info;

    pub struct AudioStreamHandle {
        quit_tx: pw::channel::Sender<()>,
        stop_flag: Arc<AtomicBool>,
        watchdog: Arc<StreamWatchdog>,
        handle: Option<JoinHandle<()>>,
    }

    impl AudioStreamHandle {
        pub(crate) fn watchdog(&self) -> &Arc<StreamWatchdog> {
            &self.watchdog
        }
    }

    impl Drop for AudioStreamHandle {
        fn drop(&mut self) {
            self.stop_flag.store(true, Ordering::SeqCst);
            let _ = self.quit_tx.send(());
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    pub fn enumerate_devices() -> Vec<AudioDeviceInfo> {
        scan_pipewire_graph().0
    }

    pub fn detect_dsx_audio_loopback() -> bool {
        scan_pipewire_graph().1
    }

    /// Sends `SPA_NODE_COMMAND_Suspend` to the PipeWire sink node matching `target_node_name`
    /// so `snd-usb-audio` immediately closes ALSA (`SET_INTERFACE 1 -> 0`) without waiting for
    /// WirePlumber's 5-second idle suspend timeout.
    pub fn suspend_node(target_node_name: &str) -> bool {
        if target_node_name.is_empty() {
            return false;
        }
        pw::init();
        let Ok(mainloop) = pw::main_loop::MainLoopRc::new(None) else {
            return false;
        };
        let Ok(context) = pw::context::ContextRc::new(&mainloop, None) else {
            return false;
        };
        let Ok(core) = context.connect_rc(None) else {
            return false;
        };
        let Ok(registry) = core.get_registry_rc() else {
            return false;
        };

        let target = target_node_name.to_string();
        let suspended = Rc::new(RefCell::new(false));
        let bound_nodes: Rc<RefCell<Vec<pw::node::Node>>> = Rc::new(RefCell::new(Vec::new()));
        let sync_seq: Rc<RefCell<Option<pw::spa::utils::result::AsyncSeq>>> =
            Rc::new(RefCell::new(None));

        let suspended_cb = Rc::clone(&suspended);
        let bound_cb = Rc::clone(&bound_nodes);
        let reg_clone = registry.clone();
        let core_clone = core.clone();
        let sync_seq_cb = Rc::clone(&sync_seq);

        let _reg_listener = registry
            .add_listener_local()
            .global(move |global| {
                if global.type_ != ObjectType::Node {
                    return;
                }
                let Some(props) = global.props else {
                    return;
                };
                if props.get("node.name") != Some(target.as_str()) {
                    return;
                }
                if let Ok(node) = reg_clone.bind::<pw::node::Node, _>(global) {
                    let cmd = spa::node::command::NodeCommand::new(
                        spa::node::command::NodeCommandId::SUSPEND,
                    );
                    node.send_command(&cmd);
                    *suspended_cb.borrow_mut() = true;
                    bound_cb.borrow_mut().push(node);
                    if let Ok(seq) = core_clone.sync(0) {
                        *sync_seq_cb.borrow_mut() = Some(seq);
                    }
                }
            })
            .register();

        if let Ok(seq) = core.sync(0) {
            *sync_seq.borrow_mut() = Some(seq);
        }
        let ml_quit = mainloop.clone();
        let sync_seq_done = Rc::clone(&sync_seq);
        let _core_listener = core
            .add_listener_local()
            .done(move |_id, seq| {
                if sync_seq_done.borrow().is_some_and(|p| p == seq) {
                    ml_quit.quit();
                }
            })
            .register();

        mainloop.run();
        drop(bound_nodes);
        let ok = *suspended.borrow();
        ok
    }

    fn scan_pipewire_graph() -> (Vec<AudioDeviceInfo>, bool) {
        pw::init();
        let Ok(mainloop) = pw::main_loop::MainLoopRc::new(None) else {
            return (Vec::new(), false);
        };
        let Ok(context) = pw::context::ContextRc::new(&mainloop, None) else {
            return (Vec::new(), false);
        };
        let Ok(core) = context.connect_rc(None) else {
            return (Vec::new(), false);
        };
        let Ok(registry) = core.get_registry_rc() else {
            return (Vec::new(), false);
        };

        let found: Rc<RefCell<Vec<AudioDeviceInfo>>> = Rc::new(RefCell::new(Vec::new()));
        let dsx_loopback: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
        // Keep bound PipeWire node proxies & listeners alive until the sync roundtrip completes.
        let bound_nodes: Rc<RefCell<Vec<(pw::node::Node, pw::node::NodeListener)>>> =
            Rc::new(RefCell::new(Vec::new()));
        let found_cb = Rc::clone(&found);
        let loopback_cb = Rc::clone(&dsx_loopback);
        let bound_cb = Rc::clone(&bound_nodes);
        let reg_clone = registry.clone();
        let core_clone = core.clone();
        let sync_seq: Rc<RefCell<Option<pw::spa::utils::result::AsyncSeq>>> =
            Rc::new(RefCell::new(None));
        let sync_seq_cb = Rc::clone(&sync_seq);

        let _reg_listener = registry
            .add_listener_local()
            .global(move |global| {
                if global.type_ != ObjectType::Node {
                    return;
                }
                let Some(props) = global.props else {
                    return;
                };
                let media_class = props.get("media.class");
                if media_class == Some("Stream/Input/Audio") {
                    let is_dsx = props
                        .get("node.name")
                        .is_some_and(|n| n.to_ascii_lowercase().contains("dsx"))
                        || props
                            .get("application.name")
                            .is_some_and(|n| n.to_ascii_lowercase().contains("dsx"));
                    if is_dsx {
                        *loopback_cb.borrow_mut() = true;
                    }
                    return;
                }
                if media_class != Some("Audio/Sink") {
                    return;
                }
                let Ok(node) = reg_clone.bind::<pw::node::Node, _>(global) else {
                    return;
                };
                let found_inner = Rc::clone(&found_cb);
                let listener = node
                    .add_listener_local()
                    .info(move |info| {
                        let Some(p) = info.props() else {
                            return;
                        };
                        let Some(node_name) = p.get("node.name") else {
                            return;
                        };
                        let desc = p
                            .get("node.description")
                            .or_else(|| p.get("node.nick"))
                            .unwrap_or(node_name);
                        let channels: u16 = p
                            .get("audio.channels")
                            .and_then(|s| s.parse().ok())
                            .or_else(|| {
                                p.get("audio.position")
                                    .map(|pos| pos.split(',').count() as u16)
                            })
                            .unwrap_or(2);
                        let lower_name = node_name.to_ascii_lowercase();
                        let lower_desc = desc.to_ascii_lowercase();
                        let is_sony = p
                            .get("alsa.components")
                            .is_some_and(|v| v.to_ascii_lowercase().contains("054c:"))
                            || p.get("device.vendor.id")
                                .is_some_and(|v| v.eq_ignore_ascii_case("0x054c"));
                        let is_likely_dualsense = is_sony
                            || lower_name.contains("dualsense")
                            || lower_desc.contains("dualsense")
                            || lower_desc.contains("wireless controller")
                            || lower_name.contains("dsx");

                        let mut list = found_inner.borrow_mut();
                        if !list.iter().any(|d| d.name == node_name) {
                            list.push(AudioDeviceInfo {
                                name: node_name.to_string(),
                                display_name: desc.to_string(),
                                supports_4ch_48k: channels == 4,
                                max_channels: channels,
                                is_likely_dualsense,
                            });
                        }
                    })
                    .register();
                bound_cb.borrow_mut().push((node, listener));
                // Push a fresh sync barrier after binding each node so all `info` events arrive
                if let Ok(seq) = core_clone.sync(0) {
                    *sync_seq_cb.borrow_mut() = Some(seq);
                }
            })
            .register();

        if let Ok(seq) = core.sync(0) {
            *sync_seq.borrow_mut() = Some(seq);
        }
        let ml_quit = mainloop.clone();
        let sync_seq_done = Rc::clone(&sync_seq);
        let _core_listener = core
            .add_listener_local()
            .done(move |_id, seq| {
                if sync_seq_done.borrow().is_some_and(|p| p == seq) {
                    ml_quit.quit();
                }
            })
            .register();

        mainloop.run();
        drop(bound_nodes);
        let list = found.borrow().clone();
        let has_loopback = *dsx_loopback.borrow();
        (list, has_loopback)
    }

    /// Opens a PipeWire stream, waits briefly for ALSA `RUNNING` + DualSense cold FIFO fill,
    /// then performs one silent fast suspend/reopen bounce so the DualSense Edge USB-to-I2S
    /// ring buffer drains from its ~46 ms cold prefill down to the safe ~22-28 ms low-FIFO state
    /// (~42-46 ms steady-state total latency instead of ~64 ms).
    pub fn start_stream_with_low_fifo_bounce(
        preferred_name: Option<&str>,
        telem_rx: triple_buffer::Output<TelemetrySnapshot>,
        cfg_rx: triple_buffer::Output<HapticConfig>,
        meters: Arc<AudioMetersAtomic>,
        bounce_sleep_ms: u64,
    ) -> Result<(AudioStreamHandle, AudioHealth), AudioError> {
        let (devices, _) = scan_pipewire_graph();
        let target = devices.into_iter().find(|dev| {
            let matches = match preferred_name {
                Some(p) if !p.is_empty() => dev.name == p || dev.display_name == p,
                _ => dev.is_likely_dualsense,
            };
            matches && dev.supports_4ch_48k
        });

        let Some(target) = target else {
            return start_stream(preferred_name, telem_rx, cfg_rx, meters);
        };

        // Only apply the DualSense USB FIFO drain bounce to Sony DualSense sinks.
        if !target.is_likely_dualsense || bounce_sleep_ms == 0 {
            return start_stream(preferred_name, telem_rx, cfg_rx, meters);
        }

        // If the DualSense ALSA PCM is already open (e.g. manual reconnect while already running),
        // cleanly suspend and wait 220 ms first so Phase 1 always starts from the deterministic
        // ~46 ms cold FIFO fill rather than bouncing out of an already-low FIFO state.
        let card = find_dualsense_alsa_card();
        if let Some(c) = card {
            if !is_alsa_closed(c) {
                let _ = suspend_node(&target.name);
                let t0 = std::time::Instant::now();
                while !is_alsa_closed(c) && t0.elapsed() < std::time::Duration::from_millis(400) {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                std::thread::sleep(std::time::Duration::from_millis(220));
            }
        }

        // Phase 1: Warm-open a silent primer stream so snd-usb-audio opens the endpoint and the
        // DualSense fills its cold ~46 ms internal ring buffer.
        let (_primer_t_tx, primer_t_rx) =
            triple_buffer::triple_buffer(&TelemetrySnapshot::default());
        let (_primer_c_tx, primer_c_rx) = triple_buffer::triple_buffer(&HapticConfig::default());
        let primer_meters = Arc::new(AudioMetersAtomic::default());
        if let Ok((primer_handle, primer_health)) = start_stream(
            Some(target.name.as_str()),
            primer_t_rx,
            primer_c_rx,
            primer_meters,
        ) {
            let node_name = primer_health.node_name.clone();
            // Wait until the DualSense ALSA PCM is RUNNING (up to 400 ms), then let the
            // cold ~46 ms USB FIFO fill cleanly (~140 ms of silence).
            let wait_t0 = std::time::Instant::now();
            if let Some(c) = card {
                while !is_alsa_running(c)
                    && wait_t0.elapsed() < std::time::Duration::from_millis(400)
                {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(140));

            // Phase 2: Stop the primer stream, force immediate PipeWire sink suspend
            // (`SET_INTERFACE 1 -> 0`) so ALSA closes right now, then wait exact `bounce_sleep_ms`
            // while the DualSense's internal I2S consumer drains ~20 ms out of its ~46 ms cold
            // ring buffer before immediately opening the production stream!
            drop(primer_handle);
            std::thread::sleep(std::time::Duration::from_millis(4));
            let _ = suspend_node(&node_name);
            if let Some(c) = card {
                let close_t0 = std::time::Instant::now();
                while !is_alsa_closed(c)
                    && close_t0.elapsed() < std::time::Duration::from_millis(50)
                {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(bounce_sleep_ms));
            info!(
                "DualSense low-FIFO fast-bounce complete ({bounce_sleep_ms} ms post-close drain) -> opening production stream"
            );
            let mut res = start_stream(preferred_name, telem_rx, cfg_rx, meters);
            if let Ok((_, ref mut health)) = res {
                health.format_label = "PipeWire F32LE [FL,FR,RL,RR] · Low-FIFO".to_string();
            }
            return res;
        }

        start_stream(preferred_name, telem_rx, cfg_rx, meters)
    }

    fn find_dualsense_alsa_card() -> Option<u32> {
        for card in 0..16u32 {
            let p = format!("/proc/asound/card{card}/stream0");
            if let Ok(txt) = std::fs::read_to_string(&p) {
                let lower = txt.to_ascii_lowercase();
                if lower.contains("dualsense") || lower.contains("wireless control") {
                    return Some(card);
                }
            }
        }
        None
    }

    fn is_alsa_running(card: u32) -> bool {
        let p = format!("/proc/asound/card{card}/pcm0p/sub0/status");
        std::fs::read_to_string(&p)
            .map(|txt| txt.lines().any(|l| l.trim() == "state: RUNNING"))
            .unwrap_or(false)
    }

    fn is_alsa_closed(card: u32) -> bool {
        let p = format!("/proc/asound/card{card}/pcm0p/sub0/status");
        std::fs::read_to_string(&p)
            .map(|txt| txt.trim() == "closed")
            .unwrap_or(true)
    }

    pub fn start_stream(
        preferred_name: Option<&str>,
        telem_rx: triple_buffer::Output<TelemetrySnapshot>,
        cfg_rx: triple_buffer::Output<HapticConfig>,
        meters: Arc<AudioMetersAtomic>,
    ) -> Result<(AudioStreamHandle, AudioHealth), AudioError> {
        let (devices, dsx_audio_loopback_active) = scan_pipewire_graph();
        let mut found_non_4ch: Option<String> = None;
        let mut chosen: Option<AudioDeviceInfo> = None;

        for dev in devices {
            let matches = match preferred_name {
                Some(p) if !p.is_empty() => dev.name == p || dev.display_name == p,
                _ => dev.is_likely_dualsense,
            };
            if !matches {
                continue;
            }
            if dev.supports_4ch_48k {
                chosen = Some(dev);
                break;
            } else {
                found_non_4ch = Some(dev.display_name);
            }
        }

        let Some(target) = chosen else {
            let hint = if let Some(n) = found_non_4ch {
                format!(
                    "Found '{n}', but PipeWire is not exposing 4 channels. Switch its profile to 'Pro Audio' or 'Direct 4ch' (wpctl / pavucontrol)."
                )
            } else {
                "No 4-channel DualSense / DSX PipeWire sink detected (plug via USB-C; BT fallback still runs via HID/DSX).".to_string()
            };
            return Err(AudioError::DeviceError(hint));
        };

        let target_node = target.name.clone();
        let node_name_out = target.name.clone();
        let display_name = target.display_name.clone();
        let (quit_tx, quit_rx) = pw::channel::channel::<()>();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_cb = Arc::clone(&stop_flag);
        let watchdog = StreamWatchdog::new();
        let watchdog_cb = Arc::clone(&watchdog);

        let handle = thread::Builder::new()
            .name("stagepulse-pw-audio".to_string())
            .spawn(move || {
                if let Err(e) = run_pw_thread(
                    &target_node,
                    quit_rx,
                    stop_cb,
                    Arc::clone(&watchdog_cb),
                    telem_rx,
                    cfg_rx,
                    meters,
                ) {
                    warn!("PipeWire haptic stream stopped: {e}");
                    watchdog_cb.set_fault(e);
                }
                watchdog_cb.mark_exited();
            })
            .map_err(|e| AudioError::StreamError(e.to_string()))?;

        info!("Started native PipeWire 4-ch 48 kHz F32LE haptic stream -> '{display_name}'");

        Ok((
            AudioStreamHandle {
                quit_tx,
                stop_flag,
                watchdog,
                handle: Some(handle),
            },
            AudioHealth {
                connected: true,
                node_name: node_name_out,
                device_name: display_name,
                sample_rate: 48_000,
                channels: 4,
                format_label: "PipeWire F32LE [FL,FR,RL,RR]".to_string(),
                diagnostic_hint: None,
                dsx_audio_loopback_active,
            },
        ))
    }

    struct PwUserData {
        synth: DualSenseHapticSynth,
        telem_rx: triple_buffer::Output<TelemetrySnapshot>,
        cfg_rx: triple_buffer::Output<HapticConfig>,
        meters: Arc<AudioMetersAtomic>,
        watchdog: Arc<StreamWatchdog>,
        scratch: Vec<f32>,
    }

    fn run_pw_thread(
        target_node: &str,
        quit_rx: pw::channel::Receiver<()>,
        stop_flag: Arc<AtomicBool>,
        watchdog: Arc<StreamWatchdog>,
        telem_rx: triple_buffer::Output<TelemetrySnapshot>,
        cfg_rx: triple_buffer::Output<HapticConfig>,
        meters: Arc<AudioMetersAtomic>,
    ) -> Result<(), String> {
        pw::init();
        let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(|e| e.to_string())?;
        let context = pw::context::ContextRc::new(&mainloop, None).map_err(|e| e.to_string())?;
        let core = context.connect_rc(None).map_err(|e| e.to_string())?;

        let ml_quit = mainloop.clone();
        let _attached = quit_rx.attach(mainloop.loop_(), move |_| {
            ml_quit.quit();
        });

        let stream = pw::stream::StreamBox::new(
            &core,
            "StagePulse Haptics",
            properties! {
                *pw::keys::MEDIA_TYPE => "Audio",
                *pw::keys::MEDIA_CATEGORY => "Playback",
                *pw::keys::MEDIA_ROLE => "Game",
                *pw::keys::AUDIO_CHANNELS => "4",
                "target.object" => target_node,
                // Never let WirePlumber silently fall back to 2-ch desktop speakers or remix
                // 4-ch DualSense haptics when the DualSense ALSA node resets (e.g. Proton/udev).
                "node.dont-fallback" => "true",
                "node.dont-move" => "true",
                *pw::keys::STREAM_DONT_REMIX => "true",
                *pw::keys::NODE_LATENCY => "128/48000",
                "channelmix.disable" => "true",
            },
        )
        .map_err(|e| e.to_string())?;

        let user_data = PwUserData {
            synth: DualSenseHapticSynth::new(48_000.0),
            telem_rx,
            cfg_rx,
            meters,
            watchdog,
            scratch: vec![0.0f32; 4 * 2048],
        };

        let ml_state = mainloop.clone();
        let stop_state = Arc::clone(&stop_flag);
        let ml_param = mainloop.clone();
        let stop_param = Arc::clone(&stop_flag);
        let stop_proc = Arc::clone(&stop_flag);

        let _listener = stream
            .add_local_listener_with_user_data(user_data)
            .state_changed(move |_stream, ud, old, new| match new {
                pw::stream::StreamState::Streaming => {
                    ud.watchdog.set_streaming(true);
                }
                pw::stream::StreamState::Paused | pw::stream::StreamState::Connecting => {
                    ud.watchdog.set_streaming(false);
                }
                pw::stream::StreamState::Unconnected => {
                    ud.watchdog.set_streaming(false);
                    if old != pw::stream::StreamState::Unconnected
                        && !stop_state.load(Ordering::Relaxed)
                    {
                        ud.watchdog
                            .set_fault("PipeWire haptic stream disconnected".to_string());
                        stop_state.store(true, Ordering::Relaxed);
                        ml_state.quit();
                    }
                }
                pw::stream::StreamState::Error(msg) => {
                    let reason = if msg.is_empty() {
                        "PipeWire haptic stream error".to_string()
                    } else {
                        format!("PipeWire haptic stream error: {msg}")
                    };
                    warn!("{reason}");
                    ud.watchdog.set_fault(reason);
                    stop_state.store(true, Ordering::Relaxed);
                    ml_state.quit();
                }
            })
            .param_changed(move |_stream, ud, id, param| {
                if id != libspa_sys::SPA_PARAM_Format {
                    return;
                }
                let Some(pod) = param else {
                    return;
                };
                let mut info = spa::param::audio::AudioInfoRaw::new();
                if info.parse(pod).is_ok() && info.channels() != 0 && info.channels() != 4 {
                    let reason = format!(
                        "PipeWire negotiated {} channels instead of 4 — refusing non-DualSense fallback",
                        info.channels()
                    );
                    warn!("{reason}");
                    ud.watchdog.set_fault(reason);
                    stop_param.store(true, Ordering::Relaxed);
                    ml_param.quit();
                }
            })
            .process(move |stream, ud| {
                if stop_proc.load(Ordering::Relaxed) {
                    return;
                }
                let Some(mut buffer) = stream.dequeue_buffer() else {
                    return;
                };
                let requested = buffer.requested() as usize;
                let datas = buffer.datas_mut();
                if datas.is_empty() {
                    return;
                }
                let stride = std::mem::size_of::<f32>() * 4;
                let data = &mut datas[0];
                let n_frames = if let Some(slice) = data.data() {
                    let target_frames = if requested > 0 { requested } else { 256 };
                    let frames = (slice.len() / stride)
                        .min(target_frames)
                        .min(ud.scratch.len() / 4);
                    let samples = frames * 4;
                    let mut telem = *ud.telem_rx.read();
                    let latched_imp = ud.meters.take_latched_impacts();
                    for i in 0..4 {
                        telem.impact_intensity[i] = telem.impact_intensity[i].max(latched_imp[i]);
                    }
                    let latched_crash = ud.meters.take_latched_chassis_crash();
                    for i in 0..2 {
                        telem.chassis_crash[i] = telem.chassis_crash[i].max(latched_crash[i]);
                    }
                    let cfg = *ud.cfg_rx.read();
                    let m = ud.synth.process(&mut ud.scratch[..samples], &telem, &cfg);
                    ud.meters
                        .store(m.left_peak, m.right_peak, m.surface_duck_factor);
                    if frames > 0 {
                        ud.watchdog.record_process();
                    }

                    for (i, &val) in ud.scratch[..samples].iter().enumerate() {
                        let off = i * 4;
                        slice[off..off + 4].copy_from_slice(&val.to_le_bytes());
                    }
                    frames
                } else {
                    0
                };
                let chunk = data.chunk_mut();
                *chunk.offset_mut() = 0;
                *chunk.stride_mut() = stride as _;
                *chunk.size_mut() = (stride * n_frames) as _;
            })
            .register()
            .map_err(|e| e.to_string())?;

        let mut audio_info = spa::param::audio::AudioInfoRaw::new();
        audio_info.set_format(spa::param::audio::AudioFormat::F32LE);
        audio_info.set_rate(48_000);
        audio_info.set_channels(4);
        let mut pos = [0; spa::param::audio::MAX_CHANNELS];
        pos[0] = libspa_sys::SPA_AUDIO_CHANNEL_FL;
        pos[1] = libspa_sys::SPA_AUDIO_CHANNEL_FR;
        pos[2] = libspa_sys::SPA_AUDIO_CHANNEL_RL;
        pos[3] = libspa_sys::SPA_AUDIO_CHANNEL_RR;
        audio_info.set_position(pos);

        let pod_bytes: Vec<u8> = spa::pod::serialize::PodSerializer::serialize(
            std::io::Cursor::new(Vec::new()),
            &spa::pod::Value::Object(spa::pod::Object {
                type_: libspa_sys::SPA_TYPE_OBJECT_Format,
                id: libspa_sys::SPA_PARAM_EnumFormat,
                properties: audio_info.into(),
            }),
        )
        .map_err(|e| format!("pod serialize: {e:?}"))?
        .0
        .into_inner();

        let mut params = [Pod::from_bytes(&pod_bytes).ok_or("invalid spa pod")?];
        stream
            .connect(
                spa::utils::Direction::Output,
                None,
                pw::stream::StreamFlags::AUTOCONNECT
                    | pw::stream::StreamFlags::MAP_BUFFERS
                    | pw::stream::StreamFlags::RT_PROCESS,
                &mut params,
            )
            .map_err(|e| e.to_string())?;

        mainloop.run();
        Ok(())
    }
}

#[cfg(not(target_os = "linux"))]
mod backend {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{SampleFormat, Stream, StreamConfig};
    use haptics_dsp::DualSenseHapticSynth;
    use tracing::info;

    pub struct AudioStreamHandle {
        _stream: Stream,
        watchdog: Arc<StreamWatchdog>,
    }

    impl AudioStreamHandle {
        pub(crate) fn watchdog(&self) -> &Arc<StreamWatchdog> {
            &self.watchdog
        }
    }

    fn process_cpal_frames(
        synth: &mut DualSenseHapticSynth,
        telem_rx: &mut triple_buffer::Output<TelemetrySnapshot>,
        cfg_rx: &mut triple_buffer::Output<HapticConfig>,
        meters: &AudioMetersAtomic,
        watchdog: &StreamWatchdog,
        out_4ch: &mut [f32],
    ) {
        let mut telem = *telem_rx.read();
        let latched = meters.take_latched_impacts();
        for i in 0..4 {
            telem.impact_intensity[i] = telem.impact_intensity[i].max(latched[i]);
        }
        let latched_crash = meters.take_latched_chassis_crash();
        for i in 0..2 {
            telem.chassis_crash[i] = telem.chassis_crash[i].max(latched_crash[i]);
        }
        let cfg = *cfg_rx.read();
        let m = synth.process(out_4ch, &telem, &cfg);
        meters.store(m.left_peak, m.right_peak, m.surface_duck_factor);
        if !out_4ch.is_empty() {
            watchdog.record_process();
        }
    }

    pub fn detect_dsx_audio_loopback() -> bool {
        false
    }

    pub fn suspend_node(_target_node_name: &str) -> bool {
        false
    }

    pub fn enumerate_devices() -> Vec<AudioDeviceInfo> {
        let host = cpal::default_host();
        let Ok(devices) = host.output_devices() else {
            return Vec::new();
        };
        let mut list = Vec::new();
        for dev in devices {
            let name = dev
                .description()
                .map(|d| d.name().to_string())
                .unwrap_or_else(|_| "Unknown Audio Device".to_string());
            let mut max_channels = 0u16;
            let mut supports_4ch_48k = false;
            if let Ok(cfgs) = dev.supported_output_configs() {
                for c in cfgs {
                    max_channels = max_channels.max(c.channels());
                    if c.channels() == 4
                        && c.min_sample_rate() <= 48_000
                        && c.max_sample_rate() >= 48_000
                    {
                        supports_4ch_48k = true;
                    }
                }
            }
            let lower = name.to_ascii_lowercase();
            let is_likely_dualsense = lower.contains("dualsense")
                || lower.contains("wireless controller")
                || lower.contains("dsx");
            list.push(AudioDeviceInfo {
                name: name.clone(),
                display_name: name,
                supports_4ch_48k,
                max_channels,
                is_likely_dualsense,
            });
        }
        list
    }

    pub fn start_stream_with_low_fifo_bounce(
        preferred_name: Option<&str>,
        telem_rx: triple_buffer::Output<TelemetrySnapshot>,
        cfg_rx: triple_buffer::Output<HapticConfig>,
        meters: Arc<AudioMetersAtomic>,
        _bounce_sleep_ms: u64,
    ) -> Result<(AudioStreamHandle, AudioHealth), AudioError> {
        start_stream(preferred_name, telem_rx, cfg_rx, meters)
    }

    pub fn start_stream(
        preferred_name: Option<&str>,
        mut telem_rx: triple_buffer::Output<TelemetrySnapshot>,
        mut cfg_rx: triple_buffer::Output<HapticConfig>,
        meters: Arc<AudioMetersAtomic>,
    ) -> Result<(AudioStreamHandle, AudioHealth), AudioError> {
        let host = cpal::default_host();
        let devices = host
            .output_devices()
            .map_err(|e| AudioError::DeviceError(e.to_string()))?;

        let mut found_non_4ch: Option<String> = None;
        let mut chosen = None;
        for dev in devices {
            let name = dev
                .description()
                .map(|d| d.name().to_string())
                .unwrap_or_default();
            let lower = name.to_ascii_lowercase();
            let is_match = match preferred_name {
                Some(pref) if !pref.is_empty() => name == pref,
                _ => {
                    lower.contains("dualsense")
                        || lower.contains("wireless controller")
                        || lower.contains("dsx")
                }
            };
            if !is_match {
                continue;
            }
            if let Some((fmt, cfg)) = pick_4ch_config(&dev) {
                chosen = Some((dev, name, fmt, cfg));
                break;
            } else {
                found_non_4ch = Some(name);
            }
        }

        let Some((device, dev_name, sample_format, config)) = chosen else {
            let hint = if let Some(n) = found_non_4ch {
                format!(
                    "Found '{n}', but it is not exposing 4 channels. Set Speaker Setup to Quadraphonic and disable Audio Enhancements (SysFx) in Windows Sound Settings."
                )
            } else {
                "No 4-channel DualSense / DSX audio endpoint detected.".to_string()
            };
            return Err(AudioError::DeviceError(hint));
        };

        let sample_rate = config.sample_rate;
        let channels = config.channels;
        let mut synth = DualSenseHapticSynth::new(sample_rate as f32);
        let mut scratch: Vec<f32> = Vec::with_capacity(4 * 1024);
        let watchdog = StreamWatchdog::new();
        let wd_cb = Arc::clone(&watchdog);
        let wd_err = Arc::clone(&watchdog);

        let err_fn = move |err| {
            let msg = format!("WASAPI output stream error: {err}");
            warn!("{msg}");
            wd_err.set_fault(msg);
            wd_err.mark_exited();
        };
        let stream = match sample_format {
            SampleFormat::F32 => device
                .build_output_stream(
                    config,
                    move |data: &mut [f32], _| {
                        process_cpal_frames(
                            &mut synth,
                            &mut telem_rx,
                            &mut cfg_rx,
                            &meters,
                            &wd_cb,
                            data,
                        );
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| AudioError::StreamError(e.to_string()))?,
            SampleFormat::I16 => device
                .build_output_stream(
                    config,
                    move |data: &mut [i16], _| {
                        if scratch.len() < data.len() {
                            scratch.resize(data.len(), 0.0);
                        }
                        let slice = &mut scratch[..data.len()];
                        process_cpal_frames(
                            &mut synth,
                            &mut telem_rx,
                            &mut cfg_rx,
                            &meters,
                            &wd_cb,
                            slice,
                        );
                        for (dst, &src) in data.iter_mut().zip(slice.iter()) {
                            *dst = (src.clamp(-1.0, 1.0) * (i16::MAX as f32)) as i16;
                        }
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| AudioError::StreamError(e.to_string()))?,
            other => {
                return Err(AudioError::StreamError(format!(
                    "Unsupported sample format {other:?}"
                )));
            }
        };

        stream
            .play()
            .map_err(|e| AudioError::StreamError(e.to_string()))?;
        watchdog.set_streaming(true);
        info!("Started WASAPI 4-ch stream on '{dev_name}' ({sample_rate} Hz, {sample_format:?})");

        Ok((
            AudioStreamHandle {
                _stream: stream,
                watchdog,
            },
            AudioHealth {
                connected: true,
                node_name: dev_name.clone(),
                device_name: dev_name,
                sample_rate,
                channels,
                format_label: format!("WASAPI {sample_format:?}"),
                diagnostic_hint: None,
                dsx_audio_loopback_active: false,
            },
        ))
    }

    fn pick_4ch_config(device: &cpal::Device) -> Option<(SampleFormat, StreamConfig)> {
        let cfgs = device.supported_output_configs().ok()?;
        let mut best: Option<(SampleFormat, StreamConfig)> = None;
        for range in cfgs {
            if range.channels() != 4 {
                continue;
            }
            let fmt = range.sample_format();
            if !matches!(fmt, SampleFormat::F32 | SampleFormat::I16) {
                continue;
            }
            let sr = if range.min_sample_rate() <= 48_000 && range.max_sample_rate() >= 48_000 {
                48_000
            } else {
                range.max_sample_rate()
            };
            let cfg = range.with_sample_rate(sr).config();
            if matches!(fmt, SampleFormat::F32) {
                return Some((fmt, cfg));
            }
            best = Some((fmt, cfg));
        }
        best
    }
}

pub struct AudioEngine {
    stream: Option<backend::AudioStreamHandle>,
    pub health: AudioHealth,
    pub meters: Arc<AudioMetersAtomic>,
    last_process_count: u64,
    last_progress_at: Instant,
}

impl AudioEngine {
    pub fn new(meters: Arc<AudioMetersAtomic>) -> Self {
        Self {
            stream: None,
            health: AudioHealth::default(),
            meters,
            last_process_count: 0,
            last_progress_at: Instant::now(),
        }
    }

    pub fn enumerate_devices() -> Vec<AudioDeviceInfo> {
        backend::enumerate_devices()
    }

    pub fn detect_dsx_audio_loopback() -> bool {
        backend::detect_dsx_audio_loopback()
    }

    pub fn suspend_node(node_name: &str) -> bool {
        backend::suspend_node(node_name)
    }

    pub fn suspend_active_sink(&self) -> bool {
        backend::suspend_node(&self.health.node_name)
    }

    pub fn refresh_loopback_status(&mut self) {
        self.health.dsx_audio_loopback_active = backend::detect_dsx_audio_loopback();
    }

    /// Checks whether the active audio stream is still alive and advancing `.process()` callbacks.
    /// If the stream exited, errored, or stalled (e.g. PipeWire/WirePlumber suspended or corked it
    /// after a USB/udev device reload), stops the dead stream, resets meters, and returns `false`
    /// so the runtime reconnect loop can recover automatically.
    pub fn check_health(&mut self) -> bool {
        if !self.health.connected {
            return false;
        }
        let Some(handle) = self.stream.as_ref() else {
            self.health.connected = false;
            return false;
        };
        match evaluate_watchdog(
            handle.watchdog(),
            self.last_process_count,
            self.last_progress_at.elapsed(),
            STREAM_STALL_TIMEOUT,
        ) {
            WatchdogVerdict::Healthy {
                process_count,
                progressed,
            } => {
                if progressed {
                    self.last_process_count = process_count;
                    self.last_progress_at = Instant::now();
                }
                true
            }
            WatchdogVerdict::Faulted(reason) => {
                warn!("4-ch haptic stream unhealthy ({reason}); resetting for reconnect");
                self.stop();
                self.health.diagnostic_hint = Some(reason);
                false
            }
        }
    }

    pub fn stop(&mut self) {
        self.stream = None;
        self.health.connected = false;
        self.last_process_count = 0;
        self.last_progress_at = Instant::now();
        self.meters.store(0.0, 0.0, 1.0);
    }

    /// Default post-ALSA-close fast-bounce drain duration (ms) for Linux PipeWire DualSense sinks.
    /// Hands-off HIL verification (`0/10` resets to 46 ms; `7/10` immediately in `24–32 ms` resid,
    /// mean `31.1 ms`, `28–47 ms` total latency over 30 s active gravel; `>= 5 ms` begins hitting
    /// the reset cliff) drains the DualSense's ~46 ms cold internal USB-to-I2S ring buffer silently
    /// with zero audio corruption.
    pub const DEFAULT_LOW_FIFO_BOUNCE_MS: u64 = 4;

    pub fn start(
        &mut self,
        preferred_name: Option<&str>,
        telem_rx: triple_buffer::Output<TelemetrySnapshot>,
        cfg_rx: triple_buffer::Output<HapticConfig>,
    ) -> Result<(), AudioError> {
        self.start_with_bounce(
            preferred_name,
            telem_rx,
            cfg_rx,
            Self::DEFAULT_LOW_FIFO_BOUNCE_MS,
        )
    }

    pub fn start_raw(
        &mut self,
        preferred_name: Option<&str>,
        telem_rx: triple_buffer::Output<TelemetrySnapshot>,
        cfg_rx: triple_buffer::Output<HapticConfig>,
    ) -> Result<(), AudioError> {
        self.start_with_bounce(preferred_name, telem_rx, cfg_rx, 0)
    }

    pub fn start_with_bounce(
        &mut self,
        preferred_name: Option<&str>,
        telem_rx: triple_buffer::Output<TelemetrySnapshot>,
        cfg_rx: triple_buffer::Output<HapticConfig>,
        bounce_sleep_ms: u64,
    ) -> Result<(), AudioError> {
        self.stop();
        match backend::start_stream_with_low_fifo_bounce(
            preferred_name,
            telem_rx,
            cfg_rx,
            Arc::clone(&self.meters),
            bounce_sleep_ms,
        ) {
            Ok((handle, health)) => {
                self.last_process_count = handle.watchdog().process_count.load(Ordering::Acquire);
                self.last_progress_at = Instant::now();
                self.stream = Some(handle);
                self.health = health;
                Ok(())
            }
            Err(err) => {
                self.health = AudioHealth {
                    connected: false,
                    diagnostic_hint: Some(err.to_string()),
                    dsx_audio_loopback_active: backend::detect_dsx_audio_loopback(),
                    ..Default::default()
                };
                Err(err)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watchdog_stays_healthy_while_process_count_advances() {
        let wd = StreamWatchdog::new();
        wd.set_streaming(true);
        wd.record_process();
        assert_eq!(
            evaluate_watchdog(&wd, 0, Duration::from_secs(5), STREAM_STALL_TIMEOUT),
            WatchdogVerdict::Healthy {
                process_count: 1,
                progressed: true,
            }
        );
        assert_eq!(
            evaluate_watchdog(&wd, 1, Duration::from_millis(500), STREAM_STALL_TIMEOUT),
            WatchdogVerdict::Healthy {
                process_count: 1,
                progressed: false,
            }
        );
    }

    #[test]
    fn watchdog_flags_suspended_or_stalled_stream_after_timeout() {
        let wd = StreamWatchdog::new();
        // Stream stuck in Connecting/Paused at startup (streaming == false, process_count == 0)
        match evaluate_watchdog(&wd, 0, STREAM_STALL_TIMEOUT, STREAM_STALL_TIMEOUT) {
            WatchdogVerdict::Faulted(msg) => {
                assert!(msg.contains("suspended/paused"), "unexpected msg: {msg}");
            }
            other => panic!("expected Faulted, got {other:?}"),
        }

        // Stream ran for a while then got suspended/corked mid-session
        wd.set_streaming(true);
        wd.record_process();
        wd.set_streaming(false);
        match evaluate_watchdog(&wd, 1, STREAM_STALL_TIMEOUT, STREAM_STALL_TIMEOUT) {
            WatchdogVerdict::Faulted(msg) => {
                assert!(msg.contains("suspended/paused"), "unexpected msg: {msg}");
            }
            other => panic!("expected Faulted, got {other:?}"),
        }

        // Stream exited with explicit PipeWire error
        wd.set_fault("defined target not found".to_string());
        wd.mark_exited();
        assert_eq!(
            evaluate_watchdog(&wd, 1, Duration::ZERO, STREAM_STALL_TIMEOUT),
            WatchdogVerdict::Faulted("defined target not found".to_string())
        );
    }
}
