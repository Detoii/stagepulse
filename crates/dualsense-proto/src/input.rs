//! DualSense USB (`0x01`) and Bluetooth (`0x31`) HID input report parser
//! for battery status and onboard 3-axis IMU accelerometer (VCM Resonance Sweep).

use crate::BusType;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InputFeedback {
    pub gyro: [i16; 3],
    pub accel: [i16; 3],
    pub battery_pct: u8,
    pub charging: bool,
    pub l2_analog: u8,
    pub r2_analog: u8,
}

impl InputFeedback {
    /// Vector magnitude of the raw 3-axis accelerometer reading (useful for VCM sweep RMS/std).
    pub fn accel_magnitude(&self) -> f32 {
        let x = self.accel[0] as f32;
        let y = self.accel[1] as f32;
        let z = self.accel[2] as f32;
        (x * x + y * y + z * z).sqrt()
    }
}

/// Parses USB Input Report `0x01` (64 B) or Bluetooth Extended Input Report `0x31` (78 B).
///
/// Layout matches `struct dualsense_input_report` in Linux `hid-playstation.c`:
/// - `common[4]` = L2 (`z`), `common[5]` = R2 (`rz`)
/// - `common[15..21]` = `gyro[3]` (`__le16`)
/// - `common[21..27]` = `accel[3]` (`__le16`)
/// - `common[52]` = battery status (`low nibble = 0..=10`, `high nibble = charging state`)
pub fn parse_input_report(buf: &[u8], bus: BusType) -> Option<InputFeedback> {
    let offset = match (bus, buf.first().copied()?) {
        (BusType::Usb, 0x01) if buf.len() >= 64 => 1,
        (BusType::Bluetooth, 0x31) if buf.len() >= 78 => 2,
        _ => return None,
    };

    let c = &buf[offset..];
    if c.len() < 55 {
        return None;
    }

    let l2_analog = c[4];
    let r2_analog = c[5];
    let gyro = [
        i16::from_le_bytes([c[15], c[16]]),
        i16::from_le_bytes([c[17], c[18]]),
        i16::from_le_bytes([c[19], c[20]]),
    ];
    let accel = [
        i16::from_le_bytes([c[21], c[22]]),
        i16::from_le_bytes([c[23], c[24]]),
        i16::from_le_bytes([c[25], c[26]]),
    ];

    let status0 = c[52];
    let raw_level = status0 & 0x0F;
    let charge_state = (status0 >> 4) & 0x0F;
    let charging = charge_state == 0x01 || charge_state == 0x02;
    let battery_pct = if charge_state == 0x02 {
        100
    } else {
        ((raw_level.min(10) as u16) * 10 + 5).min(100) as u8
    };

    Some(InputFeedback {
        gyro,
        accel,
        battery_pct,
        charging,
        l2_analog,
        r2_analog,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_usb_input_report_imu_and_battery() {
        let mut buf = [0u8; 64];
        buf[0] = 0x01;
        buf[5] = 128; // L2
        buf[6] = 255; // R2
        buf[22..24].copy_from_slice(&1200i16.to_le_bytes());
        buf[24..26].copy_from_slice(&(-3400i16).to_le_bytes());
        buf[26..28].copy_from_slice(&8192i16.to_le_bytes());
        buf[53] = 0x18; // charging (1), level 8 -> 85%

        let parsed = parse_input_report(&buf, BusType::Usb).expect("valid usb report");
        assert_eq!(parsed.l2_analog, 128);
        assert_eq!(parsed.r2_analog, 255);
        assert_eq!(parsed.accel, [1200, -3400, 8192]);
        assert!(parsed.charging);
        assert_eq!(parsed.battery_pct, 85);
    }
}
