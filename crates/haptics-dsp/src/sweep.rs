//! Automated 40–180 Hz VCM Resonance Calibration Sweep using the DualSense onboard IMU.

use serde::{Deserialize, Serialize};

pub const SWEEP_FREQS_HZ: [f32; 12] = [
    40.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0, 115.0, 130.0, 150.0, 165.0, 180.0,
];

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct SweepPoint {
    pub freq_hz: f32,
    pub accel_std: f32,
}

#[derive(Debug, Clone, Copy)]
pub enum SweepCommand {
    Start,
    Cancel,
}

/// Stateful 40–180 Hz sweep controller driven from the controller/UI loop.
/// Each frequency step runs 0.25 s settle + 0.45 s IMU accelerometer variance sampling.
pub struct VcmSweepGenerator {
    active: bool,
    step_idx: usize,
    step_elapsed_s: f32,
    samples: Vec<f32>,
    pub results: Vec<SweepPoint>,
}

impl Default for VcmSweepGenerator {
    fn default() -> Self {
        Self {
            active: false,
            step_idx: 0,
            step_elapsed_s: 0.0,
            samples: Vec::with_capacity(256),
            results: Vec::new(),
        }
    }
}

impl VcmSweepGenerator {
    pub fn start(&mut self) {
        self.active = true;
        self.step_idx = 0;
        self.step_elapsed_s = 0.0;
        self.samples.clear();
        self.results.clear();
    }

    pub fn cancel(&mut self) {
        self.active = false;
        self.samples.clear();
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn current_freq_hz(&self) -> Option<f32> {
        if self.active && self.step_idx < SWEEP_FREQS_HZ.len() {
            Some(SWEEP_FREQS_HZ[self.step_idx])
        } else {
            None
        }
    }

    pub fn progress(&self) -> f32 {
        if !self.active {
            if self.results.is_empty() { 0.0 } else { 1.0 }
        } else {
            (self.step_idx as f32) / (SWEEP_FREQS_HZ.len() as f32)
        }
    }

    /// Feeds one IMU accelerometer magnitude sample and advances the sweep timer.
    pub fn tick(&mut self, dt_s: f32, accel_mag: Option<f32>) {
        if !self.active {
            return;
        }
        self.step_elapsed_s += dt_s;
        if self.step_elapsed_s >= 0.25 {
            if let Some(m) = accel_mag {
                self.samples.push(m);
            }
        }
        if self.step_elapsed_s >= 0.70 {
            let std_dev = compute_std_dev(&self.samples);
            self.results.push(SweepPoint {
                freq_hz: SWEEP_FREQS_HZ[self.step_idx],
                accel_std: std_dev,
            });
            self.samples.clear();
            self.step_elapsed_s = 0.0;
            self.step_idx += 1;
            if self.step_idx >= SWEEP_FREQS_HZ.len() {
                self.active = false;
            }
        }
    }

    /// Computes suggested `(rear_hz_range, front_hz_range, rear_gain)` from measured IMU curve.
    pub fn suggest_calibration(&self) -> Option<((f32, f32), (f32, f32), f32)> {
        if self.results.len() < 4 {
            return None;
        }
        let peak = self
            .results
            .iter()
            .max_by(|a, b| a.accel_std.total_cmp(&b.accel_std))?;
        let rear_lo = (peak.freq_hz - 14.0).clamp(40.0, 68.0);
        let rear_hi = (peak.freq_hz + 10.0).clamp(rear_lo + 12.0, 92.0);
        let front_lo = (rear_hi + 20.0).clamp(95.0, 115.0);
        let front_hi = (front_lo + 38.0).clamp(130.0, 160.0);

        let front_ref = self
            .results
            .iter()
            .min_by(|a, b| {
                (a.freq_hz - 115.0)
                    .abs()
                    .total_cmp(&(b.freq_hz - 115.0).abs())
            })
            .map(|p| p.accel_std)
            .unwrap_or(peak.accel_std * 0.5);

        let ratio = if peak.accel_std > 1.0 {
            (front_ref / peak.accel_std).sqrt().clamp(0.45, 1.0)
        } else {
            0.68
        };
        Some(((rear_lo, rear_hi), (front_lo, front_hi), ratio))
    }
}

fn compute_std_dev(samples: &[f32]) -> f32 {
    if samples.len() < 2 {
        return 0.0;
    }
    let n = samples.len() as f32;
    let mean = samples.iter().sum::<f32>() / n;
    let var = samples
        .iter()
        .map(|&v| (v - mean) * (v - mean))
        .sum::<f32>()
        / n;
    var.sqrt()
}
