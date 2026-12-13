# Tested Compatibility Matrix & Release Acceptance Record

This document tracks StagePulse's release-acceptance status across every supported controller, operating system, transport, DSX version, display stack, and fault-recovery scenario. It intentionally separates **measured hardware verification** from **CI/unit coverage** and **untested combinations** so open sign-off gaps stay transparent.

## Status legend

| Status | Meaning |
| --- | --- |
| **HIL Verified** | Verified on physical hardware with recorded IMU, HIL, or telemetry artifacts (linked below). |
| **Live Verified** | Verified interactively on physical hardware without an automated HIL CSV artifact. |
| **Live Verified (Partial)** | Core path verified on physical hardware, with full HIL characterization or sub-cases still open. |
| **CI / Unit Tested** | Covered by automated tests in [ci.yml](../.github/workflows/ci.yml) (Debian 12 and `windows-latest`); physical-hardware pass pending. |
| **Untested (Acceptance Required)** | Implemented and advertised; requires a manual hardware pass before signing off full release coverage. |
| **Not Supported (By Design)** | Hardware, firmware, or OS protocol limitation (documented fallback applies). |

## 1. Controller, OS, transport, and backend matrix

| Controller | OS | Transport | Backend | 4-ch PCM haptics | Triggers & LEDs | IMU sweep / HIL tap | Status | Evidence & notes |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| **DualSense Edge** (`054c:0df2`) | **Linux** | **USB-C** | **Native Direct** (PipeWire + `hidraw`) | Yes (`48 kHz`, `4 ms` low-FIFO bounce) | Yes (HID `0x02`, `8 ms` Proton keepalive) | Yes (`1 kHz` HID `0x01`) | **HIL Verified** | [HIL Report §1–7](dualsense_hil_report.md): `33.9–34.4 ms` latency (`3.1–3.5 ms` span), `10/10` `16 ms` clicks, `0/10` startup resets, live RBR stages. |
| **DualSense Edge** (`054c:0df2`) | **Linux** | **USB-C** | **DSX v3** (`DSX.Mod.v1.sock` + PipeWire) | Yes (`48 kHz` PipeWire sink) | Yes (`DSX.Mod.v1` modes `20..=26`, RGB, PLED) | Yes (read-only `ImuTap`, DualSense passthrough only) | **HIL Verified** | [HIL Report §7](dualsense_hil_report.md#7-dsx-v3-dsxmodv1-vs-native-direct-usb-hil-comparison-dec-6-2026): `35.5–36.0 ms` with loopback off (`r = 0.9892` replay parity vs. Native); `64.1–64.3 ms` with `DSX_Persistent` loopback on (`+28–30 ms` penalty). |
| **DualSense Edge** (`054c:0df2`) | **Linux** | **USB-C** | **DSX Legacy UDP** (`:6969`) | Yes (direct PipeWire sink) | Implemented (`:6969` JSON) | Optional (`ImuTap`) | **CI / Unit Tested** | Mock UDP protocol and timeout tests pass; DSX Linux beta exposes `DSX.Mod.v1.sock` rather than `:6969`. |
| **DualSense Edge** (`054c:0df2`) | **Linux** | **Bluetooth** | **Native Direct** (BT `0x31`) | **Not Supported (By Design)** (legacy rumble fallback) | Yes (HID `0x31` + CRC32, 7 modes) | Yes (HID `0x31` input, `200–790 Hz`) | **HIL Verified** | [HIL Report §9](dualsense_hil_report.md#9-linux-bluetooth-native-0x31-hil-verification-dec-9-2026): `Auto`/`NativeDirect` fallback (`0` 4-ch audio errors), L/R rumble (`6,075`/`4,134 LSB` peak, `81.5–97.3 ms` onset), `compute_bt_rumble` + `8 s` `.simrec` replay (`553` ticks, `0` drops), 7 trigger modes, LEDs, and `disconnect_cleanly()` (`15.4 LSB` floor). |
| **DualSense Edge** (`054c:0df2`) | **Linux** | **Bluetooth** | **DSX v3** (`DSX.Mod.v1.sock`) | Yes (Virtual USB DualSense 4-ch PipeWire sink + `Type=10`/`Type=9` fallback) | Yes (`DSX.Mod.v1` modes `20..=26`, RGB, PLED) | Yes (`ImuTap` on virtual `/dev/hidraw`, `280–693 Hz`) | **HIL Verified** | [HIL Report §10](dualsense_hil_report.md#10-dsx-linux-virtual-dualsense-over-bluetooth-dec-9-2026): DSX Virtual DualSense bridges 4-ch PipeWire PCM over BT (`5/5` `CLICK120` @ `195.7 ms`, `4/5` `STEP65` @ `187.2 ms`, `30–240 Hz` sweep, `0.1423 g` RMS `.simrec` replay), `Type=10` `SINE60` (`5,006 LSB` pk), `Type=9` (`6,975 LSB` pk), and triggers/LEDs (`0` diags). **Use wired USB-C whenever possible** (`~187–196 ms` BT vs. `~35–36 ms` USB-C). |
| **DualSense Edge** (`054c:0df2`) | **Windows** | **USB-C** | **Native Direct** (WASAPI + `hidapi`) | Yes (`48 kHz` WASAPI Exclusive `3.0 ms` + `4 ms` low-FIFO bounce; `cpal` Shared fallback) | Yes (HID `0x02`) | Yes (`1 kHz` HID `0x01`) | **HIL Verified** | [HIL Report §8](dualsense_hil_report.md#8-windows-wasapi-shared-vs-exclusive--low-fifo-hil-dec-8-2026): **`32.9–33.3 ms`** latency (`2.6–3.3 ms` span), `10/10` `16 ms` clicks, `10/10` low-FIFO starts (`31.8–35.5 ms` over 30 s active gravel), and live multi-stage Windows RBR runs. |
| **DualSense Edge** (`054c:0df2`) | **Windows** | **USB-C** | **DSX v3** (`3.2 Beta 3.2.0.13+`, `\\.\pipe\DSX.Mod.v1`) | Yes (`48 kHz` WASAPI Exclusive `3.0 ms` + `4 ms` low-FIFO bounce) | Verified (`DSX.Mod.v1` named pipe, 7 modes + reset) | Yes (read-only `ImuTap`, DualSense passthrough) | **HIL Verified** | [HIL Report §8.C](dualsense_hil_report.md#c-windows-dsx-32-beta-dsxmodv1-vs-native-direct-usb-hil-parity-dec-8-2026): **`32.96–33.01 ms`** latency (`10/10` `STEP65`/`CLICK120`, `10/10` low-FIFO starts, `30.5–33.5 ms` over 30 s active gravel, `r = 0.9955` sweep, `r = 0.9722` `.simrec` replay parity); `--hil-dsx-verify` `[4/5]` dropped to `1/10` right after `Type=9`/`Type=10 Stop`, while steady 4-ch WASAPI + triggers/LEDs is `10/10`. |
| **DualSense Edge** (`054c:0df2`) | **Windows** | **USB-C** | **DSX Legacy UDP** (`3.1.x`, `:6969`) | Implemented (WASAPI 4-ch / UDP fallback) | Implemented (`:6969` JSON) | Optional (`ImuTap`) | **CI / Unit Tested** | Auto-probing, port-file discovery, and disconnect handling are unit-tested; live DSX `3.1.x` pass pending. |
| **DualSense Edge** (`054c:0df2`) | **Windows** | **Bluetooth** | **Native Direct / DSX v3 / DSX `3.1.x`** | Native BT: **Not Supported (By Design)**; DSX+: virtual audio / `Type=10` | Implemented | Native BT / optional | **Untested (Acceptance Required)** | Requires physical Windows Bluetooth pass (Native fallback and DSX/DSX+). |
| **Standard DualSense** (`054c:0ce6`) | **Linux** | **USB-C** | **Native Direct / DSX v3** | Implemented (same USB `0x02` + 4-ch PCM protocol) | Implemented (udev rule includes `054c:0ce6`) | Implemented | **Untested (Acceptance Required)** | All HIL sweeps so far used Edge (`054c:0df2`). Resonance peak, stiction knee, and `4 ms` low-FIFO bounce timing must be verified on physical `054c:0ce6`. |
| **Standard DualSense** (`054c:0ce6`) | **Linux** | **Bluetooth** | **Native Direct / DSX v3** | Native BT: **Not Supported (By Design)**; DSX: fallback | Implemented | Native BT / optional | **Untested (Acceptance Required)** | Requires physical `054c:0ce6` Bluetooth pass. |
| **Standard DualSense** (`054c:0ce6`) | **Windows** | **USB-C / Bluetooth** | **Native Direct / DSX v3 / DSX `3.1.x`** | USB: WASAPI 4-ch; Native BT: rumble fallback | Implemented | USB / Native BT | **Untested (Acceptance Required)** | Requires physical `054c:0ce6` Windows pass. |

## 2. DSX version and mode matrix

| DSX build / mode | Transport | Tested OS | Expected behavior | Status | Measured findings & caveats |
| --- | --- | --- | --- | --- | --- |
| **DSX Linux Beta** (DualSense passthrough, Audio-to-Haptics **off**) | `$XDG_RUNTIME_DIR/dsx-linux/DSX.Mod.v1.sock` + PipeWire 4-ch | Linux | Full triggers (`20..=26`), RGB, PLED, `ResetToUserSettings`, `Type=9` Rumble, low-FIFO 4-ch PCM | **HIL Verified** | `35.5–36.0 ms` latency (`10/10` clicks), `r = 0.9892` replay parity vs. Native USB, `Type=9` Rumble `6,415–6,986 LSB` peak. `Type=10` presets stayed at IMU noise floor on the tested USB build. |
| **DSX Linux Beta** (DualSense passthrough, Audio-to-Haptics **on**) | `DSX.Mod.v1.sock` + `DSX_Persistent` loopback | Linux | Functional, but desktop audio bleeds into VCMs and PipeWire low-FIFO bounce is blocked | **HIL Verified (Degraded)** | Adds **`+28–30 ms`** latency (`64.1–64.3 ms` cold FIFO). StagePulse detects `DSX_Persistent` and surfaces a warning in Diagnostics and `--self-check`. |
| **DSX Linux Beta** (Virtual Xbox 360 emulation) | `DSX.Mod.v1.sock` + PipeWire 4-ch | Linux | Triggers/LEDs via `DSX.Mod.v1`, 4-ch PCM via PipeWire; physical/virtual DualSense `hidraw` hidden | **HIL Verified (Partial)** | `hil_dsx_xbox_verify.csv` confirmed `0` `ImuTap` rows (expected when `hidraw` is hidden). Live in-stage RBR driving pass still open. |
| **DSX Linux Beta** (Virtual DualSense over Bluetooth) | `DSX.Mod.v1.sock` + Virtual 4-ch PipeWire sink + `dsx-proxy` | Linux | Full `DSX.Mod.v1` triggers (`20..=26`), RGB, PLED, `Type=9`/`Type=10`, plus 4-ch PipeWire PCM bridged over BT; `ImuTap` on virtual USB `hidraw` | **HIL Verified** | [HIL Report §10](dualsense_hil_report.md#10-dsx-linux-virtual-dualsense-over-bluetooth-dec-9-2026): 4-ch PCM forwards over BT (`~187–196 ms` latency; `5,540` IMU rows in `8 s` `.simrec` replay), `Type=10` `SINE60` (`5,006 LSB` pk) and `Type=9` (`6,975 LSB` pk) actuate, and `Type=10` + `Stop` does not mute 4-ch PCM (`4,567 LSB` pk). High wireless latency (`187–196 ms`); prefer USB-C (`35–36 ms`). |
| **Steam DSX 3.2 Beta (`3.2.0.13+`, Xbox 360 / DualShock 4 emulation)** | `\\.\pipe\DSX.Mod.v1` (`use_mod_pipe`) + WASAPI 4-ch | Windows | Full `DSX.Mod.v1` triggers (`20..=26`), RGB lightbar, Player LEDs, `ResetToUserSettings`, WASAPI Exclusive 4-ch PCM (`3.0 ms` + `4 ms` bounce), and delayed DSX launch after StagePulse (`Auto`/`DSX v3` attach + LED resync) | **HIL Verified (Partial)** | Recommended DSX 3.2 modes. Live-verified for triggers, lightbar, PLEDs, 4-ch VCMs, delayed DSX launch, and live RBR + Xbox 360 ViGEm driving (`.ffb.csv`). [HIL Report §8.C](dualsense_hil_report.md#c-windows-dsx-32-beta-dsxmodv1-vs-native-direct-usb-hil-parity-dec-8-2026): `32.96–33.01 ms`, `10/10` Low-FIFO, `r = 0.9955` sweep, `r = 0.9722` `.simrec` replay; `[4/5]` `CLICK120` muted (`1/10`) right after `Type=9`/`Type=10 Stop`. `Type=10` DSX+ BT audio pass pending. |
| **Steam DSX 3.2 Beta (`3.2.0.13+`, Native mode / `Output off`)** | `\\.\pipe\DSX.Mod.v1` (`use_mod_pipe`) + WASAPI 4-ch | Windows | WASAPI 4-ch VCMs work; `DSX.Mod.v1` triggers and LEDs are not forwarded in `NATIVE_MODE` (`SendOutputData: false` / `Output off`) | **Live Verified (Partial / DSX Limitation)** | `DSX.Mod.v1` returns `DSX Received Instructions` with `0` diagnostics, yet physical triggers and LEDs stay inactive while VCM audio runs. Close DSX for **Native Direct**, or switch DSX to **Xbox 360** or **DualShock 4**. |
| **Steam DSX 3.2 Beta (`3.2.0.13+`, Virtual DualSense emulation)** | `\\.\pipe\DSX.Mod.v1` (`use_mod_pipe`) + WASAPI 4-ch | Windows | Virtual DualSense passthrough | **Not Supported (DSX 3.2 Limitation)** | On `3.2.0.13`, `DSX.Mod.v1` trigger/LED overrides did not apply and DSX logged `AudioDeviceExclusiveLock` (`0x8889000A`) contending with StagePulse's WASAPI Exclusive stream. Running StagePulse **Native Direct** alongside active DSX emulation also causes HID trigger contention (`SlopeFeedback` chatters) and yields Native LEDs to DSX by default. |
| **Steam DSX `3.1.x` (`3.1.7.0` and earlier)** | Legacy UDP `127.0.0.1:6969` (`use_incoming_udp`) | Windows | No `DSX.Mod.v1` pipe; `Auto` falls back to UDP `:6969` for triggers/LEDs/reset + WASAPI 4-ch PCM | **CI / Unit Tested** | Unit-tested against mock UDP server; live DSX `3.1.x` acceptance pass pending. |
| **Legacy DSX v2 / DualSenseY-v2** | Legacy UDP `127.0.0.1:6969` | Windows / Wine | Triggers/LEDs over `:6969`; direct 4-ch PCM bypasses legacy WAV IPC (`type 20/21`) | **CI / Unit Tested** | Best-effort legacy compatibility; no physical DSX v2 pass recorded. |

## 3. Display system and HUD overlay matrix

| OS | Display system / compositor | HUD host implementation | RBR window & monitor tracking | Fullscreen & click-through behavior | Status | Notes |
| --- | --- | --- | --- | --- | --- | --- |
| **Linux** | **Wayland (`wlr-layer-shell`)** — Zoolander / wlroots tested | `smithay-client-toolkit` + `egui-wgpu` (`Layer::Overlay` + empty `wl_region`) | `zwlr_foreign_toplevel_manager_v1` + Zoolander IPC + `/proc` fallback; auto-targets RBR monitor | True click-through above native Wayland and Proton/XWayland fullscreen games | **Live Verified** | Serialized Vulkan init (`f4308e6`) and reused overlay GPU avoid WSI init deadlocks. |
| **Linux** | **Wayland (`wlr-layer-shell`)** — KDE Plasma (KWin), Hyprland, Sway, River, COSMIC | Same `zwlr_layer_shell_v1` host (`overlay_wayland.rs`) | `zwlr_foreign_toplevel_manager_v1` + `/proc` fallback | True click-through `Layer::Overlay` | **Untested (Acceptance Required)** | Uses standard `zwlr_layer_shell_v1`; per-compositor sign-off passes remain open. |
| **Linux** | **Wayland (GNOME Mutter)** | Automatic fallback to `eframe` secondary viewport (`overlay_viewport.rs`) | `/proc` process probe (`rbr_window.rs`) | Depends on Mutter window rules; borderless or windowed RBR recommended | **Untested (Acceptance Required)** | Graceful fallback triggers when `zwlr_layer_shell_v1` bind fails; live GNOME pass pending. |
| **Linux** | **X11** | `eframe` secondary viewport (ARGB transparent + always-on-top + mouse passthrough) | `/proc` process probe (`rbr_window.rs`) | Borderless or windowed RBR required (not exclusive fullscreen) | **Untested (Acceptance Required)** | Anchor math and visibility logic are unit-tested; live X11 WM pass pending. |
| **Windows** | **Win32 / DWM** (Windows 10 / 11) | Main window: themed CSD (`win32_window.rs`); HUD: deferred `eframe` secondary viewport (`overlay_viewport.rs`, `WS_EX_TRANSPARENT`) | Win32 `EnumWindows` + `QueryFullProcessImageNameW` (`rbr_window.rs`) | Borderless or windowed RBR required; Lock/Unlock drag toggle in HUD controls | **Live Verified** | Main CSD window, fonts, layout, and multi-monitor deferred HUD (`60 Hz` pacer + Win32 `WM_PAINT` watchdog + `[0.0, 0.0, 0.0, 0.0]` clear color) verified across multi-stage Windows RBR runs on a `280 Hz` display (`AMD Radeon RX 9070 XT`) with zero driver timeouts. |

## 4. RBR telemetry and optional FFB bridge matrix

| Component | OS / environment | Status | Evidence & notes |
| --- | --- | --- | --- |
| **RBR NGP UDP (`:6776`, 664 B) + UDP Relay Forwarder** | Linux (Proton/Wine) | **HIL Verified** | Validated across 22+ local `.simrec` recordings and live stages; live port reconfiguration and busy-port error retention are unit-tested (`runtime.rs`). |
| **RBR NGP UDP (`:6776`) + UDP Relay Forwarder** | Windows (Native RBR/RSF) | **Live Verified (Partial)** | Multi-stage Windows RBR NGP UDP (`:6776`) runs verified live; live SimHub UDP relay forwarding pass pending. |
| **Optional `StagePulse Plugin.dll` (`SPFB` v2 `:6777`, 32-bit DLL)** | Linux (Proton/Wine) | **HIL Verified** | Paired `.simrec` + `.ffb.csv` runs validate continuous wheel omega, FFB stiffness drop, and per-wheel surface IDs ([FFB & Lateral Dynamics](rbr_ffb_and_lateral_dynamics.md)). |
| **Optional `StagePulse Plugin.dll` (`SPFB` v2 `:6777`, 32-bit DLL)** | Windows (Native RBR/RSF) | **Live Verified** | Live Windows RBR/RSF stages recorded synced multi-MB `.ffb.csv` sidecars alongside `.simrec` and `.imu.csv` via `:6777`. |
| **Linux `process_vm_readv` memory fallback** | Linux (Proton/Wine) | **Live Verified** | Reads RBR memory directly when the DLL is absent and `ptrace` permits; **Not Supported (By Design)** on Windows (use the DLL). |

## 5. Lifecycle and fault-recovery acceptance matrix

Every release candidate must pass these four operational lifecycle checks on both Linux and Windows before full release sign-off:

| Scenario | Implemented safeguards | Acceptance criteria | Linux status | Windows status |
| --- | --- | --- | --- | --- |
| **1. Unplug / Replug** *(USB cable pull or BT drop mid-session)* | Native HID write errors drop to `Disconnected` and retry every `1.2 s` (`controller.rs`). Audio `StreamWatchdog` polls every `500 ms`, tears down stalled streams, reconnects after `~1 s`, and retries hotplug every `3 s` (`audio.rs`, `runtime.rs`). Linux PipeWire refuses stereo fallback and runs a `220 ms` cold-suspend guard + `4 ms` low-FIFO bounce; Windows WASAPI reopens Exclusive (`144 fr / 3.0 ms`) + `4 ms` bounce with Shared fallback. DSX pipe/socket errors or consecutive UDP timeouts disconnect and auto-reconnect. | 1. Unplug during bench or stage: no crash, hang, or stereo fallback; status switches to **Disconnected**.<br>2. Replug: HID (or DSX), 4-ch `48 kHz` audio, triggers, and LEDs recover automatically within `<= 5 s`.<br>3. Bench pulse feels identical after replug (stays in Low-FIFO mode). | **Live Verified** *(Edge Native USB)* | **Live Verified** *(Edge Native USB + `.simrec` replay and DSX 3.2 USB; recovers `DSX.Mod.v1` + `WASAPI Exclusive I16 · Low-FIFO (3.0 ms)`)* |
| **2. Suspend / Resume** *(Host S3 / s2idle sleep and wake)* | `StreamWatchdog` detects PipeWire/WASAPI cork, suspend, or stalled callbacks after wake and rebuilds the 4-ch stream. Controller runtime reconnects dropped HID handles or DSX sockets every `1.2 s`. Single-instance lock persists across sleep. | 1. Suspend host with StagePulse visible and hidden in tray.<br>2. On resume: GUI stays responsive, HUD stays intact, and controller + 4-ch audio recover automatically without restarting StagePulse.<br>3. Bench pulse and RBR telemetry work immediately after wake. | **Live Verified** *(Edge Native USB; DSX pass pending)* | **Live Verified** *(Edge Native USB; recovers cleanly on wake; controller LEDs hold last state during sleep; DSX pass pending)* |
| **3. Game Restart** *(Exit and relaunch RBR / RSF Launcher)* | Telemetry auto-idles when `TotalSteps` freezes or UDP stops for `> 150 ms` (no stuck VCMs or triggers). Auto-recorder splits and flushes `.simrec`/`.imu.csv`/`.ffb.csv` on stage or car change. `RbrWindowProbe` (`400 ms` poll) + Wayland toplevel tracking auto-hide the HUD on exit and re-target on relaunch. `RbrFfbBridge` re-attaches to `SPFB :6777` or a new Linux PID. `pump_usb_audio_keepalive()` (`<= 8 ms` zero-flag `0x02`) prevents Proton `winedevice.exe` audio muting. | 1. Exit RBR mid-stage and post-finish: haptics and triggers silence within `< 200 ms`, HUD hides (with **Auto-Hide When No RBR Game Window** on), and recordings flush cleanly.<br>2. Relaunch RBR and start a new stage: UDP, FFB bridge, 4-ch haptics, triggers, and HUD resume automatically without restarting StagePulse. | **Live Verified** *(Proton/Wayland + Edge Native USB; DSX pass pending)* | **Live Verified** *(Native RBR/RSF + Edge Native USB across repeated restarts; DSX pass pending)* |
| **4. Exit Cleanup** *(**Quit StagePulse** vs. close-to-tray)* | Window close hides to tray and relaunch activates the existing instance (`single_instance.rs`). **Quit StagePulse** calls `HostState::shutdown()`: releases the single-instance lock, saves config, stops tray and Wayland overlay, closes audio, calls `controller.disconnect_cleanly()` (clears Native triggers/motors/LEDs, or sends DSX `Type=10 Stop` + `Type=7 ResetToUserSettings` to drop overrides immediately instead of waiting out a 60 s lease), and flushes active recordings. | 1. Quit while haptics and trigger resistance are active: VCMs silence immediately, L2/R2 return to neutral (or DSX user profile immediately), and LEDs reset.<br>2. No residual `stagepulse` process, tray icon, or HUD surface remains.<br>3. Active `.simrec`/`.imu.csv`/`.ffb.csv` files are valid and flushed.<br>4. Immediate relaunch acquires the single-instance lock cleanly. | **Live Verified** *(Edge Native USB GUI exit; Native BT `0x31` `disconnect_cleanly()` verified to `15.4 LSB` floor; DSX `ResetToUserSettings` exercised in HIL)* | **Live Verified** *(Edge Native USB & DSX 3.2 verified; haptics/triggers stop immediately and DSX `ResetToUserSettings` restores user profile immediately)* |

## 6. Release acceptance protocol and sign-off log

### Automated pre-flight gate

Required on both Linux and Windows before tagging a release:

```bash
# 1. Formatting, strict compile, debug + release test suites, and release build
cargo fmt --all -- --check
RUSTFLAGS="-D warnings" cargo check --locked --workspace --all-targets
cargo test --locked --workspace
cargo test --locked --release --workspace
cargo build --locked --release --bin stagepulse

# 2. Environment & hardware probe (quit GUI first)
./target/release/stagepulse --self-check
```

### Hardware-in-the-loop verification commands

Quit the GUI completely before running any HIL command. These Linux examples write into the default user recordings folder (adjust `recordings_dir` if you configured a custom override; separate output directories keep Native and DSX runs side by side). See [recording storage](getting_started.md#recording-storage) and the [Windows HIL examples](building_windows.md#headless-diagnostics-and-hil) for platform equivalents:

```bash
recordings_dir="${XDG_DATA_HOME:-$HOME/.local/share}/stagepulse/recordings"

# Native Direct USB full 4-experiment characterization
./target/release/stagepulse --hil-characterize "$recordings_dir/hil_native_usb" --backend native

# DSX v3 end-to-end protocol + actuator verification & full characterization
./target/release/stagepulse --hil-dsx-verify "$recordings_dir/hil_dsx_verify.csv"
./target/release/stagepulse --hil-characterize "$recordings_dir/hil_dsx_v3" --backend dsx

# Paired real-stage .simrec replay parity check
./target/release/stagepulse --hil-replay "$recordings_dir/<stage>.simrec" 5 12 "$recordings_dir/hil_replay_native.imu.csv" --backend native
./target/release/stagepulse --hil-replay "$recordings_dir/<stage>.simrec" 5 12 "$recordings_dir/hil_replay_dsx.imu.csv" --backend dsx
```

### Current acceptance log (`main`, snapshot `2026-12-12`)

| Track | Scope | Result | Reference / artifact |
| --- | --- | --- | --- |
| **CI jobs** | Debian 12 container and `windows-latest` (`cargo fmt --all -- --check`, `cargo test --locked --workspace`, release build) | [Workflow status](https://github.com/Detoii/StagePulse/actions/workflows/ci.yml) | [.github/workflows/ci.yml](../.github/workflows/ci.yml) |
| **Linux + Edge + Native USB** | Full HIL characterization (`Q128` + `4 ms` low-FIFO), Proton keepalive, live RBR + `StagePulse Plugin.dll` + Wayland `wlr-layer-shell` | **Accepted (HIL)** | [dualsense_hil_report.md](dualsense_hil_report.md) (`§1–7`) |
| **Linux + Edge + Native Bluetooth (`0x31`)** | `Auto`/`NativeDirect` fallback, `0x31` IMU/battery, L/R legacy rumble + `compute_bt_rumble`, all 7 trigger modes + LEDs, `8 s` `.simrec` BT replay, `disconnect_cleanly()` | **Accepted (HIL, Native BT)** | [dualsense_hil_report.md §9](dualsense_hil_report.md#9-linux-bluetooth-native-0x31-hil-verification-dec-9-2026) |
| **Linux + Edge + DSX v3** | `--hil-dsx-verify`, USB loopback on/off characterization, paired `.simrec` replay (`r = 0.9892`), and **Bluetooth Virtual DualSense** (`§10`: 4-ch BT PCM @ `187–196 ms`, `Type=10`/`Type=9`, `.simrec` replay, `Auto` attach) | **Accepted (HIL, USB & BT Virtual DualSense)** | [dualsense_hil_report.md](dualsense_hil_report.md) (`§7`, `§10`) |
| **Windows + Edge + Native USB (HIL + live RBR)** | Full 4-experiment HIL characterization (`WASAPI Exclusive I16 3.0 ms` + `4 ms` low-FIFO bounce, `10/10` repeatability, 30 s active gravel), `cpal` Shared baseline, and live multi-stage Windows RBR runs (4-ch haptics, triggers, `:6776` UDP, `StagePulse Plugin.dll` `:6777` `.ffb.csv`, borderless deferred HUD) | **Accepted (HIL + Live Native USB)** | [dualsense_hil_report.md §8](dualsense_hil_report.md#8-windows-wasapi-shared-vs-exclusive--low-fifo-hil-dec-8-2026) |
| **Windows + Edge + DSX v3 (`3.2 Beta`)** | `--hil-dsx-verify`, full 4-experiment HIL characterization (`WASAPI Exclusive I16 3.0 ms` + `4 ms` bounce), `10/10` FIFO stability + 30 s active gravel, paired `.simrec` replay (`r = 0.9722`), live RBR + Xbox 360 ViGEm driving, unplug/replug recovery, and exit cleanup (`ResetToUserSettings`) | **Accepted (HIL + Live USB/Xbox)** | [dualsense_hil_report.md §8.C](dualsense_hil_report.md#c-windows-dsx-32-beta-dsxmodv1-vs-native-direct-usb-hil-parity-dec-8-2026) |
| **Windows + Edge + live add-ons / DSX (remaining)** | Live SimHub UDP relay, DSX `3.1.x` live pass, `Type=10` DSX+ BT audio pass, and DSX-mode suspend/resume & game-restart passes | **Open** | Required before full Windows sign-off *(Windows Native USB §5 and DSX unplug/replug + exit cleanup complete)* |
| **Standard DualSense (`054c:0ce6`)** | Linux and Windows USB/BT HIL plus resonance, stiction, and FIFO validation | **Open** | Required before claiming tested parity with Edge |
| **Bluetooth (remaining)** | Windows Native BT `0x31` / DSX+ BT haptics and BT drop/reconnect | **Open** | Linux Native BT `0x31` (`§9`) and Linux DSX Virtual DualSense BT (`§10`) complete; Windows BT and drop/reconnect passes still open |
| **Additional display stacks** | Linux X11, GNOME Wayland fallback, KDE/Hyprland/Sway `wlr-layer-shell` | **Open** | Required before full display-stack sign-off |
| **Fault-recovery suite** | DSX suspend/resume and game restart on Linux and Windows | **Open** | All four Edge Native USB lifecycle checks are live-verified on Linux and Windows; Windows DSX unplug/replug and exit cleanup are also live-verified |
