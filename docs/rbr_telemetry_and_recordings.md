# RBR NGP Telemetry, `.simrec` / `.imu.csv` Formats & Car/Surface Findings

Reference guide for analyzing StagePulse captures and working with Richard Burns Rally (NGP / RallySimFans) UDP telemetry — covering binary and CSV schemas, exact 664-byte struct offsets, verified NGP physics quirks, car/surface fingerprints, and runnable Python snippets.

## 1. Recording storage & file formats

Live recordings write to a per-user directory independently of the launch working directory:

| OS | Default recordings directory |
| --- | --- |
| Linux | `$XDG_DATA_HOME/stagepulse/recordings` (defaults to `~/.local/share/stagepulse/recordings` if unset or empty) |
| Windows | `%LOCALAPPDATA%\Detoii\StagePulse\data\recordings` |

An absolute `recordings_dir` override in `config.toml` applies to manual and automatic recording, replay discovery, and HIL commands with omitted output paths. Configure or open the directory under **Overlay & Diagnostics → Recording & Replay** (click **Save Config** to persist; see [recording storage](getting_started.md#recording-storage) for TOML examples and migration notes). Existing captures are not moved automatically, an active recording finishes in its original folder after a path change, and replay discovery lists `.simrec` files directly inside the applied folder without searching the repository checkout or working directory.

When `auto_record_live = true` (or manual recording is active), StagePulse writes a paired `.simrec` and `.imu.csv` using a shared monotonic millisecond clock relative to capture start. Auto-recordings split on stage or car changes, flush and close after **5 s** of UDP inactivity, and use `rbr_stage<stage_id>_car<car_id>_<timestamp>.{simrec,imu.csv}` (manual sessions use `stagepulse_session_<timestamp>.{simrec,imu.csv}`). A `.ffb.csv` sidecar is created lazily whenever bridge samples arrive (`§1.3`). Keep matching sidecars together under the same basename so replay can load `.ffb.csv`.

If a capture or sidecar already occupies a basename, StagePulse appends `_1`, `_2`, and so on before the extension and uses that reserved basename across all sidecars. Recording files open exclusively and are never truncated.

### Matching samples across files

Because the three streams run at different rates, joining them by row index misaligns events:

| Stream | Alignment rule |
| --- | --- |
| Live `.simrec` | Preserve file order. Every accepted packet in one receive batch shares a `timestamp_ms`; use differences in `total_steps` within a run for exact physics intervals. |
| Live `.imu.csv` | Align by `timestamp_ms` relative to capture start. The controller worker timestamps each drained HID batch together, so repeated timestamps are expected; a header-only file means no IMU samples arrived. |
| Live `.ffb.csv` | At most one row per non-empty receive batch, tagged with the last packet's `total_steps` when a bridge sample is present. Replay steps through sorted rows by `total_steps` and accepts samples within 60 steps. |
| `--hil-replay` CSV | `sim_time_ms` tracks the cursor in the source recording (a slice starting at `5 s` begins near `5,000 ms`), while the IMU columns reflect the new hardware run. |

Live captures are written by the [engine](../crates/app/src/runtime.rs), and [recorder.rs](../crates/sim-telemetry/src/recorder.rs) loads the full `.simrec` alongside any matching `.ffb.csv` sibling (missing or unreadable FFB data falls back to UDP estimators; original `.imu.csv` traces are for offline analysis only).

### 1.1 Binary `.simrec` format (`crates/sim-telemetry/src/recorder.rs`)

All multi-byte integers are **little-endian**:

| Section | Offset | Type | Value / meaning |
| --- | ---: | --- | --- |
| File header (12 B) | `0..8` | `[u8; 8]` | Magic `b"STGPULSE"` |
| | `8..12` | `u32 LE` | Format version (`1`) |
| Frame header (12 B, repeated) | `+0..+8` | `u64 LE` | `timestamp_ms` since recording start |
| | `+8..+12` | `u32 LE` | `payload_len` (normally `664` for RBR NGP) |
| Frame payload | `+12..+12+len` | `[u8; len]` | Raw UDP datagram bytes (exact `RawTelemetryData`) |

### 1.2 Live `.imu.csv` sidecar format (`crates/app/src/runtime.rs`)

The [controller worker](../crates/app/src/runtime/device_io.rs) drains up to 256 HID reports per poll ([input.rs](../crates/dualsense-proto/src/input.rs) supports USB `0x01` and Bluetooth `0x31`), dropping samples with a warning if the 1,024-entry recording queue fills.

Header:

```text
timestamp_ms,gyro_x,gyro_y,gyro_z,accel_x,accel_y,accel_z,accel_mag,l2_raw,r2_raw,left_vcm,right_vcm
```

- `timestamp_ms`: Shared recording clock (`u64` ms). Each row is one HID sample (`~1 kHz` on native USB).
- `gyro_x/y/z`, `accel_x/y/z`: Raw signed `i16` DualSense IMU axes from the common HID payload (`common[15..27]`), with accelerometer scale **`8,192 LSB = 1.0 g`** (resting magnitude `~8,192–8,550 LSB`).
- `l2_raw`, `r2_raw`: Raw `0..255` analog trigger readings from the HID report.
- `left_vcm`, `right_vcm`: Peak synthesized VCM drive amplitude (`0.0..1.0`) from the PipeWire/WASAPI 4-channel DSP callback (`ch2` / `ch3`).

> [!IMPORTANT]
> **Always compute 3-axis vector deviation rather than `accel_mag` alone.** With the controller resting flat (or held upright), gravity sits primarily on `accel_y` (`~8,380 LSB`), while the VCM voice coils vibrate mainly in the **lateral `X`/`Z` plane** perpendicular to gravity. `std(accel_mag)` captures only the gravity-aligned projection (`~1/7th` of true vibration amplitude). Subtract the resting/mean `(ax0, ay0, az0)` vector and compute $\sqrt{(a_x - a_{x0})^2 + (a_y - a_{y0})^2 + (a_z - a_{z0})^2}$.

### 1.3 Live `.ffb.csv` sidecar format (`crates/sim-telemetry/src/games/rbr_mem.rs`, `crates/app/src/runtime.rs`)

Opened lazily whenever `StagePulse Plugin.dll` (`SPFB` on `:6777`) or the Linux `process_vm_readv` fallback provides live RBR memory samples during capture.

Header (`FFB_CSV_HEADER`):

```text
timestamp_ms,total_steps,ffb_torque_nm,ffb_sens,ffb_norm,fl_omega,fl_contact,fl_fx,fl_fy,fl_mu,fl_grip,fl_fcomb,fl_tlong,fr_omega,fr_contact,fr_fx,fr_fy,fr_mu,fr_grip,fr_fcomb,fr_tlong,rl_omega,rl_contact,rl_fx,rl_fy,rl_mu,rl_grip,rl_fcomb,rl_tlong,rr_omega,rr_contact,rr_fx,rr_fy,rr_mu,rr_grip,rr_fcomb,rr_tlong,fl_surf,fr_surf,rl_surf,rr_surf
```

- `timestamp_ms`, `total_steps`: Shared recording clock (`u64` ms) and RBR physics step counter matching `.simrec`.
- `ffb_torque_nm`, `ffb_sens`, `ffb_norm`: Raw steering-column torque (`car + 0xAEC`), `ForceFeedbackSensitivity`, and NGP-scaled normalized FFB (`[−1, +1]`).
- `<corner>_omega`, `<corner>_contact`, `<corner>_surf`: Continuous wheel angular velocity (`rad/s`), ground-contact flag, and exact RBR material `Type` (`0..=5`, or `255` when airborne/unknown). Stock RBR `fx/fy/mu/grip/fcomb/tlong` fields stay `0.0` under NGP 7.

### 1.4 Offline `--hil-replay` CSV format (`crates/app/src/main.rs`)

Header:

```text
sim_time_ms,gyro_x,gyro_y,gyro_z,accel_x,accel_y,accel_z,accel_mag,left_vcm,right_vcm,imp_fl,imp_fr,imp_rl,imp_rr
```

Uses the same IMU units as live `.imu.csv`, adding the replay timeline cursor (`sim_time_ms`) and the 4-corner parsed `impact_intensity[0..4]` (`0.0..1.0`).

## 2. RBR NGP 664-byte UDP packet layout (`crates/sim-telemetry/src/games/rbr_ngp.rs`)

Default port: **UDP `6776`** at a nominal **`720.5 Hz`** (`1` physics step per datagram, `dt ≈ 1.388 ms`). Strictly `#pragma pack(push, 1)`, **little-endian**, **664 bytes** total (compile-time asserted against `rbr.telemetry.data.TelemetryData.h`).

### 2.1 Top-level struct offsets (`0..152`)

| Offset | Size | Field | Type | Units & notes |
| ---: | ---: | --- | --- | --- |
| `0` | 4 | `total_steps` | `u32` | Monotonic physics tick counter (`720.5 Hz`); freezes only when paused and keeps ticking past the finish line |
| `4` | 4 | `stage.index` | `i32` | RBR / RSF stage ID |
| `8` | 4 | `stage.progress` | `f32` | Stage distance progress (`m`) |
| `12` | 4 | `stage.race_time` | `f32` | Stage clock (`s`) — render-rate stepped (`~240–300 FPS`), jumps `+35 s` on penalties, and freezes after finish (`§3`) |
| `16` | 4 | `stage.drive_line_location` | `f32` | Position along driveline (`m`) |
| `20` | 4 | `stage.distance_to_end` | `f32` | Remaining distance to finish (`m`) |
| `24` | 4 | `control.steering` | `f32` | `−1.0 .. +1.0` |
| `28` | 4 | `control.throttle` | `f32` | `0.0 .. 1.0` |
| `32` | 4 | `control.brake` | `f32` | `0.0 .. 1.0` |
| `36` | 4 | `control.handbrake` | `f32` | `0.0 .. 1.0` |
| `40` | 4 | `control.clutch` | `f32` | `0.0 .. 1.0` |
| `44` | 4 | `control.gear` | `i32` | **`0 = Reverse`, `1 = Neutral`, `2 = 1st`, `3 = 2nd`, ..., `7 = 6th`** |
| `48` | 4 | `control.footbrake_pressure` | `f32` | Hydraulic footbrake pressure |
| `52` | 4 | `control.handbrake_pressure` | `f32` | Hydraulic handbrake pressure |
| `56` | 4 | `car.index` | `i32` | Car slot (the 22 baseline runs used `6`; other captures use `5`, etc.) |
| `60` | 4 | `car.speed` | `f32` | **Signed driven-wheel speedometer (`km/h`)**, not true ground speed |
| `64` | 12 | `car.position_{x,y,z}` | `3×f32` | World position (`m`) |
| `76` | 12 | `car.{roll,pitch,yaw}` | `3×f32` | Orientation |
| `88` | 24 | `car.velocities` | `6×f32` | `[surge, sway, heave, roll, pitch, yaw]` — linear velocities in **`m/s`** (true 3D ground velocity) |
| `112` | 24 | `car.accelerations` | `6×f32` | `[surge, sway, heave, roll, pitch, yaw]` — linear accelerations in **`G`** (not `m/s²`) |
| `136` | 4 | `car.engine.rpm` | `f32` | Engine RPM |
| `140` | 12 | `car.engine.{rad,cool,eng}_temp` | `3×f32` | Temperatures in **Kelvin** (`°C = K − 273.15`) |
| `152` | 512 | `car.suspensions[4]` | `4×128 B` | Corner order: **`0 = FL (LF)`, `1 = FR (RF)`, `2 = RL (LB)`, `3 = RR (RB)`** |

### 2.2 Per-corner `RawSuspension` layout (`128 B` each, base = `152 + corner * 128`)

| Rel offset | Size | Field | Type | Units & sign convention |
| ---: | ---: | --- | --- | --- |
| `+0` | 4 | `spring_deflection` | `f32` | Meters — **larger = droop/extension** (`~0.29–0.45 m`), **smaller = bumpstop compression** (`~0.07–0.11 m`) |
| `+4` | 4 | `rollbar_force` | `f32` | Newtons |
| `+8` | 4 | `spring_force` | `f32` | Newtons — **positive under load** (`~+3,500 N` ride, `<= 50 N` at full droop/airborne) |
| `+12` | 4 | `damper_force` | `f32` | Newtons |
| `+16` | 4 | `strut_force` | `f32` | Newtons — **negative under ground compression** (`~−3,500 N` ride, `−71,500 N` hard hit, `>= −50 N` airborne) |
| `+20` | 4 | `helper_spring_is_active` | `i32` | `0` or `1` |
| `+24` | 4 | `damper.damage` | `f32` | Damage scalar |
| `+28` | 4 | `damper.piston_velocity` | `f32` | `m/s` — **negative = compression** (`−0.50 .. −4.5 m/s` on curbs, ruts, and landings), positive = rebound |
| `+32` | 12 | `wheel.brake_disk` | `3×f32` | `[layer_temp (K), temp (K), wear]` |
| `+44` | 4 | `wheel.tire.pressure` | `f32` | **Pascals (`Pa`)** (`220,000 Pa = 220 kPa = 2.20 bar`) |
| `+48` | 12 | `wheel.tire.{temp,carcass,tread}` | `3×f32` | Temperatures in **Kelvin** (`°C = K − 273.15`) |
| `+60` | 4 | `wheel.tire.current_segment` | `u32` | **`0..=7`** — 8 radial segments around the tire circumference (used to estimate `720 Hz` wheel speed) |
| `+64` | 64 | `wheel.tire.segments[8]` | `8×(2×f32)` | Per-segment `[temperature (K), wear]` |

## 3. Verified NGP physics quirks & gotchas

> [!NOTE]
> For RBR/NGP force-feedback internals (`car + 0xAEC`, NGP `1 − 0.975^x` DirectInput scaling), verified lateral/yaw sign conventions, and understeer vs. oversteer benchmarks, see [RBR/NGP Force Feedback & Lateral Dynamics](rbr_ffb_and_lateral_dynamics.md).

Every behavior below was verified directly against `720.5 Hz` RSF stage recordings:

1. **Treat `car.index` as a slot, not a unique car ID:** Multiple RSF car models share the same slot. StagePulse splits automatic recordings on slot changes; see `§5` for inferring drivetrain and class from telemetry.
2. **Never use `car.speed` as ground speed:** `car.speed` is the signed driven-wheel speedometer (negative in reverse) — it spikes under wheelspin (e.g., `45.4 km/h` at `2.8 km/h` ground speed in 1st gear) and drops to `0` on lockups. Always compute true 3D ground speed from `car.velocities`: $\sqrt{\text{surge}^2 + \text{sway}^2 + \text{heave}^2} \times 3.6$.
3. **Three `stage.race_time` traps — derive `dt` strictly from `total_steps`:**
   - **Render-rate stepping (`~1.5×` clock inflation):** `stage.race_time` updates only at the graphics frame rate (`~240–300 FPS`), leaving **`57–61%`** of `720.5 Hz` packets with `raw_drt == 0.0`. Mixing a `dsteps / 720.5` fallback on zero-`drt` ticks with the full multi-tick `raw_drt` jump on render frames inflates `sim_time` by **`1.48×–1.54×`**, making wheel speed read `~33%` slow and injecting **`~−29%` phantom lockup** (plus continuous R2 `rear_lock` chatter).
   - **Call-For-Help and cut penalties:** `stage.race_time` jumps instantaneously by **`+35.00 s`** (or other large deltas).
   - **Post-finish freeze:** Crossing the finish line freezes `stage.race_time` while the car keeps rolling and `total_steps` keeps incrementing at `720.5 Hz`.
   - **Solution (`NgpTelemetryState`):** Compute `dt = (dsteps as f32 / 720.5).clamp(0.0, 0.25)` strictly from `total_steps` on every unpaused tick, detect pause via `total_steps == prev_steps`, and reset estimator state on stage restarts (`race_time + 0.5 < last_race_time` or `total_steps < prev_steps`).
4. **Inverted suspension signs & exact strut force balance:**
   - `strut_force` is **negative** under load (`−3,500 N` ride; `−25,000 .. −71,500 N` slams) and `>= −50 N` (often slightly positive `+200 N` on the droop stop) when airborne.
   - **Exact NGP identity (`0.0 N` residual across all cars):** $-\text{strut\_force} \equiv \text{spring\_force} - \text{damper\_force} + \text{rollbar\_force}$, where `spring_force` includes bumpstop rubber spring force and `-damper_force` includes bumpstop rubber damping (`DampingBumpRubber`) once `spring_deflection <= InnerBumpRubberPos`.
   - `spring_deflection` is **larger at droop** (`~0.29–0.45 m`) and **smaller at bumpstop** (`~0.07–0.16 m`). Because modern long-travel AWD cars reach `0.45–0.47 m` droop while vintage cars stop at `0.245–0.32 m`, normalize per corner using adaptive `[bump_defl, droop_defl]` bounds.
   - `damper.piston_velocity` is **negative during compression** (`comp_vel = (-piston_velocity).max(0.0)`).
5. **Chassis G-shock sign conventions (`car.accelerations` is in `G`):**
   - Hard rally driving stays at `p99.9 <= 2.7 G`, while berm, tree, wall, nose, and roof hits spike to **`12 .. 1,894 G`** even without bottoming the struts. Per-corner shock triggers above **5.5 G**, and the directional left/right `chassis_crash` channel triggers above **6 G** with logarithmic scaling.
   - `surge < 0` (rearward deceleration) → **frontal impact**.
   - `sway > 0` (rightward chassis acceleration) → **left-side impact** (wall or berm pushes car right); `sway < 0` → **right-side impact**.
6. **Wheel speed & slip from `Tire::currentSegment_` (`0..=7`):**
   - Pure NGP UDP omits continuous angular velocity (`rad/s`), exposing only the `0..=7` radial contact segment at `720.5 Hz` (`~1/8` revolution `≈ 0.25 m` arc length).
   - Auto-calibrate `seg_length_m` (clamped `0.20..0.28 m`) strictly during straight-line, low-G coasting (`!airborne`, `strut_f < −500 N`, `v > 10 m/s`, `|steer| < 0.10`, `|ax| < 0.22 G`, `|ay| < 0.22 G`, `throttle < 0.15`, `brake < 0.02`, `handbrake < 0.02`, `drift_ratio < 0.08`, `seg_steps == 1`), averaging L/R per axle (`FL == FR`, `RL == RR`) so cornering never biases left vs. right circumference.
   - When `seg_steps == 0` under braking, upper-bound wheel speed by `seg_length_m / since_last_change` to detect lockups.

## 4. Empirical surface classification & impact calibration

Validated across **22 baseline recordings** (`~4.5M+` frames, `100%` accuracy on pure Tarmac, Gravel, and Snow stages):

### 4.1 Auto surface classifier (`rbr_ngp.rs`)

A manual surface override takes precedence for all wheels. In **Auto**, the [NGP parser](../crates/sim-telemetry/src/games/rbr_ngp.rs) prefers recognized per-wheel material IDs from the live bridge or `.ffb.csv` sidecar. Whenever a material ID is missing or unknown (`255`), it falls back to these UDP estimators:

1. **Studded snow via tire pressure:**
   - Rule: **`min(FL, FR, RL, RR) tire pressure > 242 kPa`** (`242,000 Pa`).
   - **Why `min` across all four corners matters:** Narrow studded snow tires run `259–309 kPa` on every corner (even vintage 911 SC RS fronts sit at `259 kPa` with rears at `303–309 kPa`). On dry Tarmac or Gravel, rear-engine 911 SC RS rears heat up to **`272–277 kPa`** while fronts stay at **`199–204 kPa`**, and FWD Kit Car fronts reach **`234–243 kPa`** while rears stay at **`195–219 kPa`**. Taking the 4-wheel minimum stays `<= 222 kPa` on all Tarmac/Gravel runs and `>= 259 kPa` on all Snow runs — putting `242 kPa` cleanly in the middle of a **37 kPa** gap.
   - Because rutted snow stages can reach high roughness (`Jerk50 = 0.0109` on stage 437), checking studded tire pressure first keeps them classified as `Snow` while `surface_roughness` modulates crunch intensity.
2. **Gravel vs. Tarmac via `720 Hz` damper jerk (`|d(piston_velocity)/tick|`):**
   - Smoothed with a `0.35 s` EMA while grounded and above `20 km/h`:
     - **Snow:** median `0.0028–0.0036` (up to `0.0109` on rough icy ruts)
     - **Tarmac:** median `0.0043–0.0073`
     - **Gravel:** median `0.0143–0.0226` (**3–4×** tarmac)
     - **Threshold:** `pv_jerk_ema > 0.0090` → `Gravel`, otherwise `Tarmac`.
   - **Mixed winter stages (e.g., Barak Snow `stage565` on Tarmac Dry/Wet tires):** Pressures sit at `196–199 kPa` and `pv_jerk_ema` hovers near `0.0084–0.0091`, transitioning per corner between `Tarmac` (asphalt/black ice) and `Gravel` (snow-on-gravel shoulders) as the car crosses patches.
3. **Load-weighted `dominant_surface()`:** Single-surface badges (HUD and Bluetooth fallback) vote only across grounded corners (`!wheel_airborne`) so an unloaded or curb-hopping wheel never flickers the stage surface badge.

### 4.2 Impact, rut, and curb calibration

- Normal cross-stage `p95` compression velocity stays `<= 0.47 m/s` on Rally3, Group B, and Kit cars (up to `0.68 m/s` on long-travel WRC 1.6L blow-off dampers).
- **Car-adaptive per-axle bottom-out threshold (`rbr_ngp.rs`):** Because static + aero corner loads span **3.23×** across the 102-car RSF roster (`1,416 N` Trabant rear to `4,580 N` Impreza N14 front / `4,150+ N` WRC 1.6L aero rear), `NgpTelemetryState` tracks a symmetric per-axle `[front, rear]` nominal load `axle_nom_load` (clamped `1,200..6,500 N`) by averaging Left and Right grounded strut forces during calm frames (`|ax| < 0.20 G`, `|az| < 0.30 G`, `|pv| < 0.20 m/s`, `τ = 3.0 s`, seeded immediately on the first calm grounded frame).
  - Averaging L and R per axle cancels lateral weight transfer and road camber (preserving strict L/R symmetry) while naturally absorbing cruising downforce on WRC and Rally2 cars.
  - Bottom-out onset: **`2.80 × axle_nom_load`** (normalized over **`4.30 × axle_nom_load`**, reaching `1.0` at `7.10 G`, `powf(0.80)`) — yielding `9,036..22,912 N` on the median `3,227 N` RSF car, `3,965..10,054 N` on the `1,416 N` rear corner, and `12,824..32,518 N` on the `4,580 N` front corner.
  - HUD and trigger `load_norm` scale from the same axle baseline: `(-strut_f) / (2.60 × axle_nom_load)`.
- Secondary impact channels: `comp_vel > 0.48 m/s` (normalized over `1.35 m/s`, `powf(0.75)`) and chassis G-shock `total_g > 5.5 G` (over `20 G`).
- **Peak-latching invariant:** 1–2 tick rut spikes at `720.5 Hz` disappear between `poll_batch()` / `SimRecPlayer::step()` and the `187.5 Hz` (`5.33 ms`) audio callback unless peak-latched at every handoff (`batch_peak_impact` and `AudioMetersAtomic::latch_impacts`).

## 5. Car, drivetrain & tire fingerprints (22 baseline runs)

When multiple car models share the same `car.index` slot, these empirical signatures identify engine placement, driven axle, tire compound, and suspension class:

| Car archetype (observed examples) | Static front weight (`F_wt%`) | Tire pressure bias (`FL / RL kPa`) | Tread temp delta (`T_front − T_rear`) | Peak RPM / top gear | Deflection range (`bump..droop m`) | Key physics signature |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| **Front-engine FWD** (F2 Kit Car / Rally4) | **`59.4–64.3%`** | **Front higher** (`232/195` T, `243/218` G, `293/270` S) | **`+22 °C to +36 °C`** (fronts much hotter) | `8,516–9,629` / 6-spd (`gear=7`) | `0.089..0.291` | Front-heavy, strong front tire heating, front wheelspin under throttle (`car.speed` tracks fronts), low-drag rear coasting ideal for circumference calibration |
| **Rear-engine RWD** (Group B Porsche 911 SC RS) | **`40.4–42.8%`** | **Rear much higher** (`204/272` T, `199/251` G, `259/303` S) | **`−12 °C to −24 °C`** (rears much hotter) | `8,227–8,283` / 5-spd (`gear=6`) | `0.089..0.291` | Rear-heavy; warm dry-tarmac rears exceed `270 kPa` while fronts stay near `200 kPa` (requires 4-wheel `min` for snow detection) |
| **Mid-engine RWD** (Group B / Historic Mid-RWD) | **`41.2–44.8%`** | **Rear slightly higher** (`190/214` G) | **`−14 °C to −17 °C`** | `8,241–8,259` / 5-spd (`gear=6`) | `0.090..0.291` | Rear-biased weight and rear heating, high top speed (`179–194 km/h` on fast gravel) |
| **Front-engine RWD** (Fiat 131 Abarth Gr.4) | **`48.7%`** | Symmetric (`219/221` G) | **`−8.7 °C`** (rears hotter) | `8,626` / 5-spd (`gear=6`) | `0.074..0.291` | Near-50/50 weight, symmetric pressures, rear propulsion heating and wheelspin |
| **Front-engine AWD** (Clio / Fiesta Rally3, Classic AWD) | **`54.3–58.9%`** | Symmetric (`207/200` T, `226/221` G, `280/278` S) | **`+2 °C to +14 °C`** (up to `+23 °C` under tarmac braking) | `7,413–8,346` / 5-spd (`gear=6`) | `0.072..0.345` | Mild front weight bias, symmetric pressures, 4-wheel traction, front-biased braking heat |
| **Mid/balanced long-travel AWD** (WRC / Rally1 / Modern AWD) | **`46.7–48.8%`** | Even (`222/223` G) | **`−0.3 °C to +0.6 °C`** (balanced) | `8,549` / 6-spd (`gear=7`) | **`0.109..0.453`** | Near-50/50 weight, balanced 4-wheel temps/pressures, **`~1.5×` longer suspension droop (`0.45 m`)**, `194–202 km/h` gravel speeds |

### 5.1 Catalog of recorded stages in local `recordings/`

This table catalogs the gitignored baseline fixtures used in development. Optional regression tests read these files from the checkout's `recordings/` folder and skip automatically when absent; new live captures write to the user recordings folder (`§1`).

| Stage ID | Stage & surface notes | Recorded car archetypes | Observed `Jerk50` |
| ---: | --- | --- | ---: |
| `33`, `34` | Gravel stages (`stage34` also used for long runs) | Rear-engine RWD (911 SC RS), FWD Kit Car | `0.0186–0.0197` |
| `234` | Warthog East-West **Tarmac** | Rear-engine RWD (911 SC RS), FWD Kit Car | `0.0064–0.0073` |
| `259` | **Snow** stage | Rear-engine RWD (911 SC RS), FWD Kit Car | `0.0028–0.0031` |
| `339` | Gravel stage | Front-engine AWD (Rally3) | `0.0205` |
| `341` | Tarmac stage (includes `122.96 s`, `426 ms` jump touchdown) | Front-engine AWD (Rally3) | `0.0049` |
| `431`, `547` | **Inland Road 2022** (NZ, right-sloping camber `+0.6°..+1.3°` on straights) & **Hokkara Gravel** (FI) — paired 3-car A/B/C runs with `.imu.csv` | Clio 16S Williams GrpA (`64%` F, 6-spd), Porsche 911 SC RS GrpB (`43%` F, 5-spd), Citroen C3 WRC 2017 (`49%` F + `3,700` DF, `0.45 m` droop, 6-spd) | `0.0144–0.0226` |
| `437` | Rough / icy **Snow** stage | Front-engine AWD (Rally3, `280 kPa` studs) | `0.0109` |
| `534` | Kenya Safari **Gravel** (heavy washboard ruts + finish radiator hit, with `.imu.csv`) | Front-engine RWD (Fiat 131 Abarth) | `0.0167` |
| `538` | **Snow** stage | Front-engine AWD (Rally3, `280 kPa` studs) | `0.0036` |
| `541` | Limnis Plastiras **Gravel** (2 runs) | Front-engine AWD (Clio Rally3) | `0.0143–0.0153` |
| `565` | Barak Snow — **Mixed** `~50/50` Tarmac + Black Ice + Snow-on-Gravel on Tarmac tires | Classic / Front-engine AWD (`196–199 kPa`) | `0.0084–0.0091` |

## 6. RBR / RSF car physics config survey (`rsfdata/cars/` & `cars_data.json`)

A read-only survey of NGP car physics files (`common.lsp`, `gravel.lsp`, `tarmac.lsp`, and `setups/d_{tarmac,gravel,snow}.lsp` across 8 installed NGP cars) plus the full **102-car RSF catalog** (`rsfdata/cache/cars_data.json`) established physical bounds for StagePulse's auto-calibration and thresholds:

### 6.1 Installed NGP car physics matrix (`rsfdata/cars/`)

| Car (`rsfdata/cars/`) | Mass (`kg`) | Static corner `F / R` (`N`) | Aero DF `F / R` (`_NGP`) | Gravel travel (`Inner..Outer`, span) | Gravel spring `F / R` (`N/m`) | Hi-speed blow-off (`Break`) | Gravel bumpstop spring `F_bs` `F / R` (`N`) | Gravel tire `R` (`seg_len`) | `RPMLimit` | Default pressures `T / G / S` (`kPa`) |
| --- | ---: | ---: | ---: | --- | ---: | --- | ---: | --- | ---: | --- |
| **Citroen C3 WRC 2017** | `1,391` | `3,357 / 3,464` | **`1800 / 1900`** | **`0.160..0.470 m` (`310 mm`)** | `27.2k / 28.0k` | `3060 / 3130` (`0.30 m/s`) | `5,603 / 5,824` | `0.325 m` (`0.255 m`) | `8,500` | `200 / 220 / 280` |
| **Hyundai i20 N Rally2** | `1,431` | `3,876 / 3,141` | `1395 / 1705` | `0.160..0.410 m` (`250 mm`) | `22.4k / 17.6k` | `3000 / 2360` (`0.30 m/s`) | `6,630 / 5,280` | `0.315 m` (`0.247 m`) | `7,500` | `200 / 220 / 280` |
| **Ford Fiesta Rally3** | `1,410` | `4,013 / 2,906` | `0 / 0` | `0.120..0.370 m` (`250 mm`) | `40.8k / 29.2k` | `4080 / 2930` (`0.30 m/s`) | `7,997 / 5,782` | `0.305 m` (`0.240 m`) | `7,500` | `200 / 220 / 280` |
| **Renault Clio Rally3** | `1,410` | `3,991 / 2,927` | `180 / 220` | `0.120..0.325 m` (`205 mm`) | `34.0k / 30.0k` | `3730 / 2980` (`0.30 m/s`) | `7,684 / 6,300` | `0.295 m` (`0.232 m`) | `7,400` | `200 / 220 / 280` |
| **Peugeot 306 Maxi Kit Car** | `1,160` | `3,502 / 2,189` | `200 / 300` | `0.160..0.320 m` (`160 mm`) | `35.6k / 22.0k` | `3220 / 1980` (`0.30 m/s`) | `4,664 / 2,926` | `0.315 m` (`0.247 m`) | `9,600` | `220/200 \| 220 \| 280` |
| **Porsche 911 SC RS GrpB** | `1,160` | `2,440 / 3,250` | `100 / 300` | `0.150..0.320 m` (`170 mm`) | `20.0k / 26.0k` | none (`0`) | `3,300 / 4,680` | `0.313 m` (`0.246 m`) | `8,200` | `200/260 \| 200/240 \| 260/300` |
| **Renault Clio 16S Williams** | `1,190` | `3,744 / 2,096` | `0 / 0` | `0.140..0.320 m` (`180 mm`) | `44.0k / 24.8k` | none (`0`) | `6,072 / 3,422` | `0.285 m` (`0.224 m`) | `8,500` | `240/220 \| 240/220 \| 280/260` |
| **Fiat 131 Abarth Grp4** | `1,230` | `3,011 / 3,023` | `0 / 0` | `0.160..0.320 m` (`160 mm`) | `24.4k / 24.4k` | none (`0`) | `3,782 / 4,636` | `0.285 m` (`0.224 m`) | `8,600` | `200 / 220 / 280` |

### 6.2 Full 102-car RSF roster envelope (`rsfdata/cache/cars_data.json`)

- **Static corner weight span (204 axles across 102 cars):** **`1,416 N`** (*Trabant P 800 RS GrpA*, `780 kg`, `63% F`, rear) → **`3,227 N`** median → **`4,580 N`** (*Subaru Impreza N14 N4*, `1,610 kg`, `58% F`, front) — a **3.23×** spread.
  - Lightest extremes: *Trabant P 800 RS* (`1,416 N` R), *Fiat 126 Grp2* (`1,573 N` F), *Skoda Favorit 136 L* (`1,704 N` R), *Peugeot 106 Rallye* (`1,715 N` R), *Renault 5 GT Turbo* (`1,768 N` R), *Skoda 130 LR* (`1,901 N` F).
  - Heaviest extremes: *Impreza N14 N4* (`4,580 N` F), *Evo IX N4* (`4,464 N` F), *Lancia Delta HF 4WD* (`4,326 N` F), *Impreza N15 / Evo IX / Evo X R4* (`4,321 N` F), *Porsche 911 GT3 RS RGT* (`4,279 N` R), plus high-aero *WRC 1.6L* (`~4,150+ N` cruising rear at stage speed).

### 6.3 Key engineering takeaways validated for StagePulse

1. **Strict lateral car symmetry:** Every surveyed NGP car has `vecCenterOfGravity.x == 0.0` and identical left/right springs, dampers, bump rubbers, geometry, and tire pressures — confirming persistent L/R telemetry bias comes from stage camber, line, or damage rather than the car model, and justifying symmetric per-axle averaging for `seg_length_m` and `axle_nom_load`.
2. **Tire circumference calibration bounds (`0.20..=0.28 m`):** Effective gravel radius (`CarcassRadius_NGP + TreadDepth_NGP`) spans `0.285–0.325 m`, giving $\text{seg\_len} = 2\pi R / 8 = 0.224\text{–}0.255\text{ m}$ across all 8 cars — well centered inside `[0.20, 0.28] m`.
3. **Studded-snow pressure gap (`242 kPa`):** Across all 8 default setups, `min(FL, FR, RL, RR)` stays `<= 220 kPa` on Tarmac/Gravel (even with 911 SC RS rears at `240–260 kPa` or Clio Williams fronts at `240 kPa`) and `>= 260 kPa` on Snow (`260–300 kPa`), leaving a clean **40 kPa** static margin.
4. **Why high-aero WRC cars ran hot under fixed thresholds:** The *Citroen C3 WRC 2017* combines `3,700` total aero downforce (`+1,800–2,000 N` vertical load at `170–202 km/h`, lifting cruising total strut load to `15.4–15.6 kN`), **310 mm** of gravel travel (nearly `2×` historic/Kit cars), soft `27.2/28.0 kN/m` gravel springs, and a `0.30 m/s` high-speed damper blow-off valve. Moving bottom-out onset to **`2.80 × axle_nom_load`** aligns onset to `1.3×–2.2×` pure static bumpstop spring force `F_bs` across all 8 `.lsp` models and equalized Hokkara Gravel bottom-out rates across C3 WRC (`1.03%`), 911 SC RS (`0.65%`), and Clio Williams (`0.70%`) — down from a `4×` spread (`0.40%..1.63%`) under the old `8,800 N` constant.
5. **`RPMLimit` spread (`7,400–9,600 RPM`):** Confirms adaptive `peak_rpm` tracking is necessary for shift LEDs and rev-limiter trigger pulses across car classes.

## 7. Copy-paste Python analysis snippets

Both snippets use the Python standard library only. `iter_simrec` validates the 664-byte NGP framing and catches truncated records (call `next(iter_simrec("session.simrec"))` to inspect the first frame).

### Read `.simrec` frames & unpack key NGP fields

```python
import struct, math

def iter_simrec(path):
    with open(path, "rb") as f:
        magic, ver = struct.unpack("<8sI", f.read(12))
        if magic != b"STGPULSE" or ver != 1:
            raise ValueError("Expected a version 1 StagePulse recording")
        while hdr := f.read(12):
            if len(hdr) != 12:
                raise ValueError("Truncated frame header")
            ts_ms, plen = struct.unpack("<QI", hdr)
            if plen != 664:
                raise ValueError(f"Expected a 664-byte NGP packet, got {plen}")
            buf = f.read(plen)
            if len(buf) != plen:
                raise ValueError(f"Truncated packet at {ts_ms} ms")
            total_steps, stg_id = struct.unpack_from("<Ii", buf, 0)
            race_t = struct.unpack_from("<f", buf, 12)[0]
            steer, thr, brk, hb, clu, gear = struct.unpack_from("<5fi", buf, 24)
            vx, vy, vz = struct.unpack_from("<3f", buf, 88)
            ax, ay, az = struct.unpack_from("<3f", buf, 112)
            rpm = struct.unpack_from("<f", buf, 136)[0]
            # Per-corner [FL, FR, RL, RR]: defl, spring_f, strut_f, piston_vel, tire_p_pa, seg
            corners = [
                (
                    struct.unpack_from("<f", buf, 152 + i * 128 + 0)[0],   # spring_deflection (m, larger=droop)
                    struct.unpack_from("<f", buf, 152 + i * 128 + 8)[0],   # spring_force (N, +loaded)
                    struct.unpack_from("<f", buf, 152 + i * 128 + 16)[0],  # strut_force (N, -loaded)
                    struct.unpack_from("<f", buf, 152 + i * 128 + 28)[0],  # piston_velocity (m/s, -compression)
                    struct.unpack_from("<f", buf, 152 + i * 128 + 44)[0],  # tire.pressure (Pa)
                    struct.unpack_from("<I", buf, 152 + i * 128 + 60)[0],  # tire.current_segment (0..7)
                )
                for i in range(4)
            ]
            yield ts_ms, total_steps, race_t, math.hypot(vx, vy, vz) * 3.6, (ax, ay, az), (steer, thr, brk, hb, gear, rpm), corners
```

### Compute 3-axis IMU acceleration deviation (in `g`) from `.imu.csv`

```python
import csv, math

def load_imu_3axis_g(path):
    with open(path) as f:
        rows = list(csv.DictReader(f))
    if not rows:
        raise ValueError("No IMU samples. Check controller access during capture.")
    # For stationary HIL runs, the mean vector approximates gravity.
    ax0 = sum(float(r["accel_x"]) for r in rows) / len(rows)
    ay0 = sum(float(r["accel_y"]) for r in rows) / len(rows)
    az0 = sum(float(r["accel_z"]) for r in rows) / len(rows)
    t_key = "timestamp_ms" if "timestamp_ms" in rows[0] else "sim_time_ms"
    return [
        (
            int(r[t_key]),
            math.sqrt((float(r["accel_x"]) - ax0)**2 + (float(r["accel_y"]) - ay0)**2 + (float(r["accel_z"]) - az0)**2) / 8192.0,
            float(r["left_vcm"]),
            float(r["right_vcm"]),
        )
        for r in rows
    ]
```

> [!TIP]
> When analyzing a **handheld** live `.imu.csv` instead of a desk-stationary HIL run, slow controller tilt shifts the gravity vector over time. Subtract a **rolling `100–250 ms` mean** (or apply a `> 15 Hz` high-pass filter) to `accel_x/y/z` so hand motion does not leak into VCM vibration energy, and check `l2_raw`/`r2_raw` if adaptive triggers were active (trigger motors also couple into the IMU).
