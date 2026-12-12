# StagePulse

**Cross-platform DualSense / DualSense Edge procedural haptics, adaptive triggers, and grip/chassis HUD for rally & racing simulators.**

*Works with DSX* — runs natively (zero external apps on Windows & Linux) **or** alongside Steam DSX (`DSX.Mod.v1` Named Pipe on Windows DSX **3.2 Beta (`3.2.0.13+`, Steam `beta` branch)** with **Mod system** enabled, or DSX Linux Unix Socket; Legacy DSX UDP `:6969` for `3.1.x`) for virtual Xbox 360 emulation and wireless Bluetooth haptics + 3.5 mm audio.

## Getting started

Start with a DualSense or DualSense Edge connected over USB and either **ReRBR** or **Richard Burns Rally with NGP** (such as RallySimFans).

1. Download a prebuilt release from [GitHub Releases](https://github.com/Detoii/StagePulse/releases) — **Windows** (installer `.exe` or portable `.zip`) or **Linux** (`.AppImage` with embedded `zsync` auto-update metadata for **Gear Lever** / **AppImageUpdate**, plus `.deb`, `.rpm`, and Arch `.pkg.tar.zst`, each bundling the optional 32-bit `StagePulse Plugin.dll`) — or build from source using the [Windows](docs/building_windows.md) or [Linux](docs/building_linux.md) guide (requires **Rust 1.95+** with the current lockfile).
2. Follow the [first-run guide](docs/getting_started.md) to enable ReRBR or RSF telemetry, select the controller/audio backend, and check haptics before driving.

In **ReRBR**, enable **Settings → Telemetry → Send NGP telemetry** at `127.0.0.1:6776`. Select **RBR (NGP) / ReRBR** in StagePulse and start a live drive. The optional DLL is for original RBR only.

The first-run guide also covers Bluetooth/DSX, sharing telemetry with SimHub, the optional RBR plugin, and troubleshooting.

Recordings use your user data directory: `~/.local/share/stagepulse/recordings` on Linux (respecting `$XDG_DATA_HOME`) and `%LOCALAPPDATA%\Detoii\StagePulse\data\recordings` on Windows. Under **Overlay & Diagnostics → Recording & Replay**, choose a custom folder or click **Open recordings folder**. See [recording storage](docs/getting_started.md#recording-storage) for configuration and moving older sessions.

## Flagship Sim & Extensibility
- **Live adapter:** ReRBR and Richard Burns Rally (NGP / RallySimFans) share the same UDP telemetry format (`:6776`, plus built-in UDP relay forwarder for SimHub & dashboards)
- **Built for multi-sim growth:** Normalized `sim-telemetry` architecture ready for DiRT Rally 2.0, EA SPORTS WRC, Assetto Corsa, BeamNG, and more

## Key Features
- **3-Layer Orthogonal Procedural 4-Ch PCM Haptics (`48 kHz`):** Wheel-speed-coupled front/rear slip calibrated to the DualSense Edge's HIL-measured `60–65 Hz` VCM mechanical resonance peak, transient suspension/curb/chassis-crash impacts, granular gravel/snow surface textures, **slip & impact sidechain ducking**, and **airborne droop gating**—with silent speaker channels (`ch0 = ch1 = 0.0`) and zero clipping.
- **Lateral Understeer/Oversteer Separation + Optional `StagePulse Plugin.dll` FFB Bridge:** Online self-calibrating bicycle model separates front understeer washout from rear oversteer on pure UDP, and optionally pairs with the passive 32-bit `StagePulse Plugin.dll` (`127.0.0.1:6777`, `SPFB` v2) for raw steering-column torque (`car + 0xAEC`), continuous wheel angular velocity, and exact per-wheel RBR surface IDs.
- **4 Adaptive Trigger Philosophies:** *Motorsport Purist* (whisper-light brake slope + lockup chatter), *Dynamic Load-Aware*, *Front-Corner 2×2 Spatial Anchor*, and *Featherweight Pure Cue*.
- **Click-Through Telemetry HUD Overlay:** Pure-`egui` grip, wheel-speed delta, and suspension travel/impact HUD—native **`wlr-layer-shell`** on Linux Wayland (with automatic RBR monitor tracking and auto-hide when RBR is closed) and transparent click-through viewports on Windows & X11, plus system tray support.
- **Built-In Bench, IMU Calibration Lab & `.simrec` Replay:** 7 wheel patterns, 60 s stepped-sine, instant corner pulses, automated VCM resonance sweep using the controller's onboard IMU, and synchronized `.simrec` + `.imu.csv` + `.ffb.csv` stage recording/replay.

## Documentation
- [First Run & Troubleshooting](docs/getting_started.md)
- [Tested Compatibility Matrix & Release Acceptance Record](docs/compatibility_matrix.md) — verified vs. open combinations across controllers, OSes, USB/BT, DSX versions, display systems, and fault recovery
- [Building & Running on Windows](docs/building_windows.md) — dependencies, build, HIL commands, RBR plugin setup
- [Building & Running on Linux](docs/building_linux.md) — dependencies, HID permissions, PipeWire setup
- [Architecture & Protocol Blueprint](docs/architecture.md)
- [DualSense Edge HIL Characterization Report](docs/dualsense_hil_report.md)
- [RBR NGP Telemetry, Recording Formats & Car/Surface Findings](docs/rbr_telemetry_and_recordings.md)
- [RBR/NGP FFB Internals & Lateral Dynamics Analysis](docs/rbr_ffb_and_lateral_dynamics.md)
- [NOTICE](NOTICE) — Apache-2.0 protocol attribution for *DSX by Paliverse*

## Development checks

After Rust edits, run `cargo fmt --all`, then verify with `cargo fmt --all -- --check`. CI and release workflows enforce this check on Linux and Windows. Follow [AGENTS.md](AGENTS.md#verification--hil-commands) and the platform build guides for the remaining validation commands.

## License

StagePulse is licensed under the [BSD 3-Clause License](LICENSE).
Copyright (c) 2026 Detoi.

Third-party dependencies and materials retain their respective licenses. See
[NOTICE](NOTICE) for DSX protocol attribution.
