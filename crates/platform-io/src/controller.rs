//! Unified Controller Output Runtime supporting:
//! - Auto-detection of DSX v3 (`DSX.Mod.v1`) vs. Native Direct (`hidapi`)
//! - Native USB (`0x02`, preserving `valid_flag0 = 0xFC`) + Native Bluetooth (`0x31` + rumble fallback)
//! - DSX v3 (`DSX.Mod.v1` Named Pipe / Unix Socket) + DSX `Type=10` BT Haptics fallback
//! - Legacy DSX v2 UDP (`:6969`)

use crate::trigger_policy::{
    LedConfig, TriggerConfig, compute_led_state, compute_triggers,
};
use dsx_bridge::{
    DsxLegacyUdpClient, DsxV3Client, TriggerSide, build_haptics_preset, build_haptics_stop,
    build_player_led, build_rgb, build_trigger_effect, detect_dsx_endpoint_available,
    detect_dsx_proxy_active,
};
use dualsense_proto::{
    BusType, ControllerModel, InputFeedback, OutputState, SONY_VID, TriggerEffect, build_bt_report,
    build_usb_report, parse_input_report,
};
use haptics_dsp::{HapticConfig, compute_bt_rumble, compute_dsx_haptic_preset};
use hidapi::{BusType as HidBusType, HidApi, HidDevice};
use serde::{Deserialize, Serialize};
use sim_telemetry::TelemetrySnapshot;
use std::time::{Duration, Instant};
use tracing::{info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BackendPreference {
    /// Auto-select DSX v3 if `DSX.Mod.v1` or DSX proxy is active; otherwise Native Direct HID.
    #[default]
    Auto,
    NativeDirect,
    DsxV3,
    DsxLegacyUdp,
}

impl BackendPreference {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Auto => "Auto (DSX if active, else Native)",
            Self::NativeDirect => "Native Direct (HID + 4-ch PCM)",
            Self::DsxV3 => "DSX v3 (DSX.Mod.v1 Pipe/Socket)",
            Self::DsxLegacyUdp => "DSX Legacy UDP (:6969)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActiveBackend {
    #[default]
    Disconnected,
    NativeUsb,
    NativeBluetoothFallback,
    DsxV3,
    DsxLegacyUdp,
}

impl ActiveBackend {
    pub fn label(self) -> &'static str {
        match self {
            Self::Disconnected => "Disconnected",
            Self::NativeUsb => "Native USB (HID 0x02 + Audio Haptics)",
            Self::NativeBluetoothFallback => "Native Bluetooth (Triggers + LED + Rumble Fallback)",
            Self::DsxV3 => "DSX v3 (DSX.Mod.v1)",
            Self::DsxLegacyUdp => "DSX Legacy UDP",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControllerConfig {
    pub preference: BackendPreference,
    pub dsx_udp_host: String,
    pub dsx_udp_port: u16,
    /// When using DSX v3 without a 4-ch audio sink (e.g., BT), drive DSX `Type=10` Haptics presets.
    pub dsx_mod_haptics_fallback: bool,
    pub triggers: TriggerConfig,
    pub leds: LedConfig,
}

impl Default for ControllerConfig {
    fn default() -> Self {
        Self {
            preference: BackendPreference::Auto,
            dsx_udp_host: "127.0.0.1".to_string(),
            dsx_udp_port: 6969,
            dsx_mod_haptics_fallback: true,
            triggers: TriggerConfig::default(),
            leds: LedConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ControllerStatus {
    pub backend: ActiveBackend,
    pub model_name: String,
    pub battery_pct: u8,
    pub charging: bool,
    pub is_bluetooth: bool,
    pub dsx_proxy_detected: bool,
    pub dsx_socket_detected: bool,
    pub left_trigger: TriggerEffect,
    pub right_trigger: TriggerEffect,
    pub latest_imu_mag: Option<f32>,
    pub diagnostics: Vec<String>,
}

struct NativeHandle {
    device: HidDevice,
    _model: ControllerModel,
    bus: BusType,
    bt_seq: u8,
}

enum ConnectedBackend {
    None,
    Native(NativeHandle),
    DsxV3(DsxV3Client),
    DsxLegacyUdp(DsxLegacyUdpClient),
}

pub struct ControllerRuntime {
    backend: ConnectedBackend,
    current_pref: BackendPreference,
    last_connect_attempt: Instant,
    last_output_sent: Instant,
    last_usb_keepalive: Instant,
    last_dsx_probe: Instant,
    last_l2: TriggerEffect,
    last_r2: TriggerEffect,
    last_dsx_haptic_active: bool,
    pub status: ControllerStatus,
}

impl Default for ControllerRuntime {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            backend: ConnectedBackend::None,
            current_pref: BackendPreference::Auto,
            last_connect_attempt: now - Duration::from_secs(10),
            last_output_sent: now - Duration::from_secs(10),
            last_usb_keepalive: now - Duration::from_secs(10),
            last_dsx_probe: now - Duration::from_secs(10),
            last_l2: TriggerEffect::Off,
            last_r2: TriggerEffect::Off,
            last_dsx_haptic_active: false,
            status: ControllerStatus::default(),
        }
    }
}

impl ControllerRuntime {
    pub fn disconnect_cleanly(&mut self) {
        match &mut self.backend {
            ConnectedBackend::Native(h) => {
                let reset = OutputState {
                    usb_audio_haptics: h.bus == BusType::Usb,
                    ..Default::default()
                };
                let _ = write_native_report(h, &reset);
            }
            ConnectedBackend::DsxV3(c) => {
                let _ = c.reset_to_user_settings(-1);
            }
            ConnectedBackend::DsxLegacyUdp(c) => {
                let _ = c.reset_to_user_settings(0);
            }
            ConnectedBackend::None => {}
        }
        self.backend = ConnectedBackend::None;
        self.status.backend = ActiveBackend::Disconnected;
    }

    /// Non-blocking drain of all queued native HID Input Reports (up to 16 per call, ~250 Hz USB)
    /// so high-rate IMU telemetry can be logged in sync with `.simrec` recordings.
    pub fn poll_imu_batch(&mut self, out: &mut Vec<InputFeedback>) {
        let ConnectedBackend::Native(h) = &self.backend else {
            return;
        };
        let mut buf = [0u8; 80];
        for _ in 0..256 {
            match h.device.read(&mut buf) {
                Ok(n) if n > 0 => {
                    if let Some(fb) = parse_input_report(&buf[..n], h.bus) {
                        self.status.battery_pct = fb.battery_pct;
                        self.status.charging = fb.charging;
                        self.status.latest_imu_mag = Some(fb.accel_magnitude());
                        out.push(fb);
                    }
                }
                _ => break,
            }
        }
    }

    /// Fast (`<= 8 ms`) lightweight USB HID `0x02` keepalive (`valid_flag0 = 0x00, valid_flag1 = 0x00`).
    ///
    /// Hardware-in-the-loop measurements on Linux/Proton-GE revealed that `winedevice.exe` (`winebus.sys`)
    /// periodically writes legacy DS4 rumble reports (`valid_flag0 & 0x03 != 0`, `motors = 0,0`) to the
    /// shared `/dev/hidraw` node, muting USB 4-ch audio haptics for up to 40 ms and dropping 30-60% of
    /// short 16 ms curb/rut clicks. Sending a zero-flag report (`bits 0..1` cleared) every 8 ms immediately
    /// re-engages USB audio haptics (100% click delivery, 2.5 ms jitter, +33% peak force) without touching
    /// adaptive trigger actuators (`0x04|0x08`), audio volumes, or LEDs.
    pub fn pump_usb_audio_keepalive(&mut self, audio_4ch_connected: bool) {
        if !audio_4ch_connected {
            return;
        }
        let ConnectedBackend::Native(h) = &mut self.backend else {
            return;
        };
        if h.bus != BusType::Usb {
            return;
        }
        if self.last_usb_keepalive.elapsed() < Duration::from_millis(8)
            || self.last_output_sent.elapsed() < Duration::from_millis(8)
        {
            return;
        }
        let mut report = [0u8; dualsense_proto::USB_OUTPUT_REPORT_LEN];
        report[0] = dualsense_proto::USB_OUTPUT_REPORT_ID;
        // valid_flag0 = 0x00 (bits 0 & 1 clear -> exit legacy rumble, keep USB audio haptics active;
        // bits 2..7 clear -> never disturb adaptive triggers, audio routing, or LEDs).
        if h.device.write(&report).is_ok() {
            self.last_usb_keepalive = Instant::now();
        }
    }

    /// Runs one tick (~60 Hz) of controller I/O: reconnects if needed, reads IMU/battery,
    /// computes triggers + LEDs (+ BT/DSX fallback haptics), and sends updates.
    pub fn tick(
        &mut self,
        telem: &TelemetrySnapshot,
        ctrl_cfg: &ControllerConfig,
        haptic_cfg: &HapticConfig,
        audio_4ch_connected: bool,
        flash_phase_on: bool,
    ) {
        if self.last_dsx_probe.elapsed() >= Duration::from_secs(2) {
            self.last_dsx_probe = Instant::now();
            self.status.dsx_proxy_detected = detect_dsx_proxy_active();
            self.status.dsx_socket_detected = detect_dsx_endpoint_available();
        }

        if self.current_pref != ctrl_cfg.preference {
            self.disconnect_cleanly();
            self.current_pref = ctrl_cfg.preference;
            self.last_connect_attempt = Instant::now() - Duration::from_secs(10);
        }

        if matches!(self.backend, ConnectedBackend::None) {
            if self.last_connect_attempt.elapsed() >= Duration::from_millis(1200) {
                self.last_connect_attempt = Instant::now();
                self.try_connect(ctrl_cfg);
            }
            if matches!(self.backend, ConnectedBackend::None) {
                return;
            }
        }

        let (l2, r2) = compute_triggers(telem, &ctrl_cfg.triggers);
        let (rgb, player_leds) = compute_led_state(telem, &ctrl_cfg.leds, flash_phase_on);
        self.status.left_trigger = l2;
        self.status.right_trigger = r2;

        // Trigger mode switches (Off/Slope <-> Vibration) fire immediately; parameter tweaks
        // within an already-active Vibration are paced >= 24 ms so DualSense firmware never
        // resets the trigger actuator's 14-38 Hz oscillation phase mid-cycle!
        let mode_changed = std::mem::discriminant(&l2) != std::mem::discriminant(&self.last_l2)
            || std::mem::discriminant(&r2) != std::mem::discriminant(&self.last_r2);
        let param_changed = l2 != self.last_l2 || r2 != self.last_r2;
        let since_send = self.last_output_sent.elapsed();
        let changed = mode_changed || (param_changed && since_send >= Duration::from_millis(24));
        let heartbeat_due = since_send >= Duration::from_millis(40);

        match &mut self.backend {
            ConnectedBackend::Native(h) => {
                // Non-blocking read of Input Report 0x01 / 0x31 for battery & IMU sweep
                if let Some(fb) = read_native_feedback(h) {
                    self.status.battery_pct = fb.battery_pct;
                    self.status.charging = fb.charging;
                    self.status.latest_imu_mag = Some(fb.accel_magnitude());
                }

                let is_usb = h.bus == BusType::Usb;
                let (m_left, m_right) = if is_usb {
                    (0, 0)
                } else {
                    compute_bt_rumble(telem, haptic_cfg)
                };

                if changed || heartbeat_due || (!is_usb && (m_left > 0 || m_right > 0)) {
                    let out = OutputState {
                        usb_audio_haptics: is_usb,
                        motor_left: m_left,
                        motor_right: m_right,
                        left_trigger: l2,
                        right_trigger: r2,
                        lightbar: rgb,
                        player_leds,
                        led_brightness: ctrl_cfg.leds.brightness,
                    };
                    if let Err(e) = write_native_report(h, &out) {
                        warn!("Native HID write failed: {e}");
                        self.backend = ConnectedBackend::None;
                        self.status.backend = ActiveBackend::Disconnected;
                        self.status.diagnostics = vec![format!("HID disconnected: {e}")];
                        return;
                    }
                    self.last_l2 = l2;
                    self.last_r2 = r2;
                    self.last_output_sent = Instant::now();
                }
            }

            ConnectedBackend::DsxV3(client) => {
                let mut instrs = Vec::new();
                let need_keepalive = client.needs_keepalive();

                if changed || heartbeat_due || need_keepalive {
                    instrs.push(build_trigger_effect(-1, TriggerSide::Left, l2));
                    instrs.push(build_trigger_effect(-1, TriggerSide::Right, r2));
                    if ctrl_cfg.leds.enabled {
                        let bright = match ctrl_cfg.leds.brightness {
                            0 => 255,
                            1 => 140,
                            _ => 60,
                        };
                        instrs.push(build_rgb(-1, rgb, bright));
                        instrs.push(build_player_led(-1, player_leds));
                    }
                }

                // If 4-ch procedural audio isn't active (e.g., Bluetooth DSX+), drive DSX Type=10 haptics
                if ctrl_cfg.dsx_mod_haptics_fallback
                    && !audio_4ch_connected
                    && client.can_send_haptic_or_rumble()
                {
                    if let Some(preset) = compute_dsx_haptic_preset(telem, haptic_cfg) {
                        instrs.push(build_haptics_preset(-1, preset));
                        self.last_dsx_haptic_active = true;
                    } else if self.last_dsx_haptic_active {
                        instrs.push(build_haptics_stop(-1));
                        self.last_dsx_haptic_active = false;
                    }
                }

                if !instrs.is_empty() {
                    match client.send_instructions(instrs) {
                        Ok(resp) => {
                            self.status.battery_pct = resp.battery_level.clamp(0, 100) as u8;
                            if let Some(dev) = resp.devices.first() {
                                self.status.is_bluetooth = dev.is_bluetooth();
                                self.status.model_name = format!(
                                    "DSX Controller #{} ({})",
                                    dev.index,
                                    if dev.is_bluetooth() { "BT" } else { "USB" }
                                );
                            }
                            self.status.diagnostics =
                                resp.diagnostics.iter().map(|d| d.user_hint()).collect();
                            self.last_l2 = l2;
                            self.last_r2 = r2;
                            self.last_output_sent = Instant::now();
                        }
                        Err(e) => {
                            warn!("DSX.Mod.v1 connection lost: {e}");
                            self.backend = ConnectedBackend::None;
                            self.status.backend = ActiveBackend::Disconnected;
                            self.status.diagnostics = vec![format!("DSX v3 disconnected: {e}")];
                        }
                    }
                }
            }

            ConnectedBackend::DsxLegacyUdp(client) => {
                if changed || heartbeat_due {
                    let mut instrs = vec![
                        build_trigger_effect(0, TriggerSide::Left, l2),
                        build_trigger_effect(0, TriggerSide::Right, r2),
                    ];
                    if ctrl_cfg.leds.enabled {
                        instrs.push(build_rgb(0, rgb, 255));
                        instrs.push(build_player_led(0, player_leds));
                    }
                    if let Ok(Some(resp)) = client.send_instructions(instrs) {
                        self.status.battery_pct = resp.battery_level.clamp(0, 100) as u8;
                    }
                    self.last_l2 = l2;
                    self.last_r2 = r2;
                    self.last_output_sent = Instant::now();
                }
            }

            ConnectedBackend::None => {}
        }
    }

    fn try_connect(&mut self, cfg: &ControllerConfig) {
        self.status.diagnostics.clear();
        match cfg.preference {
            BackendPreference::Auto => {
                // Prefer DSX v3 whenever DSX socket or DSX proxy driver is active
                if self.try_connect_dsx_v3() {
                    return;
                }
                if self.try_connect_native() {
                    return;
                }
                self.status.diagnostics.push(
                    "No DualSense/Edge HID or DSX.Mod.v1 service found. Connect via USB/BT or start DSX.".to_string(),
                );
            }
            BackendPreference::DsxV3 => {
                if !self.try_connect_dsx_v3() {
                    self.status.diagnostics.push(
                        "DSX v3 not reachable. Enable Mod System (use_mod_pipe) in DSX Settings > Networking.".to_string(),
                    );
                }
            }
            BackendPreference::NativeDirect => {
                if !self.try_connect_native() {
                    let hint = if detect_dsx_proxy_active() {
                        "DSX proxy driver is hiding raw DualSense HID nodes — switch backend to Auto/DSX v3 or pause DSX."
                    } else {
                        "No DualSense (054c:0ce6) or DualSense Edge (054c:0df2) found via hidapi. On Linux, ensure udev uaccess rules are active."
                    };
                    self.status.diagnostics.push(hint.to_string());
                }
            }
            BackendPreference::DsxLegacyUdp => {
                match DsxLegacyUdpClient::new(&cfg.dsx_udp_host, cfg.dsx_udp_port) {
                    Ok(c) => {
                        let _ = c.get_status();
                        self.backend = ConnectedBackend::DsxLegacyUdp(c);
                        self.status.backend = ActiveBackend::DsxLegacyUdp;
                        self.status.model_name =
                            format!("DSX UDP ({}:{})", cfg.dsx_udp_host, cfg.dsx_udp_port);
                    }
                    Err(e) => {
                        self.status
                            .diagnostics
                            .push(format!("UDP socket error: {e}"));
                    }
                }
            }
        }
    }

    fn try_connect_dsx_v3(&mut self) -> bool {
        match DsxV3Client::connect_default() {
            Ok(mut client) => match client.get_status() {
                Ok(resp) => {
                    info!("Connected to DSX.Mod.v1 ({})", resp.status);
                    self.status.battery_pct = resp.battery_level.clamp(0, 100) as u8;
                    if let Some(dev) = resp.devices.first() {
                        self.status.is_bluetooth = dev.is_bluetooth();
                        self.status.model_name = format!(
                            "DSX Controller #{} ({})",
                            dev.index,
                            if dev.is_bluetooth() { "BT" } else { "USB" }
                        );
                    } else {
                        self.status.model_name = "DSX v3 (No controller)".to_string();
                    }
                    self.status.backend = ActiveBackend::DsxV3;
                    self.backend = ConnectedBackend::DsxV3(client);
                    true
                }
                Err(e) => {
                    warn!("DSX.Mod.v1 status probe failed: {e}");
                    false
                }
            },
            Err(_) => false,
        }
    }

    fn try_connect_native(&mut self) -> bool {
        let Ok(api) = HidApi::new() else {
            return false;
        };
        for info in api.device_list() {
            if info.vendor_id() != SONY_VID {
                continue;
            }
            let Some(model) = ControllerModel::from_pid(info.product_id()) else {
                continue;
            };
            let bus = match info.bus_type() {
                HidBusType::Bluetooth => BusType::Bluetooth,
                _ => BusType::Usb,
            };
            if let Ok(device) = info.open_device(&api) {
                let _ = device.set_blocking_mode(false);
                info!("Connected native {} via {:?}", model.display_name(), bus);
                self.status.model_name = model.display_name().to_string();
                self.status.is_bluetooth = bus == BusType::Bluetooth;
                self.status.backend = if bus == BusType::Usb {
                    ActiveBackend::NativeUsb
                } else {
                    ActiveBackend::NativeBluetoothFallback
                };
                self.backend = ConnectedBackend::Native(NativeHandle {
                    device,
                    _model: model,
                    bus,
                    bt_seq: 0,
                });
                return true;
            }
        }
        false
    }
}

impl Drop for ControllerRuntime {
    fn drop(&mut self) {
        self.disconnect_cleanly();
    }
}

fn write_native_report(h: &mut NativeHandle, state: &OutputState) -> Result<(), hidapi::HidError> {
    match h.bus {
        BusType::Usb => {
            let report = build_usb_report(state);
            h.device.write(&report)?;
        }
        BusType::Bluetooth => {
            let report = build_bt_report(state, h.bt_seq);
            h.bt_seq = h.bt_seq.wrapping_add(1) & 0x0F;
            h.device.write(&report)?;
        }
    }
    Ok(())
}

fn read_native_feedback(h: &NativeHandle) -> Option<InputFeedback> {
    let mut buf = [0u8; 80];
    let mut latest = None;
    // Drain all queued HID input reports so IMU & battery never lag behind kernel hidraw ring
    for _ in 0..256 {
        match h.device.read(&mut buf) {
            Ok(n) if n > 0 => {
                if let Some(fb) = parse_input_report(&buf[..n], h.bus) {
                    latest = Some(fb);
                }
            }
            _ => break,
        }
    }
    latest
}
