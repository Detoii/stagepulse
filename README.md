# ![StagePulse](docs/assets/stagepulse.webp)

**DualSense haptics, adaptive triggers and a live grip HUD for Richard Burns Rally**

Windows & Linux · NGP / RallySimFans

**[Releases](https://github.com/Detoii/StagePulse/releases)** · [Quick start](#getting-started) · [Setup guide](docs/getting_started.md)

StagePulse turns RBR telemetry into feedback you can feel on a **DualSense or DualSense Edge**. Under hard braking, L2 chatters as the front wheels lock. Get back on the throttle and R2 vibrates as the wheels spin. Each grip carries the vibrations from the two wheels on its side.

![Two HUD layouts from a gravel stage. Both front wheels lock at −100% slip, then the rear wheels spin at +52% and +47% as the SLIDE indicator lights up.](docs/assets/hud.webp)

*One gravel corner, 2.5 seconds apart.* The four-corner HUD shows both front wheels locked. In the expanded view, the rear wheels are spinning and **SLIDE** signals oversteer. The outer bars track suspension travel.

## Getting started

**Use USB, install `StagePulse Plugin.dll`, and keep the default profile.** The DLL supplies continuous wheel speeds so StagePulse can start the brake cue sooner. In [tarmac and snow tests](docs/rbr_ffb_and_lateral_dynamics.md#empirical-live-gains-measured-on-paired-simrec--ffbcsv-runs), StagePulse detected lockup **54–56 ms earlier** with the plugin than with NGP telemetry alone.

1. **Install StagePulse.** Check [GitHub Releases](https://github.com/Detoii/StagePulse/releases) for Windows (installer or portable ZIP) and Linux (AppImage, Debian, RPM or Arch) packages. You can also build from source on [Windows](docs/building_windows.md) or [Linux](docs/building_linux.md). On Linux, run StagePulse natively alongside RBR under Wine or Proton.
2. **Install the [RBR plugin](docs/getting_started.md#6-optional-ffbwheel-bridge).** With RBR closed, select your game folder in the Windows installer or copy `StagePulse Plugin.dll` into `<RBR>/Plugins/` yourself. Use the same 32-bit DLL under Wine or Proton.
3. **Enable telemetry.** Before launching RBR, [enable UDP telemetry in the RSF launcher](docs/getting_started.md#2-enable-rbr-telemetry) at `127.0.0.1:6776`. Keep this stream enabled alongside the plugin.
4. **Connect over USB.** In **Overlay & Diagnostics**, select **Native Direct**. Check that the controller audio device shows `48000 Hz, 4 ch`. Keep your speakers or headphones as the desktop output.
5. **Test each grip.** In **Bench & IMU Calibration**, try **FL Lock** for the left grip and **RR Spin** for the right. Press **Stop** when you’re done.
6. **Start a stage.** Switch **Live Telemetry → Telemetry Source** back to **Richard Burns Rally (NGP)**. Check that **Ground Speed** changes as you drive and look for **RBR Plugin :6777** in the header to confirm the DLL is active.

[Controller and audio setup](docs/getting_started.md#3-connect-the-controller-and-audio) · [HUD layouts and placement](docs/getting_started.md#read-and-position-the-hud) · [SimHub relay](docs/getting_started.md#2-enable-rbr-telemetry) · [Troubleshooting](docs/getting_started.md#troubleshooting)

## Replay a stage

[Record a stage](docs/getting_started.md#recording-storage) and open it in [Session Replay](docs/getting_started.md#replay-a-session). StagePulse recreates the feedback from the recorded telemetry. Rewind to a tricky corner to see which wheel locked first and feel when it regained grip.

![Session Replay at 84.4 seconds on gravel. The six-second chart shows the yellow slip trace falling to full lock and climbing into wheelspin, alongside the left and right grip output.](docs/assets/replay.webp)

The yellow line tracks the wheel with the most slip. In the gravel corner shown above, it drops to −1 at full lock, then climbs above zero as the wheels spin. Blue and violet show the output to the left and right grips.

### Controller defaults

The default profile reflects hours of driving stages in RBR and refining the feedback with help from a language model. Front and rear slip use distinct frequencies, and suspension hits briefly quiet the other effects so you can feel a rut mid-slide.

No calibration or manual tuning is needed. For personal preferences, [Tactile Tuning & Profiles](docs/assets/tuning.webp) offers controls for grip strength, trigger behavior and shift lights. The bench also supports [grip calibration](docs/getting_started.md#optional-grip-calibration).

## Choosing a connection

| Connection | What you get |
| --- | --- |
| **Native Direct over USB** | Four-channel audio haptics at 48 kHz, adaptive triggers and LEDs. No companion app required. |
| **Native Direct over Bluetooth** | Two-motor rumble, adaptive triggers and LEDs. |
| **[DSX](docs/getting_started.md#5-bluetooth-and-dsx)** | Virtual controller emulation, trigger and LED commands via the mod interface or legacy UDP. Haptics depend on the audio device and DSX version. |

**Start with USB for lower latency.** In [Native Direct tests on Linux](docs/dualsense_hil_report.md#9-linux-bluetooth-native-0x31-hil-verification-dec-9-2026), the DualSense Edge responded in about **34 ms over USB** and **82–97 ms over Bluetooth**. Hardware testing on the standard DualSense is still pending. See the [compatibility matrix](docs/compatibility_matrix.md) for coverage by platform.

## Technical documentation

| Guide | What it covers |
| --- | --- |
| [Architecture](docs/architecture.md) | Rust workspace, telemetry pipeline, haptic synthesis and HUD |
| [Command-line diagnostics](docs/diagnostics.md) | Device checks and hardware-in-the-loop tests |
| [DualSense Edge measurements](docs/dualsense_hil_report.md) | Actuator response, latency and replay comparisons |
| [Telemetry and recordings](docs/rbr_telemetry_and_recordings.md) | NGP packet offsets, recording formats and analysis examples |
| [Force feedback and lateral dynamics](docs/rbr_ffb_and_lateral_dynamics.md) | How the DLL supplies steering torque, continuous wheel speed and per-wheel surface IDs, plus measured changes in response time |

### Development checks

The locked dependencies require Rust 1.95 or newer. Follow the [Windows](docs/building_windows.md) or [Linux](docs/building_linux.md) build guide for native dependencies.

After Rust edits, run `cargo fmt --all` and the [full local checks](AGENTS.md#verification--hil-commands). Run both debug and release tests. Debug assertions catch UI errors that can disappear in release builds. See the [CI](.github/workflows/ci.yml) and [release](.github/workflows/release.yml) workflows for the automated checks.

To browse the Rust API, run `cargo doc --locked --workspace --no-deps` and open `target/doc/sim_telemetry/index.html`. Local captures in the ignored `recordings/` directory enable additional regression checks. Keep recordings and sidecars out of Git.

## License

[BSD 3-Clause](LICENSE) · Copyright © 2026 Detoi. Third-party materials retain their respective licenses. See [NOTICE](NOTICE) for DSX protocol attribution. Application packages include `THIRD-PARTY-NOTICES.txt` with dependency and font licenses and links to MPL source archives.
