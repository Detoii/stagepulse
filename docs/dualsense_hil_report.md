# DualSense Edge Hardware-in-the-Loop (HIL) Characterization & Tuning Report

All measurements were captured directly on a stationary **DualSense Edge** (`054c:0df2`, USB-C, PipeWire 4-ch 48 kHz F32LE direct sink, `QUANT=256`, `0` xruns, Adaptive Triggers **OFF**) using its onboard 1 kHz USB IMU (`8,192 LSB/g`) via the `--hil-characterize` lab harness ([hil_lab.rs](../crates/app/src/hil_lab.rs)) and real-stage `--hil-replay` verification.

---

## 1. Biggest Discovery: Proton/Wine `winedevice.exe` Periodic USB Audio-Haptics Muting

During latency and short-click testing (`16 ms` 120 Hz curb/rut clicks), **30–75% of short clicks were completely dropped** (`0` mechanical motion) and `65 Hz` steps showed a **34–65 ms sawtooth latency jitter** (`60–139 ms`), even though PipeWire + ALSA had `0` xruns and `26.7 ms` host delay.

**Root cause confirmed on live hardware:**
- Proton-GE's `winedevice.exe` (`winebus.sys`, running under `RSF_Launcher.exe`) holds `/dev/hidraw` open alongside StagePulse and periodically writes legacy DS4 rumble reports (`valid_flag0 & 0x03 != 0`, `motors = 0, 0`).
- Every time `winedevice.exe` writes that report, DualSense Edge firmware switches the VCMs out of USB 4-ch audio haptics into legacy rumble `(0, 0)` — **silencing all VCM haptics** until StagePulse's next HID `0x02` report (`40 ms` later). Disabling StagePulse HID writes caused `0/18` (`0%`) mechanical output within `< 200 ms`.
- **Fix ([controller.rs](../crates/platform-io/src/controller.rs), [runtime.rs](../crates/app/src/runtime.rs)):** Added `pump_usb_audio_keepalive()`, which sends a lightweight zero-flag USB `0x02` report (`valid_flag0 = 0x00, valid_flag1 = 0x00`) every **`8 ms` (`125 Hz`)**. Because bits `0..1` are clear, DualSense firmware immediately exits legacy rumble and keeps USB 4-ch audio haptics locked open; because bits `2..7` are clear, it **never touches adaptive triggers, audio routing, or LEDs**.

| HID Keepalive Mode | `STEP65` Peak (`LSB`) | `STEP65` Latency Jitter | `16 ms` `CLICK120` Hit Rate | `CLICK120` Rise (`10→90%`) |
|---|---:|---:|---:|---:|
| Old `40 ms` `0xFC` | `8,716` | `33.5–65.0 ms` sawtooth | `6/8` (25–75% dropped) | `20.5 ms` |
| Disabled (`NOHID`) | `0` (muted) | — | `0/10` (`0%`) | — |
| **New `8 ms` `0x00` (`pump_usb_audio_keepalive`)** | **`11,224` (+29%)** | **`5.9 ms` span (`70.7–76.6 ms`)** | **`10/10` (`100%`)** | **`8.1 ms` (2.5× crisper)** |

---

## 2. Measured VCM Frequency Transfer Function (`30–240 Hz`, `amp = 0.75`)

Measured with `pump_usb_audio_keepalive()` active (`recordings/hil_lab_final/freq_sweep.csv`, 3-axis RMS acceleration in `g`, quiet floor = **`0.0020 g`**):

```mermaid
xychart-beta
    title "DualSense Edge VCM Frequency Response (3-Axis RMS g @ amp=0.75)"
    x-axis [30, 40, 50, 55, 60, 65, 70, 75, 80, 90, 100, 110, 120, 130, 140, 150, 160, 180, 200, 240]
    y-axis "Accel RMS (g)" 0 --> 0.60
    line "Right VCM" [0.165, 0.252, 0.438, 0.524, 0.564, 0.554, 0.502, 0.439, 0.410, 0.366, 0.344, 0.326, 0.245, 0.231, 0.228, 0.227, 0.223, 0.193, 0.143, 0.152]
    line "Left VCM" [0.078, 0.115, 0.207, 0.272, 0.315, 0.306, 0.272, 0.238, 0.226, 0.205, 0.152, 0.147, 0.141, 0.136, 0.133, 0.132, 0.107, 0.096, 0.116, 0.073]
```

> [!NOTE]
> The ~`1.8×` Right-over-Left reading on a hard desk is largely mechanical coupling / PCB IMU offset inside the shell, so stereo L/R balance was intentionally left symmetric (`1.0 / 1.0`).

- **True mechanical resonance:** **`60–65 Hz`** (`0.439 g` avg at `60 Hz`, `0.430 g` at `65 Hz`).
- **Band sensitivity ratio:** Resonant rear band (`50–70 Hz`: `0.395 g` avg) is **`1.79×`** stronger than the upper front plateau (`95–130 Hz`: `0.221 g` avg) → exact equal-force calibration **`rear_gain = 0.60`**.
- **Clean upper plateau (`92–130 Hz`):** Smooth, linear response (`0.285 → 0.184 g`) before rolling off past `160 Hz` (`0.113 g` at `240 Hz`).
- **DSP mapping updated in [config.rs](../crates/haptics-dsp/src/config.rs) & [synth.rs](../crates/haptics-dsp/src/synth.rs):**
  - Rear slip band: **`50–70 Hz`** (`rear_gain = 0.60`)
  - Front slip band: **`92–130 Hz`** (`front_gain = 1.00`)
  - Impact kick sweep: **`74 → 50 Hz`** (sweeps dead-center through the `60–65 Hz` VCM resonance peak)
  - Discrete rut/curb knock: **`120 Hz`**, `14 ms` decay (`8.1 ms` measured mechanical rise — `3.8×` faster attack than `65 Hz`!)

---

## 3. End-to-End Latency Budget, Rise Time & Ring-Down

Measured over 10× `STEP65` (`85 ms`) + 10× `CLICK120` (`16 ms`) trials (`recordings/hil_lab_final/step_latency.csv`):

| Metric | `STEP65` (`65 Hz`) | `CLICK120` (`120 Hz`, `16 ms`) | Notes |
|---|---:|---:|---|
| Delivery reliability | **`10/10` (100%)** | **`10/10` (100%)** | Zero dropped clicks with Proton running |
| App → PipeWire audio callback (`t_aud`) | `3.0 ms` | `3.3 ms` | `QUANT=256` (`5.33 ms`), `0` xruns |
| ALSA + USB URB delay (`/proc/asound`) | `26.7 ms` | `26.7 ms` | `512` ALSA + `768` USB frames |
| Total Cmd → Mechanical IMU onset (`t_mech`) | **`73.9 ms`** (`±3.0 ms`) | **`74.4 ms`** (`±4.0 ms`) | Includes ~`40 ms` DualSense USB audio DSP/DAC |
| Mechanical rise (`10% → 90%`) | `31.0 ms` | **`8.1 ms`** | Proves why `120 Hz` knock gives crisp curb edges |
| Mechanical coil ring-down (`80% → 12%`) | `~51 ms` | `~22 ms` | Sets physical double-tap floor around `~35–40 ms` |

---

## 4. Amplitude Linearity & VCM Stiction Deadzone (`65 Hz` & `120 Hz`)

Measured across `amp = 0.00 → 0.94` (`recordings/hil_lab_final/linearity.csv`, `accel_mag` RMS in `mG`):

| Drive `amp` | `65 Hz` (`mG`) | `120 Hz` (`mG`) | Mechanical Region |
|---:|---:|---:|---|
| `0.00` | `1.2` | `1.5` | Quiet noise floor |
| `0.03` | `1.9` | `1.8` | Below VCM stiction (imperceptible) |
| `0.06` | `3.2` | `2.9` | Stiction knee |
| **`0.10`** | **`11.6`** | **`6.3`** | **Clean breakaway** → slip floor lifted to `0.10` |
| `0.22` | `35.9` | `13.4` | Linear growth |
| `0.55` | `96.3` | `42.5` | Linear growth |
| `0.82` | `151.2` | `71.9` | Linear growth (no early saturation!) |
| `0.94` | `166.9` | `92.7` | Full headroom up to `0.94` |

---

## 5. Busy-Feed Impact Masking & Double-Tap Resolution

Added **per-side impact-over-slip (`-80%`)** and **impact-over-surface (`-92%`)** momentary sidechain ducking in [synth.rs](../crates/haptics-dsp/src/synth.rs), plus snappier consecutive washboard retrigger (`c.imp_env < imp * 0.65`).

### Busy-Feed Impact Contrast (Gravel + Simultaneous `0% / 45% / 80%` Slip)

| Condition | Metric | Before (V1) | **After (Final)** | Gain |
|---|---|---:|---:|---:|
| **0% Slip** | Medium rut (`0.65`) RMS / Peak | `138` / `493` | **`267` / `783`** | **`1.94×` RMS** |
| **0% Slip** | Hard slam (`1.00`) RMS / Peak | `636` / `2,853` | **`1,354` / `3,743`** | **`2.13×` RMS** |
| **45% Slip** | Medium rut (`0.65`) RMS / Peak | `164` / `613` | **`380` / `1,355`** | **`2.32×` RMS** (`2.21×` pk) |
| **45% Slip** | Hard slam (`1.00`) RMS / Peak | `265` (`2.91×`) / `1,452` | **`1,313` (`6.00×`) / `4,166`** | **`4.96×` RMS** (`2.87×` pk) |
| **80% Slip** | Medium rut (`0.65`) RMS / Peak | `225` (`0.70×` masked!) / `801` | **`458` (`1.26×` above!) / `1,515`** | **Unmasked (`2.04×`)** |
| **80% Slip** | Hard slam (`1.00`) RMS / Peak | `360` (`1.11×`) / `1,268` | **`1,336` (`3.69×`) / `3,627`** | **`3.71×` RMS** (`2.86×` pk) |

### Double-Tap Temporal Separation
- **`25 ms` spacing:** Merges into one taller pulse (`629`), matching the VCM's physical `~35 ms` ring-down limit.
- **`40 ms` spacing:** Distinct two-peak separation (`785 → 382 → 485`) — washboard ruts down to `25 Hz` resolve individually.
- **`90–140 ms` spacing:** Deep clean separation (`771 → 292 → 871`).

---

## 6. Real-Stage HIL Replay Verification

### Kenya Safari Gravel (`rbr_stage534`, `12.0s–50.0s`, 38 rut & crash events)
- **Mean peak impact force (`Final / Original Baseline`):** **`3.15×`** across all 38 events (and **`1.39×`** above the previous `kenya_hil_tuned` pass).
- Standout previously-buried events:
  - `18.12 s` hard rut/bump: `2,509 → 4,463 → 9,268` (**`3.69×`**)
  - `35.19 s` rut sequence: `1,293 → 3,700 → 7,514` (**`5.81×`**)
  - `38.77 s` slam: `3,233 → 3,134 → 9,000` (**`2.78×`**)
  - `41.09 s` rut (previously nearly silent): `364 → 5,396 → 6,806` (**`18.69×`**)
  - `42.95 s` medium rut: `659 → 2,566 → 3,621` (**`5.50×`**)

### Finland Gravel (`rbr_stage341`, `112.0s–130.0s`) & East-West (`rbr_stage34`, `18.0s–33.0s`)
- Finland `113.2 s` hard compression hit **`9,134`** peak and `122.9 s` jump touchdown hit **`6,214`** peak cleanly above steady gravel cruising (`~1,150` 3-axis RMS).
- East-West `30–32 s` curbs/bumps punched cleanly to **`5,153`** peak above steady cruising (`~1,200` 3-axis RMS).
