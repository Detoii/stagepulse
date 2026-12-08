//! Core zero-allocation 3-layer orthogonal 4-channel procedural PCM synthesizer.

use crate::config::HapticConfig;
use sim_telemetry::{SurfaceType, TelemetrySnapshot};
use std::f32::consts::TAU;

pub const DEFAULT_SAMPLE_RATE: f32 = 48_000.0;
const CEILING_SCALE: f32 = 0.95;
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
    // Dedicated phase-coherent dual-grip chassis collision layer (`[left, right]`):
    // single shared oscillator phase so head-on rock/wall hits slam both VCMs strictly in-phase
    // and never cancel out between FL/RL or Left/Right grips.
    crash_env: [f32; 2],
    crash_crunch_env: [f32; 2],
    crash_phase: f32,
    crash_sub_phase: f32,
    crash_freq: f32,
    crash_end_freq: f32,
    crash_decay_tau: f32,
    crash_crunch_tau: f32,
    crash_bp: [BiquadBandpass; 2],
    prev_crash: [f32; 2],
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
        let sr = sample_rate.max(8_000.0);
        let mut crash_bp = [BiquadBandpass::default(), BiquadBandpass::default()];
        crash_bp[0].configure(95.0, 1.0, sr);
        crash_bp[1].configure(95.0, 1.0, sr);
        Self {
            sample_rate: sr,
            corners: Default::default(),
            crash_env: [0.0; 2],
            crash_crunch_env: [0.0; 2],
            crash_phase: 0.0,
            crash_sub_phase: 0.0,
            crash_freq: 66.0,
            crash_end_freq: 40.0,
            crash_decay_tau: 0.24,
            crash_crunch_tau: 0.16,
            crash_bp,
            prev_crash: [0.0; 2],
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

        let engine_active = cfg.enabled && !telem.paused && telem.active && cfg.master_gain > 0.001;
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
        let front_us_weights = telem.front_understeer_corner_weights();
        let front_us_base = telem.front_understeer.clamp(0.0, 1.0);

        // Snapshot active per-corner impact phase/env before updating so same-side FL<->RL and
        // FR<->RR retriggers always phase-lock constructively instead of canceling at 180 deg!
        let prev_imp_env = [
            self.corners[0].imp_env,
            self.corners[1].imp_env,
            self.corners[2].imp_env,
            self.corners[3].imp_env,
        ];
        let prev_imp_phase = [
            self.corners[0].imp_phase,
            self.corners[1].imp_phase,
            self.corners[2].imp_phase,
            self.corners[3].imp_phase,
        ];
        let prev_imp_sub = [
            self.corners[0].imp_sub_phase,
            self.corners[1].imp_sub_phase,
            self.corners[2].imp_sub_phase,
            self.corners[3].imp_sub_phase,
        ];

        // Dedicated coherent dual-grip chassis collision trigger (never gated by airborne/speed!)
        let max_crash_in = telem.chassis_crash[0]
            .max(telem.chassis_crash[1])
            .clamp(0.0, 1.0);
        if engine_active {
            let both_quiet = self.crash_env[0] < 0.15 && self.crash_env[1] < 0.15;
            let mut any_triggered = false;
            for s in 0..2 {
                let cr = telem.chassis_crash[s].clamp(0.0, 1.0);
                let cr_rising = (cr - self.prev_crash[s]).max(0.0);
                self.prev_crash[s] = cr;
                let retrigger = cr >= 0.45 && self.crash_env[s] < cr * 0.72;
                if (cr > 0.10 && cr_rising > 0.03) || retrigger {
                    let gain_floor = cfg.suspension_gain.clamp(0.85, 1.25);
                    let slam = ((0.75 + 1.65 * cr.powf(0.70)) * gain_floor).min(2.60);
                    if slam > self.crash_env[s] {
                        self.crash_env[s] = slam;
                        any_triggered = true;
                    }
                    let crunch = ((0.45 + 0.85 * cr) * gain_floor).min(1.40);
                    if crunch > self.crash_crunch_env[s] {
                        self.crash_crunch_env[s] = crunch;
                    }
                }
            }
            if any_triggered {
                if both_quiet {
                    self.crash_phase = 0.0;
                    self.crash_sub_phase = 0.0;
                }
                self.crash_freq = 64.0;
                self.crash_end_freq = 44.0;
                self.crash_decay_tau = 0.160 + 0.220 * max_crash_in;
                self.crash_crunch_tau = 0.100 + 0.150 * max_crash_in;
            }
        } else {
            self.prev_crash = [0.0; 2];
        }

        for i in 0..4 {
            let is_front = i < 2;
            let is_right = (i % 2) == 1;
            let slip = telem.slip_pct[i];
            let abs_slip = slip.abs();
            // Front lateral understeer scrub maps cleanly into the crisp 92-130 Hz front band,
            // biased slightly toward the loaded outside front wheel (`front_us_weights`).
            let front_scrub_pct = if is_front {
                front_us_base * front_us_weights[i] * 78.0
            } else {
                0.0
            };
            let eff_abs_slip = abs_slip.max(front_scrub_pct);
            let is_front_understeer = is_front && front_scrub_pct > abs_slip;

            let spd_norm =
                (telem.wheel_speed_kmh[i].abs() / cfg.speed_ref_kmh.max(1.0)).clamp(0.0, 1.0);
            let (f_lo, f_hi) = if is_front {
                cfg.front_hz_range
            } else {
                cfg.rear_hz_range
            };
            let detune = if is_right { cfg.right_detune_hz } else { 0.0 };
            target_freq[i] = f_lo + (f_hi - f_lo) * spd_norm + detune;

            if slip_active && eff_abs_slip > cfg.slip_threshold_pct {
                let norm = ((eff_abs_slip - cfg.slip_threshold_pct)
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
                } else if is_front_understeer {
                    // Distinct higher-rate dry-scrub flutter so front washout reads clearly
                    // in the 92-130 Hz front band without feeling like rear rumble.
                    16.0 + 6.0 * spd_norm
                } else {
                    13.0
                };
                target_am_depth[i] = if lockup {
                    0.55
                } else if is_front_understeer {
                    0.46
                } else {
                    0.35
                };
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
                let partner = i ^ 2; // FL <-> RL, FR <-> RR on the same DualSense grip
                // Retrigger cleanly on consecutive 40ms washboard ruts / double-taps once prior
                // transient has decayed below 65% of the incoming impact.
                let retrigger_rut_or_heavy =
                    (imp >= 0.35 && c.imp_env < imp * 0.65) || (imp >= 0.75 && c.imp_env < 0.50);
                if touchdown {
                    let punch = ((0.72 + 0.30 * imp) * cfg.suspension_gain).min(1.02);
                    if punch > c.imp_env {
                        if c.imp_env <= 0.15 {
                            if prev_imp_env[partner] > 0.15 {
                                c.imp_phase = prev_imp_phase[partner];
                                c.imp_sub_phase = prev_imp_sub[partner];
                            } else {
                                c.imp_phase = 0.0;
                                c.imp_sub_phase = 0.0;
                            }
                        }
                        c.imp_env = punch;
                        // Sweep dead-center through HIL-measured 55-70 Hz DualSense Edge peak
                        c.imp_freq = 72.0;
                        c.imp_end_freq = 48.0;
                        c.imp_decay_tau = 0.080 + 0.045 * imp;
                        c.curb_env = c.curb_env.max((0.40 * cfg.suspension_gain).min(0.46));
                        c.curb_phase = 0.0;
                    }
                } else if (imp > 0.16 && imp_rising > 0.03) || retrigger_rut_or_heavy {
                    // Keep routine suspension bumps cleanly below 1.0 so dedicated chassis crashes
                    // always command unmistakably higher peak + sustained headroom.
                    let punch = (imp.powf(0.80) * 0.98 * cfg.suspension_gain).min(1.02);
                    if punch > c.imp_env || retrigger_rut_or_heavy {
                        if c.imp_env <= 0.15 {
                            if prev_imp_env[partner] > 0.15 {
                                c.imp_phase = prev_imp_phase[partner];
                                c.imp_sub_phase = prev_imp_sub[partner];
                            } else {
                                c.imp_phase = 0.0;
                                c.imp_sub_phase = 0.0;
                            }
                        }
                        c.imp_env = punch.max(c.imp_env);
                        if imp >= 0.65 {
                            c.imp_freq = 72.0;
                            c.imp_end_freq = 48.0;
                            c.imp_decay_tau = 0.090 + 0.035 * ((imp - 0.65) / 0.35);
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
                        let knock = (imp * 0.56 * cfg.suspension_gain).min(0.52);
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

        let crash_body_decay = (-1.0 / (self.crash_decay_tau.max(0.08) * sr)).exp();
        let crash_crunch_decay = (-1.0 / (self.crash_crunch_tau.max(0.05) * sr)).exp();
        let alpha_crash_pitch = 1.0 - (-1.0 / (0.055 * sr)).exp();

        for frame in out_4ch.chunks_exact_mut(4) {
            self.smooth_duck += alpha_duck * (target_duck - self.smooth_duck);
            let left_imp_env = self.corners[0]
                .imp_env
                .max(self.corners[2].imp_env)
                .max(self.corners[0].curb_env)
                .max(self.corners[2].curb_env)
                .max(self.crash_env[0]);
            let right_imp_env = self.corners[1]
                .imp_env
                .max(self.corners[3].imp_env)
                .max(self.corners[1].curb_env)
                .max(self.corners[3].curb_env)
                .max(self.crash_env[1]);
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

            // Dedicated coherent dual-grip chassis collision synthesizer:
            // Both grips share `crash_phase` so head-on rock/wall/tree impacts slam strictly
            // in-phase with deep 66->40 Hz body + textured 95 Hz broadband crunch.
            let mut crash_sig = [0.0f32; 2];
            if self.crash_env[0] > 1e-4
                || self.crash_env[1] > 1e-4
                || self.crash_crunch_env[0] > 1e-4
                || self.crash_crunch_env[1] > 1e-4
            {
                self.crash_freq += alpha_crash_pitch * (self.crash_end_freq - self.crash_freq);
                self.crash_phase = (self.crash_phase + TAU * self.crash_freq / sr) % TAU;
                self.crash_sub_phase = (2.0 * self.crash_phase) % TAU;
                let body = 0.86 * self.crash_phase.sin() + 0.14 * self.crash_sub_phase.sin();
                for s in 0..2 {
                    let mut sig = 0.0f32;
                    if self.crash_env[s] > 1e-4 {
                        sig += body * self.crash_env[s];
                        self.crash_env[s] *= crash_body_decay;
                    }
                    if self.crash_crunch_env[s] > 1e-4 {
                        let n = self.next_noise();
                        let crunch = self.crash_bp[s].process(n) * 2.2;
                        sig += crunch * self.crash_crunch_env[s];
                        self.crash_crunch_env[s] *= crash_crunch_decay;
                    }
                    crash_sig[s] = sig;
                }
            }

            // Duck routine wheel impacts on any side currently ringing from a chassis crash so
            // delayed wheel struts never fight or phase-cancel the coherent body slam.
            let crash_wheel_duck_l = 1.0 - 0.80 * (self.crash_env[0] / 0.65).clamp(0.0, 1.0);
            let crash_wheel_duck_r = 1.0 - 0.80 * (self.crash_env[1] / 0.65).clamp(0.0, 1.0);

            // Sum left wheels (FL+RL -> ch2), right wheels (FR+RR -> ch3) + coherent crash bus
            let left_raw = (corner_out[0] + corner_out[2]) * crash_wheel_duck_l + crash_sig[0];
            let right_raw = (corner_out[1] + corner_out[3]) * crash_wheel_duck_r + crash_sig[1];
            let left_grip = (left_raw * cfg.master_gain).tanh() * CEILING_SCALE;
            let right_grip = (right_raw * cfg.master_gain).tanh() * CEILING_SCALE;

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
        assert!(
            meters.right_peak < 1e-5,
            "right grip should be silent on FL-only slip"
        );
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
        assert!(
            meters.left_peak < 0.01,
            "airborne left peak={}",
            meters.left_peak
        );
        assert!(
            meters.right_peak < 0.01,
            "airborne right peak={}",
            meters.right_peak
        );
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

    #[test]
    fn front_understeer_fires_vcm_and_biases_toward_loaded_outside_wheel() {
        let mut synth = DualSenseHapticSynth::default();
        let mut snap = active_snap();
        snap.surface = [SurfaceType::Tarmac; 4];
        snap.slip_pct = [0.0; 4]; // Pure lateral washout with zero longitudinal slip!
        snap.front_understeer = 0.85;
        snap.lateral_g = 1.1; // Right turn -> FL (left grip) is loaded outside wheel
        let mut cfg = HapticConfig::default();
        cfg.surface_gain = 0.0;
        cfg.suspension_gain = 0.0;

        let mut buf = vec![0.0f32; 4 * 2400];
        let meters = synth.process(&mut buf, &snap, &cfg);
        assert!(
            meters.left_peak > 0.25 && meters.right_peak > 0.15,
            "expected front understeer scrub on both grips, got L={} R={}",
            meters.left_peak,
            meters.right_peak
        );
        assert!(
            meters.left_peak > meters.right_peak * 1.15,
            "right-turn understeer should bias stronger to loaded outside FL grip (L={} vs R={})",
            meters.left_peak,
            meters.right_peak
        );
    }

    #[test]
    fn head_on_multi_tick_crash_stays_in_phase_and_beats_routine_gravel_bump() {
        let mut cfg = HapticConfig::default();
        cfg.master_gain = 0.90;
        cfg.suspension_gain = 0.75;

        // 1. Measure sustained RMS energy of a routine 0.55 gravel bump over 160 ms
        let mut synth_bump = DualSenseHapticSynth::default();
        let mut snap_bump = active_snap();
        snap_bump.impact_intensity = [0.55, 0.55, 0.45, 0.45];
        let mut buf = vec![0.0f32; 4 * 256]; // 5.33 ms PipeWire quantum
        let mut bump_energy = 0.0f64;
        for q in 0..30 {
            if q > 0 {
                snap_bump.impact_intensity = [0.0; 4];
            }
            synth_bump.process(&mut buf, &snap_bump, &cfg);
            for f in buf.chunks_exact(4) {
                bump_energy += (f[2] as f64).powi(2);
            }
        }

        // 2. Simulate staggered multi-tick 2,293G head-on rock crash (0 ms, +5 ms, +11 ms, +25 ms FL strut)
        let mut synth_crash = DualSenseHapticSynth::default();
        let mut snap_crash = active_snap();
        let mut crash_energy = 0.0f64;
        let mut dot_lr = 0.0f64;
        let mut norm_l = 0.0f64;
        let mut norm_r = 0.0f64;
        let mut q_peaks = Vec::new();
        for q in 0..30 {
            snap_crash.impact_intensity = match q {
                0 => [1.0, 1.0, 1.0, 1.0],
                1 => [0.95, 0.95, 0.85, 0.85], // +5.3 ms secondary crush
                2 => [0.90, 0.90, 0.80, 0.80], // +10.7 ms tertiary bounce
                5 => [0.95, 0.25, 0.30, 0.20], // +26.7 ms staggered FL strut hit (used to cancel FL+RL!)
                _ => [0.0; 4],
            };
            snap_crash.chassis_crash = match q {
                0 => [1.0, 1.0],
                1 => [0.85, 0.85],
                2 => [0.70, 0.70],
                _ => [0.0; 2],
            };
            let m = synth_crash.process(&mut buf, &snap_crash, &cfg);
            q_peaks.push((m.left_peak, m.right_peak));
            for f in buf.chunks_exact(4) {
                let l = f[2] as f64;
                let r = f[3] as f64;
                crash_energy += l * l;
                dot_lr += l * r;
                norm_l += l * l;
                norm_r += r * r;
            }
        }
        // Check every rolling 16 ms window (3 quanta >= 1 full 50 Hz half-cycle) across first 100 ms
        let min_16ms_peak = (0..=16)
            .map(|i| {
                let lp = q_peaks[i..i + 3].iter().map(|p| p.0).fold(0.0f32, f32::max);
                let rp = q_peaks[i..i + 3].iter().map(|p| p.1).fold(0.0f32, f32::max);
                lp.min(rp)
            })
            .fold(1.0f32, f32::min);
        let corr_lr = dot_lr / (norm_l.sqrt() * norm_r.sqrt()).max(1e-9);
        assert!(
            min_16ms_peak > 0.75,
            "head-on crash must stay strong across first 100 ms (no phase collapse), min_16ms_peak={min_16ms_peak:.3}"
        );
        assert!(
            corr_lr > 0.75,
            "head-on crash L/R grips must stay coherent in-phase, corr={corr_lr:.3}"
        );
        assert!(
            crash_energy > bump_energy * 2.5,
            "head-on crash energy ({crash_energy:.1}) should dramatically exceed routine gravel bump ({bump_energy:.1})"
        );
    }

    #[test]
    fn replays_stage517_rock_crash_with_sustained_coherent_slam_if_present() {
        use sim_telemetry::{NgpTelemetryState, SimRecReader};
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../recordings/rbr_stage517_car6_1795901597.simrec");
        if !p.exists() {
            return;
        }
        let frames = SimRecReader::open(&p).unwrap().read_all().unwrap();
        let mut st = NgpTelemetryState::default();
        let mut synth = DualSenseHapticSynth::default();
        let mut cfg = HapticConfig::default();
        cfg.master_gain = 0.90;
        cfg.suspension_gain = 0.75;
        let mut buf = vec![0.0f32; 4 * 256]; // 5.33 ms PipeWire quantum

        let mut next_audio_ms = 38_700.0f64;
        let mut lat_imp = [0.0f32; 4];
        let mut lat_crash = [0.0f32; 2];
        let mut crash_window_peaks = Vec::new();
        for f in &frames {
            if f.timestamp_ms < 38_000 {
                continue;
            }
            if f.timestamp_ms > 39_200 {
                break;
            }
            let Some(mut snap) = st.update(&f.payload) else {
                continue;
            };
            for i in 0..4 {
                lat_imp[i] = lat_imp[i].max(snap.impact_intensity[i]);
            }
            for s in 0..2 {
                lat_crash[s] = lat_crash[s].max(snap.chassis_crash[s]);
            }
            while (f.timestamp_ms as f64) >= next_audio_ms {
                snap.impact_intensity = lat_imp;
                snap.chassis_crash = lat_crash;
                lat_imp = [0.0; 4];
                lat_crash = [0.0; 2];
                let m = synth.process(&mut buf, &snap, &cfg);
                if (38_933.0..=39_080.0).contains(&next_audio_ms) {
                    crash_window_peaks.push((next_audio_ms, m.left_peak, m.right_peak));
                }
                next_audio_ms += 5.3333;
            }
        }
        assert!(!crash_window_peaks.is_empty());
        let max_l = crash_window_peaks
            .iter()
            .map(|x| x.1)
            .fold(0.0f32, f32::max);
        let max_r = crash_window_peaks
            .iter()
            .map(|x| x.2)
            .fold(0.0f32, f32::max);
        let first_100: Vec<_> = crash_window_peaks
            .iter()
            .filter(|x| x.0 >= 38_938.0 && x.0 <= 39_040.0)
            .collect();
        let min_16ms_l = first_100
            .windows(3)
            .map(|w| w.iter().map(|x| x.1).fold(0.0f32, f32::max))
            .fold(1.0f32, f32::min);
        println!(
            "[STAGE517 ROCK CRASH] peak L={max_l:.3} R={max_r:.3}, min_16ms_L(38938..39040ms)={min_16ms_l:.3}"
        );
        assert!(
            max_l > 0.88 && max_r > 0.88,
            "expected full-scale slam, got L={max_l} R={max_r}"
        );
        assert!(
            min_16ms_l > 0.72,
            "rock crash must stay sustained >0.72 across +100 ms (old bug collapsed to 0.270!), got {min_16ms_l:.3}"
        );
    }
}
