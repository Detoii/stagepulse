# Tested Compatibility Matrix & Release Acceptance Record

This document is StagePulse's **release acceptance record** across every advertised hardware, OS, transport, DSX version, display system, and fault-recovery/lifecycle scenario.

It intentionally separates **measured hardware verification** from **CI/unit coverage** and **untested combinations** so release readiness and open acceptance gaps remain transparent.

---

## Status Legend

| Status | Meaning |
|---|---|
| **HIL Verified** | Verified on physical hardware with recorded IMU/HIL/telemetry evidence (linked below). |
| **Live Verified** | Verified interactively on real hardware/OS without an automated HIL CSV artifact. |
| **Live Verified (Partial)** | Core path verified on real hardware/OS, but full HIL characterization or all sub-cases remain open. |
| **CI / Unit Tested** | Automated tests cover the feature in [ci.yml](../.github/workflows/ci.yml) (Debian 12 for Linux and `windows-latest` for Windows). A physical-hardware acceptance pass is pending. |
| **Untested (Acceptance Required)** | Implemented and advertised; requires a manual physical-hardware pass before signing off a release claiming full coverage. |
| **Not Supported (By Design)** | Hardware, firmware, or OS protocol limitation (documented fallback applies). |

---

## 1. Controller × OS × Transport × Backend Matrix

| Controller | OS | Transport | Backend | 4-Ch PCM Haptics | Triggers & LEDs | IMU Sweep / HIL Tap | Status | Evidence & Notes |
|---|---|---|---|---|---|---|---|---|
| **DualSense Edge** (`054c:0df2`) | **Linux** | **USB-C** | **Native Direct** (PipeWire + `hidraw`) | Yes (`48 kHz`, low-FIFO `4 ms` bounce) | Yes (HID `0x02`, `8 ms` Proton keepalive) | Yes (`1 kHz` HID `0x01`) | **HIL Verified** | [HIL Report §1–7](dualsense_hil_report.md): `33.9–34.4 ms` latency (`3.1–3.5 ms` span), `10/10` `16 ms` clicks, `0/10` startup resets, live RBR stages. |
| **DualSense Edge** (`054c:0df2`) | **Linux** | **USB-C** | **DSX v3** (`DSX.Mod.v1.sock` + PipeWire) | Yes (`48 kHz` PipeWire sink) | Yes (`DSX.Mod.v1` modes `20..=26`, RGB, PLED) | Yes (read-only `ImuTap`, DualSense passthrough only) | **HIL Verified** | [HIL Report §7](dualsense_hil_report.md): `35.5–36.0 ms` with loopback OFF (`r = 0.9892` replay parity vs Native); `64.1–64.3 ms` with `DSX_Persistent` loopback ON (`+28–30 ms` penalty). |
| **DualSense Edge** (`054c:0df2`) | **Linux** | **USB-C** | **DSX Legacy UDP** (`:6969`) | Yes (direct PipeWire sink) | Implemented (`:6969` JSON) | Optional (`ImuTap`) | **CI / Unit Tested** | Mock UDP protocol/timeout tests pass; DSX Linux beta exposes `DSX.Mod.v1.sock` rather than `:6969`. |
| **DualSense Edge** (`054c:0df2`) | **Linux** | **Bluetooth** | **Native Direct** (BT `0x31`) | **Not Supported (By Design)** (legacy rumble fallback) | Yes (HID `0x31` + CRC32, 7 modes) | Yes (HID `0x31` input, `200–790 Hz`) | **HIL Verified** | [HIL Report §9](dualsense_hil_report.md#9-linux-bluetooth-native-0x31-hil-verification-dec-9-2026): `Auto`/`NativeDirect` fallback verified (`0` 4-ch audio errors), L/R rumble (`6,075`/`4,134 LSB` peak, `81.5–97.3 ms` onset), `compute_bt_rumble` + `8 s` `.simrec` replay (`553` ticks, `0` drops), 7 trigger modes + LEDs + `disconnect_cleanly()` (`15.4 LSB` floor). |
| **DualSense Edge** (`054c:0df2`) | **Linux** | **Bluetooth** | **DSX v3** (`DSX.Mod.v1.sock`) | Yes (Virtual USB DualSense 4-ch PipeWire sink + `Type=10`/`Type=9` fallback) | Yes (`DSX.Mod.v1` modes `20..=26`, RGB, PLED) | Yes (`ImuTap` on virtual `/dev/hidraw`, `280–693 Hz`) | **HIL Verified** | [HIL Report §10](dualsense_hil_report.md#10-dsx-linux-virtual-dualsense-over-bluetooth-dec-9-2026): DSX Virtual DualSense forwards 4-ch PipeWire PCM over BT (`5/5` `CLICK120` @ `195.7 ms`, `4/5` `STEP65` @ `187.2 ms`, `30–240 Hz` sweep, `0.1423 g` RMS `.simrec` replay), `Type=10` `SINE60` (`5,006 LSB` pk) & `Type=9` (`6,975 LSB` pk), plus triggers/LEDs (`0` diags). **Use wired USB-C whenever possible** (`~187–196 ms` BT vs. `~35–36 ms` USB). |
| **DualSense Edge** (`054c:0df2`) | **Windows** | **USB-C** | **Native Direct** (WASAPI + `hidapi`) | Yes (`48 kHz` WASAPI Exclusive `3.0 ms` + `4 ms` low-FIFO bounce; `cpal` Shared fallback) | Yes (HID `0x02`) | Yes (`1 kHz` HID `0x01`) | **HIL Verified** | [HIL Report §8](dualsense_hil_report.md#8-windows-wasapi-shared-vs-exclusive--low-fifo-hil-dec-8-2026): **`32.9–33.3 ms`** latency (`2.6–3.3 ms` span), `10/10` `16 ms` clicks, `10/10` low-FIFO starts (`31.8–35.5 ms` over 30 s active gravel); live multi-stage Windows RBR runs verified with haptics and triggers active. |
| **DualSense Edge** (`054c:0df2`) | **Windows** | **USB-C** | **DSX v3** (`3.2 Beta 3.2.0.13+`, `\\.\pipe\DSX.Mod.v1`) | Yes (`48 kHz` WASAPI Exclusive `3.0 ms` + `4 ms` low-FIFO bounce) | Verified (`DSX.Mod.v1` named pipe, `7` modes + reset) | Yes (read-only `ImuTap`, DualSense passthrough) | **HIL Verified** | [HIL Report §8.C](dualsense_hil_report.md#c-windows-dsx-32-beta-dsxmodv1-vs-native-direct-usb-hil-parity-dec-8-2026): **`32.96–33.01 ms`** latency (`10/10` `STEP65`/`CLICK120`, `10/10` low-FIFO starts, `30.5–33.5 ms` over 30 s active gravel, `r = 0.9955` sweep, `r = 0.9722` `.simrec` replay parity); `--hil-dsx-verify` `[4/5]` dropped to `1/10` after `Type=9`/`Type=10 Stop`, while steady 4-ch WASAPI + triggers/LEDs is `10/10`. |
| **DualSense Edge** (`054c:0df2`) | **Windows** | **USB-C** | **DSX Legacy UDP** (`3.1.x`, `:6969`) | Implemented (WASAPI 4-ch / UDP fallback) | Implemented (`:6969` JSON) | Optional (`ImuTap`) | **CI / Unit Tested** | Auto-probing, port-file discovery, and disconnect handling unit-tested; live DSX `3.1.x` pass pending. |
| **DualSense Edge** (`054c:0df2`) | **Windows** | **Bluetooth** | **Native Direct / DSX v3 / DSX `3.1.x`** | Native BT: **Not Supported (By Design)**; DSX+: DSX virtual audio / `Type=10` | Implemented | Native BT / optional | **Untested (Acceptance Required)** | Requires physical Windows BT pass (Native fallback and DSX/DSX+). |
| **Standard DualSense** (`054c:0ce6`) | **Linux** | **USB-C** | **Native Direct / DSX v3** | Implemented (same USB `0x02` + 4-ch PCM protocol) | Implemented (udev rule includes `054c:0ce6`) | Implemented | **Untested (Acceptance Required)** | **Important:** All HIL sweeps to date used Edge (`054c:0df2`). Resonance peak, stiction knee, and `4 ms` low-FIFO bounce timing must be verified on physical `054c:0ce6`. |
| **Standard DualSense** (`054c:0ce6`) | **Linux** | **Bluetooth** | **Native Direct / DSX v3** | Native BT: **Not Supported (By Design)**; DSX: fallback | Implemented | Native BT / optional | **Untested (Acceptance Required)** | Requires physical `054c:0ce6` BT pass. |
| **Standard DualSense** (`054c:0ce6`) | **Windows** | **USB-C / Bluetooth** | **Native Direct / DSX v3 / DSX `3.1.x`** | USB: WASAPI 4-ch; Native BT: rumble fallback | Implemented | USB / Native BT | **Untested (Acceptance Required)** | Requires physical `054c:0ce6` Windows pass. |

---

## 2. DSX Version & Mode Matrix

| DSX Build / Mode | Transport | Tested OS | Expected Behavior | Status | Measured Findings & Caveats |
|---|---|---|---|---|---|
| **DSX Linux Beta** (DualSense passthrough, Audio-to-Haptics **OFF**) | `$XDG_RUNTIME_DIR/dsx-linux/DSX.Mod.v1.sock` + PipeWire 4-ch | Linux | Full triggers (`20..=26`), RGB, PLED, `ResetToUserSettings`, `Type=9` Rumble, low-FIFO 4-ch PCM | **HIL Verified** | `35.5–36.0 ms` latency (`10/10` clicks), `r = 0.9892` replay parity vs Native USB, `Type=9` Rumble `6,415–6,986 LSB` peak. `Type=10` presets stayed at IMU noise floor on tested USB build. |
| **DSX Linux Beta** (DualSense passthrough, Audio-to-Haptics **ON**) | `DSX.Mod.v1.sock` + `DSX_Persistent` loopback | Linux | Functional, but desktop audio bleeds into VCMs and PipeWire low-FIFO bounce is blocked | **HIL Verified (Degraded)** | Adds **`+28–30 ms`** latency (`64.1–64.3 ms` cold FIFO). StagePulse detects `DSX_Persistent` and displays a warning in Diagnostics & `--self-check`. |
| **DSX Linux Beta** (Virtual Xbox 360 emulation) | `DSX.Mod.v1.sock` + PipeWire 4-ch | Linux | Triggers/LEDs via `DSX.Mod.v1`, 4-ch PCM via PipeWire; physical/virtual DualSense `hidraw` hidden | **HIL Verified (Partial)** | `hil_dsx_xbox_verify.csv` confirmed `0` `ImuTap` rows (expected when `hidraw` is hidden). Live in-stage RBR driving pass still required. |
| **DSX Linux Beta** (Virtual DualSense over Bluetooth) | `DSX.Mod.v1.sock` + Virtual 4-ch PipeWire sink + `dsx-proxy` | Linux | Full `DSX.Mod.v1` triggers (`20..=26`), RGB, PLED, `Type=9`/`Type=10`, plus 4-ch PipeWire PCM bridged over BT; `ImuTap` on virtual USB `hidraw` | **HIL Verified** | [HIL Report §10](dualsense_hil_report.md#10-dsx-linux-virtual-dualsense-over-bluetooth-dec-9-2026): 4-ch PCM forwards cleanly over BT (`~187–196 ms` latency; `5,540` IMU rows in `8 s` `.simrec` replay), `Type=10` `SINE60` (`5,006 LSB` pk) & `Type=9` (`6,975 LSB` pk) actuate, and `Type=10`+`Stop` does not mute 4-ch PCM (`4,567 LSB` pk). **Warning:** high wireless audio latency (`187–196 ms`); use wired USB-C whenever possible (`35–36 ms`). |
| **Steam DSX 3.2 Beta (`3.2.0.13+`, Xbox 360 / DualShock 4 emulation)** | `\\.\pipe\DSX.Mod.v1` (`use_mod_pipe`) + WASAPI 4-ch | Windows | Full `DSX.Mod.v1` triggers (`20..=26`), RGB lightbar, Player LEDs, `ResetToUserSettings`, WASAPI Exclusive 4-ch PCM (`3.0 ms` + `4 ms` bounce), and delayed DSX launch after StagePulse (`Auto`/`DSX v3` attach + LED resync) | **HIL Verified (Partial)** | Recommended DSX 3.2 modes. Live-verified for triggers, lightbar, PLEDs, 4-ch VCMs, and launching DSX after StagePulse (`Auto`/`DSX v3`). Also [HIL Report §8.C](dualsense_hil_report.md#c-windows-dsx-32-beta-dsxmodv1-vs-native-direct-usb-hil-parity-dec-8-2026): `32.96–33.01 ms` latency, `10/10` Low-FIFO, `r = 0.9955` sweep, `r = 0.9722` `.simrec` replay, plus live RBR + Xbox 360 ViGEm driving (`.ffb.csv`); `[4/5]` `CLICK120` muted (`1/10`) immediately after `Type=9`/`Type=10 Stop`. `Type=10` DSX+ BT audio pass pending. |
| **Steam DSX 3.2 Beta (`3.2.0.13+`, Native mode / `Output off`)** | `\\.\pipe\DSX.Mod.v1` (`use_mod_pipe`) + WASAPI 4-ch | Windows | WASAPI 4-ch VCMs work; `DSX.Mod.v1` triggers & LEDs not forwarded when DSX `Default Profile` is in `NATIVE_MODE` (`SendOutputData: false` / `Output off`) | **Live Verified (Partial / DSX Limitation)** | `DSX.Mod.v1` returns `DSX Received Instructions` with 0 diagnostics, but physical triggers and LEDs stay inactive while VCM audio runs. Close DSX for **Native Direct**, or switch DSX to **Xbox 360 / DualShock 4** for `DSX v3`. |
| **Steam DSX 3.2 Beta (`3.2.0.13+`, Virtual DualSense emulation)** | `\\.\pipe\DSX.Mod.v1` (`use_mod_pipe`) + WASAPI 4-ch | Windows | Virtual DualSense passthrough | **Not Supported (DSX 3.2 Limitation)** | Live test on `3.2.0.13` showed no `DSX.Mod.v1` trigger/LED output in Virtual DualSense mode, and DSX logged `AudioDeviceExclusiveLock` (`0x8889000A`) contending with StagePulse's WASAPI Exclusive stream. Running StagePulse **Native Direct** alongside any active DSX emulation mode also causes HID trigger contention (`SlopeFeedback` chatters) and yields Native LEDs to DSX by default. |
| **Steam DSX `3.1.x` (`3.1.7.0` and earlier)** | Legacy UDP `127.0.0.1:6969` (`use_incoming_udp`) | Windows | No `DSX.Mod.v1` pipe; `Auto` falls back to UDP `:6969` for triggers/LEDs/reset + WASAPI 4-ch PCM | **CI / Unit Tested** | Unit-tested against mock UDP server; live DSX `3.1.x` acceptance pass pending. |
| **Legacy DSX v2 / DualSenseY-v2** | Legacy UDP `127.0.0.1:6969` | Windows / Wine | Triggers/LEDs over `:6969`; direct 4-ch PCM bypasses legacy WAV IPC (`type 20/21`) | **CI / Unit Tested** | Best-effort legacy compatibility; no physical DSX v2 acceptance pass recorded. |

---

## 3. Display System & HUD Overlay Matrix

| OS | Display System / Compositor | HUD Host Implementation | RBR Window & Monitor Tracking | Fullscreen / Click-Through Behavior | Status | Notes |
|---|---|---|---|---|---|---|
| **Linux** | **Wayland (`wlr-layer-shell`)** — Zoolander / wlroots tested | `smithay-client-toolkit` + `egui-wgpu` (`Layer::Overlay` + empty `wl_region`) | `zwlr_foreign_toplevel_manager_v1` + Zoolander IPC + `/proc` fallback; auto-targets RBR monitor | True click-through above native Wayland & Proton/XWayland fullscreen games | **Live Verified** | Serialized Vulkan init (`f4308e6`) and reused overlay GPU avoid WSI init deadlocks. |
| **Linux** | **Wayland (`wlr-layer-shell`)** — KDE Plasma (KWin), Hyprland, Sway, River, COSMIC | Same `zwlr_layer_shell_v1` host (`overlay_wayland.rs`) | `zwlr_foreign_toplevel_manager_v1` + `/proc` fallback | True click-through `Layer::Overlay` | **Untested (Acceptance Required)** | Uses standard `zwlr_layer_shell_v1`; individual compositor sign-off passes still open. |
| **Linux** | **Wayland (GNOME Mutter)** | Automatic fallback to `eframe` secondary viewport (`overlay_viewport.rs`) | `/proc` process probe (`rbr_window.rs`) | Depends on Mutter XWayland/window rules; borderless/windowed RBR recommended | **Untested (Acceptance Required)** | Graceful fallback detected when `zwlr_layer_shell_v1` bind fails; live GNOME pass pending. |
| **Linux** | **X11** | `eframe` secondary viewport (ARGB transparent + always-on-top + mouse passthrough) | `/proc` process probe (`rbr_window.rs`) | Borderless or windowed RBR required (not exclusive fullscreen) | **Untested (Acceptance Required)** | Anchor math & visibility unit-tested; live X11 WM pass pending. |
| **Windows** | **Win32 / DWM** (Windows 10 / 11) | Main window: themed CSD (`win32_window.rs`); HUD: deferred `eframe` secondary viewport (`overlay_viewport.rs`, `WS_EX_TRANSPARENT`) | Win32 `EnumWindows` + `QueryFullProcessImageNameW` (`rbr_window.rs`) | Borderless or windowed RBR required; Lock/Unlock drag toggle in HUD controls | **Live Verified** | Main CSD window, fonts, layout, and multi-monitor deferred HUD (`60 Hz` pacer + Win32 `WM_PAINT` starvation guard + `[0.0, 0.0, 0.0, 0.0]` clear color) verified live across multi-stage Windows RBR runs on a `280 Hz` display (`AMD Radeon RX 9070 XT`) with zero driver timeouts. |

---

## 4. RBR Telemetry & Optional FFB Bridge Matrix

| Component | OS / Environment | Status | Evidence & Notes |
|---|---|---|---|
| **ReRBR NGP UDP (664 B)** | Native Linux | **Live Verified (Partial)** | Headless `rbr-standalone --live --pilot autopilot --frames -` over loopback with the Subaru Impreza GC8 555 GrpA. StagePulse received 38,114 consecutive packets on `track-11_O` and 16,114 on `track-20_N`, with wheel slip, suspension and impacts. HUD detection has unit coverage. Interactive viewer testing remains open. |
| **ReRBR NGP UDP (664 B)** | Windows | **Untested (Acceptance Required)** | The app passed `cargo check` for the Windows GNU target. Confirm the HUD follows `viewer.exe` during a live drive. |
| **RBR NGP UDP (`:6776`, 664 B) + UDP Relay Forwarder** | Linux (Proton/Wine) | **HIL Verified** | Validated across 22+ local `.simrec` recordings and live stages; live port reconfiguration & busy-port error retention unit-tested (`runtime.rs`). |
| **RBR NGP UDP (`:6776`) + UDP Relay Forwarder** | Windows (Native RBR/RSF) | **Live Verified (Partial)** | Live Windows RBR NGP UDP (`:6776`) multi-stage runs verified; live SimHub UDP relay forwarding pass pending. |
| **Optional `StagePulse Plugin.dll` (`SPFB` v2 `:6777`, 32-bit DLL)** | Linux (Proton/Wine) | **HIL Verified** | Paired `.simrec` + `.ffb.csv` recordings validate continuous wheel omega, FFB stiffness drop, and per-wheel surface IDs (`docs/rbr_ffb_and_lateral_dynamics.md`). |
| **Optional `StagePulse Plugin.dll` (`SPFB` v2 `:6777`, 32-bit DLL)** | Windows (Native RBR/RSF) | **Live Verified** | Live Windows RBR/RSF stages recorded synced multi-MB `.ffb.csv` sidecars alongside `.simrec` / `.imu.csv` via `:6777`. |
| **Linux `process_vm_readv` memory fallback** | Linux (Proton/Wine) | **Live Verified** | Reads RBR memory directly when plugin DLL is not installed; **Not Supported (By Design)** on Windows (use DLL). |

---

## 5. Lifecycle & Fault-Recovery Acceptance Matrix

Every release candidate must verify these four operational fault/lifecycle paths on both Linux and Windows before release sign-off.

| Scenario | Implemented Safeguards | Acceptance Criteria (Pass Condition) | Linux Status | Windows Status |
|---|---|---|---|---|
| **1. Unplug / Replug** *(USB cable pull or BT drop mid-session)* | • Native HID write error drops cleanly to `Disconnected` and retries every `1.2 s` (`controller.rs`).<br>• Audio `StreamWatchdog` polls every `500 ms`, tears down stalled/exited streams, schedules reconnect in `~1 s`, and retries hotplug every `3 s` (`audio.rs`, `runtime.rs`).<br>• Linux PipeWire refuses stereo fallback and runs a clean-cold suspend guard (`220 ms`) + `4 ms` low-FIFO bounce on reconnect; Windows WASAPI opens Exclusive (`144 fr / 3.0 ms`) + `4 ms` low-FIFO bounce on reconnect with automatic Shared fallback.<br>• DSX pipe/socket errors or consecutive UDP timeouts disconnect and auto-reconnect. | 1. Unplug during active bench/stage: no crash, hang, or stereo fallback; status updates to Disconnected.<br>2. Replug: HID (or DSX) + 4-ch `48 kHz` audio + triggers/LEDs recover automatically within `<= 5 s`.<br>3. Bench pulse feels identical after replug (stays in Low-FIFO mode). | **Live Verified** *(Edge Native USB)* | **Live Verified** *(Edge Native USB + `.simrec` replay and DSX 3.2 USB; post-replug recovers `DSX.Mod.v1` + `WASAPI Exclusive I16 · Low-FIFO (3.0 ms)`)* |
| **2. Suspend / Resume** *(Host sleep S3 / s2idle & wake)* | • `StreamWatchdog` detects PipeWire/WASAPI cork, suspend, or stalled process counter after wake and rebuilds the 4-ch stream.<br>• Controller runtime reconnects dropped HID handles or DSX IPC sockets every `1.2 s`.<br>• Single-instance socket/mutex persists across sleep. | 1. Suspend host while StagePulse is running (visible and hidden in tray).<br>2. Resume host: GUI stays responsive, HUD remains intact, and controller + 4-ch audio recover automatically without restarting StagePulse.<br>3. Verify bench pulse and RBR telemetry work immediately after wake. | **Live Verified** *(Edge Native USB, DSX pass pending)* | **Live Verified** *(Edge Native USB; controller/4-ch audio/GUI recover on wake; controller LEDs hold last state during sleep; DSX pass pending)* |
| **3. Game Restart** *(Exit & relaunch RBR / RSF Launcher across runs)* | • Telemetry receiver auto-idles if `TotalSteps` freezes or no UDP arrives for `> 150 ms` (zero stuck VCMs/triggers).<br>• Auto-recorder splits & flushes `.simrec`/`.imu.csv`/`.ffb.csv` on stage/car change.<br>• `RbrWindowProbe` (`400 ms` poll) + Wayland `zwlr_foreign_toplevel_manager_v1` auto-hide HUD when RBR closes and blink-show/re-target on relaunch.<br>• `RbrFfbBridge` re-attaches automatically to `SPFB :6777` or a new Linux RBR PID.<br>• `pump_usb_audio_keepalive()` (`<= 8 ms` zero-flag `0x02`) prevents Proton `winedevice.exe` rumble muting on relaunch. | 1. Exit RBR mid-stage and after finish: haptics & triggers silence within `< 200 ms`, HUD hides (when **Hide When No RBR** is enabled), recording flushes cleanly.<br>2. Relaunch RBR and enter a new stage: UDP telemetry, FFB bridge, 4-ch haptics, triggers, and HUD resume automatically with no StagePulse restart. | **Live Verified** *(Proton/Wayland + Edge Native USB; DSX mode pass pending)* | **Live Verified** *(Native RBR/RSF + Edge Native USB across repeated restarts; DSX mode pass pending)* |
| **4. Exit Cleanup** *(`Quit StagePulse` vs. window close-to-tray)* | • Window close hides to tray; relaunch activates existing instance (`single_instance.rs`).<br>• **Quit StagePulse** calls `HostState::shutdown()`: stops single-instance listener/lock, saves config, shuts down tray & Wayland overlay, stops audio stream, calls `controller.disconnect_cleanly()` (clears Native triggers/motors/LEDs, or sends DSX `Type=10 Stop` + `Type=7 ResetToUserSettings` so DSX drops overrides immediately instead of holding a 60 s lease), and flushes active recordings. | 1. Quit while bench/stage haptics and trigger resistance are active: VCMs silence immediately, L2/R2 return to neutral (or DSX user profile immediately, not after 60 s), LEDs reset.<br>2. No residual `stagepulse` process, tray icon, or HUD surface remains.<br>3. Active `.simrec`/`.imu.csv`/`.ffb.csv` files are valid and flushed.<br>4. Immediate relaunch acquires the single-instance lock cleanly. | **Live Verified** *(Edge Native USB GUI exit cleanup. Native BT `0x31` `disconnect_cleanly()` verified to a `15.4 LSB` floor. DSX `ResetToUserSettings` exercised in HIL.)* | **Live Verified** *(Edge Native USB & DSX 3.2 verified; haptics/triggers stop immediately and DSX `ResetToUserSettings` restores user profile immediately)* |

---

## 6. Release Acceptance Test Protocol & Sign-Off Record

### Automated Pre-Flight Gate (Required on Both Linux & Windows)
```bash
# 1. Formatting, strict compile + full workspace tests
cargo fmt --all -- --check
RUSTFLAGS="-D warnings" cargo check --locked --workspace --all-targets
cargo test --locked --release --workspace
cargo build --locked --release --bin stagepulse

# 2. Environment & hardware probe (quit GUI first)
./target/release/stagepulse --self-check
```

### Hardware-in-the-Loop (HIL) Verification Commands (Quit GUI First)

These Linux examples use the standard user recordings folder. If `recordings_dir` is configured, set the variable to **Current folder** in **Overlay & Diagnostics → Recording & Replay** instead. Separate output directories keep the Native and DSX measurements available for comparison. Explicit CLI paths are used as supplied; see [recording storage](getting_started.md#recording-storage) and the [Windows HIL examples](building_windows.md#3-headless-diagnostics--hil).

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

### Current Acceptance Log (`main`, Snapshot `2026-12-12`)

| Track | Scope | Result | Recorded Artifact / Reference |
|---|---|---|---|
| **CI Jobs** | Debian 12 container and `windows-latest` (`cargo fmt --all -- --check`, `cargo test --locked --workspace`, and release build) | [Workflow status](https://github.com/Detoii/StagePulse/actions/workflows/ci.yml) | [.github/workflows/ci.yml](../.github/workflows/ci.yml) |
| **Linux + Edge + Native USB** | Full HIL characterization (`Q128` + `4 ms` low-FIFO), Proton keepalive, live RBR + `StagePulse Plugin.dll` + Wayland `wlr-layer-shell` | **Accepted (HIL)** | [docs/dualsense_hil_report.md](dualsense_hil_report.md) (`§1–7`) |
| **Linux + Edge + Native Bluetooth (`0x31`)** | `Auto`/`NativeDirect` fallback, `0x31` IMU/battery, L/R legacy rumble + `compute_bt_rumble`, all 7 trigger modes + LEDs, `8 s` `.simrec` BT replay, `disconnect_cleanly()` | **Accepted (HIL, Native BT)** | [docs/dualsense_hil_report.md](dualsense_hil_report.md#9-linux-bluetooth-native-0x31-hil-verification-dec-9-2026) (`§9`) |
| **Linux + Edge + DSX v3** | `--hil-dsx-verify`, USB loopback ON/OFF characterization, paired `.simrec` replay (`r = 0.9892`), plus **Bluetooth Virtual DualSense** (`§10`: 4-ch BT PCM @ `187–196 ms`, `Type=10`/`Type=9`, `.simrec` replay, `Auto` attach) | **Accepted (HIL, USB & BT Virtual DualSense)** | [docs/dualsense_hil_report.md](dualsense_hil_report.md) (`§7`, `§10`) |
| **Windows + Edge + Native USB (Audio/IMU HIL + Live RBR)** | Full 4-experiment HIL characterization (`WASAPI Exclusive I16 3.0 ms` + `4 ms` low-FIFO bounce, `10/10` repeatability, 30 s active gravel), `cpal` Shared baseline, plus live multi-stage Windows RBR runs (4-ch haptics, triggers, `:6776` UDP, `StagePulse Plugin.dll` `:6777` `.ffb.csv`, borderless deferred HUD) | **Accepted (HIL + Live Native USB)** | [docs/dualsense_hil_report.md](dualsense_hil_report.md#8-windows-wasapi-shared-vs-exclusive--low-fifo-hil-dec-8-2026) (`§8`) |
| **Windows + Edge + DSX v3 (`3.2 Beta`)** | `--hil-dsx-verify`, full 4-experiment HIL characterization (`WASAPI Exclusive I16 3.0 ms` + `4 ms` bounce), `10/10` FIFO stability + 30 s active gravel, paired `.simrec` replay (`r = 0.9722`), live RBR + Xbox 360 ViGEm driving, unplug/replug recovery, and exit cleanup (`ResetToUserSettings`) | **Accepted (HIL + Live USB/Xbox)** | [docs/dualsense_hil_report.md](dualsense_hil_report.md#c-windows-dsx-32-beta-dsxmodv1-vs-native-direct-usb-hil-parity-dec-8-2026) (`§8.C`) |
| **Windows + Edge + Live Add-Ons / DSX (Remaining)** | Live SimHub UDP relay, DSX `3.1.x` live pass, `Type=10` DSX+ BT audio pass, and DSX-mode suspend/resume & game-restart passes | **Open** | Required before full Windows release sign-off *(Windows Native USB Section 5 & DSX unplug/replug + exit cleanup complete)* |
| **Standard DualSense (`054c:0ce6`)** | Linux & Windows USB/BT HIL + resonance/stiction/FIFO validation | **Open** | Required before claiming tested parity with Edge |
| **Bluetooth (Remaining)** | Windows Native BT `0x31` / DSX+ BT haptics & BT drop/reconnect | **Open** | Linux Native BT `0x31` (`§9`) and Linux DSX Virtual DualSense BT (`§10`) complete; Windows BT & drop/reconnect passes required before full Bluetooth sign-off |
| **Additional Display Stacks** | Linux X11, GNOME Wayland fallback, KDE/Hyprland/Sway `wlr-layer-shell` | **Open** | Required before full display-stack sign-off |
| **Fault-Recovery Suite** | DSX suspend/resume and game restart on Linux and Windows | **Open** | All four Edge Native USB lifecycle checks are live verified on Linux and Windows. Windows DSX unplug/replug and exit cleanup are also live verified. |
