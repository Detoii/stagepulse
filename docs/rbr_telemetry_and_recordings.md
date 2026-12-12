# RBR NGP Telemetry, `.simrec` / `.imu.csv` Formats & Car/Surface Findings

Reference guide for analyzing StagePulse recordings and working with Richard Burns Rally (NGP / RallySimFans) UDP telemetry without rediscovering struct layouts, NGP physics quirks, or car/surface signatures from scratch.

---

## 1. Recording Storage & File Formats

Live recordings use a per-user folder, independently of the working directory:

| OS | Default recordings directory |
|---|---|
| Linux | `$XDG_DATA_HOME/stagepulse/recordings`, defaulting to `~/.local/share/stagepulse/recordings` when unset or empty |
| Windows | `%LOCALAPPDATA%\Detoii\StagePulse\data\recordings` |

An absolute `recordings_dir` override in `config.toml` applies to both manual and automatic recording, replay discovery, and HIL commands with omitted output paths. Use **Overlay & Diagnostics → Recording & Replay** to apply a folder, restore the default, or open it in your file manager; click **Save Config** to persist the choice. The [recording storage guide](getting_started.md#recording-storage) includes TOML examples and migration instructions. Existing sessions are not moved automatically, and an active recording finishes in its original folder after a directory change. Replay discovery lists `.simrec` files directly in the selected folder; it does not also search the checkout or current directory.

When `auto_record_live = true` (or manual Record is active), StagePulse writes a paired `.simrec` + `.imu.csv` into the selected folder using a shared monotonic millisecond clock relative to the start of capture. Live auto-recordings split on stage/car change and flush and close after **5 s** of UDP idle. They are named `rbr_stage<stage_id>_car<car_id>_<timestamp>.simrec` + `.imu.csv`; manual recordings use `stagepulse_session_<timestamp>.simrec` + `.imu.csv`. A `.ffb.csv` sidecar is created when FFB samples are available (see §1.3). Keep matching files together under their shared base filename so replay can load the FFB sidecar.

If a capture or sidecar already uses that basename, StagePulse appends `_1`, `_2`, etc. before the extension and uses the reserved basename for every sidecar. Same-second starts preserve earlier captures; recording files are created exclusively and never truncated.

### Matching samples across files

The three streams have different sampling rates. Joining them by row number will misalign events.

| Data | How to align it |
|---|---|
| Live `.simrec` | Preserve file order. Every accepted packet in one receive batch shares a timestamp. For physics intervals use differences in `total_steps` within a run. |
| Live `.imu.csv` | Use `timestamp_ms` relative to capture start. The controller worker timestamps each drained batch together, so repeated timestamps are expected. A header alone means no samples were captured. |
| Live `.ffb.csv` | At most one row per nonempty receive batch, tagged with the last packet's `total_steps` when a bridge sample is available. Replay advances through the sorted rows by step and accepts the selected sample within 60 steps. |
| `--hil-replay` output | `sim_time_ms` is the position in the source recording, so a slice starting at 5 seconds begins around 5,000 ms. The sensor readings come from the new hardware run. |

The [engine](../crates/app/src/runtime.rs) writes live captures. The [replay reader](../crates/sim-telemetry/src/recorder.rs) loads the entire recording and looks for a sibling with the same basename and `.ffb.csv` extension. Missing or unreadable FFB data leaves the UDP estimators in use. The original IMU trace is for analysis only.

### 1.1 Binary `.simrec` Format (`crates/sim-telemetry/src/recorder.rs`)

All integers are **little-endian**.

| Section | Offset | Type | Value / Meaning |
|---|---:|---|---|
| File Header (12 B) | `0..8` | `[u8; 8]` | Magic `b"STGPULSE"` |
| | `8..12` | `u32 LE` | Format version (`1`) |
| Frame Header (12 B, repeated) | `+0..+8` | `u64 LE` | `timestamp_ms` since recording start |
| | `+8..+12` | `u32 LE` | `payload_len` (normally `664` for RBR NGP) |
| Frame Payload | `+12..+12+len` | `[u8; len]` | Raw UDP datagram bytes (exact `RawTelemetryData`) |

### 1.2 Live `.imu.csv` Sidecar Format (`crates/app/src/runtime.rs`)

The [controller worker](../crates/app/src/runtime/device_io.rs) drains up to 256 HID reports per poll. [Input parsing](../crates/dualsense-proto/src/input.rs) supports USB `0x01` and Bluetooth `0x31`. The worker drops samples if the 1,024-entry queue fills and logs a warning.

Header:
```text
timestamp_ms,gyro_x,gyro_y,gyro_z,accel_x,accel_y,accel_z,accel_mag,l2_raw,r2_raw,left_vcm,right_vcm
```

- `timestamp_ms`: Same recording clock as `.simrec` (`u64` ms). Each row is one HID sample (nominally 1 kHz on native USB).
- `gyro_x/y/z`, `accel_x/y/z`: Raw signed `i16` DualSense IMU axes from the common HID payload (`common[15..27]`).
  - **Accelerometer scale:** **`8,192 LSB = 1.0 g`** (stationary resting magnitude ≈ `8,192–8,550 LSB`).
  - **Important analysis gotcha — always use 3-axis vector deviation, NOT `accel_mag` alone!** When the controller rests flat on a desk (or in hands), gravity is mostly on `accel_y` (`~8,380 LSB`), while the VCM voice coils vibrate predominantly in the **lateral `X` / `Z` plane** perpendicular to gravity. `std(accel_mag)` only captures the gravity-aligned projection (~1/7th of true vibration amplitude). Always subtract the resting/mean `(ax0, ay0, az0)` vector and take `sqrt((ax-ax0)^2 + (ay-ay0)^2 + (az-az0)^2)`.
- `l2_raw`, `r2_raw`: Raw `0..255` analog trigger positions from HID report.
- `left_vcm`, `right_vcm`: Peak synthesized VCM drive amplitude (`0.0..1.0`) from the PipeWire/WASAPI 4-ch DSP callback (`ch2` / `ch3`).

### 1.3 Live `.ffb.csv` Sidecar Format (`crates/sim-telemetry/src/games/rbr_mem.rs`, `crates/app/src/runtime.rs`)

Created lazily whenever `StagePulse Plugin.dll` (`SPFB` on `:6777`) or the Linux `process_vm_readv` fallback supplies live RBR memory samples during a `.simrec` recording.

Header (`FFB_CSV_HEADER`):
```text
timestamp_ms,total_steps,ffb_torque_nm,ffb_sens,ffb_norm,fl_omega,fl_contact,fl_fx,fl_fy,fl_mu,fl_grip,fl_fcomb,fl_tlong,fr_omega,fr_contact,fr_fx,fr_fy,fr_mu,fr_grip,fr_fcomb,fr_tlong,rl_omega,rl_contact,rl_fx,rl_fy,rl_mu,rl_grip,rl_fcomb,rl_tlong,rr_omega,rr_contact,rr_fx,rr_fy,rr_mu,rr_grip,rr_fcomb,rr_tlong,fl_surf,fr_surf,rl_surf,rr_surf
```

- `timestamp_ms`, `total_steps`: Shared recording clock (`u64` ms) and RBR physics step counter matching `.simrec`.
- `ffb_torque_nm`, `ffb_sens`, `ffb_norm`: Raw steering-column torque (`car + 0xAEC`), `ForceFeedbackSensitivity`, and NGP-scaled normalized FFB (`[-1, +1]`).
- `<corner>_omega`, `<corner>_contact`, `<corner>_surf`: Continuous wheel angular velocity (`rad/s`), wheel ground-contact flag, and exact RBR material `Type` (`0..=5`, or `255` when unknown/airborne). (Stock RBR `fx/fy/mu/grip/fcomb/tlong` fields are `0.0` under NGP 7.)

### 1.4 Offline `--hil-replay` CSV Format (`crates/app/src/main.rs`)

Header:
```text
sim_time_ms,gyro_x,gyro_y,gyro_z,accel_x,accel_y,accel_z,accel_mag,left_vcm,right_vcm,imp_fl,imp_fr,imp_rl,imp_rr
```
Same IMU units as live `.imu.csv`, plus the replay cursor (`sim_time_ms`) and the 4-corner parsed `impact_intensity[0..4]` (`0.0..1.0`).

---

## 2. RBR NGP 664-Byte UDP Packet Layout (`crates/sim-telemetry/src/games/rbr_ngp.rs`)

Default port: **UDP `6776`**, nominal rate **720.5 Hz** (`1` physics step per datagram, `dt ≈ 1.388 ms`). Strictly `#pragma pack(push, 1)`, **little-endian**, **664 bytes** total (compile-time asserted against `rbr.telemetry.data.TelemetryData.h`).

### 2.1 Top-Level Struct Offsets (`0..152`)

| Offset | Size | Field | Type | Units / Notes |
|---:|---:|---|---|---|
| `0` | 4 | `total_steps` | `u32` | Monotonic physics tick counter (`720.5 Hz`). **Freezes only when paused**; keeps ticking after finish line! |
| `4` | 4 | `stage.index` | `i32` | RBR / RSF stage ID |
| `8` | 4 | `stage.progress` | `f32` | Stage distance progress (m) |
| `12` | 4 | `stage.race_time` | `f32` | Stage clock (s) — **render-rate stepped (~240–300 FPS), `+35 s` penalty jumps & post-finish freeze!** (see §3) |
| `16` | 4 | `stage.drive_line_location` | `f32` | Position along driveline (m) |
| `20` | 4 | `stage.distance_to_end` | `f32` | Remaining distance to finish (m) |
| `24` | 4 | `control.steering` | `f32` | `-1.0 .. +1.0` |
| `28` | 4 | `control.throttle` | `f32` | `0.0 .. 1.0` |
| `32` | 4 | `control.brake` | `f32` | `0.0 .. 1.0` |
| `36` | 4 | `control.handbrake` | `f32` | `0.0 .. 1.0` |
| `40` | 4 | `control.clutch` | `f32` | `0.0 .. 1.0` |
| `44` | 4 | `control.gear` | `i32` | **`0 = Reverse`, `1 = Neutral`, `2 = 1st`, `3 = 2nd`, ..., `7 = 6th`** |
| `48` | 4 | `control.footbrake_pressure` | `f32` | Hydraulic footbrake pressure |
| `52` | 4 | `control.handbrake_pressure` | `f32` | Hydraulic handbrake pressure |
| `56` | 4 | `car.index` | `i32` | Car slot. The 22 baseline runs used `6`. Other captures also use `5`. |
| `60` | 4 | `car.speed` | `f32` | **Signed driven-wheel speedometer (km/h)** — NOT ground speed! |
| `64` | 12 | `car.position_{x,y,z}` | `3×f32` | World position (m) |
| `76` | 12 | `car.{roll,pitch,yaw}` | `3×f32` | Orientation |
| `88` | 24 | `car.velocities` | `6×f32` | `[surge, sway, heave, roll, pitch, yaw]` — **linear velocities in `m/s`** (true 3D ground velocity!) |
| `112` | 24 | `car.accelerations` | `6×f32` | `[surge, sway, heave, roll, pitch, yaw]` — **linear accels in `G`** (NOT m/s²!) |
| `136` | 4 | `car.engine.rpm` | `f32` | Engine RPM |
| `140` | 12 | `car.engine.{rad,cool,eng}_temp` | `3×f32` | Temperatures in **Kelvin** (`°C = K - 273.15`) |
| `152` | 512 | `car.suspensions[4]` | `4×128 B` | Corner order: **`0 = FL (LF)`, `1 = FR (RF)`, `2 = RL (LB)`, `3 = RR (RB)`** |

### 2.2 Per-Corner `RawSuspension` Layout (`128 B` each, base = `152 + corner * 128`)

| Rel Offset | Size | Field | Type | Units / Sign Convention |
|---:|---:|---|---|---|
| `+0` | 4 | `spring_deflection` | `f32` | Meters — **larger = droop/extension** (`~0.29–0.45 m`), **smaller = bumpstop compression** (`~0.07–0.11 m`) |
| `+4` | 4 | `rollbar_force` | `f32` | Newtons |
| `+8` | 4 | `spring_force` | `f32` | Newtons — **positive under load** (`~+3,500 N` ride, `<= 50 N` at full droop/airborne) |
| `+12` | 4 | `damper_force` | `f32` | Newtons |
| `+16` | 4 | `strut_force` | `f32` | Newtons — **NEGATIVE under ground compression** (`~-3,500 N` ride, `-71,500 N` hard hit, `>= -50 N` airborne) |
| `+20` | 4 | `helper_spring_is_active` | `i32` | `0` or `1` |
| `+24` | 4 | `damper.damage` | `f32` | Damage scalar |
| `+28` | 4 | `damper.piston_velocity` | `f32` | `m/s` — **NEGATIVE = compression** (`-0.50 .. -4.5 m/s` on curbs/ruts/landings), positive = rebound |
| `+32` | 12 | `wheel.brake_disk` | `3×f32` | `[layer_temp (K), temp (K), wear]` |
| `+44` | 4 | `wheel.tire.pressure` | `f32` | **Pascals (`Pa`)** (`220,000 Pa = 220 kPa = 2.20 bar`) |
| `+48` | 12 | `wheel.tire.{temp,carcass,tread}` | `3×f32` | Temperatures in **Kelvin** (`°C = K - 273.15`) |
| `+60` | 4 | `wheel.tire.current_segment` | `u32` | **`0..=7`** — 8 radial segments around the tire circumference (used to derive 720 Hz per-wheel speed!) |
| `+64` | 64 | `wheel.tire.segments[8]` | `8×(2×f32)` | Per-segment `[temperature (K), wear]` |

---

## 3. Verified NGP Physics Quirks & Gotchas

> [!NOTE]
> For RBR/NGP Force Feedback internals (`car + 0xAEC`, NGP `1 - 0.975^x` DirectInput scaling), verified `control.steering` / `velocities.yaw` / `accelerations.yaw` lateral sign conventions, and front-understeer vs. rear-oversteer benchmarks, see [docs/rbr_ffb_and_lateral_dynamics.md](rbr_ffb_and_lateral_dynamics.md).

Every item below was discovered and verified directly against real 720.5 Hz RSF stage recordings:

1. **Treat `car.index` as a slot.** Multiple models can share a slot. StagePulse uses a change of slot to split automatic recordings. For clues to vehicle class and drivetrain, see §5.
2. **Never use `car.speed` as ground speed:** `car.speed` is the driven-wheel speedometer (signed; negative in reverse) — it spikes massively during wheelspin (e.g. `45.4 km/h` at `2.8 km/h` ground speed in 1st gear) and collapses to `0` during lockups. Always compute true 3D ground speed from `car.velocities`: `sqrt(surge^2 + sway^2 + heave^2) * 3.6`.
3. **Three `stage.race_time` traps — derive `dt` strictly from `total_steps`:**
   - **Render-rate stepping (~1.5× clock inflation!):** `stage.race_time` only advances at the graphics frame rate (~240–300 FPS), so **`57–61%` of 720.5 Hz UDP packets have `raw_drt == 0.0`**. Falling back to `dsteps / 720.5` on zero-`drt` ticks while *also* adding the full multi-tick `raw_drt` jump on the next render frame double-counts `sim_time` by **`1.48×–1.54×`**, making wheel speed read ~33% slow and injecting **`~ -29%` phantom lockup** (plus constant `R2` `rear_lock` trigger chatter) across all cars and stages.
   - **Call-For-Help / cut penalties:** `stage.race_time` jumps instantaneously by **`+35.00 s`** (or other large deltas).
   - **Post-finish-line freeze:** After crossing the finish line, `stage.race_time` freezes at the final stage time while the car keeps rolling and `total_steps` keeps incrementing at `720.5 Hz`.
   - **Solution (`NgpTelemetryState`):** Never mix `d(race_time)` into `dt`. Derive `dt = (dsteps as f32 / 720.5).clamp(0.0, 0.25)` strictly from `total_steps` on every unpaused tick, detect pause via `total_steps == prev_steps`, and reset estimator state on stage restarts (`race_time + 0.5 < last_race_time` or `total_steps < prev_steps`).
4. **Inverted suspension signs & exact strut force identity:**
   - `strut_force` is **negative** when loaded (`-3,500 N` ride; `-25,000 .. -71,500 N` slams) and `>= -50 N` (often slightly positive `+200 N` from droop stop) when airborne.
   - **Exact NGP force balance (`0.0 N` residual verified across all cars):** `-strut_force ≡ spring_force - damper_force + rollbar_force`, where `spring_force` includes bumpstop rubber spring force and `-damper_force` includes bumpstop rubber damping (`DampingBumpRubber`) once `spring_deflection <= InnerBumpRubberPos`.
   - `spring_deflection` is **larger at droop** (`~0.29–0.45 m`) and **smaller at bumpstop** (`~0.07–0.16 m`). Because modern long-travel AWD cars reach `0.45–0.47 m` droop while vintage cars stop at `0.245–0.32 m`, normalize per-corner using adaptive `[bump_defl, droop_defl]` bounds.
   - `damper.piston_velocity` is **negative during compression** (`comp_vel = (-piston_velocity).max(0.0)`).
5. **Chassis G-shock directional sign conventions (`car.accelerations` is in `G`):**
   - Normal hard rally driving `p99.9 <= 2.7 G`; real berm/tree/wall/nose/roof hits spike **`12 .. 1,894 G`** even when struts never bottom out. The per-corner shock starts above **5.5 G**. The separate left/right `chassis_crash` signal starts above **6 G** and scales logarithmically.
   - `surge < 0` = rearward deceleration → **frontal impact**.
   - `sway > 0` = rightward chassis acceleration → **LEFT-side impact** (wall/berm pushes car right). `sway < 0` → **RIGHT-side impact**.
6. **Wheel speed & slip from `Tire::currentSegment_` (`0..=7`):**
   - NGP does not expose raw angular wheel velocity `rad/s`, only the `0..=7` radial tire contact segment updated at `720.5 Hz` (~1/8th rev ≈ `0.25 m` arc length).
   - Auto-calibrate `seg_length_m` (clamped `0.20..0.28 m`) **strictly during straight-line low-G coasting** (`!airborne`, `strut_f < -500 N`, `v > 10 m/s`, `|steer| < 0.10`, `|ax| < 0.22 G`, `|ay| < 0.22 G`, `throttle < 0.15`, `brake < 0.02`, `handbrake < 0.02`, `drift_ratio < 0.08`, `seg_steps == 1`), and **average L/R per axle** (`FL == FR`, `RL == RR`) so cornering never biases left vs right diameter.
   - Lockup detection when `seg_steps == 0`: bound wheel speed from above by `seg_length_m / since_last_change`.

---

## 4. Empirical Surface Classification & Impact Calibration

Validated across **22 baseline recordings** (~4.5M+ frames, 100% classification accuracy on pure Tarmac/Gravel/Snow stages):

### 4.1 Auto Surface Classifier (`rbr_ngp.rs`)
A manual surface override takes precedence for all wheels. In Auto, the [parser](../crates/sim-telemetry/src/games/rbr_ngp.rs) prefers a recognized per-wheel material ID from the live bridge or recorded FFB sidecar. For a missing or unknown material, including `255`, it uses the following UDP estimates.

1. **Studded snow from tire pressure**
   - Rule: **`min(FL, FR, RL, RR) tire pressure > 242 kPa`** (`242,000 Pa`).
   - **Why `min` across all 4 wheels matters:** Narrow studded snow tires run `259–309 kPa` on **all 4 corners** (even vintage 911 SC RS fronts sit at `259 kPa` while rears hit `303–309 kPa`). Meanwhile, on dry Tarmac/Gravel, rear-engine 911 SC RS rears warm up to **`272–277 kPa`** while its fronts stay **`199–204 kPa`**, and FWD Kit Car fronts reach **`234–243 kPa`** while rears stay **`195–219 kPa`**. Thus `min_4_wheel_pressure` stays `<= 222 kPa` on all Tarmac/Gravel cars and `>= 259 kPa` on all Snow cars — `242 kPa` sits dead-center in a **37 kPa** gap.
   - Snow stages with icy ruts/snowbanks can have high roughness (`Jerk50 = 0.0109` on stage 437), so prioritizing studded tire pressure keeps them classified as `Snow` while `surface_roughness` modulates the crunch intensity.
2. **Gravel vs Tarmac — 720 Hz Damper Jerk (`|d(piston_velocity)/tick|`):**
   - Smoothed over `0.35 s` EMA while grounded & `> 20 km/h`:
     - **Snow:** median `0.0028 – 0.0036` (up to `0.0109` on rough icy ruts)
     - **Tarmac:** median `0.0043 – 0.0073`
     - **Gravel:** median `0.0143 – 0.0226` (**3–4× tarmac**)
     - **Threshold:** `pv_jerk_ema > 0.0090` → `Gravel`, else `Tarmac`.
   - **Mixed winter stages (e.g. Barak Snow `stage565` on Tarmac Dry/Wet tires):** Tire pressures sit at `196–199 kPa`, and `pv_jerk_ema` hovers around `0.0084–0.0091`, smoothly transitioning per-corner between `Tarmac` (asphalt/black ice) and `Gravel` (snow-on-gravel shoulders) as the car crosses patches.
3. **Load-weighted `dominant_surface()`:** For single-surface badges (HUD / BT fallback), vote across grounded corners (`!wheel_airborne`) so an unloaded/curb-hopping corner doesn't flicker the stage surface badge.

### 4.2 Impact / Rut / Curb Calibration
- Normal cross-stage driving `p95` stays `<= 0.47 m/s` compression velocity on Rally3/Group B/Kit cars (up to `0.68 m/s` on long-travel blow-off WRC 1.6L dampers).
- **Car-adaptive per-axle bottom-out threshold (`rbr_ngp.rs`):** Because static + aero corner loads span **3.23×** across the 102-car RSF roster (`1,416 N` Trabant rear → `4,580 N` Impreza N14 front / `4,150+ N` WRC 1.6L aero rear), `NgpTelemetryState` tracks a symmetric per-axle `[front, rear]` steady-state load `axle_nom_load` (clamped `1,200..6,500 N`) by averaging Left & Right grounded strut forces on each axle during pitch/heave-calm frames (`|ax| < 0.20 G`, `|az| < 0.30 G`, `|pv| < 0.20 m/s`, `τ = 3.0 s`, seeded immediately on the first calm grounded frame).
  - Averaging L & R per axle cancels lateral weight transfer and road camber (preserving strict L/R haptic symmetry) while naturally absorbing cruising aerodynamic downforce on WRC/Rally2 cars.
  - Bottom-out onset: **`2.80 × axle_nom_load`** (normalized over **`4.30 × axle_nom_load`**, reaching `1.0` at `7.10 G`, `powf(0.80)`) — gives `9,036..22,912 N` on the median `3,227 N` RSF car, `3,965..10,054 N` on the lightest `1,416 N` rear corner, and `12,824..32,518 N` on the heaviest `4,580 N` front corner.
  - HUD/trigger `load_norm` scales by the same axle baseline: `(-strut_f) / (2.60 × axle_nom_load)`.
- Other impact channels: `comp_vel > 0.48 m/s` (normalized over `1.35 m/s`, `powf(0.75)`) and chassis G-shock `total_g > 5.5 G` (over `20 G`).
- **Critical pipeline rule:** 1–2 tick rut spikes at `720.5 Hz` will be lost between `poll_batch()` / `SimRecPlayer::step()` and the `187.5 Hz` (`5.33 ms`) audio callback unless peak-latched at every handoff (`batch_peak_impact` + `AudioMetersAtomic::latch_impacts`).

---

## 5. Car, Drivetrain & Tire Fingerprints (22 Baseline Runs)

These patterns from the baseline runs can help estimate engine placement, driven axle, tire compound and suspension class when several vehicles share the same slot.

| Car Archetype (Observed Examples) | Static Front Weight (`F_wt%`) | Tire Pressure Bias (`FL / RL kPa`) | Tread Temp Delta (`T_front - T_rear`) | Peak RPM / Top Gear | Deflection Range (`bump..droop m`) | Key Physics Signature |
|---|---:|---:|---:|---:|---:|---|
| **Front-Engine FWD** (F2 Kit Car / Rally4) | **`59.4 – 64.3%`** | **Front higher** (`232/195` T, `243/218` G, `293/270` S) | **`+22°C to +36°C`** (fronts much hotter!) | `8,516–9,629` / 6-spd (`gear=7`) | `0.089 .. 0.291` | Front-heavy, massive front tire heating, front wheelspin under throttle (`car.speed` tracks fronts), low-drag rear coasting ideal for circumference cal |
| **Rear-Engine RWD** (Group B Porsche 911 SC RS) | **`40.4 – 42.8%`** | **Rear MUCH higher** (`204/272` T, `199/251` G, `259/303` S) | **`-12°C to -24°C`** (rears much hotter!) | `8,227–8,283` / 5-spd (`gear=6`) | `0.089 .. 0.291` | Rear-heavy; warm dry-tarmac rears hit `>270 kPa` while fronts stay `~200 kPa` (must check 4-wheel `min` for snow!) |
| **Mid-Engine RWD** (Group B / Historic Mid-RWD) | **`41.2 – 44.8%`** | **Rear slightly higher** (`190/214` G) | **`-14°C to -17°C`** | `8,241–8,259` / 5-spd (`gear=6`) | `0.090 .. 0.291` | Rear-biased weight & rear heating, high top speed (`179–194 km/h` on fast gravel) |
| **Front-Engine RWD** (Fiat 131 Abarth Gr.4) | **`48.7%`** | Symmetric (`219/221` G) | **`-8.7°C`** (rears hotter) | `8,626` / 5-spd (`gear=6`) | `0.074 .. 0.291` | Nearly 50/50 weight, symmetric pressures, rear propulsion heating & rear wheelspin |
| **Front-Engine AWD** (Clio / Fiesta Rally3, Classic AWD) | **`54.3 – 58.9%`** | Symmetric (`207/200` T, `226/221` G, `280/278` S) | **`+2°C to +14°C`** (up to `+23°C` on tarmac braking) | `7,413–8,346` / 5-spd (`gear=6`) | `0.072 .. 0.345` | Mild front weight bias, symmetric pressures, 4-wheel traction, front-biased braking heat |
| **Mid/Balanced Long-Travel AWD** (WRC / Rally1 / Modern AWD) | **`46.7 – 48.8%`** | Dead-even (`222/223` G) | **`-0.3°C to +0.6°C`** (dead-even!) | `8,549` / 6-spd (`gear=7`) | **`0.109 .. 0.453`** | Near-50/50 weight, perfectly balanced 4-wheel tire temps/pressures, **~1.5× longer suspension droop (`0.45 m`)**, `194–202 km/h` gravel speeds |

### 5.1 Catalog of Recorded Stages in Local `recordings/`

This catalog describes the original, ignored baseline files in the development checkout's `recordings/` folder. Optional regression tests still read those local fixtures and skip when absent. New live sessions use the user data folder or `recordings_dir` override described in §1.

| Stage ID | Stage / Surface Notes | Recorded Car Archetypes | Observed `Jerk50` |
|---:|---|---|---:|
| `33`, `34` | Gravel stages (`stage34` also used for long runs) | Rear-engine RWD (911 SC RS), FWD Kit Car | `0.0186 – 0.0197` |
| `234` | Warthog East-West **Tarmac** | Rear-engine RWD (911 SC RS), FWD Kit Car | `0.0064 – 0.0073` |
| `259` | **Snow** stage | Rear-engine RWD (911 SC RS), FWD Kit Car | `0.0028 – 0.0031` |
| `339` | Gravel stage | Front-engine AWD (Rally3) | `0.0205` |
| `341` | Tarmac stage (with `122.96 s` 426 ms jump touchdown) | Front-engine AWD (Rally3) | `0.0049` |
| `431`, `547` | **Inland Road 2022** (NZ, right-sloping road camber `+0.6°..+1.3°` on straights) & **Hokkara Gravel** (FI) — paired 3-car A/B/C runs with `.imu.csv` | Clio 16S Williams GrpA (`64%` F, 6-spd), Porsche 911 SC RS GrpB (`43%` F, 5-spd), Citroen C3 WRC 2017 (`49%` F + `3,700` DF, `0.45 m` droop, 6-spd) | `0.0144 – 0.0226` |
| `437` | Rough / icy **Snow** stage | Front-engine AWD (Rally3, `280 kPa` studs) | `0.0109` |
| `534` | Kenya Safari **Gravel** (heavy washboard ruts + finish radiator hit, with `.imu.csv`) | Front-engine RWD (Fiat 131 Abarth) | `0.0167` |
| `538` | **Snow** stage | Front-engine AWD (Rally3, `280 kPa` studs) | `0.0036` |
| `541` | Limnis Plastiras **Gravel** (2 runs) | Front-engine AWD (Clio Rally3) | `0.0143 – 0.0153` |
| `565` | Barak Snow — **Mixed** ~50/50 Tarmac + Black Ice + Snow-on-Gravel on Tarmac tires | Classic / Front-engine AWD (`196–199 kPa`) | `0.0084 – 0.0091` |

---

## 6. RBR / RSF Car Physics Config Survey (`rsfdata/cars/` & `cars_data.json`)

Direct read-only survey of the game's NGP physics files (`common.lsp`, `gravel.lsp`, `tarmac.lsp`, `setups/d_{tarmac,gravel,snow}.lsp` across all 8 locally installed NGP cars) plus the full **102-car RSF catalog** (`rsfdata/cache/cars_data.json`) established hard physical bounds for StagePulse's auto-calibration and thresholds:

### 6.1 Installed NGP Car Physics Matrix (`rsfdata/cars/`)

| Car (`rsfdata/cars/`) | Mass (`kg`) | Static Corner `F / R` (`N`) | Aero DF `F / R` (`_NGP`) | Gravel Travel (`Inner..Outer`, span) | Gravel Spring `F / R` (`N/m`) | Hi-Speed Blow-Off (`Break`) | Gravel Bumpstop Spring `F_bs` `F / R` (`N`) | Gravel Tire `R` (`seg_len`) | `RPMLimit` | Default Pressures `T / G / S` (`kPa`) |
|---|---:|---:|---:|---|---:|---|---:|---|---:|---|
| **Citroen C3 WRC 2017** | `1,391` | `3,357 / 3,464` | **`1800 / 1900`** | **`0.160..0.470 m` (`310 mm`)** | `27.2k / 28.0k` | `3060 / 3130` (`0.30 m/s`) | `5,603 / 5,824` | `0.325 m` (`0.255 m`) | `8,500` | `200 / 220 / 280` |
| **Hyundai i20 N Rally2** | `1,431` | `3,876 / 3,141` | `1395 / 1705` | `0.160..0.410 m` (`250 mm`) | `22.4k / 17.6k` | `3000 / 2360` (`0.30 m/s`) | `6,630 / 5,280` | `0.315 m` (`0.247 m`) | `7,500` | `200 / 220 / 280` |
| **Ford Fiesta Rally3** | `1,410` | `4,013 / 2,906` | `0 / 0` | `0.120..0.370 m` (`250 mm`) | `40.8k / 29.2k` | `4080 / 2930` (`0.30 m/s`) | `7,997 / 5,782` | `0.305 m` (`0.240 m`) | `7,500` | `200 / 220 / 280` |
| **Renault Clio Rally3** | `1,410` | `3,991 / 2,927` | `180 / 220` | `0.120..0.325 m` (`205 mm`) | `34.0k / 30.0k` | `3730 / 2980` (`0.30 m/s`) | `7,684 / 6,300` | `0.295 m` (`0.232 m`) | `7,400` | `200 / 220 / 280` |
| **Peugeot 306 Maxi Kit Car** | `1,160` | `3,502 / 2,189` | `200 / 300` | `0.160..0.320 m` (`160 mm`) | `35.6k / 22.0k` | `3220 / 1980` (`0.30 m/s`) | `4,664 / 2,926` | `0.315 m` (`0.247 m`) | `9,600` | `220/200 \| 220 \| 280` |
| **Porsche 911 SC RS GrpB** | `1,160` | `2,440 / 3,250` | `100 / 300` | `0.150..0.320 m` (`170 mm`) | `20.0k / 26.0k` | none (`0`) | `3,300 / 4,680` | `0.313 m` (`0.246 m`) | `8,200` | `200/260 \| 200/240 \| 260/300` |
| **Renault Clio 16S Williams** | `1,190` | `3,744 / 2,096` | `0 / 0` | `0.140..0.320 m` (`180 mm`) | `44.0k / 24.8k` | none (`0`) | `6,072 / 3,422` | `0.285 m` (`0.224 m`) | `8,500` | `240/220 \| 240/220 \| 280/260` |
| **Fiat 131 Abarth Grp4** | `1,230` | `3,011 / 3,023` | `0 / 0` | `0.160..0.320 m` (`160 mm`) | `24.4k / 24.4k` | none (`0`) | `3,782 / 4,636` | `0.285 m` (`0.224 m`) | `8,600` | `200 / 220 / 280` |

### 6.2 Full 102-Car RSF Roster Envelope (`rsfdata/cache/cars_data.json`)

- **Static corner weight span (204 axles across 102 cars):** **`1,416 N`** (*Trabant P 800 RS GrpA*, `780 kg`, `63% F`, rear) → **`3,227 N`** median → **`4,580 N`** (*Subaru Impreza N14 N4*, `1,610 kg`, `58% F`, front) — a **3.23×** spread.
  - Lightest extremes: *Trabant P 800 RS* (`1,416 N` R), *Fiat 126 Grp2* (`1,573 N` F), *Skoda Favorit 136 L* (`1,704 N` R), *Peugeot 106 Rallye* (`1,715 N` R), *Renault 5 GT Turbo* (`1,768 N` R), *Skoda 130 LR* (`1,901 N` F).
  - Heaviest extremes: *Impreza N14 N4* (`4,580 N` F), *Evo IX N4* (`4,464 N` F), *Lancia Delta HF 4WD* (`4,326 N` F), *Impreza N15 / Evo IX / Evo X R4* (`4,321 N` F), *Porsche 911 GT3 RS RGT* (`4,279 N` R), plus high-aero *WRC 1.6L* (`~4,150+ N` cruising rear at stage speed).

### 6.3 Key Engineering Takeaways Validated for StagePulse

1. **Strict lateral car symmetry:** Every surveyed NGP car has `vecCenterOfGravity.x == 0.0` and identical Left/Right springs, dampers, bump rubbers, geometry, and tire pressures — confirming that persistent L/R telemetry bias comes from stage camber/line/damage rather than the car model, and justifying symmetric per-axle averaging for both `seg_length_m` and `axle_nom_load`.
2. **Tire circumference calibration bounds (`0.20..=0.28 m`):** Effective gravel radius (`CarcassRadius_NGP + TreadDepth_NGP`) spans `0.285–0.325 m`, giving `seg_len = 2πR / 8 = 0.224–0.255 m` across all 8 cars — well centered inside `[0.20, 0.28] m`.
3. **Studded-snow tire pressure gap (`242 kPa`):** Across all 8 cars' default setups, `min(FL, FR, RL, RR)` pressure is `<= 220 kPa` on Tarmac/Gravel (even when 911 SC RS rears start at `240–260 kPa` or Clio Williams fronts start at `240 kPa`) and `>= 260 kPa` on Snow (`260–300 kPa`) — a clean **40 kPa** static margin.
4. **Why WRC 1.6L / high-aero cars ran hot on fixed thresholds:** The *Citroen C3 WRC 2017* combines `3,700` total aero downforce (`+1,800–2,000 N` vertical load at `170–202 km/h`, lifting total cruising strut load to `15.4–15.6 kN`), **310 mm** of gravel strut travel (nearly 2× historic/Kit cars), soft `27.2/28.0 kN/m` gravel springs, and a `0.30 m/s` high-speed damper blow-off valve. Switching bottom-out to **`2.80 × axle_nom_load`** aligns onset to `1.3×–2.2×` pure static bumpstop spring force `F_bs` across all 8 `.lsp` models (right where spring + damper compression spikes on a genuine bumpstop hit) and equalized Hokkara Gravel bottom-out rates across C3 WRC (`1.03%`), 911 SC RS (`0.65%`), and Clio Williams (`0.70%`) from a 4× spread (`0.40%..1.63%`) under the old `8,800 N` constant.
5. **`RPMLimit` spread (`7,400–9,600 RPM`):** Confirms adaptive `peak_rpm` is required for shift LEDs and rev-limiter trigger pulses across car classes.

---

## 7. Copy-Paste Python Analysis Snippets

These examples use the Python standard library. The reader below expects the standard 664-byte NGP payload and reports partial frames. Run `next(iter_simrec("session.simrec"))` after defining the function to inspect the first packet.

### Read `.simrec` Frames & Unpack Key NGP Fields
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

### Compute True 3-Axis IMU Acceleration Deviation (in `g`) from `.imu.csv`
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
> When analyzing a **handheld** live `.imu.csv` (as opposed to a desk-stationary HIL replay), the player tilts the controller slowly while driving — subtract a **rolling ~100–250 ms mean** (or high-pass filter `> 15 Hz`) on `accel_x/y/z` so slow hand orientation changes don't leak into VCM vibration energy, and check `l2_raw`/`r2_raw` if adaptive triggers were enabled (trigger actuators also couple into the IMU).
