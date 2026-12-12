# StagePulse architecture

StagePulse consumes one telemetry source at a time. The engine turns live packets, replay frames or bench inputs into a common snapshot. Audio, controller output and rendering consume that state at their own rates. A slow display or device reconnect should never determine the rate at which the game is sampled.

For setup, see [First Run](getting_started.md). For measurements and platform coverage, see the [HIL report](dualsense_hil_report.md) and [compatibility matrix](compatibility_matrix.md).

## Workspace map

| Package | Start here | Responsibility |
|---|---|---|
| `stagepulse` | [main.rs](../crates/app/src/main.rs), [runtime.rs](../crates/app/src/runtime.rs) | GUI and CLI startup, configuration, tray, single instance, engine and worker lifetimes |
| `sim-telemetry` | [snapshot.rs](../crates/sim-telemetry/src/snapshot.rs), [games](../crates/sim-telemetry/src/games), [bench.rs](../crates/sim-telemetry/src/bench.rs), [recorder.rs](../crates/sim-telemetry/src/recorder.rs) | NGP parsing, force feedback (FFB) bridge, derived signals, synthetic inputs and replay |
| `haptics-dsp` | [synth.rs](../crates/haptics-dsp/src/synth.rs), [fallback.rs](../crates/haptics-dsp/src/fallback.rs), [sweep.rs](../crates/haptics-dsp/src/sweep.rs) | Procedural PCM synthesis, Bluetooth and DSX fallback calculations, resonance calibration |
| `platform-io` | [audio.rs](../crates/platform-io/src/audio.rs), [controller.rs](../crates/platform-io/src/controller.rs), [trigger_policy.rs](../crates/platform-io/src/trigger_policy.rs) | Audio devices, HID access, DSX selection, trigger and LED policy |
| `dualsense-proto` | [input.rs](../crates/dualsense-proto/src/input.rs), [output.rs](../crates/dualsense-proto/src/output.rs), [triggers.rs](../crates/dualsense-proto/src/triggers.rs) | USB and Bluetooth report codecs and firmware effect encoding |
| `dsx-bridge` | [models.rs](../crates/dsx-bridge/src/models.rs), [pipe_client.rs](../crates/dsx-bridge/src/pipe_client.rs), [udp_client.rs](../crates/dsx-bridge/src/udp_client.rs) | DSX instructions, status, diagnostics and transports |
| `telemetry-ui` | [main_panel.rs](../crates/telemetry-ui/src/main_panel.rs), [hud.rs](../crates/telemetry-ui/src/hud.rs) | Shared egui views and UI actions. The app owns the native windows. |

The [32-bit RBR plugin](../plugins/rbr-stagepulse/stagepulse_rbr_plugin.c) is a separate C build. The [Linux](../packaging/linux) and [Windows](../packaging/windows) packaging scripts bundle the DLL with the Rust binary.

## Following a frame

```mermaid
flowchart TD
    NGP["RBR UDP 6776"] --> RX["RbrNgpReceiver"]
    RX -->|raw datagram| Relay["Optional UDP targets"]
    FFB["Plugin UDP 6777 or Linux memory"] --> RX
    RX -->|parsed snapshot and raw batch| Engine["run_engine_loop"]
    Bench["SyntheticBenchSource"] --> Engine
    Loader["Replay loader"] --> Player["SimRecPlayer"]
    Player --> Engine
    UI["Main UI"] -->|RuntimeCommand| Engine
    Engine -->|live packets and sidecars| Disk["Recorder"]
    Engine -->|telemetry, config and peak latches| PCM["Audio callback"]
    Engine -->|ControllerFrame| Ctrl["Controller worker"]
    Ctrl -->|status and IMU| Engine
    PCM -->|atomic meters| Engine
    Engine -->|UiSharedSnapshot and trace| UI
    Engine -->|HudSnapshot| HUD["HUD host"]
```

1. [`StagePulseRuntime::spawn`](../crates/app/src/runtime.rs) creates the engine with a copy of [`AppConfig`](../crates/app/src/config.rs). The default source is live RBR. The UI sends one-shot actions and configuration changes through a bounded 128-command channel.
2. In live mode, [`RbrNgpReceiver`](../crates/sim-telemetry/src/games/rbr_ngp.rs) waits up to 4 ms for a datagram, then drains a batch. It forwards raw bytes before parsing. Only successfully parsed packets enter the recording batch. The normal stream carries 664-byte packets at about 720 Hz. Repeated `total_steps` means pause. A receive timeout after more than 150 ms without a valid packet makes the snapshot inactive.
3. [`RbrFfbBridge`](../crates/sim-telemetry/src/games/rbr_mem.rs) supplies an optional sample per poll. It prefers plugin data received within 120 ms, then tries Linux process memory where available. Without either, the NGP parser estimates wheel motion from tire segments. See [FFB and lateral dynamics](rbr_ffb_and_lateral_dynamics.md).
4. Replay passes recorded datagrams back through `NgpTelemetryState`. The bench generates snapshots directly. The engine sleeps 4 ms between iterations in these modes or when there is no UDP receiver. A bound receiver only polls and forwards while the live source is selected.
5. All sources use `TelemetrySnapshot`. Wheel arrays follow **FL, FR, RL, RR**. Positive slip means wheelspin, negative slip means braking slip. Wheel delta is wheel speed minus ground speed in km/h. Normalized suspension compression increases toward 1 at the bump stop. The NGP parser assigns 0.02 to airborne wheels. Chassis impacts use **left, right** order.

**Changing ports.** Applying new relay targets on the same port reuses the socket. When changing ports, the engine binds the replacement before releasing the old socket. A failed bind leaves the old receiver and relay targets active. On Windows, `SO_EXCLUSIVEADDRUSE` precedes the bind to `0.0.0.0` so a conflicting loopback listener produces an error.

## Worker boundaries and timing

The engine publishes the latest values through separate triple buffers. A consumer can skip intermediate values. There are three important exceptions to this pattern.

- **Short impacts** can fall entirely between audio callbacks. Both live parsing and replay preserve the largest wheel and chassis peaks within each batch. The engine then calls `AudioMetersAtomic::latch_impacts` and `latch_chassis_crash`. Each callback takes the latched peaks and merges them with its snapshot before synthesis. Preserve both stages when changing buffering.
- **Motion samples** carry acquisition timestamps and grip meter values. The controller worker uses `try_send` on a bounded 1,024-sample recording channel. Overflow drops samples with a warning. Stalling the controller would also delay USB keepalives.
- **Chart history** uses a mutex-protected `VecDeque<TraceSample>` outside the audio callback. The engine retains up to 6.5 seconds or 4,096 samples. The GUI copies newer samples for the six-second signed peak slip and left/right grip plot. UI and HUD snapshots publish separately at intervals of at least 3.5 ms.

[`DeviceIo`](../crates/app/src/runtime/device_io.rs) starts two workers and joins them at shutdown.

| Owner | Work and timing |
|---|---|
| Controller worker | Polls at roughly 2 ms intervals, drains IMU input, services the USB keepalive and runs a control tick about every 14 ms. Owns discovery, reconnect and clean disconnect. |
| Audio lifecycle worker | Owns `AudioEngine`, device enumeration, loopback checks, stream startup and reconnect. Checks health every 500 ms. Retries about 1 s after a detected fault, then at 3 s intervals. |
| Audio render callback | Reads the latest telemetry and `HapticConfig`, merges peaks, renders into preallocated buffers and publishes atomic meters. Keep allocation, locks, logging, discovery and filesystem work out of synthesis. |

Audio requests coalesce so a slow device operation cannot accumulate a queue of obsolete settings. A new stream hands its telemetry and config producers back to the engine through a one-slot channel. The engine then feeds the callback directly.

## Recording and replay

[`Recorder`](../crates/app/src/runtime/recording.rs) manages capture state and errors. `ActiveRecording` in [runtime.rs](../crates/app/src/runtime.rs) owns the buffered file writers. Recording writes, flushes and directory scans run on the engine thread. Keep that distinction in mind when investigating stalls on slow storage.

- **Capture.** Reserve a unique basename for the raw `.simrec` and `.imu.csv`. Create `.ffb.csv` on the first bridge sample. Automatic recordings split when the stage or car changes and close after five seconds of UDP inactivity. Manual sessions stay open until stopped, shutdown or an error. A write or flush failure stops capture and suspends auto-recording until a retry.
- **Storage.** [`AppConfig::recordings_dir`](../crates/app/src/config.rs) resolves an absolute override or the OS local data directory. Changing it refreshes the replay list and leaves open writers in their original folder. [Folder controls and migration](getting_started.md#recording-storage) cover the user-facing behavior.
- **Loading.** The [replay worker](../crates/app/src/runtime/replay.rs) runs the synchronous `SimRecPlayer` load off the engine thread. It keeps one pending selection. Request IDs prevent stale results from replacing newer ones. The previous player can continue during a read or after failure. The worker also frees retired players. Shutdown does not wait on a stalled file read.
- **Playback.** A successful selection starts at the beginning with the current surface override and loop setting. Play and pause commands during loading carry over. Seeking primes the parser with up to 40 preceding frames. Only the optional FFB sidecar feeds playback. See [recording formats and clocks](rbr_telemetry_and_recordings.md#1-recording-storage--file-formats).

## Audio and tactile synthesis

[`AudioEngine`](../crates/platform-io/src/audio.rs) streams 48 kHz audio to a physical USB or compatible DSX virtual endpoint. The audio path is independent of the HID or DSX control transport.

- **Linux.** PipeWire's `buffer.requested()` gives the requested frame count. Limit writes to one quantum, bounded by available space and scratch capacity. At 48 kHz, 256 frames take 5.33 ms. Filling a 2,048-frame backing buffer instead would queue 42.7 ms. Keep the `v0_3_49` API feature enabled.
- **Windows.** Prefer WASAPI Exclusive. The measured Edge configuration uses quadraphonic I16 at 144 frames (3 ms), MMCSS `Pro Audio` and a 4 ms silent low-FIFO bounce. Keep COM MTA initialization, audio objects and cleanup on the WASAPI worker. If Exclusive is unavailable, use the 48 kHz `cpal` Shared fallback. The [HIL report](dualsense_hil_report.md) explains the measured latency difference.

### Three layers per grip

[`DualSenseHapticSynth::process`](../crates/haptics-dsp/src/synth.rs) writes interleaved frames. Channels 0 and 1 stay silent. Channel 2 drives the left voice coil motor (FL + RL) and channel 3 drives the right (FR + RR). Front and rear cues share a grip and differ in pitch and envelope.

| Layer | Inputs and behavior with [default settings](../crates/haptics-dsp/src/config.rs) |
|---|---|
| Slip | Wheel speed maps to 92–130 Hz front and 50–70 Hz rear, with 3.5 Hz added on the right. Front lockup and lateral scrub modulate amplitude. The rear mixes in a half-frequency tone. Gains of 1.0 front and 0.60 rear compensate for the Edge's mechanical resonance. |
| Impacts | Touchdowns and heavy compressions sweep from 72 toward 48 Hz. A 120 Hz knock marks sharp hits. Directional chassis crashes use a shared 64 → 44 Hz oscillator with independent left and right envelopes. Impacts can still fire at zero speed. |
| Surface | Per-wheel material, roughness and ground speed drive filtered noise and individual grains. The base level per wheel is capped at 0.18. Texture starts above 3 km/h. |

Slip above the default 8% threshold can reduce surface texture by up to 75%. Strong impacts briefly reduce slip by up to 80% and surface texture by up to 92% on the affected side. Airborne wheels fade out slip and surface with a 15 ms time constant. Impacts remain available for touchdown.

The normal mixer applies `tanh(grip_sum * master_gain) * 0.95` per grip. Lab tones and the [40–180 Hz calibration sweep](../crates/haptics-dsp/src/sweep.rs) bypass the normal mixer. The UI's resonance sweep uses a fixed 0.85 amplitude. The [headless characterization suite](diagnostics.md) is a separate set of experiments.

## Controller output

[`ControllerRuntime`](../crates/platform-io/src/controller.rs) selects the control transport. **Auto** probes DSX v3 first, then Legacy UDP, then Native Direct. A later successful discovery can hand native control to DSX. Endpoint availability and controller readiness are separate. DSX can respond before any controller is attached.

| Transport | Triggers and lights | Grip output |
|---|---|---|
| Native USB | HID report `0x02`, normal `valid_flag0 = 0xFC` | Direct PCM. A working HID connection alone does not establish an audio route. |
| Native Bluetooth | HID report `0x31` with CRC32 | `compute_bt_rumble` uses telemetry directly. Rear slip and impacts dominate the heavy motor. Front slip, understeer and gravel feed the light motor. |
| DSX v3 or Legacy UDP | JSON instructions for triggers, RGB and player LEDs | Direct PCM when available. With fallback enabled and no four-channel stream, StagePulse requests Type 10 presets if supported by DSX. |

**USB keepalive.** Proton's `winedevice.exe` can mute audio by sending zero legacy rumble. Keep calling `pump_usb_audio_keepalive()` from the controller loop. When active native USB audio needs a refresh, send a report with both valid flags zero at the 8 ms interval. This restores audio without altering triggers or LEDs.

**DSX ownership.** Native LED writes yield to DSX by default. Active emulation can still compete with native trigger output. In DSX mode, `DsxSyncState` tracks controller readiness and resends LED state on attachment. An optional read-only HID tap supplies IMU data when the physical or virtual device is visible. See [tested DSX modes](getting_started.md#5-bluetooth-and-dsx) before diagnosing a missing effect.

### Adaptive triggers

[`compute_triggers`](../crates/platform-io/src/trigger_policy.rs) evaluates both triggers from the same snapshot. Inactive or paused telemetry releases them. Trigger slip has its own threshold (10% by default), independent of grip synthesis. Mode changes can fire immediately. Pace vibration parameter changes at least 24 ms apart to avoid resetting actuator phase.

| Profile | L2 | R2 |
|---|---|---|
| Motorsport Purist (default) | Light slope or optional soft bite point. Front lockup becomes quick chatter, then a slower pulse above the threshold plus 20 percentage points. | Wheelspin, then rear lockup if there is no spin cue. |
| Dynamic Load-Aware | Front compression sets resistance. Unloaded fronts release it. Front lockup vibrates. | Rear compression sets resistance. Spin or rear lockup vibrates. |
| Front-Corner 2×2 Spatial | Left-front slip or weighted understeer scrub. | Right-front slip or weighted understeer scrub. |
| Featherweight Pure Cue | Front lockup with no baseline resistance. | Spin or rear lockup with no baseline resistance. |

The optional limiter cue can pulse an otherwise idle R2 at 96% normalized RPM or higher with more than half throttle. The LED policy separately drives the lightbar and progressive player LED bar.

## HUD hosts and application lifetime

[`HudOverlayController`](../crates/telemetry-ui/src/hud.rs) applies visibility and blink settings independently of UDP activity. The overlay starts disabled. When enabled with auto-hide, it waits for the game, debounces disappearance for 400 ms and can blink three times on activation. [Game detection](../crates/app/src/rbr_window.rs) distinguishes RBR from the RSF launcher, browser titles and tools. Windows enumerates visible windows. The Linux fallback checks the executable in the process command line.

Both hosts render the [same three layouts](getting_started.md#read-and-position-the-hud). The chassis and expanded layouts can include suspension rails and an actuator strip showing L2, both grip meters and R2. The horizontal strip shows slip and a surface badge. The HUD reports calculated trigger intensities and synthesized grip peaks. Physical vibration is measured separately via IMU.

### Wayland

[overlay_wayland.rs](../crates/app/src/overlay_wayland.rs) probes for layer-shell and runs the native HUD on a dedicated thread with `smithay-client-toolkit` and `egui-wgpu`. The overlay layer takes no keyboard focus and has an empty input region. Main-window and overlay GPU initialization are coordinated to avoid simultaneous setup.

An explicit connected monitor takes priority. Otherwise the worker checks RBR toplevel outputs, compositor IPC where available, then a primary display heuristic based on orientation, location and refresh rate. Visibility uses toplevel and IPC information when available and falls back to the process probe. Hiding drops the active surface. A compositor close, changed target or move to another display causes surface recreation. Without layer-shell, StagePulse uses the viewport host.

### Windows and X11 viewports

[overlay_viewport.rs](../crates/app/src/overlay_viewport.rs) uses `show_viewport_deferred` with a separate HUD snapshot, a 60 Hz frame pacer and a transparent, always-on-top window. Unlocking click-through allows dragging. The layout and scale determine the size. [`StagePulseApp::clear_color`](../crates/app/src/main.rs) returns `[0.0, 0.0, 0.0, 0.0]` while the root panels paint opaque backgrounds.

On Windows, the renderer prefers DX12. Keep these protections together when changing repaint behavior.

1. Deferred rendering separates the HUD swapchain from the main window. Immediate viewports previously coupled presentation on high-refresh monitors and caused GPU driver timeouts.
2. `DeferredHudYieldTracker` gives HUD paint events time to run. For an otherwise zero delay the ordinary yield is 2 ms. Near a HUD deadline it accounts for estimated VSync time plus 4 ms. If the HUD is already overdue, it allows at least 28 ms. An unfocused visible root window sharing the display work with the HUD is capped at 60 Hz.
3. The UI and logic paths both reach `nudge_if_overdue`. After 30 ms without a HUD paint it requests a viewport repaint. On Windows it also calls [`request_redraw_by_title("StagePulse HUD")`](../crates/app/src/win32_window.rs) at most once per 100 ms. This Win32 `RedrawWindow` call with `RDW_INTERNALPAINT` recovers from `eframe` logic-only passes where a latched zero repaint delay can suppress another egui request.

### Startup and shutdown

[main.rs](../crates/app/src/main.rs) dispatches [headless commands](diagnostics.md) before attempting [single-instance activation](../crates/app/src/single_instance.rs). The GUI keeps the runtime in `HostState` so hiding to the [tray](../crates/app/src/tray.rs) can leave telemetry and haptics running. Normal shutdown saves the configuration, stops tray and overlay services, signals the engine and joins it. The engine flushes recordings and the controller worker releases its outputs.

## DSX.Mod.v1 wire protocol

[dsx-bridge](../crates/dsx-bridge/src/lib.rs) implements the local transports. See [NOTICE](../NOTICE) for protocol attribution to DSX by Paliverse.

| Transport | Endpoint and framing |
|---|---|
| Windows mod system | Named pipe `\\.\pipe\DSX.Mod.v1`. Tested with DSX 3.2 Beta and Mod system enabled. |
| Linux mod system | Unix socket `$XDG_RUNTIME_DIR/dsx-linux/DSX.Mod.v1.sock`. The client checks the peer UID with `SO_PEERCRED`. The separate `/run/dsx-proxy/active` marker indicates a proxy. |
| Legacy UDP | One JSON datagram per request. The default is `127.0.0.1:6969`. A nondefault configured port takes priority, followed by a valid port from `%LOCALAPPDATA%\DSX\DSX_UDP_PortNumber.txt`, then 6969. |

The pipe and socket use sequential requests and replies. Each frame starts with a little-endian `u32` byte count followed by UTF-8 JSON. The client rejects empty payloads and lengths over 65,507 bytes. For example, the status request payload is

```json
{"ModId":"stagepulse.app","Instructions":[{"Type":0,"Parameters":[]}]}
```

The [wire models](../crates/dsx-bridge/src/models.rs) accept strings or integers for `DeviceType` and `ConnectionType`. Check `Devices`, connection status, battery and `Diagnostics` independently. Diagnostic codes include `DisabledByUser`, `NotActivated`, `RateLimited` and `NoController`.

| Type | Parameters used by StagePulse |
|---|---|
| 0 · Status | Empty array |
| 1 · Trigger | Controller index, side (1 left, 2 right), mode and mode parameters below |
| 2 · RGB | Controller index, red, green, blue, brightness (each color and brightness 0–255) |
| 6 · Player LEDs | Controller index, mode (0–4 for one to five lights, 5 for off) |
| 7 · Reset | Controller index. Clean disconnect requests restoration of the DSX user settings. |
| 9 · Rumble | Controller index, large and small motor levels (0–255), duration (1–5,000 ms). Both levels zero omit duration. Used in the verification suite. |
| 10 · Haptics | Stop with `[index, 0]`. Presets use `[index, 1, waveform, Hz, intensity, duration_ms]`, with waveform 0–5, 20–500 Hz, intensity 0–255 and duration 1–5,000 ms. |

| Trigger mode | Parameters after mode |
|---|---|
| 20 · Off | None |
| 21 · Feedback | Start 1–9, strength 1–8 |
| 22 · Weapon | Start 2–7, end 3–8 above start, strength 1–8 |
| 23 · Vibration | Start 1–9, amplitude 1–8, frequency 1–40 Hz |
| 24 · Slope feedback | Start 1–8, end 2–9 above start, two strengths 1–8 |
| 25 · Multiple-position feedback | Ten zone strengths 0–8 |
| 26 · Multiple-position vibration | Ten zone amplitudes 0–8 followed by frequency 1–40 Hz |

Both clients wait at least 22 ms between eligible rumble or haptics updates to stay within the 50 Hz limit. The [preset mapper](../crates/haptics-dsp/src/fallback.rs) prioritizes crashes, suspension impacts, dominant slip and finally gravel or dirt texture. The normal fallback uses Type 10. Support for these instructions depends on the DSX version and mode.
