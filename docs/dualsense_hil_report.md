# DualSense Edge Hardware-in-the-Loop (HIL) Characterization & Tuning Report

All measurements were captured directly on a stationary **DualSense Edge** (`054c:0df2`, USB-C, Adaptive Triggers **OFF**) using its onboard 1 kHz USB IMU (`8,192 LSB/g`) via the `--hil-characterize` lab harness ([hil_lab.rs](../crates/app/src/hil_lab.rs)), `--hil-fifo-stability`, and real-stage `--hil-replay` verification — covering Linux PipeWire 4-ch 48 kHz F32LE (`§1–7`) and Windows WASAPI Shared vs. Exclusive 4-ch 48 kHz Native & DSX 3.2 Beta (`§8`).

Paths such as `recordings/hil_lab_final/` below identify the original local artifacts at measurement time. Current recording storage uses the [per-user recordings folder or configured override](getting_started.md#recording-storage). HIL commands with omitted optional output paths use that folder; explicit paths, including both `--hil-replay` paths, are used as supplied.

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

Averaged across the three Dec 6 `Q128` low-FIFO sweeps (`recordings/hil_native_usb`, `hil_dsx_v3`, `hil_dsx_v3_r2`; 35 measured frequencies, 3-axis RMS acceleration in `g`, quiet floor = **`0.0022 g`**):

![DualSense Edge VCM Frequency Response (3-Axis RMS g @ amp=0.75)](assets/vcm_frequency_response.svg)

> [!NOTE]
> **No channel imbalance — the `~1.9×` Right-over-Left `accel` gap is IMU PCB placement, not a weaker Left VCM.** Both actuators deliver matching whole-shell torque on the location-independent 3-axis gyroscope (`Dec 6` 3-sweep mean: `65 Hz` `76.1` R vs `75.9` L rad/s² → `1.00×`; `80 Hz`: `0.97×`; `100 Hz`: `0.92×`; `120 Hz`: `0.93×`; `150 Hz`: `1.00×`) and lateral `accel_x` (`60 Hz`: `0.33 g` R vs `0.34 g` L). The gap sits in `accel_z` (`0.82 g` R vs `0.32 g` L at `60 Hz`, `2.57×`) because the IMU die sits asymmetrically closer to the right grip on the DualSense Edge PCB (`a = a_cm + α × r`). Averaging peak-normalized acceleration across all 4 sweeps (Nov 28 + 3× Dec 6, spanning two independent desk placements) also averages out localized hard-desk contact modes (`50–160 Hz` R/L within `0.90–1.09×`; `100 Hz`: `0.94×`). Stereo L/R gain is therefore intentionally left symmetric (`1.0 / 1.0`).

![DualSense Edge VCM Frequency Response — Adjusted Multi-Sweep Mean](assets/vcm_frequency_response_adjusted.svg)

- **True mechanical resonance:** **`60–65 Hz`** (`0.687 g` avg at `60 Hz` [`0.902` R / `0.473` L], `0.606 g` avg at `65 Hz`; consistent with the Nov 28 `Q256` baseline peak at `60–65 Hz`).
- **Band sensitivity ratio:** Resonant rear band (`50–70 Hz`: `0.558 g` avg) is **`1.96×`** stronger than the upper front plateau (`95–130 Hz`: `0.285 g` avg; `1.79×` in the Nov 28 baseline) → equal-force calibration **`rear_gain = 0.60`**.
- **Clean upper plateau (`92–130 Hz`):** Smooth, monotonic response (`0.339 → 0.229 g` avg across `95–130 Hz`) before rolling off past `160 Hz` (`0.162 g` avg at `240 Hz`).
- **DSP mapping updated in [config.rs](../crates/haptics-dsp/src/config.rs) & [synth.rs](../crates/haptics-dsp/src/synth.rs):**
  - Rear slip band: **`50–70 Hz`** (`rear_gain = 0.60`)
  - Front slip band: **`92–130 Hz`** (`front_gain = 1.00`)
  - Impact kick sweep: **`74 → 50 Hz`** (sweeps dead-center through the `60–65 Hz` VCM resonance peak)
  - Discrete rut/curb knock: **`120 Hz`**, `14 ms` decay (`7.6–8.1 ms` measured mechanical rise — `~4×` faster attack than `65 Hz`!)

---

## 3. End-to-End Latency Budget, Rise Time & Ring-Down

Measured over 10× `STEP65` (`85 ms`) + 10× `CLICK120` (`16 ms`) trials (`recordings/hil_lab_final/step_latency.csv`):

| Metric | `STEP65` (`65 Hz`) | `CLICK120` (`120 Hz`, `16 ms`) | Notes |
|---|---:|---:|---|
| Delivery reliability | **`10/10` (100%)** | **`10/10` (100%)** | Zero dropped clicks with Proton running |
| App → PipeWire audio callback (`t_aud`) | `3.0 ms` | `3.3 ms` | `QUANT=256` (`5.33 ms`), `0` xruns |
| ALSA + USB URB delay (`/proc/asound`) | `26.7 ms` | `26.7 ms` | `512` ALSA + `768` USB frames |
| Total Cmd → Mechanical IMU onset (`t_mech`) | **`73.9 ms`** (`±3.0 ms`) | **`74.4 ms`** (`±4.0 ms`) | Includes `~44 ms` DualSense USB audio DSP/DAC |
| Mechanical rise (`10% → 90%`) | `31.0 ms` | **`8.1 ms`** | Proves why `120 Hz` knock gives crisp curb edges |
| Mechanical coil ring-down (`80% → 12%`) | `~51 ms` | `~22 ms` | Sets physical double-tap floor around `~35–40 ms` |

### PipeWire / WirePlumber Low-Latency Tuning & Bi-Modal DualSense USB FIFO Discovery

By default, PipeWire opens the DualSense Edge Full-Speed (`1000 µs` / `48`-frame packet) `ADAPTIVE` USB audio sink with `api.alsa.period-size = 128`, `period-num = 256` (`buffer_size = 32,768` frames), `headroom = 128`, and USB batch padding enabled, causing `snd-usb-audio` to keep `~16 ms` (`768` frames) of URBs in flight on top of `~10.7 ms` (`512` frames) of ALSA ring fill (`26.7 ms` total).

Pinning PipeWire globally to `QUANT=128` (`~/.config/pipewire/pipewire.conf.d/99-fixed-quantum.conf`) and adding a DualSense-only WirePlumber rule (`~/.config/wireplumber/wireplumber.conf.d/99-dualsense-latency.conf`) with `period-size = 96` (`2.0 ms`, exact `2×` USB packets), `period-num = 6` (`buffer_size = 576`), `headroom = 64`, and `disable-batch = true` reliably saves **`~10.0 ms`** of Linux host latency with `0` xruns and tighter jitter:

| Configuration | ALSA `buffer_size` | Min Free `avail` | `/proc/asound` `delay` | `t_aud` | `STEP65` / `CLICK120` `t_mech` | Residual (`t_mech - t_aud - asound`) |
|---|---:|---:|---:|---:|---:|---:|
| Baseline (`Q256`, `128×256`, `HR128`, batch) | `32,768` | `32,144` fr | `26.7 ms` | `3.0 / 3.3 ms` | `73.9` / `74.4 ms` (`±2.9 / ±4.0`) | `44.2 ms` |
| **`Q128`, `96×6`, `HR64`, no-batch (Run 1)** | **`576`** | **`160` fr (`3.3 ms`)** | **`19.0 ms`** | **`1.5 / 1.4 ms`** | **`42.1` / `41.9 ms` (`±3.1 / ±2.6`)** | **`21.6 ms`** |
| **`Q128`, `96×6`, `HR64`, no-batch (Verify 1–2)** | **`576`** | **`160` fr (`3.3 ms`)** | **`18.6–18.8 ms`** | **`1.3–1.7 ms`** | **`64.3` / `64.4 ms` (`±2.2–2.5`)** | **`44.0 ms`** |
| `Q128`, `96×5`, `HR48`, no-batch | `480` | `144` fr (`3.0 ms`) | `15.4 ms` | `1.1 / 1.5 ms` | `62.7` / `62.8 ms` (`±6.0 / ±4.1`) | `46.2 ms` |
| `Q128`, `96×4`, `HR48`, no-batch | `384` | `16` fr (`0.33 ms`) | `13.3 ms` | `2.1 / 1.7 ms` | `36.8` / `35.6 ms` (`±6.0 / ±4.7`) | `21.4 ms` |

- **Recommended production config (`Q128`, `96×6`, `HR64`, `disable-batch = true`):** Cuts `t_aud` (`3.0–3.3 → 1.4–1.7 ms`) and `/proc/asound` delay (`26.7 → 18.8 ms`) for a deterministic **`-10.0 ms`** host reduction (`74.4 → 64.3 ms` in the high-FIFO state, `41.9 ms` in the low-FIFO state), tightens `CLICK120` jitter (`±4.0 → ±2.5 ms`), maintains `3.3–5.3 ms` of free ALSA ring margin, and produces `0` xruns. (`96×4 / HR48` dips to `16` frames free margin and produces `+8–10 ms` per-trial jitter outliers.)
- **Bi-modal DualSense internal USB FIFO (`~21.5 ms` vs `~44.0 ms`) — Root Cause Proven & Mitigated:**
  - **Experiment 1 (PipeWire stream-reopen probes, `--hil-fifo-probe`):** Every **cold open** (ALSA closed `>= 19 ms`: `16/16` = `100%`) deterministically prefills the DualSense Edge's internal USB-to-I2S ring buffer to **`~45.2–46.8 ms`** residual (`~2,048` frames = `42.67 ms` + `~3–4 ms` DAC/mechanical onset). However, reopening within `< 20 ms` of ALSA close (`SET_INTERFACE 1 → 0 → 1`) catches the controller's I2S consumer **still draining** the cold ring buffer before firmware resets it, shrinking the FIFO fill linearly by the USB silence gap (`new_resid ≈ 46.8 ms − gap_ms`). If a second fast bounce drains the remaining buffer to `0`, firmware hits underrun and resets back to `~46 ms` — explaining the exact `HIGH / LOW / HIGH / LOW` (`20/20`) alternation observed on zero-wait back-to-back reopens.
  - **Experiment 2 (Direct ALSA `hw:` `start_threshold` & gap-drain sweep):** Bypassing PipeWire on `hw:4,0` proved that ALSA `start_threshold` (`96–576` frames) and `period_size` (`48` vs `96`) have **zero effect** on cold opens (`46.76–46.81 ms` residual across all configs). Controlled ALSA close→reopen gaps from cold confirmed exact linear drain and PLL lock stability (`gap=10 ms` → `28.77 ms` → `+1.5 s: 28.75 ms`; `gap=15 ms` → `24.76 ms` → `+1.5 s: 24.77 ms`; `gap >= 25 ms` → `46.78 ms` full reset).
  - **Production Silent Fast-Bounce Mitigation ([audio.rs](../crates/platform-io/src/audio.rs)):** `AudioEngine::start()` on Linux now opens a brief `140 ms` silent primer stream on Sony DualSense sinks, stops it, immediately sends `SPA_NODE_COMMAND_Suspend` to close ALSA (`SET_INTERFACE 1 → 0`), waits **`4 ms`** post-ALSA-close, and opens the production stream. Hands-off 10-start + 30 s active-haptics verification confirmed:
    - **`3 ms`:** `0/10` resets to `46 ms` (`27.7–37.9 ms` residual, mean `34.0 ms`), rock-solid `36.5–37.8 ms` (`±0.6 ms`) over 30 s (`~54–57 ms` total).
    - **`4 ms` (shipping default):** `0/10` resets to `46 ms` (`24.0–37.9 ms` residual, mean **`31.1 ms`**, `7/10` immediately `<= 32 ms`), holding `25–28 ms` (`41–47 ms` total) and stepping cleanly to `11–13 ms` (**`28.2–32.9 ms` total**, `pre_max = 29–34 LSB`, full `5,710–6,657 LSB` peaks) over 30 s with zero underruns or distortion.
    - **`5 ms`:** `1/10` startup reset (`47.9 ms`) and dropped to `7.3 ms` at `t = 15–20 s` before cleanly re-prefilling to `46.1 ms` at `t = 25 s` (confirming `4 ms` is the exact optimal point just short of the reset/underrun boundary).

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

---

## 7. DSX v3 (`DSX.Mod.v1`) vs. Native Direct USB HIL Comparison (`Dec 6, 2026`)

Following the addition of the read-only HID `ImuTap`, `--backend auto|native|dsx|udp` override, and `--hil-dsx-verify` suite ([hil_lab.rs](../crates/app/src/hil_lab.rs), [controller.rs](../crates/platform-io/src/controller.rs)), back-to-back full 4-experiment HIL characterization sweeps, protocol/actuator probes, and paired real-stage `.simrec` replays were captured on the same stationary **DualSense Edge** (`054c:0df2`, USB-C, Linux PipeWire `Q128` + `96×6` / `HR64` / `disable-batch = true` + `4 ms` low-FIFO silent fast-bounce) comparing **Native Direct USB** against **DSX Linux beta (`DSX.Mod.v1.sock`) + 4-ch PipeWire PCM**.

### A. Full Characterization Comparison (`Native Direct` vs. `DSX v3` Loopback On/Off)

| Configuration / Run | `STEP65` Hits | `STEP65` `t_aud` / `t_mech` (`SD`, span) | `CLICK120` Hits | `CLICK120` `t_aud` / `t_mech` (`SD`, span) | `CLICK120` Rise / Ring-Down | `60 Hz` Peak (R / L) | Rear/Front Ratio (`50–70` vs `95–130 Hz`) |
|---|---:|---|---:|---|---|---:|---:|
| Nov 28 Baseline (`Q256`, Native, `hil_lab_final`) | `10/10` | `2.97` / `73.9 ms` (`±2.0`, `5.9 ms`) | `10/10` | `3.34` / `74.0 ms` (`±2.6`, `8.2 ms`) | `8.1` / `~22 ms` | `0.564` / `0.315 g` | `1.79×` |
| **Dec 6 Native Direct USB (`hil_native_usb`)** | **`10/10`** | **`1.74` / `34.4 ms` (`±1.13`, `3.1 ms`)** | **`10/10`** | **`2.00` / `33.9 ms` (`±1.17`, `3.5 ms`)** | **`7.6` / `25.9 ms`** | **`0.909` / `0.461 g`** | **`1.93×`** |
| Dec 6 DSX v3 — `DSX_Persistent` loopback **ON** (`hil_dsx_v3`) | `10/10` | `1.71` / `64.1 ms` (`±1.18`, `3.0 ms`) | `10/10` | `2.12` / `64.3 ms` (`±1.14`, `4.3 ms`) | `9.1` / `30.2 ms` | `0.875` / `0.459 g` | `1.91×` |
| **Dec 6 DSX v3 — loopback OFF (`hil_dsx_v3_r2`)** | **`10/10`** | **`2.96` / `36.0 ms` (`±0.69`, `2.1 ms`)** | **`10/10`** | **`2.22` / `35.5 ms` (`±0.88`, `3.0 ms`)** | **`8.7` / `30.1 ms`** | **`0.923` / `0.498 g`** | **`2.04×`** |

*(Absolute `g` magnitude differs between the Nov 28 and Dec 6 sessions due to desk coupling / sink volume; all three Dec 6 runs were captured back-to-back at the exact same controller resting orientation `accel ≈ (-52, 8390, 1458)` with quiet floor `0.0021–0.0022 g`.)*

Key findings:
- **`~40 ms` end-to-end latency reduction from baseline to shipping low-FIFO config:** Combining PipeWire `Q128` (`96×6`, `HR64`, `disable-batch = true`) with the `4 ms` silent fast-bounce cuts Native Direct USB total mechanical latency from **`73.9–74.0 ms`** (`5.9–8.2 ms` span) down to **`33.9–34.4 ms`** (`3.1–3.5 ms` span) with `10/10` (`100%`) `16 ms` click delivery and `7.6 ms` `CLICK120` mechanical rise.
- **`DSX_Persistent` Audio-to-Haptics loopback causes a `+28–30 ms` cold-FIFO latency penalty:** When DSX Audio-to-Haptics holds the DualSense PipeWire sink open (`hil_dsx_v3`), StagePulse's `SPA_NODE_COMMAND_Suspend` fast-bounce cannot close ALSA (`SET_INTERFACE 1 → 0`), pinning the controller's internal USB-to-I2S FIFO in its cold `~45 ms` prefill state (`64.1–64.3 ms` total latency) while also mixing desktop audio into haptics.
- **Disabling DSX loopback restores full parity with Native Direct USB:** In `hil_dsx_v3_r2` (loopback disabled), DSX v3 + 4-ch PipeWire PCM achieves **`35.5–36.0 ms`** total mechanical latency (`2.1–3.0 ms` span — within `~1.6 ms` of Native Direct USB), **`10/10` (`100%`)** `CLICK120` delivery without StagePulse sending `8 ms` `0x00` HID keepalives (DSX owns HID and keeps USB audio haptics open), matching `60 Hz` resonance (`0.923 / 0.498 g`), matching amplitude linearity up to `0.94`, and matching double-tap valley separation (`40 ms`: `0.60` vs `0.55`; `90 ms`: `0.37` vs `0.41`; `140 ms`: `0.20` vs `0.18`).

### B. DSX v3 Protocol & Actuator Verification (`--hil-dsx-verify`)

Four `--hil-dsx-verify` captures (`hil_dsx_verify.csv`, `hil_dsx_verify_r2.csv`, `hil_dsx_verify_noloopback.csv`, and `hil_dsx_xbox_verify.csv`) verified `DSX.Mod.v1` handshake, all 7 adaptive trigger modes (`20..=26`, including the corrected `MULTIPLE_POSITION_VIBRATION` parameter order `[...10 zones, freq]`), RGB lightbar, Player LEDs, `ResetToUserSettings`, and physical IMU output across DSX actuators:

| Test Case (`--hil-dsx-verify`) | `hil_dsx_verify.csv` (Run 1) | `hil_dsx_verify_r2.csv` (Run 2) | `hil_dsx_verify_noloopback.csv` (Loopback OFF) | Interpretation |
|---|---:|---:|---:|---|
| `FLOOR` (quiet baseline) | `16.7 LSB` RMS (`2.04 mG`), pk `37.4` | `17.9 LSB` RMS (`2.19 mG`), pk `32.0` | `18.4 LSB` RMS (`2.25 mG`), pk `35.5` | Stationary IMU noise floor |
| `DSX_TYPE10_SINE60` (`60 Hz`, `220/255`) | `17.3 LSB` RMS, pk `39.2` (no motion) | `17.6 LSB` RMS, pk `40.5` (no motion) | `17.5 LSB` RMS, pk `37.6` (no motion) | At noise floor on tested DSX Linux beta build |
| `DSX_TYPE10_SINE110` (`110 Hz`, `220/255`) | `16.6 LSB` RMS, pk `31.8` (no motion) | `18.2 LSB` RMS, pk `40.1` (no motion) | `16.6 LSB` RMS, pk `37.7` (no motion) | At noise floor on tested DSX Linux beta build |
| `DSX_TYPE10_PINK140` (`140 Hz`, `180/255`) | `17.5 LSB` RMS, pk `39.3` (no motion) | `18.5 LSB` RMS, pk `45.9` (no motion) | `17.0 LSB` RMS, pk `45.4` (no motion) | At noise floor on tested DSX Linux beta build |
| **`DSX_TYPE9_RUMBLE`** (`200/160`, `250 ms`) | **`3,855 LSB` RMS**, pk **`6,415`** (`21.1 ms`) | **`3,738 LSB` RMS**, pk **`6,628`** (`35.9 ms`) | **`4,059 LSB` RMS**, pk **`6,986`** (`18.0 ms`) | Strong physical rumble (`783–853 mG` peak) |
| **`DSX_4CH_CLICK120`** (`10× 16 ms @ 120 Hz`) | **`10/10`**, pk **`6,265`**, onset `36.6 ms` | **`10/10`**, pk **`6,124`**, onset `50.8 ms` | **`10/10`**, pk **`6,079`**, onset **`33.7 ms`** (`31.9–35.0`) | Crisp, reliable 4-ch PCM under DSX control |

- **Why `Type=10` presets stayed at noise floor:** On the tested DSX Linux beta build over USB, `Type=10` Haptics presets produced `0` mechanical actuation (consistent with DSX+ licensing / non-BT USB routing behavior), whereas `Type=9` Rumble (`6,415–6,986 LSB` peak) and StagePulse's direct 4-ch PipeWire PCM (`10/10` hits, `6,079–6,265 LSB` peak) both actuated cleanly.
- **Virtual Xbox 360 emulation (`hil_dsx_xbox_verify.csv`):** Captured `0` IMU rows (header-only CSV) because DSX hides the physical/virtual DualSense `hidraw` node when emulating an Xbox 360 controller. StagePulse's `DSX.Mod.v1` trigger/LED control and 4-ch USB audio do not depend on `ImuTap`, but automated IMU resonance sweeps require Native HID or DSX DualSense passthrough.

### C. Paired Real-Stage `.simrec` HIL Replay Parity (`Native Direct` vs. `DSX v3`)

Replaying the exact same `12.0 s` `.simrec` slice (`sim_time = 5.0–17.0 s`) back-to-back via `--hil-replay --backend native` (`recordings/hil_replay_native.imu.csv`, `11,679` IMU rows) and `--hil-replay --backend dsx` (`recordings/hil_replay_dsx.imu.csv`, `11,757` IMU rows) confirmed near-identical live mechanical output:

| Metric (`12.0 s` paired replay) | Native Direct USB | DSX v3 + 4-ch PipeWire PCM | Parity |
|---|---:|---:|---:|
| 100 ms-binned RMS Pearson correlation (`n = 120` bins) | — | — | **`r = 0.9892`** |
| Overall 3-axis acceleration RMS | `1,343.8 LSB` (`0.1640 g`) | `1,301.9 LSB` (`0.1589 g`) | **`96.9%`** |
| 95th percentile (`p95`) acceleration | `2,817 LSB` | `2,794 LSB` | `-0.8%` |
| 99th percentile (`p99`) acceleration | `3,420 LSB` | `3,387 LSB` | `-1.0%` |
| Mean DSP VCM command `(L, R)` | `(0.187, 0.197)` | `(0.188, 0.197)` | Identical |

---

## 8. Windows WASAPI Shared vs. Exclusive + Low-FIFO HIL (`Dec 8, 2026`)

Measured on Windows (`x86_64-pc-windows-msvc`) against the same stationary **DualSense Edge** (`054c:0df2`, USB-C, Native USB HID, resting `accel ≈ (-50.8, 8399.7, 1459.4)`):

### A. WASAPI Driver Capabilities & Mode Latency Comparison

Probing `Speakers (2- DualSense Edge Wireless Controller)` directly via `IMMDevice` / `IAudioClient` / `IAudioClient3` explained why default `cpal` Shared Mode stayed at `~85–88 ms`:
- **`IAudioClient3::GetSharedModeEnginePeriod`:** Windows `usbaudio.sys` pins the Shared-mode engine period to `default = fundamental = min = max = 480 frames (10.00 ms)` with a `1,056`-frame (`22.00 ms`) ring buffer (`GetMixFormat`: 4-ch `48 kHz` `F32`, `channel_mask = 0x33` Quadraphonic). Neither `IAudioClient3::InitializeSharedAudioStream` (`86.18 ms`) nor `IAudioClient::Initialize(SHARED, min_hns)` (`85.86 ms`) reduces Shared-mode latency.
- **`AUDCLNT_SHAREMODE_EXCLUSIVE`:** `IsFormatSupported(EXCLUSIVE, ...)` accepts `4-ch 48 kHz 16-bit PCM` (`KSAUDIO_SPEAKER_QUAD`) at the hardware minimum period **`144 frames` (`3.00 ms`)** (`96 fr / 2.00 ms` is rejected with `AUDCLNT_E_INVALID_DEVICE_PERIOD`), eliminating Windows Shared Audio Engine mixing overhead and immediately dropping cold-open latency to **`52.4–53.8 ms`** (`1.28–1.35 ms` span).
- **4 ms Silent Fast-Bounce Drain on Windows Exclusive:** Just like Linux PipeWire (`§3`), closing a `140 ms` silent Exclusive primer (`SET_INTERFACE 1 → 0`) and reopening after `4 ms` catches the DualSense's internal USB-to-I2S FIFO mid-drain, achieving **`32.9–33.3 ms`** end-to-end latency with **`10/10` (100%)** repeatability:

| Windows Audio Path | `STEP65` Hits | `STEP65` `t_aud` / `t_mech` (`SD`, span) | `CLICK120` Hits | `CLICK120` `t_aud` / `t_mech` (`SD`, span) | `CLICK120` Rise (`10→90%`) / Peak |
|---|---:|---|---:|---|---|
| Pre-48 kHz `cpal` Shared (`hil_lab_win`) | `10/10` | `4.48` / `98.78 ms` (`±3.63`, `9.50 ms`) | `10/10` | `3.47` / `98.22 ms` (`±3.91`, `10.15 ms`) | `8.10 ms` / `5,301 LSB` |
| 48 kHz `cpal` Shared Run 1 (`hil_lab_win_48k`) | `10/10` | `4.07` / `88.20 ms` (`±4.98`, `12.99 ms`) | `10/10` | `5.34` / `87.25 ms` (`±2.45`, `8.32 ms`) | `7.98 ms` / `5,429 LSB` |
| 48 kHz `cpal` Shared Run 2 (`hil_lab_win_latency`) | `10/10` | `3.41` / `85.38 ms` (`±4.03`, `13.72 ms`) | `10/10` | `2.98` / `86.52 ms` (`±3.55`, `9.37 ms`) | `6.05 ms` / `5,398 LSB` |
| Cold WASAPI Exclusive `I16` (`144 fr / 3.0 ms`) | — | — | `6/6` | `1.39–2.93` / `52.42–53.83 ms` (`1.28–1.35 ms` span) | `5,358–5,506 LSB` |
| **Shipping WASAPI Exclusive `I16` + `4 ms` bounce (`hil_lab_win_lowfifo`)** | **`10/10`** | **`1.23` / `32.90 ms` (`±1.01`, `2.61 ms`)** | **`10/10`** | **`1.64` / `33.26 ms` (`±1.11`, `3.31 ms`)** | **`8.45 ms` / `5,878 LSB`** |

### B. Guaranteed-Cold Exclusive Fast-Bounce Sweep & 30 s Active Stability

Controlled cold (`>= 260 ms` closed) → `140 ms` silent Exclusive primer → `gap_ms` reopen probes (`3× CLICK120` each) confirmed the same linear USB-to-I2S drain and reset boundary observed on Linux:
- **`gap = 0 ms`:** `36.49 ms` (`t_aud = 2.04 ms`)
- **`gap = 2 ms`:** `35.65 ms` (`t_aud = 2.54 ms`)
- **`gap = 4 ms` (shipping default):** `30.98 ms` (`[29.99, 32.06, 30.89]`, `t_aud = 1.53 ms`) — `~9 ms` safety margin below the reset cliff
- **`gap = 6 ms`:** `31.03 ms` (`t_aud = 3.06 ms`)
- **`gap = 8 ms`:** `28.47 ms` (`t_aud = 2.54 ms`)
- **`gap = 12 ms`:** `25.47 ms` (`t_aud = 3.12 ms`)
- **`gap = 15 ms` / `25 ms`:** **`53.35 ms`** (full cold-FIFO reset)

Production verification via `--hil-fifo-stability 10 4 --backend native` ([audio.rs](../crates/platform-io/src/audio.rs)):
- **10× cold-start Low-FIFO repeatability:** **`10/10` (`100%`)** hit rate, `t_mech = 31.85–33.48 ms` (mean `32.75 ms`, `t_aud = 2.60–4.37 ms`, peak `6,396–6,819 LSB`).
- **30 s continuous active rally haptics** (gravel + 28–35% slip + 0.75 impacts): **`31.79–35.52 ms`** across `t = 0..30 s` (`t_aud = 1.51–3.33 ms`, `5,549–6,549 LSB` peak) with zero FIFO resets or underruns.
- **Shared-mode fallback:** If Exclusive mode is disabled in Windows Sound Settings or held by another application (e.g., DSX Audio-to-Haptics), StagePulse automatically falls back to `cpal` 48 kHz Shared Mode (`~86 ms`) and surfaces a diagnostic hint.

### C. Windows DSX 3.2 Beta (`DSX.Mod.v1`) vs. Native Direct USB HIL Parity (`Dec 8, 2026`)

Running the full Windows DSX 3.2 Beta (`Main_v3_Beta`, `\\.\pipe\DSX.Mod.v1`, Audio-to-Haptics loopback **OFF**) HIL suite against the same stationary **DualSense Edge** (`054c:0df2`, USB-C, `WASAPI Exclusive I16 · Low-FIFO 3.0 ms`, artifacts under `hil_lab_win_dsx`) demonstrated full steady-state 4-ch PCM parity with Native Direct USB alongside one protocol-interaction caveat:

- **Full 4-Experiment Characterization (`--hil-characterize --backend dsx` vs. Native `hil_lab_win_lowfifo`):**
  - **`STEP65` (`65 Hz`):** **`10/10` (`100%`)**, `t_aud = 1.57 ms`, **`t_mech = 33.01 ms`** (`SD = 0.52 ms`, `span = 1.19 ms`), peak `11,441 LSB` (Native: `10/10`, `1.23` / `32.90 ms`, `SD = 1.01`, `span = 2.61 ms`, `11,844 LSB`).
  - **`CLICK120` (`16 ms @ 120 Hz`):** **`10/10` (`100%`)**, `t_aud = 1.44 ms`, **`t_mech = 32.96 ms`** (`SD = 0.97 ms`, `span = 3.07 ms`), peak `5,582 LSB` (Native: `10/10`, `1.64` / `33.36 ms`, `SD = 1.18`, `span = 3.31 ms`, `5,878 LSB`).
  - **Frequency Transfer Function (`30–240 Hz`, 70 side×freq points):** **`r = 0.9955`** vs. Native; `60 Hz` resonance peaks `LEFT = 0.436 g` / `RIGHT = 0.819 g` (Native: `0.455 g` / `0.895 g`).
  - **Amplitude Linearity:** **`65 Hz r = 0.9993`**, **`120 Hz r = 0.9867`** vs. Native.
- **Low-FIFO Repeatability & 30 s Active Stability (`--hil-fifo-stability 10 4 --backend dsx`):**
  - **10× cold-start repeatability:** **`10/10` (`100%`)** `SAFE LOW-FIFO` (`t_aud = 1.52–3.05 ms`, `t_mech = 30.46–34.06 ms`, peak `5,672–6,414 LSB`, `resid = 28.93–31.02 ms`).
  - **30 s continuous active rally haptics:** **`30.52–33.51 ms`** across `t = 0..30 s` (`4,992–5,856 LSB` peak) with zero FIFO resets.
- **Protocol & Actuator Verification (`--hil-dsx-verify`, `hil_dsx_verify.csv`):**
  - `GetDSXStatus` (`DSX Received Instructions`, `connected=true`), all 7 adaptive trigger modes (`20..=26`), RGB lightbar, Player LEDs, `ResetToUserSettings`, and Legacy UDP (`:6969`, `DSX Received UDP Instructions`) all passed with `0` diagnostics.
  - **Windows `Type=10` Haptics & `50 Hz` Rate-Limit Behavior:** Unlike the tested Linux DSX build (`§7.B`), Windows DSX 3.2 Beta physically actuated `Type=10` presets (`DSX_TYPE10_SINE60`: `5,124.4 LSB` peak, `1,766.6 LSB` RMS, `0` diags; `DSX_TYPE10_SINE110`: `4,157.3 LSB` CSV max, hit DSX's `50 Hz` rate-limit diagnostic; `DSX_TYPE10_PINK140`: `38.0 LSB` noise floor while rate-limited) alongside `Type=9` Rumble (`4,526.6 LSB` CSV max, `1,536.5 LSB` RMS, `0` diags).
  - **`Type=9` / `Type=10 Stop` Audio-Mute Caveat (`[4/5]`):** Immediately after `[3/5]` issued `DSX_TYPE9_RUMBLE` + `build_haptics_stop(-1)`, `[4/5]`'s `CLICK120` 4-ch WASAPI probe hit `1/10` (`T0 = 1,596.7 LSB` CSV max, then `T1..T9 = 32.5–47.4 LSB` noise floor). In `--hil-characterize`, `--hil-fifo-stability`, and `--hil-replay` — which only send trigger/LED updates over `DSX.Mod.v1` and stream 4-ch WASAPI PCM without `Type=9`/`Type=10 Stop` — 4-ch haptics actuated `10/10` cleanly.
- **Paired `.simrec` HIL Replay Parity (`rbr_stage547_car6_1796754604.simrec`, `25.0s..40.0s`):**
  - Native USB logged `14,075` IMU rows (`25000..39988 ms`, `0.0914 g` RMS, `0.2213 g` p95, `0.7199 g` peak); DSX 3.2 logged `14,611` rows (`25002..38079 ms`, `0.0926 g` RMS, `0.2236 g` p95, `0.6365 g` peak — synchronous `DSX.Mod.v1` pipe ticks slowed `dt`-clamped `SimRecPlayer` slightly).
  - Over the overlapping `25..38 s` window (Native `0.0962 g` RMS / `VCM_rms = 0.1218` vs. DSX `0.0924 g` RMS / `VCM_rms = 0.1175`), binned envelope correlations reached **`r = 0.9256`** (`20 ms`, `n = 650`), **`r = 0.9553`** (`50 ms`, `n = 260`), and **`r = 0.9722`** (`100 ms`, `n = 130`), tracking command parity (`VCM_cmd r = 0.9098 / 0.9503 / 0.9718`).

---

## 9. Linux Bluetooth Native `0x31` HIL Verification (`Dec 9, 2026`)

Measured on Linux (`hid-playstation` `/dev/hidraw8`, no DSX running) against the same stationary **DualSense Edge** (`054c:0df2`, Bluetooth `BUS_BLUETOOTH`, `85%` battery, resting `accel ≈ (-57.7, 8395.4, 1457.8)`):

- **Environment & Audio Fallback (`--self-check` & `AudioEngine`):**
  - `./target/release/stagepulse --self-check` reported `DSX process running: no`, `DSX Linux proxy active: false`, `DSX Linux mod socket: None`, `DSX audio loopback: inactive`, `0` DualSense 4-ch PipeWire sinks, and `Wayland layer-shell: SUPPORTED`.
  - `AudioEngine::start()` cleanly returned `Err(DeviceError("No 4-channel DualSense / DSX PipeWire sink detected (plug via USB-C; BT fallback still runs via HID/DSX)."))` with `connected = false` (no panic or stereo fallback). *(Note: `--hil-characterize`, `--hil-fifo-stability`, and `--hil-replay` require a 4-ch USB/DSX audio sink and are not applicable to Native BT.)*
- **Connection & `0x31` Input Reports (`ControllerRuntime` & `dualsense-proto`):**
  - Both `BackendPreference::Auto` and `BackendPreference::NativeDirect` connected cleanly as `ActiveBackend::NativeBluetoothFallback` (`model = "DualSense Edge"`, `is_bluetooth = true`, `battery_pct = 85%`, `charging = false`).
  - `0x31` extended Bluetooth input reports (`78 B`, `offset = 2`) streamed at `200–790 Hz` depending on Bluetooth link activity (`779.0 Hz` during quiet floor capture), with a resting IMU noise floor of **`16.5 LSB` (`2.02 mG`) RMS** (`38.2 LSB` / `4.67 mG` peak).
- **HID `0x31` + CRC32 (`0xA2` seed) Legacy Rumble Actuation & Latency:**
  - `MOTOR_LEFT_200` (`L=200, R=0`): **`3,217.2 LSB` (`392.7 mG`) RMS**, **`6,075.3 LSB` (`741.6 mG`) peak**, `gyro_rms = 203.9` (run 1: `3,652.4 LSB` RMS / `6,254.9 LSB` peak).
  - `MOTOR_RIGHT_200` (`L=0, R=200`): **`2,532.1 LSB` (`309.1 mG`) RMS**, **`4,133.7 LSB` (`504.6 mG`) peak**, `gyro_rms = 51.6` (run 1: `2,827.1 LSB` RMS / `4,353.3 LSB` peak).
  - `BOTH_255` (`L=255, R=255`): **`4,094.0 LSB` (`499.8 mG`) RMS**, **`7,817.7 LSB` (`954.3 mG`) peak**, `gyro_rms = 236.8` (run 1: `4,781.6 LSB` RMS / `8,051.7 LSB` peak).
  - Step onset (`>= 180 LSB`, 5 trials each): `STEP_LEFT_220` **`5/5`** (`mean = 81.53 ms`, range `66.4–100.0 ms`; `68.72 ms` in prior run), `STEP_RIGHT_220` **`5/5`** (`mean = 97.28 ms`, range `67.3–125.2 ms`).
- **`compute_bt_rumble` Telemetry Mapping (`ControllerRuntime::tick`):**
  - `IDLE` `(0, 0)` → `17.8 LSB` (`2.2 mG`) RMS; `GRAVEL_95KMH` `(L=0, R=12)` → **`1,374.7 LSB` (`167.8 mG`) RMS**; `FRONT_SLIP_65` `(L=0, R=156)` → **`2,327.1 LSB` (`284.1 mG`) RMS**; `REAR_SLIP_75` `(L=107, R=0)` → **`2,478.2 LSB` (`302.5 mG`) RMS**; `IMPACT_CRASH` `(L=202, R=93)` → **`3,305.6 LSB` (`403.5 mG`) RMS** (`6,231.2 LSB` / `760.6 mG` peak); `AIRBORNE_GATED` `(0, 0)` → **`18.9 LSB` (`2.3 mG`) RMS** (cleanly muted to noise floor).
- **Adaptive Triggers, LEDs, `.simrec` BT Replay & Exit Cleanup:**
  - All 7 `TriggerEffect` modes (`Off`, `Feedback`, `SlopeFeedback`, `Weapon`, `Vibration`, `MultiPosFeedback`, `MultiPosVibration`), `RgbColor` lightbar, and `PlayerLeds` (`One..Five`, `Off`) wrote cleanly over BT `0x31` with `0` HID errors (`Trigger Vibration`: `36.7 LSB` RMS / `64.3 LSB` peak; `MultiPosVibration`: `43.9 LSB` RMS / `66.5 LSB` peak vs. `18.4 LSB` `Off` floor).
  - Replaying `8.0 s` of `recordings/rbr_stage341_car6_1795894303.simrec` (`14.3..22.3 s`, `MotorsportPurist` triggers + LEDs active) drove `553/553` active BT ticks (`max_cmd = (L=194, R=255)`) with `0` dropouts and `1,458` logged IMU samples (`2,625.5 LSB` / `320.5 mG` RMS, `6,577.9 LSB` / `803.0 mG` peak).
  - Calling `ControllerRuntime::disconnect_cleanly()` silenced rumble and reset triggers/LEDs cleanly back to the quiet IMU floor (**`15.4 LSB` / `1.88 mG` RMS**, `30.3 LSB` peak).

---

## 10. DSX Linux Virtual DualSense over Bluetooth (`Dec 9, 2026`)

Measured on Linux with **DSX Linux Beta** (`DSXLinux.Gui` / `dsx_linux` / `dsx-proxy`) bridging the **Bluetooth-connected DualSense Edge** (`054c:0df2`, MAC `44:46:48:cf:10:7d`, `70–80%` battery) into a **Virtual USB DualSense** (`/dev/hidraw9`, `054c:0df2`, `ImuTap` active at `280–693 Hz` via USB `0x01`) plus a virtual 4-channel PipeWire sink (`DualSense wireless controller (PS5)`, `48 kHz F32LE`, `DSX_Persistent` loopback active, no ALSA hardware card):

- **Protocol & Actuator Verification (`--hil-dsx-verify` & Legacy UDP `:6969`):**
  - `GetDSXStatus` returned `DSX Received Instructions` (`connected = true`, `Device #0: type=0, conn=1 [Bluetooth], AT=true, LB=true, PLED=true, Rumble=true, Haptics=true, Speaker=true`, `0` diagnostics); `DSX Legacy UDP (:6969)` also responded `OK`.
  - All 7 Adaptive Trigger modes (`20..=26`), RGB lightbar, Player LEDs, and `ResetToUserSettings` executed with `0` diagnostics.
  - Unlike USB passthrough (`§7.B`), DSX Virtual DualSense over BT physically actuated **`Type=10` Haptics presets** (`DSX_TYPE10_SINE60`: **`5,005.6 LSB` peak / `1,682.6 LSB` RMS**, `0` diags; `DSX_TYPE10_SINE110`: `4,080.6 LSB` peak / `1,109.0 LSB` RMS with DSX's `50 Hz` rate-limit diagnostic; `DSX_TYPE10_PINK140`: rate-limited at `33.3 LSB`) alongside **`Type=9` Rumble** (`6,974.7 LSB` peak / `3,129.4 LSB` RMS, `0` diags).
  - Sending `Type=10` + `build_haptics_stop(-1)` did **not** mute subsequent 4-ch PipeWire PCM (`50 ms @ 120 Hz` post-stop probe hit **`4,566.9 LSB` peak**).
- **4-Channel PipeWire PCM Bridging over Bluetooth (`--hil-characterize --backend dsx`, `--hil-replay`, & Wide-Window Probe):**
  - **DSX Linux Virtual DualSense forwards 4-ch PipeWire PCM haptics over Bluetooth to the physical DualSense Edge VCMs:**
    - `freq_sweep.csv` (`30–240 Hz`, `amp = 0.75`, quiet floor `14.75 LSB`): **LEFT** peaked at `65 Hz` (`0.368 g`, `50–70 Hz` mean `0.268 g` vs. `95–130 Hz` `0.191 g`, `1.40×`); **RIGHT** peaked at `70 Hz` (`0.600 g`, `0.496 g` vs. `0.346 g`, `1.43×`).
    - `linearity.csv` (`65 Hz`): scaled smoothly from `1.3–1.7 mG` (`0.00–0.06`) to `15.3 mG` (`0.15`), `75.1 mG` (`0.55`), and `154.5 mG` (`0.94`); `120 Hz` scaled up to `68.8 mG` (`0.94`).
    - Paired `.simrec` replay (`rbr_stage341_car6_1795894303.simrec`, `14.3..22.3 s`, `--backend dsx`): logged `5,540` IMU rows (`692.5 Hz`), **`1,166.0 LSB` (`0.1423 g`) RMS**, `2,442.1 LSB` (`0.2981 g`) `p95`, and **`7,709.3 LSB` (`0.9411 g`) peak** (`mean_vcm = (0.1655, 0.1597)`). `--backend auto` also cleanly selected `DsxV3` + `ImuTap` (`2,773` IMU rows over `4.0 s`).
  - **Bluetooth 4-ch audio pipeline latency (`~187–196 ms`) & HIL harness window caveat:**
    - Clean wide-window (`500 ms` settle, `380 ms` capture) probes measured **`STEP65_85ms`: `4/5` hits (`t_aud = 2.32 ms`, `t_mech = 187.16 ms`, span `162.1–209.5 ms`, `6,713 LSB` mean peak)** and **`CLICK120_16ms`: `5/5` hits (`t_aud = 1.90 ms`, `t_mech = 195.71 ms`, span `174.7–211.6 ms`, `2,786 LSB` mean peak)**.
    - Because the standard `--hil-dsx-verify [4/5]` (`126 ms`), `--hil-fifo-stability` Part 1 (`15..125 ms`), and `--hil-characterize` inter-trial settles (`45–150 ms`) are tuned for wired USB (`33–64 ms`), pulses arrive after those short capture windows (`1/10` in `[4/5]` and `0/5` in `--hil-fifo-stability` Part 1) or bleed into the next step (`120 Hz amp=0.00` `97.3 mG` after `65 Hz 0.94`). Native BT `0x31` (`81.5–97.3 ms`, `§9`) offers roughly half the latency for crisp timing, whereas DSX Virtual DualSense over BT trades `~190 ms` latency for full 4-ch procedural VCM fidelity.
- **Process detection fix ([pipe_client.rs](../crates/dsx-bridge/src/pipe_client.rs)):** Observed `/proc/<pid>/comm` values on Linux (`dsx_linux`, `DSXLinux.Gui`, `dsx-proxy`) were added to `is_dsx_process_name()` so `detect_dsx_process_running()` and `--self-check` report `DSX process running : yes` even when `DSX.Mod.v1.sock` is disabled.

> [!WARNING]
> **Use a wired USB-C connection whenever possible.** Over Bluetooth, Native `0x31` legacy rumble adds roughly `+48–63 ms` (`81.5–97.3 ms` vs. `33.9–34.4 ms` USB-C) and drops 4-ch PCM, while DSX Linux Virtual DualSense 4-ch PCM adds **`~150–160 ms`** (`187.2–195.7 ms` vs. `35.5–36.0 ms` USB-C). Reserve Bluetooth for casual/wireless sessions where haptic timing latency is not critical.

> [!NOTE]
> For release-acceptance status across all advertised controllers, OSes, transports, DSX versions, display stacks, and lifecycle scenarios (unplug/replug, suspend/resume, game restart, and exit cleanup), see [Tested Compatibility Matrix & Release Acceptance Record](compatibility_matrix.md).
