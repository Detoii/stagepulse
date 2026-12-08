//! Wire models and instruction builders for `DSX.Mod.v1` and Legacy UDP protocol 2.

use dualsense_proto::{PlayerLeds, RgbColor, TriggerEffect};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Packet {
    #[serde(rename = "ModId", skip_serializing_if = "Option::is_none")]
    pub mod_id: Option<String>,
    #[serde(rename = "AppId", skip_serializing_if = "Option::is_none")]
    pub app_id: Option<u32>,
    #[serde(rename = "Instructions")]
    pub instructions: Vec<Instruction>,
}

impl Packet {
    pub fn from_json_slice(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Instruction {
    #[serde(rename = "Type")]
    pub instruction_type: u8,
    #[serde(rename = "Parameters")]
    pub parameters: Vec<Value>,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstructionType {
    GetDsxStatus = 0,
    TriggerUpdate = 1,
    RgbUpdate = 2,
    PlayerLed = 3,
    TriggerThreshold = 4,
    MicLed = 5,
    PlayerLedNewRevision = 6,
    ResetToUserSettings = 7,
    ToMode = 8,
    Rumble = 9,
    Haptics = 10,
    Audio = 11,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerSide {
    Left = 1,
    Right = 2,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerMode {
    Off = 20,
    Feedback = 21,
    Weapon = 22,
    Vibration = 23,
    SlopeFeedback = 24,
    MultiplePositionFeedback = 25,
    MultiplePositionVibration = 26,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HapticsWaveform {
    Sine = 0,
    Square = 1,
    Triangle = 2,
    Sawtooth = 3,
    WhiteNoise = 4,
    PinkNoise = 5,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DsxHapticPreset {
    pub waveform: HapticsWaveform,
    pub frequency_hz: u16,
    pub intensity: u8,
    pub duration_ms: u16,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerLedMode {
    One = 0,
    Two = 1,
    Three = 2,
    Four = 3,
    Five = 4,
    AllOff = 5,
}

impl From<PlayerLeds> for PlayerLedMode {
    fn from(value: PlayerLeds) -> Self {
        match value {
            PlayerLeds::Off => Self::AllOff,
            PlayerLeds::One => Self::One,
            PlayerLeds::Two => Self::Two,
            PlayerLeds::Three => Self::Three,
            PlayerLeds::Four => Self::Four,
            PlayerLeds::Five => Self::Five,
            PlayerLeds::Custom(bits) => match bits.count_ones() {
                0 => Self::AllOff,
                1 => Self::One,
                2 => Self::Two,
                3 => Self::Three,
                4 => Self::Four,
                _ => Self::Five,
            },
        }
    }
}

/// Resilient string-or-integer deserializer.
/// DSX Windows docs emit names ("USB", "DualSense") while DSX Linux beta emits integers (`0`).
fn deserialize_string_or_int<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let val = Value::deserialize(deserializer)?;
    match val {
        Value::String(s) => Ok(s),
        Value::Number(n) => Ok(n.to_string()),
        Value::Null => Ok(String::new()),
        other => Ok(other.to_string()),
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ServerResponse {
    #[serde(rename = "Status", default)]
    pub status: String,
    #[serde(rename = "TimeReceived", default)]
    pub time_received: String,
    #[serde(
        rename = "isControllerConnected",
        alias = "IsControllerConnected",
        default
    )]
    pub is_controller_connected: bool,
    #[serde(rename = "BatteryLevel", default)]
    pub battery_level: i32,
    #[serde(rename = "Devices", default)]
    pub devices: Vec<DsxDevice>,
    #[serde(rename = "Diagnostics", default)]
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct DsxDevice {
    #[serde(rename = "Index", default)]
    pub index: i32,
    #[serde(rename = "MacAddress", default)]
    pub mac_address: String,
    #[serde(
        rename = "DeviceType",
        default,
        deserialize_with = "deserialize_string_or_int"
    )]
    pub device_type: String,
    #[serde(
        rename = "ConnectionType",
        default,
        deserialize_with = "deserialize_string_or_int"
    )]
    pub connection_type: String,
    #[serde(rename = "BatteryLevel", default)]
    pub battery_level: i32,
    #[serde(rename = "IsSupportAT", default)]
    pub is_support_at: bool,
    #[serde(rename = "IsSupportLightBar", default)]
    pub is_support_lightbar: bool,
    #[serde(rename = "IsSupportPlayerLED", default)]
    pub is_support_player_led: bool,
    #[serde(rename = "IsSupportRumble", default)]
    pub is_support_rumble: bool,
    #[serde(rename = "IsSupportHaptics", default)]
    pub is_support_haptics: bool,
    #[serde(rename = "IsSupportSpeaker", default)]
    pub is_support_speaker: bool,
}

impl DsxDevice {
    pub fn is_bluetooth(&self) -> bool {
        let lower = self.connection_type.to_ascii_lowercase();
        lower.contains("blue") || lower == "bt" || lower == "1"
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Diagnostic {
    #[serde(rename = "Instruction", default)]
    pub instruction: Option<i32>,
    #[serde(rename = "Code", default)]
    pub code: String,
    #[serde(rename = "Message", default)]
    pub message: String,
}

impl Diagnostic {
    /// Actionable user-facing explanation for the Diagnostics tab.
    pub fn user_hint(&self) -> String {
        match self.code.as_str() {
            "DisabledByUser" => format!(
                "Blocked by DSX privacy toggle ({}) — enable it under DSX > Settings > Networking > Mod system.",
                self.message
            ),
            "NotActivated" => format!(
                "DSX license/DSX+ required for this output ({}).",
                self.message
            ),
            "RateLimited" => {
                "Rate-limited by DSX (50 Hz cap on rumble/haptics); backing off.".to_string()
            }
            "NoController" => "No active controller selected/connected in DSX.".to_string(),
            _ => format!("[{}] {}", self.code, self.message),
        }
    }
}

pub fn build_status() -> Instruction {
    Instruction {
        instruction_type: InstructionType::GetDsxStatus as u8,
        parameters: vec![],
    }
}

pub fn build_reset(controller_index: i32) -> Instruction {
    Instruction {
        instruction_type: InstructionType::ResetToUserSettings as u8,
        parameters: vec![Value::from(controller_index)],
    }
}

pub fn build_rgb(controller_index: i32, color: RgbColor, brightness: u8) -> Instruction {
    Instruction {
        instruction_type: InstructionType::RgbUpdate as u8,
        parameters: vec![
            Value::from(controller_index),
            Value::from(color.r),
            Value::from(color.g),
            Value::from(color.b),
            Value::from(brightness),
        ],
    }
}

pub fn build_player_led(controller_index: i32, leds: PlayerLeds) -> Instruction {
    let mode: PlayerLedMode = leds.into();
    Instruction {
        instruction_type: InstructionType::PlayerLedNewRevision as u8,
        parameters: vec![Value::from(controller_index), Value::from(mode as u8)],
    }
}

pub fn build_rumble(
    controller_index: i32,
    large_motor: u8,
    small_motor: u8,
    duration_ms: u16,
) -> Instruction {
    let mut params = vec![
        Value::from(controller_index),
        Value::from(large_motor),
        Value::from(small_motor),
    ];
    if large_motor > 0 || small_motor > 0 {
        params.push(Value::from(duration_ms.clamp(1, 5000)));
    }
    Instruction {
        instruction_type: InstructionType::Rumble as u8,
        parameters: params,
    }
}

pub fn build_haptics_stop(controller_index: i32) -> Instruction {
    Instruction {
        instruction_type: InstructionType::Haptics as u8,
        parameters: vec![Value::from(controller_index), Value::from(0u8)],
    }
}

pub fn build_haptics_preset(controller_index: i32, preset: DsxHapticPreset) -> Instruction {
    Instruction {
        instruction_type: InstructionType::Haptics as u8,
        parameters: vec![
            Value::from(controller_index),
            Value::from(1u8),
            Value::from(preset.waveform as u8),
            Value::from(preset.frequency_hz.clamp(20, 500)),
            Value::from(preset.intensity),
            Value::from(preset.duration_ms.clamp(1, 5000)),
        ],
    }
}

/// Converts a backend-agnostic `TriggerEffect` into a DSX v3.1+ `TriggerUpdate` instruction.
pub fn build_trigger_effect(
    controller_index: i32,
    side: TriggerSide,
    effect: TriggerEffect,
) -> Instruction {
    let mut params = vec![Value::from(controller_index), Value::from(side as u8)];
    match effect {
        TriggerEffect::Off => {
            params.push(Value::from(TriggerMode::Off as u8));
        }
        TriggerEffect::Feedback { start, strength } => {
            params.push(Value::from(TriggerMode::Feedback as u8));
            params.push(Value::from(start.clamp(1, 9)));
            params.push(Value::from(strength.clamp(1, 8)));
        }
        TriggerEffect::Weapon {
            start,
            end,
            strength,
        } => {
            let s = start.clamp(2, 7);
            let e = end.clamp(s + 1, 8);
            params.push(Value::from(TriggerMode::Weapon as u8));
            params.push(Value::from(s));
            params.push(Value::from(e));
            params.push(Value::from(strength.clamp(1, 8)));
        }
        TriggerEffect::Vibration {
            start,
            amplitude,
            frequency,
        } => {
            params.push(Value::from(TriggerMode::Vibration as u8));
            params.push(Value::from(start.clamp(1, 9)));
            params.push(Value::from(amplitude.clamp(1, 8)));
            params.push(Value::from(frequency.clamp(1, 40)));
        }
        TriggerEffect::SlopeFeedback {
            start,
            end,
            start_strength,
            end_strength,
        } => {
            let s = start.clamp(1, 8);
            let e = end.clamp(s + 1, 9);
            params.push(Value::from(TriggerMode::SlopeFeedback as u8));
            params.push(Value::from(s));
            params.push(Value::from(e));
            params.push(Value::from(start_strength.clamp(1, 8)));
            params.push(Value::from(end_strength.clamp(1, 8)));
        }
        TriggerEffect::MultiPosFeedback { zones } => {
            params.push(Value::from(TriggerMode::MultiplePositionFeedback as u8));
            for z in zones {
                params.push(Value::from(z.min(8)));
            }
        }
        TriggerEffect::MultiPosVibration { frequency, zones } => {
            params.push(Value::from(TriggerMode::MultiplePositionVibration as u8));
            for z in zones {
                params.push(Value::from(z.min(8)));
            }
            params.push(Value::from(frequency.clamp(1, 40)));
        }
    }

    Instruction {
        instruction_type: InstructionType::TriggerUpdate as u8,
        parameters: params,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_linux_beta_integer_and_windows_string_device_fields() {
        let linux_json = r#"{
          "Status": "DSX Received Instructions",
          "TimeReceived": "2026-11-27T21:14:17.670Z",
          "isControllerConnected": true,
          "BatteryLevel": 100,
          "Devices": [{
            "Index": 0,
            "MacAddress": "44:46:48:CF:10:7D",
            "DeviceType": 0,
            "ConnectionType": 0,
            "BatteryLevel": 100,
            "IsSupportAT": true,
            "IsSupportLightBar": true,
            "IsSupportHaptics": true
          }],
          "Diagnostics": []
        }"#;
        let resp: ServerResponse = serde_json::from_str(linux_json).unwrap();
        assert!(resp.is_controller_connected);
        assert_eq!(resp.devices[0].device_type, "0");
        assert!(!resp.devices[0].is_bluetooth());

        let win_json = r#"{
          "Status": "OK",
          "isControllerConnected": true,
          "BatteryLevel": 85,
          "Devices": [{
            "Index": 0,
            "DeviceType": "DualSenseEdge",
            "ConnectionType": "Bluetooth",
            "BatteryLevel": 85,
            "IsSupportHaptics": true
          }],
          "Diagnostics": []
        }"#;
        let resp2: ServerResponse = serde_json::from_str(win_json).unwrap();
        assert_eq!(resp2.devices[0].device_type, "DualSenseEdge");
        assert!(resp2.devices[0].is_bluetooth());
    }

    #[test]
    fn trigger_effect_translates_to_v3_vibration() {
        let instr = build_trigger_effect(
            -1,
            TriggerSide::Left,
            TriggerEffect::Vibration {
                start: 1,
                amplitude: 6,
                frequency: 28,
            },
        );
        assert_eq!(instr.instruction_type, 1);
        assert_eq!(
            instr.parameters,
            vec![
                Value::from(-1),
                Value::from(1),
                Value::from(23),
                Value::from(1),
                Value::from(6),
                Value::from(28),
            ]
        );
    }

    #[test]
    fn multipos_vibration_puts_ten_zones_before_frequency() {
        let instr = build_trigger_effect(
            -1,
            TriggerSide::Left,
            TriggerEffect::MultiPosVibration {
                frequency: 28,
                zones: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
            },
        );
        assert_eq!(instr.instruction_type, 1);
        assert_eq!(
            instr.parameters,
            vec![
                Value::from(-1),
                Value::from(1),
                Value::from(26),
                Value::from(0),
                Value::from(1),
                Value::from(2),
                Value::from(3),
                Value::from(4),
                Value::from(5),
                Value::from(6),
                Value::from(7),
                Value::from(8),
                Value::from(8),
                Value::from(28),
            ]
        );
    }
}
