# Command-line diagnostics and hardware tests

Start with **Quit StagePulse** in the app or tray. Closing the window can leave the GUI running. The headless commands run before the GUI's single-instance check, so a second process can compete for the same controller.

## Check the environment

From the checkout after a release build, run `./target/release/stagepulse --self-check` on Linux or `.\target\release\stagepulse.exe --self-check` in PowerShell. For a packaged installation, use the path to the installed executable.

| Output | How to read it |
|---|---|
| `Audio output sinks` | Look for your controller with `4ch48k=true`. The count includes other sinks. The list prints only likely controllers and four-channel candidates. |
| `DSX.Mod.v1 status` | `not connected` is expected with DSX closed. For DSX v3, look for `OK` and check `connected` and the device list separately. An open connection can have zero controllers. |
| `DSX audio loopback` | If active, disable Audio-to-Haptics in DSX to keep desktop sound out of the grips. |
| `Wayland layer-shell` or `HUD overlay backend` | Identifies the overlay host. On supported Wayland desktops, also check the selected output. |
| `RBR game window` | Checks game detection for HUD visibility. To confirm telemetry, enter a stage and watch **Ground Speed** in **Live Telemetry**. |

This check enumerates audio devices and probes DSX and the display environment. It does not open a native controller for a vibration test, start a four-channel stream or bind the telemetry port. To verify the complete output path, [try a wheel pulse](getting_started.md#4-check-haptics-then-drive).

## Hardware-in-the-loop commands

These tests **drive the controller**. Use a stationary controller, a working four-channel audio endpoint and readable HID input for motion measurements. For a native USB baseline, close DSX. For DSX tests, start DSX and verify the mod connection first. Emulation can hide the physical motion sensor even if haptics work.

Run one command at a time. Supply all four replay arguments. If any are missing, the current dispatcher can start or activate the GUI. In the table, brackets enclose optional arguments. Supply positional arguments from left to right, followed by any backend override.

| Arguments after the executable | Purpose | Default output |
|---|---|---|
| `--hil-characterize [directory]` | Measure frequency response, step latency, linearity and masking with adaptive triggers off. | `hil_lab/` |
| `--hil-fifo-stability [trials [bounce_ms [output.csv]]]` | Repeat stream startup, then check the last stream for 30 seconds under synthetic load. Defaults to 10 trials and 4 ms. | `hil_fifo_stability.csv` |
| `--hil-fifo-probe [opens [output.csv]]` | Compare latency across repeated audio stream opens. Defaults to 20 opens and uses the saved backend preference. | `hil_fifo_reopen.csv` |
| `--hil-replay input.simrec start_s duration_s output.csv` | Play a recorded slice without looping, with adaptive triggers off. Log fresh IMU samples, grip levels and wheel impacts. Both times are in seconds. | All four arguments required |
| `--hil-dsx-verify [output.csv]` | Requires a running `DSX.Mod.v1` endpoint. Exercises triggers, LEDs, haptics, rumble and PCM, then probes legacy UDP. | `hil_dsx_verify.csv` |

Only `--hil-characterize`, `--hil-fifo-stability` and `--hil-replay` accept a backend override. Append `--backend native`, `--backend dsx`, `--backend udp` or `--backend auto`. Without an override, these commands use the saved controller preference. The audio endpoint is selected separately using the saved audio setting.

On Windows, use `stagepulse.exe --console --hil-dsx-verify` to attach to the parent terminal for DSX verification. The [Windows console helper](../crates/app/src/win32_window.rs) recognizes the other diagnostic commands automatically.

**Use fresh output names.** HIL tools overwrite existing files, including the four fixed filenames inside a characterization directory. Keep the replay output separate from the original recording's `.imu.csv`. Omitted outputs use the [saved recordings directory](getting_started.md#recording-storage). Explicit relative paths resolve from the process working directory. Create the parent folder for explicit CSV paths first.

## Check the results

- **Characterization** should produce `freq_sweep.csv`, `step_latency.csv`, `linearity.csv` and `masking_doubletap.csv`. Check the backend and audio format on the `HIL Lab Rig Ready` line.
- **FIFO stability** prints a low-FIFO hit rate, then timed readings through 30 seconds. Compare like-for-like runs using the same controller, audio format and backend.
- **Replay** prints the active backend and number of IMU rows. Zero rows means there is no motion trace to compare. Check HID access and whether DSX hides the device. The [replay CSV schema](rbr_telemetry_and_recordings.md#14-offline---hil-replay-csv-format-cratesappsrcmainrs) differs from the live sidecar.
- **DSX verification** needs the mod pipe or socket even if legacy UDP works. A missing endpoint stops the suite at connection time. Check [DSX setup and mode limitations](getting_started.md#5-bluetooth-and-dsx).

See the [Linux](building_linux.md#headless-diagnostics-and-hil) and [Windows](building_windows.md#3-headless-diagnostics--hil) examples, [measured Edge results](dualsense_hil_report.md) and [compatibility matrix](compatibility_matrix.md). The [command dispatcher](../crates/app/src/main.rs) handles paths and backend selection. The [lab implementation](../crates/app/src/hil_lab.rs) defines the tests and CSV writers.
