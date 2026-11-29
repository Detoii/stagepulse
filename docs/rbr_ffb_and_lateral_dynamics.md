# RBR / NGP Force Feedback Internals & Lateral Dynamics Analysis

Technical findings from reverse-engineering the RBR 1.02 SSE + NGP 7 force-feedback pipeline (`RichardBurnsRally_SSE.exe`, `NGP.dll`) and analyzing lateral/yaw dynamics across all 22 local `.simrec` recordings.

---

## 1. Is FFB Included in RBR NGP Telemetry?

**No.** Neither NGP's 664-byte UDP telemetry packet (`Plugins/NGP/sdk/rbr.telemetry.data.TelemetryData.h`) nor NGP's file-based recorder schema (`[NGP_ALL]` in `Plugins/NGP/Telemetry.ini`) exports steering-column torque, DirectInput FFB force, lateral tire forces, pneumatic trail, or wheel slip angles.

UDP telemetry provides:
- `control.steering` (`-1.0 .. +1.0`) — **post-filter** commanded steering rack fraction (after RBR's Curvature and Speed Fade filter)
- 6-DOF chassis motion: `car.velocities.{surge, sway, heave, roll, pitch, yaw}` and `car.accelerations.{surge, sway, heave, roll, pitch, yaw}`
- Per-corner **vertical** suspension forces (`spring_force`, `damper_force`, `rollbar_force`, `strut_force`, `piston_velocity`)
- Tire state (`pressure`, `tread_temperature`, `current_segment` `0..=7`, per-segment temperature & wear)

---

## 2. Exact RBR + NGP Force Feedback Pipeline

Verified directly from `RichardBurnsRally_SSE.exe` and `Plugins/NGP.dll`:

### 2.1 720.5 Hz Steering Rack Torque (`RichardBurnsRally_SSE.exe`)

1. **Per-step reset (`CCar::Hook`, `0x4E9930`):**
   Zeroes the raw steering rack torque accumulator (`car + 0xADC`) on every 720.5 Hz physics tick before stepping the 4 wheels.
2. **Per-wheel kingpin moment (`sub_53DD30` → `sub_4E6660`):**
   For each wheel with `IsSteered != 0` (`LF`, `RF`), RBR computes the 3D moment about the kingpin axis from the full **3D tire contact force vector** $\mathbf{F}_{\text{tire}}$ (longitudinal + **lateral** + vertical) and **3D tire contact torque vector** $\mathbf{M}_{\text{tire}}$ (which includes **pneumatic trail / self-aligning torque $M_z$**):
   $$\tau_{\text{kingpin}} = \hat{\mathbf{k}} \cdot \Big((\mathbf{r}_{\text{cp}} - \mathbf{r}_{\text{kp}}) \times \mathbf{F}_{\text{tire}} + \mathbf{M}_{\text{tire}}\Big) \cdot \text{leverage}$$
   and accumulates `LF + RF` into `car + 0xADC` via `sub_4E6660`.
3. **Steering ratio & speed-dependent smoothing (`sub_4E7FF0`):**
   Multiplies `car + 0xADC` by the steering column leverage ratio (`*(cfg + 572)`) and applies a speed-dependent low-pass filter ($\alpha \in [0.50, 0.70]$ ramping across $7\text{–}13\text{ m/s}$) into **`car + 0xAEC`** (raw steering column torque, zeroed only during car reset/penalty).
   > Note: `car + 0xAEC` is computed on every 720.5 Hz physics tick regardless of whether DirectInput FFB or a steering wheel is attached.

### 2.2 NGP Non-Linear Scaling & DirectInput Output (`Plugins/NGP.dll`)

1. **Stock RBR vs. NGP scaling (`sub_4E76C0` patched at `0x4918EE` & `0x4919AC` → `NGP.dll` `sub_100421D0`):**
   Stock RBR divided `car + 0xAEC` linearly by `*(cfg + 0x44A0)` (`MaxFFTorque`) and clamped to `[-1, +1]`. NGP replaces both call sites (`sub_4918C0` / `sub_491930`) with an exponential soft-saturation curve:
   $$\text{FFB}_{\text{norm}} = \operatorname{sgn}(\tau)\,\left(1 - 0.975^{\,|\tau| \cdot 100 / \text{ForceFeedbackSensitivity}}\right)$$
   where `ForceFeedbackSensitivity` (`*(cfg + 0x44A0)`) is loaded from `[NGP]` surface/car settings in `RichardBurnsRally.ini` and `common.lsp` (`ForceFeedbackSensitivity_NGP`).
2. **DirectInput `DICONSTANTFORCE` transmission (`sub_1003C410` → `sub_100646B0`):**
   NGP applies `ffbDeadZone` / `ffbDeadZoneThreshold`, scales to `[-10000, +10000]`, and issues a single scalar **`DICONSTANTFORCE`** `SetParameters` call at `ffbRate` (up to `1000 Hz`).
   - RBR sends this effect **only** to the DirectInput device bound to the **Steering** axis (if that device advertises `DIDC_FORCEFEEDBACK`).
   - Because `LF + RF` are summed into one 1D scalar, FFB contains **no left/right corner separation** and **no direct rear-axle grip/slip** (symmetric straight-line braking/acceleration forces cancel).

---

## 3. Verified UDP Lateral & Yaw Sign Conventions

Empirically verified across all 22 local `.simrec` recordings (ratios checked via numerical differentiation of `car.yaw` and `velocities.yaw` to within `±0.07%`):

| Field | Units | Sign Convention | Verified Check |
|---|---|---|---|
| `control.steering` | `-1.0 .. +1.0` | **`> 0` = Right turn**, `< 0` = Left turn | Already **post-filter** (Curvature + Speed Fade applied before UDP emission) |
| `car.velocities.yaw` | **`deg/s`** | **`< 0` = Right turn**, `> 0` = Left turn | `median((d(car.yaw)/dt) / velocities.yaw) = -1.0007` |
| `car.accelerations.yaw` | **`deg/s²`** | **`< 0` = Accelerating right**, `> 0` = Accelerating left | `median((d(velocities.yaw)/dt) / accelerations.yaw) = +1.0007` |
| `car.accelerations.sway` | **`G`** | **`> 0` = Right turn** (rightward centripetal accel) | `corr(steering, sway_g) = +0.468`, `corr(vyaw, sway_g) = -0.769` |
| `(-FL_strut) - (-FR_strut)` | `N` | **`> 0` = Left wheel heavier** (right turn weight transfer) | `corr(steering, FL_load - FR_load) = +0.492` |
| `FL.rollbar_force` | `N` | **`> 0` = Right turn** | `corr(steering, fl_rollbar_force) = +0.402` |

---

## 4. Empirical Findings Across All 22 Local Recordings

### 4.1 Why StagePulse Previously Missed Front Understeer

Before lateral separation, `rbr_ngp.rs` only computed longitudinal wheel slip (`Tire::currentSegment_`) plus a uniform `drift_ratio = |sway| / speed` (`> 0.18`) applied identically to all 4 wheels:
- **`85%–99.7%` of front understeer frames occur with `drift_ratio < 0.18`** (the car plows straight ahead with low body slip angle $\beta$ while the front wheels continue rolling near ground speed).
- Example — **Barak Snow (`stage565`, `t = 43.35–44.95 s`):** 1.6 s pure front plow at `50 km/h`, `steer = -0.81` (full available lock), expected yaw `+42°/s` vs. actual `+0.2..15.6°/s`, `|beta| < 1°`, longitudinal slip `-4.8%..+1.7%` → previously **0% haptic output**.
- Example — **Tarmac Rally3 AWD (`stage341`, `t = 196.55–197.75 s`):** 1.2 s throttle-on push at `74 km/h`, `steer = -0.73`, yaw acceleration flips negative (`+71 → -51°/s²`), actual yaw drops `+47.4 → +28.0°/s` against `+75.0°/s` expected (62% deficit), front tread heating jumps **8×** (`+0.14 → +1.11 K/s`), while `drift_ratio = 0.07` (silent).
- Conversely, during rear oversteer / gravel powerslides (`drift_ratio > 0.18`), smearing `drift_ratio * 65%` onto `FL` and `FR` masked the front/rear frequency separation in the DualSense VCM.

### 4.2 Online Self-Calibrating Bicycle Model & `ayaw` Gating

Because `MaxSteeringLock` spans **2.3×** across installed RSF cars (`0.616` i20 N Rally2 → `1.425` Fiat 131 Abarth) and cornering stiffness varies by surface, steady-state yaw gain follows the textbook understeer-gradient relation:

$$\frac{v_x \, |\text{steer}|}{|\omega_{z,\text{rad}}|} = \text{inv\_K}(v_x) = A + B \cdot v_x^2$$

Key design rules proven by the 22-recording sweep:
1. **Online 2-anchor calibration (`inv_k_lo` at `35–70 km/h`, `inv_k_hi` at `75–145 km/h`):** Learned strictly during calm, grounded, low-G steady turns (`0.10 < |steer| < 0.55`, `|d(steer)/dt| < 1.2/s`, `|beta| < 3.5°`, `brake < 0.08`, `handbrake < 0.05`, `0.15 < |ay_g| < 0.65`, `|ayaw| < 40°/s²`) using sample-rate-independent `dt` time constants.
2. **Mandatory `ayaw` stall gating (`ayaw_aligned < 45°/s²`):** With gamepad `Rise/Fall Rate = Instant`, rapid stick flicks and S-bend transitions create large instantaneous yaw deficits even when the front tires are gripping hard (`ayaw_aligned = 150–290°/s²`). Requiring yaw acceleration in the steered direction to have stalled suppresses **`2.1%–11.7%`** false-positive stick flicks and **`1.1%–13.6%`** counter-steer catches.
3. **Why kinematic yaw deficit beats tire tread heating (`dT_front`) alone:** On high-μ tarmac (`stage341`) and studded snow (`stage259`), `dT_front` jumps `6–8×` during front push while `dT_rear` stays near zero. On cold low-μ black ice (`stage565`), friction power is too low to heat rubber (`dT_front ≈ -0.1 K/s`), whereas kinematic yaw deficit + `ayaw` stall detects ice washout immediately.

### 4.3 Benchmark Summary Across Surfaces & Archetypes

| Recording / Archetype | Surface | Front Understeer (`US%`) | Rear Oversteer (`OS%`) | Flicks Suppressed | Pre-Limit Zone (`NearLim%`) |
|---|---|---:|---:|---:|---:|
| `stage234` 911 SC RS (RWD) | Tarmac | `3.3%` | `10.4%` | `5.5%` | `11.4%` |
| `stage234` FWD Kit Car | Tarmac | `3.4%` | `2.1%` | `3.7%` | `10.8%` |
| `stage341` Rally3 (AWD) | Tarmac | `5.8%` | `2.6%` | `2.1%` | `13.6%` |
| `stage431` 911 SC RS (RWD) | Gravel | `1.9%` | `16.4%` | `5.8%` | `5.1%` |
| `stage431` C3 WRC (AWD) | Gravel | `2.5%` | `15.4%` | `7.1%` | `3.9%` |
| `stage541` Clio Rally3 (AWD) | Gravel | `9.0%` | `12.8%` | `5.5%` | `7.8%` |
| `stage259` FWD Kit Car | Snow | `3.6%` | `5.7%` | `2.4%` | `14.4%` |
| `stage565` Barak Snow (2 runs) | Mixed / Ice | **`8.0–9.0%`** | `13.3–22.2%` | `4.4–5.9%` | **`9.9–11.9%`** |

---

## 5. Remaining Gaps Where True FFB Still Beats Pure UDP (Future Recorder Option)

Pure UDP lateral separation captures full front washout and rear slide with zero extra input plumbing (Linux & Windows). The remaining physical signals that **only** true FFB (`car + 0xAEC` / DirectInput `DICONSTANTFORCE`) can provide are:

1. **Pre-saturation pneumatic-trail lightening (`NearLim%` = `4%–14%` of driving time, highest on Tarmac & Snow):** Tire self-aligning torque $M_z$ peaks *before* peak lateral force and softens ~50–150 ms before yaw actually stalls.
2. **Gentle-angle black-ice drops (`|steer| = 0.08–0.18`):** Expected yaw rate is too small for a yaw-deficit threshold to separate cleanly from road camber/noise, whereas aligning torque drops proportionally.
3. **Lateral front-hub scrub kicks (ruts, snowbank grab, FWD torque steer):** $(\mathbf{r} \times \mathbf{F}_{\text{tire}})$ transmits lateral impulses that vertical suspension dampers miss.

### Live `StagePulsePlugin.dll` Bridge (`:6777`) + Linux Memory Fallback

To capture both **zero-quantization 4-wheel angular velocity (`wheel + 0xEA0`)** and **raw unclipped steering-column torque (`car + 0xAEC`)** in real time without touching `ptrace_scope`, StagePulse ships a passive, hook-free 32-bit Windows RBR plugin in [`plugins/rbr-stagepulse/`](../plugins/rbr-stagepulse/):

- **Pure C (`stagepulse_rbr_plugin.c`):** Explicit 9-slot MSVC 7.1 `__thiscall` `IPlugin` vtable verified against `RichardBurnsRally_SSE.exe`, zero binary hooks, zero C++ runtime dependencies, and 100% fault-safe reads via `ReadProcessMemory(GetCurrentProcess(), ...)` from a background worker thread.
- **Cross-compile on Linux (already built via `zig cc -target x86-windows-gnu`):**
  ```bash
  ./plugins/rbr-stagepulse/build.sh
  # Output: plugins/rbr-stagepulse/dist/StagePulsePlugin.dll (~83 KB PE32 i386 DLL)
  ```
- **Install into RBR (user-controlled — StagePulse never modifies game directories automatically):**
  Copy `plugins/rbr-stagepulse/dist/StagePulsePlugin.dll` into `<RBR>/Plugins/`. No `RichardBurnsRally.ini` edits are required (RBR automatically loads every `Plugins\*.dll` exporting `RBR_CreatePlugin`). Optional `Plugins\StagePulsePlugin.ini` supports `[StagePulse] Host=127.0.0.1` and `Port=6777`.
- **Wire protocol (`SPFB` v2, exact 48-byte packed UDP datagram on `127.0.0.1:6777`, backward-compatible with v1 44-byte):**
  `magic[4] = "SPFB"`, `version: u32 = 2`, `seq: u32`, `ffb_torque_nm: f32`, `ffb_sens: f32`, `ffb_norm: f32`, `wheel_omega: [f32; 4]`, `wheel_contact: [u8; 4]`, `wheel_surface: [u8; 4]`.
- **Exact per-wheel ground surface ID (`wheel + 0x0C04..0x0C10` → `*(*0x01659B70 + 0x24) + 0x18` material table, `352`-byte stride, `*(entry + 12 + 0x148)`):**
  Verified in `RichardBurnsRally_SSE.exe` (`sub_539900` / `sub_520940`) and `Physics\physics.lsp`:
  `0` = Rough/Water/Verge (`DirtGrass`), `1` = Gravel, `2` = Tarmac, `3` = Snow/Ice/Snowwall, `4` = Dirt (`DirtGrass`), `5` = Grass (`DirtGrass`), `0xFF` = airborne/unknown (falls back to StagePulse's damper-jerk + tire-pressure heuristic). Gives instant 1-tick asymmetric shoulder, verge, and black-ice transitions per wheel.
- **Lateral steering-rack / rut / snowbank kicks (`d(ffb_torque_nm)/dt`):**
  Fires front-corner impact pulses (`impact_intensity[0..2]`) on sharp lateral front-hub spikes (`> 18,000 Nm/s` and `> 20 Nm`, gated by `steer_rate < 2.2` to suppress stick flicks), panned left/right via verified torque sign (`dffb > 0` = left front tire struck → `FL 1.0 / FR 0.35`, `dffb < 0` = right front tire struck → `FR 1.0 / FL 0.35`). Captures glancing curb/rut/snowbank hits (`47k–360k Nm/s`) that vertical dampers miss.
- **Automatic fallback chain (`RbrFfbBridge` in `crates/sim-telemetry/src/games/rbr_mem.rs`):**
  1. `StagePulsePlugin.dll` UDP `:6777` (primary — works identically on Windows & Linux/Proton with default `ptrace_scope=1`).
  2. Linux `process_vm_readv` external reader (`RbrMemReader`) if no `:6777` packets are arriving and `ptrace_scope=0`.
  3. Pure-UDP 8-segment wheel speed + bicycle-model lateral separation if neither is active.

### Empirical Live Gains Measured on Paired `.simrec` + `.ffb.csv` Runs

Benchmarked on user's Peugeot 306 Maxi Kit Car runs on **Kolmenjarvet Tarmac 1 (`stage341`)** and **Barak Snow (`stage437`, studded tires `280 kPa`)**:

| Signal / Metric | Pure UDP (8-seg + Yaw) | With `StagePulsePlugin.dll` (`omega` + Raw FFB) | Gain |
|---|---:|---:|---|
| Lockup onset latency (Tarmac / Snow) | `~66–68 ms` | **`~11–12 ms`** | **`54–56 ms` faster** |
| Lockup release latency (Tarmac / Snow) | `~73–75 ms` | **`~12 ms`** | **`61–63 ms` faster** (up to `150 ms` on slow lockups) |
| Calibrated tire radius (`wheel + 0xEA0`) | `0.25 m` segment arc | **`0.3165 m` (Tarmac) / `0.3198 m` (Snow)** | Zero quantization sawtooth (`5 ms` slip EMA vs `18 ms`) |
| Clean mid-G `\|FFB\| / \|steer\|` reference | N/A | **`373 Nm/u` (Tarmac) / `243 Nm/u` (Snow)** | Self-calibrates automatically per car & surface |
| Front understeer washout warning | Yaw-deficit + `ayaw` stall | **FFB stiffness drop (`ratio < 0.66`) fused with UDP** | **`160–240 ms` earlier** on Snow/Ice; `US%` `7.4% → 10.3%` (Tarmac), `2.2% → 9.9%` (Snow) |

> **Verified RBR memory quirks:**
> - Left wheels (`FL`, `RL`) report positive forward `wheel + 0xEA0` (`+70 rad/s`), while right wheels (`FR`, `RR`) report negative forward (`-70 rad/s`); StagePulse always uses `omega.abs()`.
> - Stock RBR `Tire*` fields (`fx`, `fy`, `mu`, `grip`, `fcomb`, `tlong`) remain `0.0` under NGP 7 because NGP replaces the stock tire solver, so the `SPFB` plugin packet omits them and streams only active live physics (`car + 0xAEC`, `cfg + 0x44A0`, `wheel + 0xEA0`, `wheel + 0xEBC`).
> - `wheel + 0x9F0` and `wheel + 0xA00` are temporary per-step accumulators zeroed at end of each tick (`sub_539A90`).
