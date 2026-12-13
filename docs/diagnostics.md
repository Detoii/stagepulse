# Command-Line Diagnostics & HIL Testing

Before running any headless command, close the GUI completely via **Quit StagePulse** in the app or system tray — simply closing the window leaves StagePulse running in the background. Headless flags run before the GUI's single-instance guard, so a second process can contend for the same controller and audio endpoint.

## Check the environment

From a release checkout, run `./target/release/stagepulse --self-check` on Linux or `.\target\release\stagepulse.exe --self-check` in PowerShell (or invoke your installed `stagepulse` binary directly):

| Output field | How to read it |
| --- | --- |
| `Audio output sinks` | Look for your controller listed with `4ch48k=true`. The summary count includes all system sinks, while the detailed list prints only likely controllers and 4-channel candidates. |
| `DSX.Mod.v1 status` | `not connected` is normal when DSX is closed. When running DSX v3, look for `OK` and check `connected` and the reported device list separately — an open pipe or socket can still report zero attached controllers. |
| `DSX audio loopback` | If active, disable **Audio-to-Haptics** in DSX so desktop sound does not mix into the grips or block PipeWire's low-FIFO bounce. |
| `Wayland layer-shell` / `HUD overlay backend` | Shows which overlay host StagePulse will use and, on supported Wayland compositors, the resolved target display. |
| `RBR game window` | Confirms window detection used for HUD auto-hide. To verify live UDP telemetry, enter a stage and check **Ground Speed** under **Live Telemetry**. |

`--self-check` is strictly read-only: it enumerates audio sinks and probes DSX and the display server without opening native HID, starting a 4-channel stream, or binding the telemetry port. To test the full audio and VCM path end to end, [trigger a wheel-slip pulse](getting_started.md#4-check-haptics-then-drive) in the GUI.

## Hardware-in-the-loop commands

The HIL suite **actively drives the controller**. Place the controller on a flat, stationary surface with a working 4-channel USB-C audio endpoint and readable HID access for onboard IMU capture. Close DSX for a Native USB baseline; for DSX runs, start DSX first and confirm `DSX.Mod.v1` is connected. *(Virtual Xbox 360 emulation hides the physical DualSense HID node, so IMU capture will stay empty even while haptics work.)*

Run one command at a time. In the table below, square brackets mark optional positional arguments — supply them from left to right before appending any `--backend` flag. For `--hil-replay`, all four positional arguments are required (omitting any falls through to launching or activating the GUI):

| Arguments | Purpose | Default output |
| --- | --- | --- |
| `--hil-characterize [directory]` | Runs the 4-experiment characterization suite (frequency sweep, step latency, linearity, and masking/double-tap) with adaptive triggers off. | `hil_lab/` |
| `--hil-fifo-stability [trials [bounce_ms [output.csv]]]` | Repeats cold stream starts, then monitors the final stream for 30 seconds under synthetic rally load (defaults: `10` trials, `4 ms` bounce). | `hil_fifo_stability.csv` |
| `--hil-fifo-probe [opens [output.csv]]` | Measures onset latency across repeated audio stream reopens (default: `20` opens, using the saved backend preference). | `hil_fifo_reopen.csv` |
| `--hil-replay input.simrec start_s duration_s output.csv` | Plays a recorded slice once (no looping, adaptive triggers off) while logging fresh IMU readings, grip drive, and wheel impacts. Times are in seconds. | All four arguments required |
| `--hil-dsx-verify [output.csv]` | Exercises `DSX.Mod.v1` triggers, LEDs, `Type=10` haptics, `Type=9` rumble, and 4-ch PCM, then probes Legacy UDP (`:6969`). Requires an active `DSX.Mod.v1` endpoint. | `hil_dsx_verify.csv` |

Only `--hil-characterize`, `--hil-fifo-stability`, and `--hil-replay` accept a backend override (`--backend native`, `--backend dsx`, `--backend udp`, or `--backend auto`). Without it, commands use the saved controller preference; the audio endpoint is always resolved from the saved audio configuration.

On Windows, launch DSX verification as `stagepulse.exe --console --hil-dsx-verify` so output attaches to the parent terminal. The [Windows console helper](../crates/app/src/win32_window.rs) attaches automatically for the other diagnostic flags.

> [!IMPORTANT]
> **Use distinct output names for each run.** HIL commands overwrite existing files — including the four fixed CSVs inside a characterization directory — so never point `--hil-replay` at a recording's original `.imu.csv`. Omitted optional outputs write into your [saved recordings directory](getting_started.md#recording-storage), while explicit relative paths resolve from the current working directory (create parent directories beforehand).

## Check the results

- **Characterization:** Produces `freq_sweep.csv`, `step_latency.csv`, `linearity.csv`, and `masking_doubletap.csv`. Confirm the active backend and audio format on the `HIL Lab Rig Ready` header line.
- **FIFO stability:** Reports the low-FIFO cold-start hit rate followed by timed latency probes over 30 seconds. Compare runs only across the same controller, audio format, and backend.
- **Replay:** Prints the active backend and total IMU rows logged. Zero rows indicates no motion trace was captured — check HID permissions and verify DSX is not hiding the DualSense node. Note that the [offline replay CSV schema](rbr_telemetry_and_recordings.md#14-offline---hil-replay-csv-format-cratesappsrcmainrs) differs from live `.imu.csv` sidecars.
- **DSX verification:** Requires an active `DSX.Mod.v1` pipe or socket even if Legacy UDP works; a missing endpoint stops the suite immediately. See [Bluetooth and DSX setup](getting_started.md#5-bluetooth-and-dsx) for supported modes and caveats.

See the [Linux](building_linux.md#headless-diagnostics-and-hil) and [Windows](building_windows.md#headless-diagnostics-and-hil) build guides for runnable command examples, the [DualSense Edge HIL Report](dualsense_hil_report.md) for reference measurements, and the [Tested Compatibility Matrix](compatibility_matrix.md) for coverage across setups. Implementation details live in the [command dispatcher](../crates/app/src/main.rs) and [HIL harness](../crates/app/src/hil_lab.rs).
