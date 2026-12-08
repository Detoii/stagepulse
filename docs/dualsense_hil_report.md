# DualSense Edge Hardware-in-the-Loop (HIL) Characterization & Tuning Report

All measurements were captured directly on a stationary **DualSense Edge** (`054c:0df2`, USB-C, PipeWire 4-ch 48 kHz F32LE direct sink, `QUANT=256`, `0` xruns, Adaptive Triggers **OFF**) using its onboard 1 kHz USB IMU (`8,192 LSB/g`) via the `--hil-characterize` lab harness ([hil_lab.rs](../crates/app/src/hil_lab.rs)) and real-stage `--hil-replay` verification.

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
