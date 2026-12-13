<div align="center">

<img src="docs/assets/stagepulse.webp" alt="StagePulse" />

**DualSense haptics, adaptive triggers, and a live grip HUD for Richard Burns Rally**

Windows & Linux · NGP / RallySimFans

[**Download Releases**](https://github.com/Detoii/StagePulse/releases) · [Quick Start](#quick-start) · [Setup Guide](docs/getting_started.md) · [Compatibility](docs/compatibility_matrix.md)

</div>

---

StagePulse turns live RBR telemetry into detailed tactile feedback on a **DualSense or DualSense Edge**. Under heavy braking, L2 chatters as the front tires lock. Back on the throttle, R2 vibrates as the wheels break loose. Each grip drives procedural voice-coil haptics for the two wheels on its side, separating front and rear slip by pitch, layering road texture underneath, and briefly ducking surrounding cues on hard compressions so a rut or landing punches cleanly through mid-slide.

<img src="docs/assets/hud.webp" alt="StagePulse 4-Corner Chassis and Tuning Expanded HUD layouts" />

*One gravel corner, 2.5 seconds apart: the compact 4-corner HUD under full front lockup (left), followed by the expanded HUD on exit with rear wheelspin, wheel Δ-speed bars, trigger states, and the **SLIDE** oversteer cue (right).*

## What it does

- **4-channel procedural USB haptics (~33–36 ms measured):** Drives both DualSense voice-coil motors directly at 48 kHz over WASAPI Exclusive (Windows) and PipeWire (Linux), with no companion app required. Distinct front/rear slip bands, road surface texture, airborne droop gating (weightless silence mid-jump), and impact sidechain ducking all run out of the box.
- **Adaptive triggers & RPM LEDs:** Dynamic L2 brake lockup chatter and R2 wheelspin vibration (with an optional rev-limiter micro-pulse) across four trigger profiles (*Motorsport Purist* by default), plus a shift lightbar and progressive 5-LED touchpad RPM bar.
- **Click-through in-game HUD:** Three layouts (*4-Corner Chassis*, *Horizontal Slip Strip*, *Tuning Expanded*) tracking per-wheel slip, suspension travel, impacts, and `PUSH` / `SLIDE` balance cues. Uses native `wlr-layer-shell` on Wayland and a borderless/windowed overlay on Windows and X11.
- **Optional RBR FFB/wheel bridge (`StagePulse Plugin.dll`):** Streams continuous wheel speeds, steering torque, and per-wheel surface IDs alongside NGP UDP telemetry. In [tarmac and snow tests](docs/rbr_ffb_and_lateral_dynamics.md#empirical-live-gains-measured-on-paired-simrec--ffbcsv-runs), lockup detection fired **54–56 ms earlier** than with NGP UDP alone. Also includes a built-in UDP relay for SimHub and external dashboards.
- **Session recording, replay & tuning bench:** Record `.simrec` stages, scrub back to any corner, and replay the exact haptics on your controller while inspecting the live slip and VCM trace.

## Quick start

**Recommended setup:** Connect over **USB-C**, install **`StagePulse Plugin.dll`**, and start with the default haptic profile.

1. **Install StagePulse:** Grab a package from [GitHub Releases](https://github.com/Detoii/StagePulse/releases) (Windows installer or portable ZIP; Linux AppImage, `.deb`, `.rpm`, or Arch `.pkg.tar.zst`), or build from source on [Windows](docs/building_windows.md) or [Linux](docs/building_linux.md). On Linux, run StagePulse natively alongside RBR under Wine or Proton.
2. **Install the [RBR plugin](docs/getting_started.md#6-optional-ffbwheel-bridge):** With RBR closed, let the Windows installer copy `StagePulse Plugin.dll` into `<RBR>/Plugins/`, or copy the 32-bit DLL there manually (including for Wine/Proton installs).
3. **Enable UDP telemetry:** In the RSF Launcher, [enable UDP telemetry](docs/getting_started.md#2-enable-rbr-telemetry) on `127.0.0.1:6776` (keep this active alongside the plugin).
4. **Verify USB audio:** In **Overlay & Diagnostics**, select **Native Direct** and confirm the controller audio endpoint shows **`48000 Hz, 4 ch`** (Quadraphonic on Windows; Pro Audio or Direct 4ch on Linux). Keep your speakers or headphones as your desktop output.
5. **Test both grips:** In **Bench & IMU Calibration**, pulse **FL Lock** (left grip) and **RR Spin** (right grip), then click **Stop**.
6. **Drive:** Switch **Live Telemetry → Telemetry Source** back to **Richard Burns Rally (NGP)** and enter a stage. Watch **Ground Speed** respond and look for **RBR Plugin :6777** in the header to confirm the DLL is live.

Need platform audio details, HUD positioning, or SimHub forwarding? See the [Setup Guide](docs/getting_started.md): [Audio & udev](docs/getting_started.md#3-connect-the-controller-and-audio) · [HUD overlay](docs/getting_started.md#read-and-position-the-hud) · [SimHub relay](docs/getting_started.md#2-enable-rbr-telemetry) · [Troubleshooting](docs/getting_started.md#troubleshooting).

## Session replay & live tuning

[Record a stage](docs/getting_started.md#recording-storage) and open it in [Session Replay](docs/getting_started.md#replay-a-session) to regenerate haptics from saved telemetry. Scrub back to a tricky braking zone or gravel exit to see which wheel locked first, watch how the grips responded, and feel the exact point traction returned.

<img src="docs/assets/replay.webp" alt="StagePulse Session Replay showing live HUD preview, actuator meters, and rolling slip and VCM chart" />

*The yellow trace tracks peak signed wheel slip (dropping to −1 at full lock and climbing above zero on wheelspin), overlaid against left (blue) and right (violet) grip output.*

The default profile works out of the box, with no calibration or manual tweaking required. When you want to dial things to taste, **Tactile Tuning & Profiles** applies every change live to the controller (starting presets for Tarmac/Gravel/Snow, grip gains, trigger profiles, sidechain ducking, and shift-light thresholds), and the bench includes an optional [40–180 Hz IMU grip calibration sweep](docs/getting_started.md#optional-grip-calibration).

<details>
<summary>Preview: Tactile Tuning &amp; Profiles</summary>

<img src="docs/assets/tuning.webp" alt="StagePulse Tactile Tuning and Profiles tab" />

</details>

## Connections & latency

| Connection | Capabilities | Measured latency (DualSense Edge) |
| --- | --- | --- |
| **Native Direct (USB-C)** *(recommended)* | 4-ch 48 kHz procedural VCM haptics, adaptive triggers, LEDs. No companion app needed. | **~33–34 ms** (Windows WASAPI Exclusive / Linux PipeWire) |
| **[DSX](docs/getting_started.md#5-bluetooth-and-dsx) (USB-C)** | Virtual controller emulation + trigger/LED control via `DSX.Mod.v1` or legacy UDP, paired with 4-ch USB audio. | **~33–36 ms** (with Audio-to-Haptics loopback off) |
| **Native Direct (Bluetooth)** | Legacy two-motor rumble (`0x31`), adaptive triggers, and LEDs. | **~82–97 ms** ([Linux BT HIL tests](docs/dualsense_hil_report.md#9-linux-bluetooth-native-0x31-hil-verification-dec-9-2026)) |

*Use wired USB-C whenever possible for crisp curb/lockup timing. Hardware-in-the-loop verification on the standard DualSense (`054c:0ce6`) is still pending; see the [Compatibility Matrix](docs/compatibility_matrix.md) for full OS, controller, and DSX coverage.*

## Documentation

| Guide | What it covers |
| --- | --- |
| [Setup & Troubleshooting](docs/getting_started.md) | Installation, RBR telemetry, audio setup, HUD placement, recording, replay, DSX, and fixes |
| [Low-Latency PipeWire Setup](docs/linux_low_latency_audio.md) | Linux realtime scheduling (`pipewire` group + systemd limits), 128-frame controller quantum, and DualSense ALSA tuning |
| [Architecture](docs/architecture.md) | Rust workspace layout, threading model, DSP synthesis pipeline, HUD, and DSX v3 wire protocol |
| [Command-Line Diagnostics](docs/diagnostics.md) | `--self-check` environment checks and headless hardware-in-the-loop (HIL) commands |
| [DualSense Edge HIL Report](docs/dualsense_hil_report.md) | Measured VCM frequency response, latency budget, low-FIFO bounce, and Native vs. DSX parity |
| [Telemetry & Recordings](docs/rbr_telemetry_and_recordings.md) | 664-byte NGP packet offsets, `.simrec` / `.imu.csv` / `.ffb.csv` schemas, and car/surface fingerprints |
| [FFB & Lateral Dynamics](docs/rbr_ffb_and_lateral_dynamics.md) | Reverse-engineered RBR/NGP FFB pipeline, `StagePulse Plugin.dll` bridge, and lockup lead-time gains |

## Building & development

StagePulse builds with stable **Rust 1.95+** against the checked-in lockfile. Follow the [Windows](docs/building_windows.md) or [Linux](docs/building_linux.md) build guide for platform toolchains and native dependencies.

Before opening a PR or tagging a release, run `cargo fmt --all` and both the **debug** and **release** test suites listed in [AGENTS.md](AGENTS.md#verification--hil-commands) (debug assertions in `egui` catch UI bugs that release builds hide; [CI](.github/workflows/ci.yml) runs debug tests on Linux and Windows, and [release.yml](.github/workflows/release.yml) packages tagged builds).

To browse the workspace Rust API locally, run `cargo doc --locked --workspace --no-deps` and open `target/doc/sim_telemetry/index.html`. Local captures placed in the gitignored `recordings/` folder unlock additional surface-classifier regression tests; keep recordings and CSV sidecars out of Git.

## License

[BSD 3-Clause](LICENSE) · Copyright © 2026 Detoi. Third-party materials retain their respective licenses; see [NOTICE](NOTICE) for DSX protocol attribution. Packaged releases include `THIRD-PARTY-NOTICES.txt` with dependency and font licenses plus links to MPL source archives.
