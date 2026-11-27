//! Pure-Rust Sony DualSense & DualSense Edge USB/Bluetooth HID protocol codec.
//!
//! Byte layouts match the Linux kernel `hid-playstation.c` `dualsense_output_report_common`
//! and `dualsense_input_report` structures, plus empirical DualSense Edge USB Audio Haptics
//! requirements (`valid_flag0 = 0xFC`, `power_reduction = 0x00`).

pub mod input;
pub mod output;
pub mod triggers;

pub use input::{InputFeedback, parse_input_report};
pub use output::{
    BT_OUTPUT_REPORT_ID, BT_OUTPUT_REPORT_LEN, OutputState, PlayerLeds, RgbColor,
    USB_OUTPUT_REPORT_ID, USB_OUTPUT_REPORT_LEN, build_bt_report, build_usb_report,
};
pub use triggers::TriggerEffect;

pub const SONY_VID: u16 = 0x054C;
pub const DUALSENSE_PID: u16 = 0x0CE6;
pub const DUALSENSE_EDGE_PID: u16 = 0x0DF2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControllerModel {
    DualSense,
    DualSenseEdge,
}

impl ControllerModel {
    pub fn from_pid(pid: u16) -> Option<Self> {
        match pid {
            DUALSENSE_PID => Some(Self::DualSense),
            DUALSENSE_EDGE_PID => Some(Self::DualSenseEdge),
            _ => None,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::DualSense => "DualSense",
            Self::DualSenseEdge => "DualSense Edge",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusType {
    Usb,
    Bluetooth,
}
