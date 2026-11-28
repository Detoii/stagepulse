//! Core zero-allocation 3-layer orthogonal 4-channel procedural PCM synthesizer.

use crate::config::HapticConfig;
use sim_telemetry::{SurfaceType, TelemetrySnapshot};
use std::f32::consts::TAU;

pub const DEFAULT_SAMPLE_RATE: f32 = 48_000.0;
const CEILING_SCALE: f32 = 0.94;
const SURFACE_MAX_AMP: f32 = 0.18;

#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessMeters {
    pub left_peak: f32,
    pub right_peak: f32,
    pub surface_duck_factor: f32,
}

#[derive(Default)]
struct BiquadBandpass {
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    configured_hz: f32,
}

impl BiquadBandpass {
    fn configure(&mut self, center_hz: f32, q: f32, sample_rate: f32) {
        if (self.configured_hz - center_hz).abs() < 1.0 {
            return;
        }
        self.configured_hz = center_hz;
        let w0 = TAU * center_hz / sample_rate;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.2));
        let a0 = 1.0 + alpha;
        self.b0 = alpha / a0;
        self.b1 = 0.0;
        self.b2 = -alpha / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

struct CornerState {
    // Layer 1: Wheel-speed slip oscillator
    phase: f32,
    sub_phase: f32,
    am_phase: f32,
    smooth_amp: f32,
    smooth_freq: f32,
    // Layer 2: Transient suspension / curb / chassis collision envelope
    imp_env: f32,
    imp_phase: f32,
    imp_sub_phase: f32,
    imp_freq: f32,
    imp_end_freq: f32,
    imp_decay_tau: f32,
    curb_env: f32,
    curb_phase: f32,
    prev_impact: f32,
    was_airborne: bool,
    // Layer 3: Road surface granular noise + stone micro-grains
    bp: BiquadBandpass,
    grain_env: f32,
    grain_phase: f32,
    grain_freq: f32,
    // Airborne droop gate (smooth 15 ms)
    air_gate: f32,
}

impl Default for CornerState {
    fn default() -> Self {
        Self {
            phase: 0.0,
            sub_phase: 0.0,
            am_phase: 0.0,
            smooth_amp: 0.0,
            smooth_freq: 70.0,
            imp_env: 0.0,
            imp_phase: 0.0,
            imp_sub_phase: 0.0,
            imp_freq: 76.0,
            imp_end_freq: 44.0,
            imp_decay_tau: 0.055,
            curb_env: 0.0,
            curb_phase: 0.0,
            prev_impact: 0.0,
            was_airborne: false,
            bp: BiquadBandpass::default(),
            grain_env: 0.0,
            grain_phase: 0.0,
            grain_freq: 150.0,
            air_gate: 1.0,
        }
    }
}

pub struct DualSenseHapticSynth {
    sample_rate: f32,
    corners: [CornerState; 4],
    rng_state: u32,
    sweep_phase: f32,
    smooth_duck: f32,
}

impl Default for DualSenseHapticSynth {
    fn default() -> Self {
        Self::new(DEFAULT_SAMPLE_RATE)
    }
}

impl DualSenseHapticSynth {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate: sample_rate.max(8_000.0),
            corners: Default::default(),
            rng_state: 0x5A7E_9B13,
            sweep_phase: 0.0,
            smooth_duck: 1.0,
        }
    }

    #[inline]
    fn next_noise(&mut self) -> f32 {
        // Fast zero-alloc xorshift32 in [-1.0, 1.0]
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng_state = x;
        (x as f32 / (u32::MAX as f32)) * 2.0 - 1.0
    }

    /// Synthesizes interleaved 4-channel frames `[ch0, ch1, ch2, ch3, ...]` in-place.
    /// Strictly zero-allocation and real-time audio-callback safe.
    pub fn process(
        &mut self,
        out_4ch: &mut [f32],
        telem: &TelemetrySnapshot,
        cfg: &HapticConfig,
    ) -> ProcessMeters {
        let mut meters = ProcessMeters {
            left_peak: 0.0,
            right_peak: 0.0,
            surface_duck_factor: 1.0,
        };

        // HIL hardware characterization tone bypass: exact (hz, left_amp, right_amp) on ch2 & ch3
        if let Some((raw_hz, l_amp, r_amp)) = cfg.lab_tone {
            let hz = raw_hz.clamp(15.0, 300.0);
            let inc = TAU * hz / self.sample_rate;
            let la = l_amp.clamp(0.0, 0.96);
            let ra = r_amp.clamp(0.0, 0.96);
            for frame in out_4ch.chunks_exact_mut(4) {
                self.sweep_phase = (self.sweep_phase + inc) % TAU;
                let s = self.sweep_phase.sin();
                let lv = s * la;
                let rv = s * ra;
                frame[0] = 0.0;
                frame[1] = 0.0;
                frame[2] = lv;
                frame[3] = rv;
                if lv.abs() > meters.left_peak {
                    meters.left_peak = lv.abs();
                }
                if rv.abs() > meters.right_peak {
                    meters.right_peak = rv.abs();
                }
            }
            return meters;
        }

        // Calibration sweep bypass: pure unclipped 0.85-amplitude sine on ch2 & ch3
        if let Some(sweep_hz) = cfg.sweep_override_hz {
            let hz = sweep_hz.clamp(25.0, 220.0);
            let inc = TAU * hz / self.sample_rate;
            for frame in out_4ch.chunks_exact_mut(4) {
                self.sweep_phase = (self.sweep_phase + inc) % TAU;
                let s = self.sweep_phase.sin() * 0.85;
                frame[0] = 0.0;
                frame[1] = 0.0;
                frame[2] = s;
                frame[3] = s;
                let a = s.abs();
                if a > meters.left_peak {
                    meters.left_peak = a;
                    meters.right_peak = a;
                }
            }
            return meters;
        }

        let engine_active = cfg.enabled
            && !telem.paused
            && telem.active
            && cfg.master_gain > 0.001;
        // Slip is active while moving OR during 0-3 km/h clutch-dump launches / ditch wheelspin
        let slip_active = engine_active && (telem.ground_speed_kmh > 3.0 || telem.throttle > 0.15);
        // Road surface texture only plays while actually rolling over the ground
        let surface_active = engine_active && telem.ground_speed_kmh > 3.0;

        let sr = self.sample_rate;
        let alpha_slip = 1.0 - (-1.0 / (0.008 * sr)).exp();
        let alpha_gate = 1.0 - (-1.0 / (0.015 * sr)).exp();
        let alpha_duck = 1.0 - (-1.0 / (0.025 * sr)).exp();
        let alpha_pitch_drop = 1.0 - (-1.0 / (0.032 * sr)).exp();
        let curb_decay = (-1.0 / (0.014 * sr)).exp();
        let grain_decay = (-1.0 / (0.010 * sr)).exp();

        let mut target_amp = [0.0f32; 4];
        let mut target_freq = [70.0f32; 4];
        let mut target_am_hz = [0.0f32; 4];
        let mut target_am_depth = [0.0f32; 4];
        let mut sub_mix = [0.0f32; 4];
        let mut surf_target = [0.0f32; 4];
        let mut surf_grain_prob = [0.0f32; 4];
        let mut max_slip_norm = 0.0f32;

        let spd_global = (telem.ground_speed_kmh / cfg.speed_ref_kmh.max(1.0)).clamp(0.0, 1.0);

        for i in 0..4 {
            let is_front = i < 2;
            let is_right = (i % 2) == 1;
            let slip = telem.slip_pct[i];
            let abs_slip = slip.abs();

            let spd_norm =
                (telem.wheel_speed_kmh[i].abs() / cfg.speed_ref_kmh.max(1.0)).clamp(0.0, 1.0);
            let (f_lo, f_hi) = if is_front {
                cfg.front_hz_range
            } else {
                cfg.rear_hz_range
            };
            let detune = if is_right { cfg.right_detune_hz } else { 0.0 };
            target_freq[i] = f_lo + (f_hi - f_lo) * spd_norm + detune;

            if slip_active && abs_slip > cfg.slip_threshold_pct {
                let norm = ((abs_slip - cfg.slip_threshold_pct)
                    / (100.0 - cfg.slip_threshold_pct).max(1.0))
                .clamp(0.0, 1.0);
                if norm > max_slip_norm {
                    max_slip_norm = norm;
                }
                let axle_gain = if is_front {
                    cfg.front_gain
                } else {
                    cfg.rear_gain
                };
                // HIL Exp 3 measured DualSense Edge VCM stiction deadzone at amp <= 0.08:
                // lift active slip slightly above stiction so early incipient slip (9-18%) is crisp.
                let stiction_lifted = 0.10 + 0.90 * norm.powf(0.75);
                target_amp[i] = stiction_lifted * axle_gain * 0.72;
            }

            if is_front {
                let lockup = slip < -cfg.slip_threshold_pct;
                target_am_hz[i] = if lockup {
                    12.0 + 10.0 * spd_norm
                } else {
                    13.0
                };
                target_am_depth[i] = if lockup { 0.55 } else { 0.35 };
                sub_mix[i] = 0.0;
            } else {
                target_am_hz[i] = 0.0;
                target_am_depth[i] = 0.0;
                sub_mix[i] = 0.25;
            }

            // Layer 2: Suspension, touchdown & chassis collision impacts.
            // Uses `engine_active` (NOT speed-gated!) so a dead-stop 100->0 km/h wall/bridge
            // slam still hits at full VCM force even when ground speed drops below 3 km/h.
            let c = &mut self.corners[i];
            let airborne = cfg.airborne_droop_gate && telem.wheel_airborne[i];
            let touchdown = c.was_airborne && !airborne && engine_active;
            c.was_airborne = airborne;

            let imp = telem.impact_intensity[i].clamp(0.0, 1.0);
            let imp_rising = (imp - c.prev_impact).max(0.0);
            c.prev_impact = imp;

            if engine_active && cfg.suspension_gain > 0.01 {
                // Retrigger cleanly on consecutive 40ms washboard ruts / double-taps once prior
                // transient has decayed below 65% of the incoming impact.
                let retrigger_rut_or_heavy =
                    (imp >= 0.35 && c.imp_env < imp * 0.65) || (imp >= 0.75 && c.imp_env < 0.50);
                if touchdown {
                    let punch = ((0.85 + 0.35 * imp) * cfg.suspension_gain).min(1.28);
                    if punch > c.imp_env {
                        c.imp_env = punch;
                        c.imp_phase = 0.0;
                        c.imp_sub_phase = 0.0;
                        // Sweep dead-center through HIL-measured 55-70 Hz DualSense Edge peak
                        c.imp_freq = 74.0 + if is_right { 2.0 } else { 0.0 };
                        c.imp_end_freq = 50.0 + if is_right { 2.0 } else { 0.0 };
                        c.imp_decay_tau = 0.080 + 0.050 * imp;
                        c.curb_env = c.curb_env.max((0.45 * cfg.suspension_gain).min(0.52));
                        c.curb_phase = 0.0;
                    }
                } else if (imp > 0.16 && imp_rising > 0.03) || retrigger_rut_or_heavy {
                    let punch = (imp.powf(0.80) * 1.28 * cfg.suspension_gain).min(1.28);
                    if punch > c.imp_env || retrigger_rut_or_heavy {
                        c.imp_env = punch;
                        // Reset phase to 0.0 so simultaneous FL+RL (or FR+RR) hits ALWAYS sum
                        // constructively in phase rather than randomly canceling each other out!
                        c.imp_phase = 0.0;
                        c.imp_sub_phase = 0.0;
                        if imp >= 0.65 {
                            c.imp_freq = 74.0 + if is_right { 2.0 } else { 0.0 };
                            c.imp_end_freq = 50.0 + if is_right { 2.0 } else { 0.0 };
                            c.imp_decay_tau = 0.095 + 0.040 * ((imp - 0.65) / 0.35);
                        } else if is_front {
                            c.imp_freq = 72.0 + if is_right { 2.0 } else { 0.0 };
                            c.imp_end_freq = 54.0 + if is_right { 2.0 } else { 0.0 };
                            c.imp_decay_tau = 0.044 + 0.024 * imp;
                        } else {
                            c.imp_freq = 68.0 + if is_right { 2.0 } else { 0.0 };
                            c.imp_end_freq = 50.0 + if is_right { 2.0 } else { 0.0 };
                            c.imp_decay_tau = 0.050 + 0.024 * imp;
                        }
                    }
                    // Discrete 14 ms tactile knock at 120 Hz (6.5 ms rise-time Edge plateau!)
                    if imp >= 0.24 {
                        let knock = (imp * 0.62 * cfg.suspension_gain).min(0.58);
                        if knock > c.curb_env || retrigger_rut_or_heavy {
                            c.curb_env = knock;
                            c.curb_phase = 0.0;
                        }
                    }
                }
            }

            // Layer 3: Per-corner surface texture modulated by live 720 Hz road roughness!
            if surface_active && cfg.surface_gain > 0.01 {
                let rough = telem.surface_roughness[i].clamp(0.0, 1.0);
                let (bp_hz, q, base_level, grain_rate) = match telem.surface[i] {
                    SurfaceType::Tarmac => (
                        96.0,
                        2.0,
                        (0.03 + 0.09 * rough) * spd_global,
                        0.00012 * rough * spd_global,
                    ),
                    SurfaceType::Gravel => (
                        118.0 + if is_right { 6.0 } else { 0.0 },
                        1.8,
                        (0.07 + 0.12 * rough.max(0.35)) * spd_global.sqrt(),
                        0.00050 * (0.25 + rough) * (0.3 + spd_global),
                    ),
                    SurfaceType::Snow => (
                        92.0 + 18.0 * rough,
                        1.5,
                        (0.05 + 0.10 * rough) * spd_global.sqrt(),
                        0.00018 * rough * spd_global,
                    ),
                    SurfaceType::DirtGrass => (
                        112.0,
                        1.6,
                        (0.06 + 0.10 * rough.max(0.3)) * spd_global.sqrt(),
                        0.00025 * (0.3 + rough) * spd_global,
                    ),
                };
                c.bp.configure(bp_hz, q, sr);
                surf_target[i] = (base_level * cfg.surface_gain).min(SURFACE_MAX_AMP);
                surf_grain_prob[i] = grain_rate * cfg.surface_gain;
            }
        }

        let target_duck = 1.0 - cfg.surface_duck_amount.clamp(0.0, 0.95) * max_slip_norm;

        for frame in out_4ch.chunks_exact_mut(4) {
            self.smooth_duck += alpha_duck * (target_duck - self.smooth_duck);
            let left_imp_env = self.corners[0]
                .imp_env
                .max(self.corners[2].imp_env)
                .max(self.corners[0].curb_env)
                .max(self.corners[2].curb_env);
            let right_imp_env = self.corners[1]
                .imp_env
                .max(self.corners[3].imp_env)
                .max(self.corners[1].curb_env)
                .max(self.corners[3].curb_env);
            let mut corner_out = [0.0f32; 4];

            for i in 0..4 {
                let side_imp = if (i % 2) == 0 {
                    left_imp_env
                } else {
                    right_imp_env
                };
                // HIL Exp 4 fix: momentarily duck Layer 1 slip (-80%) and Layer 3 surface (-92%)
                // on the struck side during a rut/crash impact so continuous slip never steals
                // VCM headroom or beats against the resonant impact slam inside `tanh`.
                let imp_slip_duck = 1.0 - 0.80 * (side_imp / 0.75).clamp(0.0, 1.0);
                let imp_surf_duck = 1.0 - 0.92 * (side_imp / 0.55).clamp(0.0, 1.0);

                let noise = self.next_noise();
                let c = &mut self.corners[i];

                // Airborne droop gate (0.0 when airborne -> weightless silence)
                let target_gate = if cfg.airborne_droop_gate && telem.wheel_airborne[i] {
                    0.0
                } else {
                    1.0
                };
                c.air_gate += alpha_gate * (target_gate - c.air_gate);

                // Layer 1: Wheel-speed slip oscillator (sidechain-ducked during heavy impacts)
                c.smooth_amp += alpha_slip * (target_amp[i] - c.smooth_amp);
                c.smooth_freq += alpha_slip * (target_freq[i] - c.smooth_freq);

                let mut slip_sig = 0.0f32;
                if c.smooth_amp > 1e-4 && c.air_gate > 1e-3 {
                    c.phase = (c.phase + TAU * c.smooth_freq / sr) % TAU;
                    let mut s = c.phase.sin();
                    if sub_mix[i] > 0.0 {
                        c.sub_phase = (c.sub_phase + TAU * (0.5 * c.smooth_freq) / sr) % TAU;
                        s = (1.0 - sub_mix[i]) * s + sub_mix[i] * c.sub_phase.sin();
                    }
                    if target_am_depth[i] > 0.0 {
                        c.am_phase = (c.am_phase + TAU * target_am_hz[i] / sr) % TAU;
                        let env = (1.0 - target_am_depth[i])
                            + target_am_depth[i] * 0.5 * (1.0 + c.am_phase.sin());
                        s *= env;
                    }
                    slip_sig = s * c.smooth_amp * c.air_gate * imp_slip_duck;
                }

                // Layer 2: Suspension / curb / chassis collision percussion (never gated by airborne!)
                let mut imp_sig = 0.0f32;
                if c.imp_env > 1e-4 {
                    let imp_decay = (-1.0 / (c.imp_decay_tau.max(0.025) * sr)).exp();
                    c.imp_freq += alpha_pitch_drop * (c.imp_end_freq - c.imp_freq);
                    c.imp_phase = (c.imp_phase + TAU * c.imp_freq / sr) % TAU;
                    c.imp_sub_phase = (c.imp_sub_phase + TAU * (0.68 * c.imp_freq) / sr) % TAU;
                    let body = 0.78 * c.imp_phase.sin() + 0.22 * c.imp_sub_phase.sin();
                    imp_sig += body * c.imp_env;
                    c.imp_env *= imp_decay;
                }
                if c.curb_env > 1e-4 {
                    // 120 Hz fast-attack tactile knock (6.5 ms mechanical rise on Edge plateau)
                    c.curb_phase = (c.curb_phase + TAU * 120.0 / sr) % TAU;
                    imp_sig += c.curb_phase.sin() * c.curb_env;
                    c.curb_env *= curb_decay;
                }

                // Layer 3: Granular surface bed (sidechain-ducked by slip & impacts + airborne-gated)
                let mut surf_sig = 0.0f32;
                if surf_target[i] > 1e-4 && c.air_gate > 1e-3 {
                    let filtered = c.bp.process(noise) * 1.8;
                    if surf_grain_prob[i] > 0.0 && noise.abs() > (1.0 - surf_grain_prob[i]) {
                        c.grain_env = (surf_target[i] * 1.25).min(0.22);
                        c.grain_freq = 115.0 + 25.0 * noise.abs();
                    }
                    let mut grain = 0.0f32;
                    if c.grain_env > 1e-4 {
                        c.grain_phase = (c.grain_phase + TAU * c.grain_freq / sr) % TAU;
                        grain = c.grain_phase.sin() * c.grain_env;
                        c.grain_env *= grain_decay;
                    }
                    surf_sig = (filtered * surf_target[i] + grain)
                        * self.smooth_duck
                        * imp_surf_duck
                        * c.air_gate;
                }

                corner_out[i] = slip_sig + imp_sig + surf_sig;
            }

            // Sum left wheels (FL+RL -> ch2), right wheels (FR+RR -> ch3) with soft tanh ceiling
            let left_grip = ((corner_out[0] + corner_out[2]) * cfg.master_gain).tanh() * CEILING_SCALE;
            let right_grip = ((corner_out[1] + corner_out[3]) * cfg.master_gain).tanh() * CEILING_SCALE;

            frame[0] = 0.0;
            frame[1] = 0.0;
            frame[2] = left_grip;
            frame[3] = right_grip;

            let lp = left_grip.abs();
            let rp = right_grip.abs();
            if lp > meters.left_peak {
                meters.left_peak = lp;
            }
            if rp > meters.right_peak {
                meters.right_peak = rp;
            }
        }

        meters.surface_duck_factor = self.smooth_duck;
        meters
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active_snap() -> TelemetrySnapshot {
        TelemetrySnapshot {
            active: true,
            paused: false,
            ground_speed_kmh: 100.0,
            wheel_speed_kmh: [100.0; 4],
            surface: [SurfaceType::Gravel; 4],
            ..Default::default()
        }
    }

    #[test]
    fn speaker_channels_are_strictly_silent_and_output_never_clips() {
        let mut synth = DualSenseHapticSynth::default();
        let mut snap = active_snap();
        snap.slip_pct = [100.0, -100.0, 100.0, -100.0];
        snap.impact_intensity = [1.0; 4];
        let cfg = HapticConfig::default();

        let mut buf = vec![0.0f32; 4 * 512];
        let meters = synth.process(&mut buf, &snap, &cfg);
        assert!(meters.left_peak > 0.3 && meters.left_peak <= CEILING_SCALE + 1e-4);
        assert!(meters.right_peak > 0.3 && meters.right_peak <= CEILING_SCALE + 1e-4);
        for frame in buf.chunks_exact(4) {
            assert_eq!(frame[0], 0.0, "ch0 speaker must stay silent");
            assert_eq!(frame[1], 0.0, "ch1 headphone must stay silent");
            assert!(frame[2].abs() <= CEILING_SCALE + 1e-4);
            assert!(frame[3].abs() <= CEILING_SCALE + 1e-4);
        }
    }

    #[test]
    fn left_only_slip_isolates_ch2_from_ch3() {
        let mut synth = DualSenseHapticSynth::default();
        let mut snap = active_snap();
        snap.surface = [SurfaceType::Tarmac; 4];
        snap.slip_pct = [80.0, 0.0, 0.0, 0.0];
        let mut cfg = HapticConfig::default();
        cfg.surface_gain = 0.0;
        cfg.suspension_gain = 0.0;

        let mut buf = vec![0.0f32; 4 * 1024];
        let meters = synth.process(&mut buf, &snap, &cfg);
        assert!(meters.left_peak > 0.2);
        assert!(meters.right_peak < 1e-5, "right grip should be silent on FL-only slip");
    }

    #[test]
    fn airborne_droop_gates_slip_and_surface_to_silence() {
        let mut synth = DualSenseHapticSynth::default();
        let mut snap = active_snap();
        snap.slip_pct = [60.0; 4];
        snap.wheel_airborne = [true; 4];
        let cfg = HapticConfig::default();

        let mut buf = vec![0.0f32; 4 * 4800]; // 100 ms to let 15 ms gate settle
        for _ in 0..4 {
            synth.process(&mut buf, &snap, &cfg);
        }
        let meters = synth.process(&mut buf, &snap, &cfg);
        assert!(meters.left_peak < 0.01, "airborne left peak={}", meters.left_peak);
        assert!(meters.right_peak < 0.01, "airborne right peak={}", meters.right_peak);
    }

    #[test]
    fn slip_sidechain_ducks_surface_texture() {
        let mut synth = DualSenseHapticSynth::default();
        let mut snap = active_snap();
        snap.slip_pct = [90.0, 0.0, 0.0, 0.0];
        let cfg = HapticConfig::default();

        let mut buf = vec![0.0f32; 4 * 4800];
        let meters = synth.process(&mut buf, &snap, &cfg);
        assert!(
            meters.surface_duck_factor < 0.40,
            "expected surface ducking during heavy slip, got {}",
            meters.surface_duck_factor
        );
    }

    #[test]
    fn dead_stop_collision_fires_full_vcm_punch_at_zero_speed() {
        let mut synth = DualSenseHapticSynth::default();
        let mut snap = active_snap();
        snap.ground_speed_kmh = 0.0; // Dead-stop against bridge/tree!
        snap.impact_intensity = [1.0, 1.0, 0.7, 0.7];
        let cfg = HapticConfig::default();

        let mut buf = vec![0.0f32; 4 * 2400]; // 50 ms
        let meters = synth.process(&mut buf, &snap, &cfg);
        assert!(
            meters.left_peak > 0.65 && meters.right_peak > 0.65,
            "expected strong dead-stop crash punch, got L={} R={}",
            meters.left_peak,
            meters.right_peak
        );
    }

    #[test]
    fn launch_wheelspin_fires_at_zero_ground_speed_under_throttle() {
        let mut synth = DualSenseHapticSynth::default();
        let mut snap = active_snap();
        snap.ground_speed_kmh = 0.0;
        snap.throttle = 0.9;
        snap.slip_pct = [0.0, 0.0, 85.0, 85.0];
        let cfg = HapticConfig::default();

        let mut buf = vec![0.0f32; 4 * 2400];
        let meters = synth.process(&mut buf, &snap, &cfg);
        assert!(
            meters.left_peak > 0.25 && meters.right_peak > 0.25,
            "expected launch wheelspin at 0 km/h under throttle, got L={} R={}",
            meters.left_peak,
            meters.right_peak
        );
    }
}
