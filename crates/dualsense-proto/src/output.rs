//! DualSense / DualSense Edge USB (`0x02`) and Bluetooth (`0x31`) HID output report builders.

use crate::triggers::TriggerEffect;
use serde::{Deserialize, Serialize};

pub const USB_OUTPUT_REPORT_ID: u8 = 0x02;
pub const USB_OUTPUT_REPORT_LEN: usize = 63;

pub const BT_OUTPUT_REPORT_ID: u8 = 0x31;
pub const BT_OUTPUT_REPORT_LEN: usize = 78;
const BT_CRC_SEED: u8 = 0xA2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RgbColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl RgbColor {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

/// Player LED pattern below the DualSense touchpad (5 LEDs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PlayerLeds {
    #[default]
    Off,
    One,
    Two,
    Three,
    Four,
    Five,
    Custom(u8),
}

impl PlayerLeds {
    pub fn bitmask(self) -> u8 {
        match self {
            Self::Off => 0x00,
            Self::One => 0x04,
            Self::Two => 0x0A,
            Self::Three => 0x15,
            Self::Four => 0x1B,
            Self::Five => 0x1F,
            Self::Custom(m) => m & 0x1F,
        }
    }
}

/// Complete DualSense output state translated into USB `0x02` or Bluetooth `0x31`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputState {
    /// When true, sets `valid_flag0 = 0xFC` (disables legacy rumble emulation so USB 4-ch
    /// audio haptics remain active). When false, sets `valid_flag0 = 0xFF` (enables legacy
    /// `motor_left` / `motor_right` rumble emulation, used for Native Bluetooth fallback).
    pub usb_audio_haptics: bool,
    pub motor_left: u8,
    pub motor_right: u8,
    pub left_trigger: TriggerEffect,
    pub right_trigger: TriggerEffect,
    /// When `None`, `LIGHTBAR_CONTROL_ENABLE` and `LIGHTBAR_SETUP_CONTROL_ENABLE` are left clear
    /// so external owners (e.g. DSX) or controller defaults are not overwritten.
    pub lightbar: Option<RgbColor>,
    /// When `None`, `PLAYER_INDICATOR_CONTROL_ENABLE` is left clear so touchpad player LEDs
    /// are not overwritten.
    pub player_leds: Option<PlayerLeds>,
    /// `0` = high, `1` = medium, `2` = low (applied only when `lightbar` or `player_leds` is `Some`).
    pub led_brightness: u8,
}

impl Default for OutputState {
    fn default() -> Self {
        Self {
            usb_audio_haptics: true,
            motor_left: 0,
            motor_right: 0,
            left_trigger: TriggerEffect::Off,
            right_trigger: TriggerEffect::Off,
            lightbar: Some(RgbColor::new(0, 40, 180)),
            player_leds: Some(PlayerLeds::Off),
            led_brightness: 0,
        }
    }
}

/// Writes the 47-byte `dualsense_output_report_common` payload matching `hid-playstation.c`.
fn write_common_payload(common: &mut [u8; 47], state: &OutputState) {
    // Byte 0: valid_flag0
    // Bits 0 & 1 cleared (0xFC) = disable legacy DS4 rumble emulation, preserve USB audio haptics.
    // Bits 0 & 1 set (0xFF) = enable legacy rumble emulation (Native Bluetooth fallback).
    common[0] = if state.usb_audio_haptics { 0xFC } else { 0xFF };

    // Byte 1: valid_flag1
    // Keep power_save_control (0x02) + audio/haptics flag (0x40), never clobber mic mute LED (0x01),
    // and only enable lightbar (0x04) / player LEDs (0x10) when explicitly provided.
    let mut valid_flag1 = 0x42u8;
    if state.lightbar.is_some() {
        valid_flag1 |= 0x04;
    }
    if state.player_leds.is_some() {
        valid_flag1 |= 0x10;
    }
    common[1] = valid_flag1;

    // Bytes 2..=3: legacy DS4 compatibility motors
    common[2] = if state.usb_audio_haptics {
        0
    } else {
        state.motor_right
    };
    common[3] = if state.usb_audio_haptics {
        0
    } else {
        state.motor_left
    };

    // Bytes 4..=7: audio volumes & routing (verified on DualSense Edge USB FW)
    common[4] = 124; // headphone_volume (0..=127)
    common[5] = 100; // speaker_volume
    common[6] = 80; // mic_volume
    common[7] = 0x31; // audio_control

    // Bytes 8..=9: mute_button_led, power_save_control
    common[8] = 0x00;
    common[9] = 0x00;

    // Bytes 10..=20 (USB 11..=21): Right adaptive trigger (R2)
    common[10..21].copy_from_slice(&state.right_trigger.encode_native_block());

    // Bytes 21..=31 (USB 22..=32): Left adaptive trigger (L2)
    common[21..32].copy_from_slice(&state.left_trigger.encode_native_block());

    // Bytes 32..=35: host_timestamp (0)
    // Byte 36 (USB 37): power_reduction (0x00 = full haptic & trigger power)
    common[36] = 0x00;

    // Byte 37: audio_control2
    common[37] = 0x00;

    // Byte 38: valid_flag2 (0x01 = led_brightness valid, 0x02 = lightbar_setup valid)
    let mut valid_flag2 = 0x00u8;
    if state.lightbar.is_some() || state.player_leds.is_some() {
        valid_flag2 |= 0x01;
        common[42] = state.led_brightness.min(2);
    }
    if let Some(rgb) = state.lightbar {
        valid_flag2 |= 0x02;
        // Byte 41: lightbar_setup (0x02 = light on without fade-out)
        common[41] = 0x02;
        // Bytes 44..=46: lightbar RGB
        common[44] = rgb.r;
        common[45] = rgb.g;
        common[46] = rgb.b;
    }
    if let Some(player_leds) = state.player_leds {
        // Byte 43: player_leds (bit 5 = instant update without fade)
        common[43] = player_leds.bitmask() | 0x20;
    }
    common[38] = valid_flag2;
}

/// Builds a 63-byte USB HID Output Report `0x02`.
pub fn build_usb_report(state: &OutputState) -> [u8; USB_OUTPUT_REPORT_LEN] {
    let mut buf = [0u8; USB_OUTPUT_REPORT_LEN];
    buf[0] = USB_OUTPUT_REPORT_ID;
    let mut common = [0u8; 47];
    write_common_payload(&mut common, state);
    buf[1..48].copy_from_slice(&common);
    buf
}

/// Builds a 78-byte Bluetooth HID Output Report `0x31` with trailing CRC-32 (`0xA2` seed).
pub fn build_bt_report(state: &OutputState, seq: u8) -> [u8; BT_OUTPUT_REPORT_LEN] {
    let mut buf = [0u8; BT_OUTPUT_REPORT_LEN];
    buf[0] = BT_OUTPUT_REPORT_ID;
    buf[1] = (seq & 0x0F) << 4;
    buf[2] = 0x10; // DS_OUTPUT_TAG

    let mut common = [0u8; 47];
    write_common_payload(&mut common, state);
    buf[3..50].copy_from_slice(&common);

    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&[BT_CRC_SEED]);
    hasher.update(&buf[0..74]);
    let crc = hasher.finalize();
    buf[74..78].copy_from_slice(&crc.to_le_bytes());
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usb_report_preserves_audio_haptics_and_exact_offsets() {
        let state = OutputState {
            usb_audio_haptics: true,
            motor_left: 200,
            motor_right: 200,
            left_trigger: TriggerEffect::Vibration {
                start: 1,
                amplitude: 5,
                frequency: 24,
            },
            right_trigger: TriggerEffect::Off,
            lightbar: Some(RgbColor::new(10, 200, 255)),
            player_leds: Some(PlayerLeds::Three),
            led_brightness: 0,
        };
        let r = build_usb_report(&state);
        assert_eq!(r[0], 0x02);
        assert_eq!(
            r[1], 0xFC,
            "valid_flag0 must clear bits 0..1 for USB audio haptics"
        );
        assert_eq!(
            r[2], 0x56,
            "lightbar (0x04) + player_leds (0x10) without mic mute (0x01)"
        );
        assert_eq!(
            r[3], 0,
            "legacy right motor suppressed in audio haptics mode"
        );
        assert_eq!(
            r[4], 0,
            "legacy left motor suppressed in audio haptics mode"
        );
        assert_eq!(r[5], 124);
        assert_eq!(r[6], 100);
        assert_eq!(r[7], 80);
        assert_eq!(r[8], 0x31);
        assert_eq!(r[11], 0x05, "R2 Off at byte 11");
        assert_eq!(r[22], 0x26, "L2 Vibration at byte 22");
        assert_eq!(r[31], 24, "L2 frequency at byte 31");
        assert_eq!(r[37], 0x00, "full power reduction byte");
        assert_eq!(
            r[39], 0x03,
            "valid_flag2 enables brightness + lightbar setup"
        );
        assert_eq!(r[44], 0x15 | 0x20, "player LEDs");
        assert_eq!([r[45], r[46], r[47]], [10, 200, 255]);
    }

    #[test]
    fn usb_report_omits_led_control_flags_when_yielded() {
        let state = OutputState {
            usb_audio_haptics: true,
            lightbar: None,
            player_leds: None,
            ..Default::default()
        };
        let r = build_usb_report(&state);
        assert_eq!(r[1], 0xFC);
        assert_eq!(
            r[2] & 0x1D,
            0,
            "mic mute (0x01), lightbar (0x04), release (0x08), and player_leds (0x10) must be clear"
        );
        assert_eq!(
            r[39], 0x00,
            "valid_flag2 must not alter LED brightness or lightbar setup"
        );

        let lightbar_only = OutputState {
            lightbar: Some(RgbColor::new(10, 20, 30)),
            player_leds: None,
            ..Default::default()
        };
        let r2 = build_usb_report(&lightbar_only);
        assert_eq!(r2[2] & 0x04, 0x04);
        assert_eq!(
            r2[2] & 0x10,
            0x00,
            "player_leds flag must stay clear when omitted"
        );
        assert_eq!(r2[39], 0x03);
    }

    #[test]
    fn bt_report_enables_legacy_rumble_and_valid_crc32() {
        let state = OutputState {
            usb_audio_haptics: false,
            motor_left: 180,
            motor_right: 90,
            ..Default::default()
        };
        let r = build_bt_report(&state, 3);
        assert_eq!(r[0], 0x31);
        assert_eq!(r[1], 0x30);
        assert_eq!(r[2], 0x10);
        assert_eq!(r[3], 0xFF);
        assert_eq!(r[5], 90); // motor_right
        assert_eq!(r[6], 180); // motor_left

        let mut h = crc32fast::Hasher::new();
        h.update(&[0xA2]);
        h.update(&r[0..74]);
        assert_eq!(&r[74..78], &h.finalize().to_le_bytes());
    }
}
