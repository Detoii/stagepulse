//! Unified Controller Output Runtime supporting:
//! - Auto-detection of DSX v3 (`DSX.Mod.v1`) vs. Native Direct (`hidapi`)
//! - Native USB (`0x02`, preserving `valid_flag0 = 0xFC`) + Native Bluetooth (`0x31` + rumble fallback)
//! - DSX v3 (`DSX.Mod.v1` Named Pipe / Unix Socket) + DSX `Type=10` BT Haptics fallback
//! - Legacy DSX v2 UDP (`:6969`)

use crate::trigger_policy::{LedConfig, TriggerConfig, compute_led_state, compute_triggers};
use dsx_bridge::{
    DsxLegacyUdpClient, DsxV3Client, Instruction, ServerResponse, TriggerSide,
    build_haptics_preset, build_haptics_stop, build_player_led, build_rgb, build_status,
    build_trigger_effect, candidate_dsx_udp_ports, detect_dsx_endpoint_available,
    detect_dsx_process_running, detect_dsx_proxy_active, detect_dsx_running,
};
use dualsense_proto::{
    BusType, ControllerModel, InputFeedback, OutputState, PlayerLeds, RgbColor, SONY_VID,
    TriggerEffect, build_bt_report, build_usb_report, parse_input_report,
};
use haptics_dsp::{HapticConfig, compute_bt_rumble, compute_dsx_haptic_preset};
use hidapi::{BusType as HidBusType, HidApi, HidDevice};
use serde::{Deserialize, Serialize};
use sim_telemetry::TelemetrySnapshot;
use std::time::{Duration, Instant};
use tracing::{info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BackendPreference {
    /// Auto-select DSX v3 (`DSX.Mod.v1`) if active, else DSX Legacy UDP (`:6969` / `DSX_UDP_PortNumber.txt`), else Native Direct HID.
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
    /// When using DSX (v3 pipe or Legacy UDP) without a 4-ch audio sink (e.g., BT), drive DSX `Type=10` Haptics presets.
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
    pub dsx_process_detected: bool,
    pub native_leds_yielded_to_dsx: bool,
    pub left_trigger: TriggerEffect,
    pub right_trigger: TriggerEffect,
    pub latest_imu_mag: Option<f32>,
    pub diagnostics: Vec<String>,
}

impl ControllerStatus {
    /// Returns `true` when any local DSX signal (mod pipe/socket, proxy, or process) is active.
    pub fn dsx_active(&self) -> bool {
        self.dsx_proxy_detected || self.dsx_socket_detected || self.dsx_process_detected
    }
}

struct NativeHandle {
    device: HidDevice,
    _model: ControllerModel,
    bus: BusType,
    bt_seq: u8,
}

/// Read-only HID handle used to capture battery/IMU input reports (`0x01`/`0x31`)
/// when an external backend (DSX v3 / Legacy UDP) owns controller output.
/// Never writes output reports so it cannot interfere with DSX.
struct ImuTap {
    device: HidDevice,
    bus: BusType,
}

enum ConnectedBackend {
    None,
    Native(NativeHandle),
    DsxV3(DsxV3Client),
    DsxLegacyUdp(DsxLegacyUdpClient),
}

const MAX_UDP_TIMEOUTS_BEFORE_DISCONNECT: u8 = 10;

pub struct ControllerRuntime {
    backend: ConnectedBackend,
    imu_tap: Option<ImuTap>,
    current_pref: BackendPreference,
    last_connect_attempt: Instant,
    last_output_sent: Instant,
    last_usb_keepalive: Instant,
    last_dsx_probe: Instant,
    last_l2: TriggerEffect,
    last_r2: TriggerEffect,
    last_dsx_haptic_active: bool,
    native_lightbar_owned: bool,
    native_player_leds_owned: bool,
    dsx_player_leds_owned: bool,
    dsx_udp_controller_index: i32,
    consecutive_udp_timeouts: u8,
    pub status: ControllerStatus,
}

impl Default for ControllerRuntime {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            backend: ConnectedBackend::None,
            imu_tap: None,
            current_pref: BackendPreference::Auto,
            last_connect_attempt: now - Duration::from_secs(10),
            last_output_sent: now - Duration::from_secs(10),
            last_usb_keepalive: now - Duration::from_secs(10),
            last_dsx_probe: now - Duration::from_secs(10),
            last_l2: TriggerEffect::Off,
            last_r2: TriggerEffect::Off,
            last_dsx_haptic_active: false,
            native_lightbar_owned: false,
            native_player_leds_owned: false,
            dsx_player_leds_owned: false,
            dsx_udp_controller_index: 0,
            consecutive_udp_timeouts: 0,
            status: ControllerStatus::default(),
        }
    }
}

impl ControllerRuntime {
    /// Sends raw `DSX.Mod.v1` instructions over the active `DsxV3` connection (used by HIL verification).
    pub fn send_dsx_instructions(
        &mut self,
        instrs: Vec<dsx_bridge::Instruction>,
    ) -> Option<Result<dsx_bridge::ServerResponse, dsx_bridge::DsxError>> {
        let ConnectedBackend::DsxV3(client) = &mut self.backend else {
            return None;
        };
        Some(client.send_instructions(instrs))
    }

    pub fn disconnect_cleanly(&mut self) {
        match &mut self.backend {
            ConnectedBackend::Native(h) => {
                let dsx_active = self.status.dsx_active() || detect_dsx_running();
                let reset = OutputState {
                    usb_audio_haptics: h.bus == BusType::Usb,
                    lightbar: (self.native_lightbar_owned && !dsx_active)
                        .then_some(RgbColor::new(0, 40, 180)),
                    player_leds: (self.native_player_leds_owned && !dsx_active)
                        .then_some(PlayerLeds::Off),
                    ..Default::default()
                };
                let _ = write_native_report(h, &reset);
            }
            ConnectedBackend::DsxV3(c) => {
                if self.last_dsx_haptic_active {
                    let _ = c.send_instructions(vec![build_haptics_stop(-1)]);
                }
                let _ = c.reset_to_user_settings(-1);
            }
            ConnectedBackend::DsxLegacyUdp(c) => {
                if self.last_dsx_haptic_active {
                    let _ = c
                        .send_instructions(vec![build_haptics_stop(self.dsx_udp_controller_index)]);
                }
                let _ = c.reset_to_user_settings(self.dsx_udp_controller_index);
            }
            ConnectedBackend::None => {}
        }
        self.backend = ConnectedBackend::None;
        self.imu_tap = None;
        self.status.backend = ActiveBackend::Disconnected;
        self.status.is_bluetooth = false;
        self.status.native_leds_yielded_to_dsx = false;
        self.last_dsx_haptic_active = false;
        self.native_lightbar_owned = false;
        self.native_player_leds_owned = false;
        self.dsx_player_leds_owned = false;
        self.dsx_udp_controller_index = 0;
        self.consecutive_udp_timeouts = 0;
    }

    /// Non-blocking drain of all queued HID Input Reports (`0x01`/`0x31`) so high-rate IMU
    /// telemetry can be logged in sync with `.simrec` recordings (works in Native mode and in
    /// DSX modes when a DualSense HID node is readable via USB passthrough or virtual `uhid`).
    pub fn poll_imu_batch(&mut self, out: &mut Vec<InputFeedback>) {
        let (device, bus) = match &self.backend {
            ConnectedBackend::Native(h) => (&h.device, h.bus),
            ConnectedBackend::DsxV3(_) | ConnectedBackend::DsxLegacyUdp(_) => {
                let Some(tap) = &self.imu_tap else {
                    return;
                };
                (&tap.device, tap.bus)
            }
            ConnectedBackend::None => return,
        };
        let is_native = matches!(self.backend, ConnectedBackend::Native(_));
        drain_hid_reports(device, bus, |fb| {
            if is_native || self.status.battery_pct == 0 {
                self.status.battery_pct = fb.battery_pct;
            }
            self.status.charging = fb.charging;
            self.status.latest_imu_mag = Some(fb.accel_magnitude());
            out.push(fb);
        });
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
            self.refresh_dsx_detection();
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
                if let Some(fb) = read_latest_feedback(&h.device, h.bus) {
                    self.status.battery_pct = fb.battery_pct;
                    self.status.charging = fb.charging;
                    self.status.latest_imu_mag = Some(fb.accel_magnitude());
                }

                let dsx_active = self.status.dsx_active();
                let (native_lightbar, native_player_leds, yielded_to_dsx) = resolve_native_leds(
                    &ctrl_cfg.leds,
                    dsx_active,
                    rgb,
                    player_leds,
                    &mut self.native_lightbar_owned,
                    &mut self.native_player_leds_owned,
                );
                self.status.native_leds_yielded_to_dsx = yielded_to_dsx;
                update_native_dsx_diagnostics(
                    &mut self.status.diagnostics,
                    dsx_active,
                    yielded_to_dsx,
                );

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
                        lightbar: native_lightbar,
                        player_leds: native_player_leds,
                        led_brightness: ctrl_cfg.leds.brightness,
                    };
                    if let Err(e) = write_native_report(h, &out) {
                        warn!("Native HID write failed: {e}");
                        self.mark_disconnected(vec![format!("HID disconnected: {e}")]);
                        return;
                    }
                    self.last_l2 = l2;
                    self.last_r2 = r2;
                    self.last_output_sent = Instant::now();
                }
            }

            ConnectedBackend::DsxV3(client) => {
                if let Some(tap) = &self.imu_tap
                    && let Some(fb) = read_latest_feedback(&tap.device, tap.bus)
                {
                    if self.status.battery_pct == 0 {
                        self.status.battery_pct = fb.battery_pct;
                    }
                    self.status.charging = fb.charging;
                    self.status.latest_imu_mag = Some(fb.accel_magnitude());
                }

                let need_keepalive = client.needs_keepalive();
                let send_triggers_leds = changed || heartbeat_due || need_keepalive;
                let can_send_haptic = client.can_send_haptic_or_rumble();
                let instrs = build_dsx_instructions(
                    &mut self.last_dsx_haptic_active,
                    &mut self.dsx_player_leds_owned,
                    -1,
                    send_triggers_leds,
                    need_keepalive,
                    l2,
                    r2,
                    rgb,
                    player_leds,
                    telem,
                    ctrl_cfg,
                    haptic_cfg,
                    audio_4ch_connected,
                    can_send_haptic,
                );

                if !instrs.is_empty() {
                    match client.send_instructions(instrs) {
                        Ok(resp) => {
                            self.apply_dsx_response(&resp, "DSX", "DSX v3", false);
                            if send_triggers_leds {
                                self.last_l2 = l2;
                                self.last_r2 = r2;
                                self.last_output_sent = Instant::now();
                            }
                        }
                        Err(e) => {
                            warn!("DSX.Mod.v1 connection lost: {e}");
                            self.mark_disconnected(vec![format!("DSX v3 disconnected: {e}")]);
                        }
                    }
                }
            }

            ConnectedBackend::DsxLegacyUdp(client) => {
                if let Some(tap) = &self.imu_tap
                    && let Some(fb) = read_latest_feedback(&tap.device, tap.bus)
                {
                    if self.status.battery_pct == 0 {
                        self.status.battery_pct = fb.battery_pct;
                    }
                    self.status.charging = fb.charging;
                    self.status.latest_imu_mag = Some(fb.accel_magnitude());
                }

                let need_keepalive = client.needs_keepalive();
                let send_triggers_leds = changed || heartbeat_due || need_keepalive;
                let can_send_haptic = client.can_send_haptic_or_rumble();
                let ctrl_idx = self.dsx_udp_controller_index;
                let instrs = build_dsx_instructions(
                    &mut self.last_dsx_haptic_active,
                    &mut self.dsx_player_leds_owned,
                    ctrl_idx,
                    send_triggers_leds,
                    need_keepalive,
                    l2,
                    r2,
                    rgb,
                    player_leds,
                    telem,
                    ctrl_cfg,
                    haptic_cfg,
                    audio_4ch_connected,
                    can_send_haptic,
                );

                if !instrs.is_empty() {
                    let target = client.target().to_string();
                    match client.send_instructions(instrs) {
                        Ok(Some(resp)) => {
                            self.consecutive_udp_timeouts = 0;
                            if let Some(idx) = self.apply_dsx_response(
                                &resp,
                                "DSX UDP",
                                &format!("DSX UDP ({target})"),
                                false,
                            ) {
                                self.dsx_udp_controller_index = idx;
                            }
                            if send_triggers_leds {
                                self.last_l2 = l2;
                                self.last_r2 = r2;
                                self.last_output_sent = Instant::now();
                            }
                        }
                        Ok(None) => {
                            self.consecutive_udp_timeouts =
                                self.consecutive_udp_timeouts.saturating_add(1);
                            if self.consecutive_udp_timeouts >= MAX_UDP_TIMEOUTS_BEFORE_DISCONNECT {
                                warn!(
                                    "DSX Legacy UDP ({target}) timed out {} consecutive times; disconnecting",
                                    self.consecutive_udp_timeouts
                                );
                                self.mark_disconnected(vec![format!(
                                    "DSX UDP disconnected: no response from {target}"
                                )]);
                            } else if send_triggers_leds {
                                self.last_l2 = l2;
                                self.last_r2 = r2;
                                self.last_output_sent = Instant::now();
                            }
                        }
                        Err(e) => {
                            warn!("DSX Legacy UDP ({target}) connection lost: {e}");
                            self.mark_disconnected(vec![format!("DSX UDP disconnected: {e}")]);
                        }
                    }
                }
            }

            ConnectedBackend::None => {}
        }
    }

    fn apply_dsx_response(
        &mut self,
        resp: &ServerResponse,
        backend_tag: &str,
        fallback_connected_label: &str,
        is_initial_connect: bool,
    ) -> Option<i32> {
        let dev_battery = resp
            .devices
            .first()
            .map(|d| d.battery_level)
            .filter(|&b| b > 0);
        if let Some(b) = dev_battery {
            self.status.battery_pct = b.clamp(0, 100) as u8;
        } else if resp.is_controller_connected || resp.battery_level > 0 || is_initial_connect {
            self.status.battery_pct = resp.battery_level.clamp(0, 100) as u8;
        }

        let dev_index = if let Some(dev) = resp.devices.first() {
            self.status.is_bluetooth = dev.is_bluetooth();
            self.status.model_name = format!(
                "{backend_tag} Controller #{} ({})",
                dev.index,
                if dev.is_bluetooth() { "BT" } else { "USB" }
            );
            Some(dev.index)
        } else {
            if !resp.is_controller_connected {
                self.status.is_bluetooth = false;
                self.status.model_name = format!("{backend_tag} (No controller)");
            } else if is_initial_connect {
                self.status.is_bluetooth = false;
                self.status.model_name = fallback_connected_label.to_string();
            }
            None
        };

        self.status.diagnostics = resp.diagnostics.iter().map(|d| d.user_hint()).collect();
        dev_index
    }

    fn refresh_dsx_detection(&mut self) {
        self.last_dsx_probe = Instant::now();
        self.status.dsx_proxy_detected = detect_dsx_proxy_active();
        self.status.dsx_socket_detected = detect_dsx_endpoint_available();
        self.status.dsx_process_detected = detect_dsx_process_running();
    }

    fn mark_disconnected(&mut self, diagnostics: Vec<String>) {
        self.backend = ConnectedBackend::None;
        self.imu_tap = None;
        self.status.backend = ActiveBackend::Disconnected;
        self.status.is_bluetooth = false;
        self.status.native_leds_yielded_to_dsx = false;
        self.status.diagnostics = diagnostics;
        self.last_dsx_haptic_active = false;
        self.native_lightbar_owned = false;
        self.native_player_leds_owned = false;
        self.dsx_player_leds_owned = false;
        self.dsx_udp_controller_index = 0;
        self.consecutive_udp_timeouts = 0;
    }

    fn try_connect(&mut self, cfg: &ControllerConfig) {
        self.status.diagnostics.clear();
        match cfg.preference {
            BackendPreference::Auto => {
                // Prefer DSX v3 (`DSX.Mod.v1`) or DSX UDP (`:6969` / `DSX_UDP_PortNumber.txt`) when active
                if self.try_connect_dsx_v3() {
                    return;
                }
                if self.try_connect_dsx_legacy_udp(cfg).is_ok() {
                    return;
                }
                if self.try_connect_native() {
                    return;
                }
                self.status.diagnostics.push(
                    "No DualSense/Edge HID, DSX.Mod.v1, or DSX UDP service found. Connect via USB/BT or start DSX.".to_string(),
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
                if let Err(err) = self.try_connect_dsx_legacy_udp(cfg) {
                    self.status.diagnostics.push(format!(
                        "DSX Legacy UDP not reachable ({err}). Enable UDP Server in DSX Settings > Networking."
                    ));
                }
            }
        }
    }

    fn try_connect_dsx_v3(&mut self) -> bool {
        match DsxV3Client::connect_default() {
            Ok(mut client) => match client.get_status() {
                Ok(resp) => {
                    info!("Connected to DSX.Mod.v1 ({})", resp.status);
                    self.apply_dsx_response(&resp, "DSX", "DSX v3", true);
                    self.imu_tap = open_imu_tap();
                    if self.imu_tap.is_some() {
                        info!("Attached read-only HID IMU tap alongside DSX v3");
                    }
                    self.status.backend = ActiveBackend::DsxV3;
                    self.backend = ConnectedBackend::DsxV3(client);
                    self.last_dsx_haptic_active = false;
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

    fn try_connect_dsx_legacy_udp(&mut self, cfg: &ControllerConfig) -> Result<(), String> {
        let ports = candidate_dsx_udp_ports(cfg.dsx_udp_port);
        self.try_connect_dsx_legacy_udp_ports(&cfg.dsx_udp_host, &ports)
    }

    fn try_connect_dsx_legacy_udp_ports(
        &mut self,
        host: &str,
        ports: &[u16],
    ) -> Result<(), String> {
        let mut last_err = String::from("no candidate UDP ports");
        for &port in ports {
            match DsxLegacyUdpClient::connect_and_probe(host, port) {
                Ok((client, resp)) => {
                    info!("Connected to DSX Legacy UDP ({host}:{port})");
                    self.dsx_udp_controller_index = self
                        .apply_dsx_response(
                            &resp,
                            "DSX UDP",
                            &format!("DSX UDP ({host}:{port})"),
                            true,
                        )
                        .unwrap_or(0);
                    self.status.backend = ActiveBackend::DsxLegacyUdp;
                    self.backend = ConnectedBackend::DsxLegacyUdp(client);
                    self.imu_tap = open_imu_tap();
                    self.consecutive_udp_timeouts = 0;
                    self.last_dsx_haptic_active = false;
                    return Ok(());
                }
                Err(e) => {
                    last_err = format!("{host}:{port}: {e}");
                }
            }
        }
        Err(last_err)
    }

    fn try_connect_native(&mut self) -> bool {
        let Some((device, model, bus)) = open_dualsense_hid() else {
            return false;
        };
        self.refresh_dsx_detection();
        info!("Connected native {} via {:?}", model.display_name(), bus);
        self.imu_tap = None;
        self.native_lightbar_owned = false;
        self.native_player_leds_owned = false;
        self.status.native_leds_yielded_to_dsx = false;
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
        true
    }
}

impl Drop for ControllerRuntime {
    fn drop(&mut self) {
        self.disconnect_cleanly();
    }
}

/// Decides whether Native HID reports should write lightbar / player LEDs or omit their
/// `valid_flag1`/`valid_flag2` control bits so DSX (or controller defaults) stay undisturbed.
fn resolve_native_leds(
    cfg: &LedConfig,
    dsx_active: bool,
    rgb: RgbColor,
    player_leds: PlayerLeds,
    lightbar_owned: &mut bool,
    player_leds_owned: &mut bool,
) -> (Option<RgbColor>, Option<PlayerLeds>, bool) {
    if dsx_active && cfg.yield_when_dsx_active {
        *lightbar_owned = false;
        *player_leds_owned = false;
        return (None, None, true);
    }
    if !cfg.enabled {
        let lb = if *lightbar_owned {
            *lightbar_owned = false;
            Some(RgbColor::new(0, 0, 0))
        } else {
            None
        };
        let pl = if *player_leds_owned {
            *player_leds_owned = false;
            Some(PlayerLeds::Off)
        } else {
            None
        };
        return (lb, pl, false);
    }

    *lightbar_owned = true;
    let pl = if cfg.player_leds_rpm_bar {
        *player_leds_owned = true;
        Some(player_leds)
    } else if *player_leds_owned {
        *player_leds_owned = false;
        Some(PlayerLeds::Off)
    } else {
        None
    };
    (Some(rgb), pl, false)
}

fn update_native_dsx_diagnostics(
    diagnostics: &mut Vec<String>,
    dsx_active: bool,
    yielded_to_dsx: bool,
) {
    const YIELD_MSG: &str = "DSX is running alongside Native Direct — Native LED updates are paused to prevent flickering. Switch Backend to Auto / DSX v3 or close DSX for StagePulse shift lights.";
    const FIGHT_MSG: &str = "DSX is running alongside Native Direct with LED yielding disabled — both apps may write controller LEDs and cause flickering.";

    if !dsx_active {
        diagnostics.retain(|d| d != YIELD_MSG && d != FIGHT_MSG);
        return;
    }
    let msg = if yielded_to_dsx { YIELD_MSG } else { FIGHT_MSG };
    if diagnostics.len() == 1 && diagnostics[0] == msg {
        return;
    }
    diagnostics.retain(|d| d != YIELD_MSG && d != FIGHT_MSG);
    diagnostics.push(msg.to_string());
}

#[allow(clippy::too_many_arguments)]
fn build_dsx_instructions(
    last_dsx_haptic_active: &mut bool,
    dsx_player_leds_owned: &mut bool,
    ctrl_idx: i32,
    send_triggers_leds: bool,
    send_status: bool,
    l2: TriggerEffect,
    r2: TriggerEffect,
    rgb: RgbColor,
    player_leds: PlayerLeds,
    telem: &TelemetrySnapshot,
    ctrl_cfg: &ControllerConfig,
    haptic_cfg: &HapticConfig,
    audio_4ch_connected: bool,
    can_send_haptic: bool,
) -> Vec<Instruction> {
    let mut instrs = Vec::new();
    if send_status {
        instrs.push(build_status());
    }
    if send_triggers_leds {
        instrs.push(build_trigger_effect(ctrl_idx, TriggerSide::Left, l2));
        instrs.push(build_trigger_effect(ctrl_idx, TriggerSide::Right, r2));
        if ctrl_cfg.leds.enabled {
            let bright = match ctrl_cfg.leds.brightness {
                0 => 255,
                1 => 140,
                _ => 60,
            };
            instrs.push(build_rgb(ctrl_idx, rgb, bright));
            if ctrl_cfg.leds.player_leds_rpm_bar {
                instrs.push(build_player_led(ctrl_idx, player_leds));
                *dsx_player_leds_owned = true;
            } else if *dsx_player_leds_owned {
                instrs.push(build_player_led(ctrl_idx, PlayerLeds::Off));
                *dsx_player_leds_owned = false;
            }
        }
    }

    // If 4-ch procedural audio isn't active (e.g., Bluetooth DSX+), drive DSX Type=10 haptics
    if can_send_haptic {
        if ctrl_cfg.dsx_mod_haptics_fallback && !audio_4ch_connected {
            if let Some(preset) = compute_dsx_haptic_preset(telem, haptic_cfg) {
                instrs.push(build_haptics_preset(ctrl_idx, preset));
                *last_dsx_haptic_active = true;
            } else if *last_dsx_haptic_active {
                instrs.push(build_haptics_stop(ctrl_idx));
                *last_dsx_haptic_active = false;
            }
        } else if *last_dsx_haptic_active {
            instrs.push(build_haptics_stop(ctrl_idx));
            *last_dsx_haptic_active = false;
        }
    }
    instrs
}

fn open_dualsense_hid() -> Option<(HidDevice, ControllerModel, BusType)> {
    let api = HidApi::new().ok()?;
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
            return Some((device, model, bus));
        }
    }
    None
}

fn open_imu_tap() -> Option<ImuTap> {
    open_dualsense_hid().map(|(device, _model, bus)| ImuTap { device, bus })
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

/// Drains all queued HID input reports so IMU & battery never lag behind the kernel hidraw ring.
fn drain_hid_reports(device: &HidDevice, bus: BusType, mut on_fb: impl FnMut(InputFeedback)) {
    let mut buf = [0u8; 80];
    for _ in 0..256 {
        match device.read(&mut buf) {
            Ok(n) if n > 0 => {
                if let Some(fb) = parse_input_report(&buf[..n], bus) {
                    on_fb(fb);
                }
            }
            _ => break,
        }
    }
}

fn read_latest_feedback(device: &HidDevice, bus: BusType) -> Option<InputFeedback> {
    let mut latest = None;
    drain_hid_reports(device, bus, |fb| latest = Some(fb));
    latest
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsx_bridge::{InstructionType, Packet};
    use std::net::UdpSocket;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::thread;

    #[test]
    fn dsx_legacy_udp_does_not_falsely_connect_when_port_is_closed() {
        let closed_port = {
            let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
            sock.local_addr().unwrap().port()
        };

        let mut runtime = ControllerRuntime::default();
        let res = runtime.try_connect_dsx_legacy_udp_ports("127.0.0.1", &[closed_port]);
        assert!(res.is_err(), "closed UDP port must fail connect probe");
        assert_eq!(runtime.status.backend, ActiveBackend::Disconnected);
        assert!(matches!(runtime.backend, ConnectedBackend::None));
    }

    #[test]
    fn dsx_legacy_udp_reads_devices_diagnostics_drives_haptics_and_detects_disconnect() {
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        server
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let port = server.local_addr().unwrap().port();

        let stop_server = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop_server);
        let saw_haptics_preset = Arc::new(AtomicBool::new(false));
        let saw_haptics_preset_srv = Arc::clone(&saw_haptics_preset);
        let saw_haptics_stop = Arc::new(AtomicBool::new(false));
        let saw_haptics_stop_srv = Arc::clone(&saw_haptics_stop);

        let srv_handle = thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while !stop_flag.load(Ordering::Relaxed) {
                match server.recv_from(&mut buf) {
                    Ok((n, peer)) => {
                        let pkt = Packet::from_json_slice(&buf[..n]).unwrap();
                        for instr in &pkt.instructions {
                            if instr.instruction_type == InstructionType::Haptics as u8 {
                                if instr.parameters.get(1).and_then(|v| v.as_u64()) == Some(1) {
                                    assert_eq!(
                                        instr.parameters.first().and_then(|v| v.as_i64()),
                                        Some(1),
                                        "Type=10 Haptics must target Devices[0].Index"
                                    );
                                    saw_haptics_preset_srv.store(true, Ordering::SeqCst);
                                } else if instr.parameters.get(1).and_then(|v| v.as_u64())
                                    == Some(0)
                                {
                                    saw_haptics_stop_srv.store(true, Ordering::SeqCst);
                                }
                            }
                        }
                        let reply = br#"{
                          "Status": "DSX Received Instructions",
                          "isControllerConnected": true,
                          "BatteryLevel": 40,
                          "Devices": [{
                            "Index": 1,
                            "DeviceType": "DualSenseEdge",
                            "ConnectionType": "Bluetooth",
                            "BatteryLevel": 82,
                            "IsSupportAT": true,
                            "IsSupportLightBar": true,
                            "IsSupportHaptics": true
                          }],
                          "Diagnostics": [{
                            "Instruction": 10,
                            "Code": "NotActivated",
                            "Message": "BT Haptics requires DSX+"
                          }]
                        }"#;
                        let _ = server.send_to(reply, peer);
                    }
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.kind() == std::io::ErrorKind::TimedOut => {}
                    Err(_) => break,
                }
            }
            drop(server);
        });

        let mut runtime = ControllerRuntime::default();
        let cfg = ControllerConfig {
            preference: BackendPreference::DsxLegacyUdp,
            dsx_udp_host: "127.0.0.1".to_string(),
            dsx_udp_port: port,
            dsx_mod_haptics_fallback: true,
            ..Default::default()
        };
        let haptic_cfg = HapticConfig::default();

        // 1. Connect and verify Devices[] + Diagnostics[] are parsed.
        runtime
            .try_connect_dsx_legacy_udp_ports(&cfg.dsx_udp_host, &[port])
            .expect("mock DSX UDP server should connect");
        assert_eq!(runtime.status.backend, ActiveBackend::DsxLegacyUdp);
        assert!(runtime.status.is_bluetooth);
        assert_eq!(runtime.status.battery_pct, 82);
        assert!(runtime.status.model_name.contains("#1 (BT)"));
        assert_eq!(runtime.status.diagnostics.len(), 1);
        assert!(runtime.status.diagnostics[0].contains("DSX+"));

        // 2. Tick with active wheel slip and NO 4-ch USB audio -> drives Type=10 Haptics preset.
        let telem = TelemetrySnapshot {
            active: true,
            paused: false,
            ground_speed_kmh: 95.0,
            slip_pct: [0.0, 0.0, 45.0, 40.0],
            ..Default::default()
        };
        runtime.tick(&telem, &cfg, &haptic_cfg, false, true);
        assert!(
            saw_haptics_preset.load(Ordering::SeqCst),
            "DsxLegacyUdp must emit Type=10 Haptics preset when 4-ch USB audio is unavailable"
        );

        // 3. When 4-ch USB audio becomes available after rate-limit window, sends Type=10 Stop.
        thread::sleep(Duration::from_millis(25));
        runtime.tick(&telem, &cfg, &haptic_cfg, true, false);
        assert!(
            saw_haptics_stop.load(Ordering::SeqCst),
            "DsxLegacyUdp must stop Type=10 Haptics once 4-ch audio connects"
        );

        // 4. Close the mock UDP server; subsequent tick must detect connection loss.
        stop_server.store(true, Ordering::SeqCst);
        srv_handle.join().unwrap();

        let mut disconnected = false;
        for _ in 0..=MAX_UDP_TIMEOUTS_BEFORE_DISCONNECT {
            thread::sleep(Duration::from_millis(45));
            runtime.tick(&telem, &cfg, &haptic_cfg, false, false);
            if runtime.status.backend == ActiveBackend::Disconnected {
                disconnected = true;
                break;
            }
        }
        assert!(
            disconnected,
            "DsxLegacyUdp must transition to Disconnected when UDP server stops"
        );
        assert!(!runtime.status.diagnostics.is_empty());
    }

    #[test]
    fn auto_preference_probes_dsx_udp_when_dsx_v3_pipe_absent() {
        if detect_dsx_endpoint_available() {
            // Developer machine has live DSX.Mod.v1 running, which Auto intentionally prefers first.
            return;
        }
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        server
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let port = server.local_addr().unwrap().port();
        let stop_server = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop_server);
        let srv_handle = thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while !stop_flag.load(Ordering::Relaxed) {
                if let Ok((_n, peer)) = server.recv_from(&mut buf) {
                    let reply = br#"{
                      "Status": "DSX Received Instructions",
                      "isControllerConnected": true,
                      "BatteryLevel": 90,
                      "Devices": [{
                        "Index": 0,
                        "DeviceType": "DualSense",
                        "ConnectionType": "USB",
                        "BatteryLevel": 90,
                        "IsSupportAT": true,
                        "IsSupportHaptics": true
                      }],
                      "Diagnostics": []
                    }"#;
                    let _ = server.send_to(reply, peer);
                }
            }
        });

        let mut runtime = ControllerRuntime::default();
        let cfg = ControllerConfig {
            preference: BackendPreference::Auto,
            dsx_udp_host: "127.0.0.1".to_string(),
            dsx_udp_port: port,
            ..Default::default()
        };
        runtime.tick(
            &TelemetrySnapshot::default(),
            &cfg,
            &HapticConfig::default(),
            false,
            false,
        );
        assert_eq!(runtime.status.backend, ActiveBackend::DsxLegacyUdp);
        assert_eq!(runtime.status.battery_pct, 90);
        assert!(!runtime.status.is_bluetooth);
        stop_server.store(true, Ordering::SeqCst);
        srv_handle.join().unwrap();
    }

    #[test]
    fn native_leds_yield_to_dsx_and_omit_flags_when_disabled() {
        let rgb = RgbColor::new(0, 210, 90);
        let p_leds = PlayerLeds::Three;
        let mut lb_owned = false;
        let mut pl_owned = false;

        // 1. DSX absent + enabled -> takes ownership of lightbar and player LEDs
        let mut cfg = LedConfig::default();
        assert_eq!(
            resolve_native_leds(&cfg, false, rgb, p_leds, &mut lb_owned, &mut pl_owned),
            (Some(rgb), Some(p_leds), false)
        );
        assert!(lb_owned && pl_owned);

        // 2. DSX starts -> immediately yields without sending a blanking frame
        assert_eq!(
            resolve_native_leds(&cfg, true, rgb, p_leds, &mut lb_owned, &mut pl_owned),
            (None, None, true)
        );
        assert!(!lb_owned && !pl_owned);

        // 3. Opting out of DSX yield allows native LEDs again
        cfg.yield_when_dsx_active = false;
        assert_eq!(
            resolve_native_leds(&cfg, true, rgb, p_leds, &mut lb_owned, &mut pl_owned),
            (Some(rgb), Some(p_leds), false)
        );
        assert!(lb_owned && pl_owned);

        // 4. Disabling player_leds_rpm_bar clears once then omits PlayerLeds
        cfg.player_leds_rpm_bar = false;
        assert_eq!(
            resolve_native_leds(&cfg, false, rgb, p_leds, &mut lb_owned, &mut pl_owned),
            (Some(rgb), Some(PlayerLeds::Off), false)
        );
        assert!(!pl_owned);
        assert_eq!(
            resolve_native_leds(&cfg, false, rgb, p_leds, &mut lb_owned, &mut pl_owned),
            (Some(rgb), None, false)
        );

        // 5. Disabling LEDs clears owned lightbar once then omits all LEDs
        cfg.enabled = false;
        assert_eq!(
            resolve_native_leds(&cfg, false, rgb, p_leds, &mut lb_owned, &mut pl_owned),
            (Some(RgbColor::new(0, 0, 0)), None, false)
        );
        assert!(!lb_owned);
        assert_eq!(
            resolve_native_leds(&cfg, false, rgb, p_leds, &mut lb_owned, &mut pl_owned),
            (None, None, false)
        );
    }

    #[test]
    fn native_dsx_diagnostics_update_and_clear_cleanly() {
        let mut diags = Vec::new();
        update_native_dsx_diagnostics(&mut diags, true, true);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].contains("paused"));

        update_native_dsx_diagnostics(&mut diags, true, false);
        assert_eq!(diags.len(), 1);
        assert!(diags[0].contains("yielding disabled"));

        update_native_dsx_diagnostics(&mut diags, false, false);
        assert!(diags.is_empty());
    }
}
