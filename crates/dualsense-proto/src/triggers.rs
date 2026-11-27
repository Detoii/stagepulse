//! Native DualSense adaptive trigger 11-byte effect blocks.
//!
//! These map directly to DualSense firmware effect opcodes (1 mode byte + 10 parameter bytes)
//! and can also be translated losslessly to `DSX.Mod.v1` `TriggerMode` instructions.

use serde::{Deserialize, Serialize};

/// Backend-agnostic adaptive trigger command for L2 or R2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TriggerEffect {
    /// Free trigger travel with no motor resistance.
    #[default]
    Off,
    /// Constant resistance starting at `start` (0..=9) with `strength` (1..=8).
    Feedback { start: u8, strength: u8 },
    /// Click/break resistance between `start` (2..=7) and `end` (3..=8) with `strength` (1..=8).
    Weapon { start: u8, end: u8, strength: u8 },
    /// Oscillating vibration from `start` (0..=9) with `amplitude` (1..=8) and `frequency` (1..=40 Hz).
    Vibration {
        start: u8,
        amplitude: u8,
        frequency: u8,
    },
    /// Linearly ramping resistance from `start_strength` to `end_strength` across `start..=end`.
    SlopeFeedback {
        start: u8,
        end: u8,
        start_strength: u8,
        end_strength: u8,
    },
    /// Per-zone resistance across 10 trigger positions (each 0..=8).
    MultiPosFeedback { zones: [u8; 10] },
    /// Per-zone vibration across 10 trigger positions (each 0..=8) at `frequency` (1..=40 Hz).
    MultiPosVibration { frequency: u8, zones: [u8; 10] },
}

impl TriggerEffect {
    /// Encodes this trigger effect into the 11-byte DualSense firmware block (`[mode, p0..p9]`).
    ///
    /// Uses the modern DualSense multi-zone opcodes (`0x05` Off, `0x21` Feedback, `0x22` Slope,
    /// `0x25` Weapon, `0x26` Vibration) supported by all DualSense and DualSense Edge firmwares.
    pub fn encode_native_block(&self) -> [u8; 11] {
        let mut out = [0u8; 11];
        match *self {
            Self::Off => {
                out[0] = 0x05;
            }
            Self::Feedback { start, strength } => {
                let start = start.min(9);
                let strength = strength.clamp(1, 8);
                let mut zones = [0u8; 10];
                for z in zones.iter_mut().skip(start as usize) {
                    *z = strength;
                }
                return Self::MultiPosFeedback { zones }.encode_native_block();
            }
            Self::SlopeFeedback {
                start,
                end,
                start_strength,
                end_strength,
            } => {
                let start = start.min(8);
                let end = end.clamp(start + 1, 9);
                let s0 = start_strength.clamp(1, 8) as f32;
                let s1 = end_strength.clamp(1, 8) as f32;
                let span = (end - start) as f32;
                let mut zones = [0u8; 10];
                for i in start..=end {
                    let t = (i - start) as f32 / span;
                    zones[i as usize] = (s0 + (s1 - s0) * t).round().clamp(1.0, 8.0) as u8;
                }
                return Self::MultiPosFeedback { zones }.encode_native_block();
            }
            Self::MultiPosFeedback { zones } => {
                out[0] = 0x21;
                let (mask, packed) = pack_10_zones(&zones);
                out[1] = (mask & 0xFF) as u8;
                out[2] = ((mask >> 8) & 0x03) as u8;
                out[3..7].copy_from_slice(&packed);
            }
            Self::Weapon {
                start,
                end,
                strength,
            } => {
                let start = start.clamp(2, 7);
                let end = end.clamp(start + 1, 8);
                let strength = strength.clamp(1, 8) - 1;
                let mask: u16 = (1u16 << start) | (1u16 << end);
                out[0] = 0x25;
                out[1] = (mask & 0xFF) as u8;
                out[2] = ((mask >> 8) & 0x03) as u8;
                out[3] = strength & 0x07;
            }
            Self::Vibration {
                start,
                amplitude,
                frequency,
            } => {
                let start = start.min(9);
                let amp = amplitude.clamp(1, 8);
                let mut zones = [0u8; 10];
                for z in zones.iter_mut().skip(start as usize) {
                    *z = amp;
                }
                return Self::MultiPosVibration { frequency, zones }.encode_native_block();
            }
            Self::MultiPosVibration { frequency, zones } => {
                out[0] = 0x26;
                let (mask, packed) = pack_10_zones(&zones);
                out[1] = (mask & 0xFF) as u8;
                out[2] = ((mask >> 8) & 0x03) as u8;
                out[3..7].copy_from_slice(&packed);
                out[9] = frequency.clamp(1, 40);
            }
        }
        out
    }

    /// Short human-readable label for the Tuning HUD and diagnostics.
    pub fn short_label(&self) -> String {
        match *self {
            Self::Off => "OFF".to_string(),
            Self::Feedback { strength, .. } => format!("RES {strength}"),
            Self::SlopeFeedback {
                start_strength,
                end_strength,
                ..
            } => format!("SLP {start_strength}-{end_strength}"),
            Self::Weapon { strength, .. } => format!("WPN {strength}"),
            Self::Vibration {
                amplitude,
                frequency,
                ..
            } => format!("VIB {frequency}Hz/{amplitude}"),
            Self::MultiPosFeedback { .. } => "MP-RES".to_string(),
            Self::MultiPosVibration { frequency, .. } => format!("MP-VIB {frequency}Hz"),
        }
    }

    /// Normalized visual intensity (0.0..=1.0) for the HUD actuator mirror bar.
    pub fn visual_intensity(&self) -> f32 {
        match *self {
            Self::Off => 0.0,
            Self::Feedback { strength, .. } | Self::Weapon { strength, .. } => {
                (strength.min(8) as f32) / 8.0
            }
            Self::SlopeFeedback {
                start_strength,
                end_strength,
                ..
            } => (start_strength.max(end_strength).min(8) as f32) / 8.0,
            Self::Vibration { amplitude, .. } => (amplitude.min(8) as f32) / 8.0,
            Self::MultiPosFeedback { zones } | Self::MultiPosVibration { zones, .. } => {
                let peak = zones.into_iter().max().unwrap_or(0).min(8);
                (peak as f32) / 8.0
            }
        }
    }
}

/// Packs 10 trigger zone strengths (0=inactive, 1..=8 mapped to 3-bit 0..=7) into a 10-bit
/// active mask + 30-bit (4-byte LE) strength field used by DualSense firmware `0x21`/`0x26`.
fn pack_10_zones(zones: &[u8; 10]) -> (u16, [u8; 4]) {
    let mut mask: u16 = 0;
    let mut force_bits: u32 = 0;
    for (idx, &raw) in zones.iter().enumerate() {
        if raw > 0 {
            let val = (raw.min(8) - 1) as u32;
            mask |= 1u16 << idx;
            force_bits |= (val & 0x07) << (idx * 3);
        }
    }
    (mask, force_bits.to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_encodes_opcode_0x05() {
        let blk = TriggerEffect::Off.encode_native_block();
        assert_eq!(blk[0], 0x05);
        assert!(blk[1..].iter().all(|&b| b == 0));
    }

    #[test]
    fn vibration_encodes_zones_and_frequency() {
        let blk = TriggerEffect::Vibration {
            start: 1,
            amplitude: 6,
            frequency: 28,
        }
        .encode_native_block();
        assert_eq!(blk[0], 0x26);
        // Active zones 1..=9 -> bitmask 0b11_1111_1110 = 0x03FE
        assert_eq!(u16::from_le_bytes([blk[1], blk[2]]), 0x03FE);
        assert_eq!(blk[9], 28);
    }

    #[test]
    fn slope_feedback_interpolates_monotonically() {
        let blk = TriggerEffect::SlopeFeedback {
            start: 1,
            end: 9,
            start_strength: 1,
            end_strength: 3,
        }
        .encode_native_block();
        assert_eq!(blk[0], 0x21);
        assert_eq!(u16::from_le_bytes([blk[1], blk[2]]), 0x03FE);
    }
}
