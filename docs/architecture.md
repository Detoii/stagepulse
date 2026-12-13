# StagePulse Architecture

StagePulse processes one telemetry source at a time — live RBR UDP, session replay, or the synthetic test bench — and normalizes it into a shared `TelemetrySnapshot`. Audio synthesis, controller output, and UI/HUD rendering each consume that state at their own cadence, so a slow display frame or device reconnect never stalls game telemetry sampling.

For setup and troubleshooting, see the [Setup Guide](getting_started.md). For hardware measurements and tested platform coverage, see the [DualSense Edge HIL Report](dualsense_hil_report.md) and the [Tested Compatibility Matrix](compatibility_matrix.md).

## Workspace map

| Crate | Starting points | Responsibility |
| --- | --- | --- |
| `stagepulse` | [main.rs](../crates/app/src/main.rs), [runtime.rs](../crates/app/src/runtime.rs) | GUI and CLI startup, config persistence, system tray, single-instance guard, engine loop, and worker lifetimes |
| `sim-telemetry` | [snapshot.rs](../crates/sim-telemetry/src/snapshot.rs), [games](../crates/sim-telemetry/src/games), [bench.rs](../crates/sim-telemetry/src/bench.rs), [recorder.rs](../crates/sim-telemetry/src/recorder.rs) | RBR NGP UDP parsing, FFB/wheel-speed bridge, derived dynamics, synthetic bench source, and `.simrec` replay |
| `haptics-dsp` | [synth.rs](../crates/haptics-dsp/src/synth.rs), [fallback.rs](../crates/haptics-dsp/src/fallback.rs), [sweep.rs](../crates/haptics-dsp/src/sweep.rs) | 4-channel procedural PCM synthesis, Bluetooth and DSX fallback mappers, and resonance calibration sweep |
| `platform-io` | [audio.rs](../crates/platform-io/src/audio.rs), [controller.rs](../crates/platform-io/src/controller.rs), [trigger_policy.rs](../crates/platform-io/src/trigger_policy.rs) | PipeWire/WASAPI audio streams, HID transport, DSX routing, and adaptive trigger / LED policies |
| `dualsense-proto` | [input.rs](../crates/dualsense-proto/src/input.rs), [output.rs](../crates/dualsense-proto/src/output.rs), [triggers.rs](../crates/dualsense-proto/src/triggers.rs) | USB (`0x01`/`0x02`) and Bluetooth (`0x31` + CRC32) report codecs and firmware trigger-effect encoding |
| `dsx-bridge` | [models.rs](../crates/dsx-bridge/src/models.rs), [pipe_client.rs](../crates/dsx-bridge/src/pipe_client.rs), [udp_client.rs](../crates/dsx-bridge/src/udp_client.rs) | `DSX.Mod.v1` instruction schemas, status/diagnostics parsing, and named-pipe / Unix-socket / UDP transports |
| `telemetry-ui` | [main_panel.rs](../crates/telemetry-ui/src/main_panel.rs), [hud.rs](../crates/telemetry-ui/src/hud.rs) | Shared `egui` panels, live charts, HUD rendering, and UI actions (native window hosting lives in `stagepulse`) |

The companion [32-bit RBR plugin](../plugins/rbr-stagepulse/stagepulse_rbr_plugin.c) is a standalone pure-C Windows DLL bundled by the [Linux](../packaging/linux) and [Windows](../packaging/windows) packaging scripts.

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

1. [`StagePulseRuntime::spawn`](../crates/app/src/runtime.rs) starts the engine thread with a snapshot of [`AppConfig`](../crates/app/src/config.rs) and defaults to the live RBR source. The UI pushes one-shot actions and setting changes over a bounded 128-command channel.
2. In live mode, [`RbrNgpReceiver`](../crates/sim-telemetry/src/games/rbr_ngp.rs) blocks for up to `4 ms` waiting for a datagram and then drains any queued batch. Raw bytes forward to configured relay targets before parsing, while only valid parsed packets enter the recording batch. The normal NGP stream runs at `~720 Hz` with 664-byte packets; repeated `total_steps` values indicate a paused game, and `> 150 ms` without a valid packet marks telemetry inactive.
3. [`RbrFfbBridge`](../crates/sim-telemetry/src/games/rbr_mem.rs) provides an optional physics bridge sample per poll, preferring plugin datagrams received within `120 ms` and falling back to Linux `process_vm_readv` when available. Without either, the NGP parser estimates wheel speed and lateral dynamics from UDP tire segments and chassis kinematics (see [FFB and lateral dynamics](rbr_ffb_and_lateral_dynamics.md)).
4. In replay mode, `SimRecPlayer` feeds recorded datagrams back through `NgpTelemetryState`; in bench mode, `SyntheticBenchSource` generates snapshots directly. The engine sleeps `4 ms` between ticks in both modes (and whenever no UDP socket is bound). Even if a UDP receiver remains open, polling and relay forwarding run only while the live RBR source is selected.
5. Every source emits a normalized `TelemetrySnapshot`. Per-wheel arrays follow **`[FL, FR, RL, RR]`**: positive slip is wheelspin, negative slip is brake lockup, wheel delta is `(wheel_speed − ground_speed)` in `km/h`, and normalized suspension compression rises toward `1.0` at the bump stop (the NGP parser assigns `0.02` when airborne). Chassis crash intensities use **`[left, right]`** order.

**Port reconfiguration:** Updating relay targets on the same listen port reuses the existing socket. Switching listen ports binds the new socket before releasing the old one, so a failed bind leaves the previous receiver and relay targets untouched. On Windows, `RbrNgpReceiver::bind` sets `SO_EXCLUSIVEADDRUSE` before binding `0.0.0.0:<port>` so conflicting loopback listeners fail loudly instead of silently starving telemetry.

## Worker boundaries and timing

The engine publishes snapshots to consumers over separate lock-free triple buffers so slower consumers can drop intermediate frames cleanly. Three paths intentionally avoid simple overwrite-latest semantics:

- **Short impact transients:** 1–2 tick rut and curb spikes at `720 Hz` can occur entirely between audio callbacks. Both live batching and replay track per-batch wheel and chassis maxima, and the engine latches them via `AudioMetersAtomic::latch_impacts` and `latch_chassis_crash`. The audio callback drains and merges those latched peaks before synthesis — preserve both latching stages whenever modifying buffering.
- **IMU motion samples:** Each sample carries its acquisition timestamp alongside live grip meter levels. The controller worker pushes samples into a bounded 1,024-entry recording channel with `try_send`, dropping on overflow with a warning rather than stalling HID reads or USB keepalives.
- **Rolling trace history:** Outside the audio callback, the engine appends to a mutex-guarded `VecDeque<TraceSample>` capped at `6.5 s` (or 4,096 samples), which the UI copies incrementally for its 6-second slip/VCM plot. UI and HUD snapshots publish independently at intervals of at least `3.5 ms`.

[`DeviceIo`](../crates/app/src/runtime/device_io.rs) spawns two dedicated I/O workers and joins them cleanly on shutdown:

| Worker / callback | Responsibilities and cadence |
| --- | --- |
| **Controller worker** | Polls every `~2 ms`, drains onboard IMU reports, services the `<= 8 ms` USB audio keepalive, and runs a control tick every `~14 ms`. Owns HID/DSX discovery, auto-reconnect, and clean disconnect. |
| **Audio lifecycle worker** | Owns `AudioEngine`, sink enumeration, DSX loopback checks, stream startup, and reconnect. Polls stream health every `500 ms`, retrying `~1 s` after a fault and every `3 s` thereafter. |
| **Audio render callback** | Reads the latest `TelemetrySnapshot` and `HapticConfig`, merges latched impact peaks, synthesizes into preallocated scratch buffers, and publishes atomic meters. Must stay free of heap allocation, locks, logging, discovery, and filesystem I/O. |

Pending audio reconfigurations coalesce so slow device operations never build a stale queue. Each newly opened stream hands its triple-buffer producers back to the engine through a single-slot channel, allowing the engine to feed the callback directly.

## Recording and replay

[`Recorder`](../crates/app/src/runtime/recording.rs) manages capture state and error recovery, while `ActiveRecording` in [runtime.rs](../crates/app/src/runtime.rs) holds the buffered file writers. Recording writes, flushes, and directory scans execute on the engine thread — keep that in mind if diagnosing stalls on slow or sleeping disks.

- **Capture:** Reserves a unique basename for `.simrec` and `.imu.csv` (creating files exclusively without truncation) and opens `.ffb.csv` lazily on the first bridge sample. Auto-recordings split on stage or car changes and close after 5 seconds of UDP inactivity; manual sessions remain open until stopped, shut down, or aborted by an I/O error. Any write or flush failure halts capture and pauses auto-recording until the user retries.
- **Storage:** [`AppConfig::recordings_dir`](../crates/app/src/config.rs) resolves an absolute path override or falls back to the OS user data directory. Changing the folder refreshes replay discovery immediately while allowing an in-progress capture to finish in its original directory (see [recording storage](getting_started.md#recording-storage)).
- **Loading:** The [replay worker](../crates/app/src/runtime/replay.rs) loads `SimRecPlayer` off the engine thread, coalescing to a single pending selection and tagging requests with IDs so stale loads never overwrite newer ones. The previous player keeps running during loads or after errors, and retired players are dropped off-thread; shutdown does not block on a stalled disk read.
- **Playback:** Newly loaded sessions start from `t = 0` using the current surface override and loop toggle, carrying over any play/pause requests made during loading. Seeking primes the parser with up to 40 preceding frames. Only the optional `.ffb.csv` sidecar feeds replay (see [recording formats and alignment](rbr_telemetry_and_recordings.md#1-recording-storage--file-formats)).

## Audio and tactile synthesis

[`AudioEngine`](../crates/platform-io/src/audio.rs) streams `48 kHz` 4-channel PCM to a physical DualSense USB endpoint or compatible DSX virtual sink, independently of whichever HID or DSX transport drives triggers and LEDs:

- **Linux (PipeWire):** Uses `buffer.requested()` (`pipewire` feature `v0_3_49`) to write exactly one quantum per callback (`5.33 ms` at 256 frames / `2.67 ms` at 128 frames), bounded by available space and scratch capacity, rather than overfilling the full backing buffer (`42.7 ms` at 2,048 frames). On Sony DualSense sinks, startup runs a `140 ms` silent primer followed by `SPA_NODE_COMMAND_Suspend` and a `4 ms` pause to drain the controller's internal USB-to-I2S FIFO.
- **Windows (WASAPI):** Prefers `AUDCLNT_SHAREMODE_EXCLUSIVE` (`I16` Quadraphonic, `144` frames / `3.0 ms`, MMCSS `Pro Audio`) with the same `4 ms` silent low-FIFO bounce (`~33 ms` measured latency). COM MTA initialization, audio interfaces, and teardown live strictly on the WASAPI worker thread. If Exclusive mode is disabled or busy, `AudioEngine` falls back automatically to `cpal` `48 kHz` Shared mode (`~86 ms`). See the [HIL report](dualsense_hil_report.md) for measured latency comparisons.

### Three layers per grip

[`DualSenseHapticSynth::process`](../crates/haptics-dsp/src/synth.rs) outputs interleaved 4-channel frames: channels `0` and `1` stay silent, channel `2` drives the left VCM (`FL + RL`), and channel `3` drives the right VCM (`FR + RR`). Front and rear cues share each grip and separate perceptually by frequency band and envelope:

| Layer | Inputs and default behavior ([config.rs](../crates/haptics-dsp/src/config.rs)) |
| --- | --- |
| **Slip** | Wheel speed maps to `92–130 Hz` (front) and `50–70 Hz` (rear), shifted `+3.5 Hz` on the right grip to avoid phase beating. Front lockup and lateral understeer scrub modulate amplitude; rear slip blends in a half-frequency sub-harmonic. Default gains (`1.00` front, `0.60` rear) flatten the DualSense Edge's `60–65 Hz` resonance peak. |
| **Impacts** | Touchdowns and heavy hits sweep `72 → 48 Hz` across the VCM resonance peak (lighter bumps sweep `72 → 54 Hz` front / `68 → 50 Hz` rear), paired with a `120 Hz` knock for crisp curb edges. Directional chassis crashes share a `64 → 44 Hz` oscillator with independent left/right envelopes. Impacts fire even at zero ground speed. |
| **Surface** | Per-wheel material, roughness, and ground speed drive filtered noise and discrete gravel/rut grains above `3 km/h`, with base level capped at `0.18` per wheel. |

**Dynamic sidechain ducking and airborne gating:** Slip above the default `8%` threshold ducks surface texture by up to `75%`. Strong impacts briefly duck slip by up to `80%` and surface texture by up to `92%` on the impacted side so landings and ruts cut cleanly through mid-slide. Airborne wheels fade slip and surface texture out with a `15 ms` time constant while keeping impact channels armed for touchdown.

The main output mixer soft-clips each grip via `tanh(grip_sum * master_gain) * 0.95`. Lab test tones and the [40–180 Hz resonance sweep](../crates/haptics-dsp/src/sweep.rs) bypass the normal mixer (the GUI sweep runs at a fixed `0.85` amplitude; the [headless characterization suite](diagnostics.md) uses its own calibrated test signals).

## Controller output

[`ControllerRuntime`](../crates/platform-io/src/controller.rs) manages transport selection and device lifecycle. In **Auto** mode, it probes **DSX v3**, then **DSX Legacy UDP**, and finally **Native Direct** — a later DSX connection can take over seamlessly from Native Direct. Endpoint availability and attached-controller readiness are tracked independently, since DSX can answer status queries before a controller connects.

| Transport | Triggers and LEDs | Grip haptics |
| --- | --- | --- |
| **Native USB** | HID report `0x02` (`valid_flag0 = 0xFC`) | Direct 4-ch PCM (HID connectivity and audio routing are independent) |
| **Native Bluetooth** | HID report `0x31` with CRC32 (`0xA2` seed) | `compute_bt_rumble` maps telemetry directly: rear slip and impacts drive the heavy motor; front slip, understeer, and gravel drive the light motor |
| **DSX v3 / Legacy UDP** | JSON instructions for triggers, RGB lightbar, and player LEDs | Direct 4-ch PCM when available; if unavailable and fallback is enabled, sends `Type=10` presets where supported by DSX |

**Proton/Wine USB keepalive:** Proton-GE's `winedevice.exe` shares `/dev/hidraw` and periodically sends legacy DS4 rumble `(0, 0)`, which mutes USB audio haptics in DualSense firmware. `pump_usb_audio_keepalive()` runs from the controller loop every `<= 8 ms`, sending a zero-flag USB `0x02` report (`valid_flag0 = 0x00, valid_flag1 = 0x00`) that locks USB audio haptics open without touching adaptive triggers or LEDs.

**DSX ownership:** Native LED updates yield to DSX by default whenever DSX is detected, though active DSX emulation still contends with Native trigger writes. In DSX mode, `DsxSyncState` watches controller readiness and resends LED state upon attachment. An optional read-only HID `ImuTap` streams IMU data whenever a physical or virtual DualSense HID node is visible. See [Bluetooth and DSX](getting_started.md#5-bluetooth-and-dsx) for supported modes.

### Adaptive triggers

[`compute_triggers`](../crates/platform-io/src/trigger_policy.rs) evaluates L2 and R2 together from each snapshot and releases both immediately when telemetry is idle or paused. Trigger slip uses its own threshold (`10%` default), separate from grip synthesis. Mode transitions fire immediately, while vibration-to-vibration parameter updates are paced at least `24 ms` apart so DualSense firmware does not reset the actuator phase mid-cycle:

| Profile | L2 (brake) | R2 (throttle) |
| --- | --- | --- |
| **Motorsport Purist** *(default)* | Light resistance slope (or optional soft bite point); front lockup adds crisp chatter that drops to a heavier pulse above `threshold + 20%`. | Rear wheelspin chatter, falling back to rear lockup when no spin cue is active. |
| **Dynamic Load-Aware** | Scales resistance with front suspension compression (releases when unloaded); vibrates on front lockup. | Scales resistance with rear suspension compression; vibrates on wheelspin or rear lockup. |
| **Front-Corner 2×2 Spatial** | Left-front slip or weighted understeer scrub. | Right-front slip or weighted understeer scrub. |
| **Featherweight Pure Cue** | Front lockup vibration with zero baseline resistance. | Wheelspin or rear lockup vibration with zero baseline resistance. |

An optional rev-limiter micro-pulse engages on an otherwise idle R2 trigger at `>= 96%` normalized RPM with `> 50%` throttle. A separate LED policy drives the RGB shift lightbar and progressive 5-LED touchpad RPM bar.

## HUD hosts and application lifetime

[`HudOverlayController`](../crates/telemetry-ui/src/hud.rs) manages HUD visibility and blink cues independently of UDP telemetry. The overlay starts disabled; when enabled with auto-hide, it waits for an active RBR game window, debounces disappearance for `400 ms`, and blinks three times on activation. [Game window detection](../crates/app/src/rbr_window.rs) filters out the RSF Launcher, browsers, and helper utilities (enumerating visible windows on Windows and inspecting executable command lines on Linux).

Both overlay hosts render the [same three layouts](getting_started.md#read-and-position-the-hud). The chassis and expanded layouts include suspension compression rails and an actuator bar (L2, left/right grip meters, R2), while the horizontal strip packs wheel slip and a surface badge into one row. The HUD displays computed trigger intensities and synthesized grip peaks rather than physical IMU output.

### Wayland

[overlay_wayland.rs](../crates/app/src/overlay_wayland.rs) probes for `zwlr_layer_shell_v1` and runs the native HUD on a dedicated thread using `smithay-client-toolkit` and `egui-wgpu`, with no keyboard focus and an empty click-through input region. GPU initialization is serialized between the main window and the overlay to prevent WSI deadlocks.

Target display resolution prioritizes an explicitly chosen connected monitor, then RBR's active toplevel output (`zwlr_foreign_toplevel_manager_v1`) or compositor IPC, and finally a primary-display heuristic (orientation, position, and refresh rate). Hiding drops the surface, and monitor changes or compositor closes trigger clean recreation. When layer-shell is unavailable (such as on GNOME), StagePulse falls back to the secondary viewport host.

### Windows and X11 viewports

[overlay_viewport.rs](../crates/app/src/overlay_viewport.rs) hosts the HUD via `show_viewport_deferred` with its own snapshot, a `60 Hz` frame pacer, and a transparent always-on-top window (unlocking click-through enables dragging). [`StagePulseApp::clear_color`](../crates/app/src/main.rs) returns `[0.0, 0.0, 0.0, 0.0]` while the main window paints opaque panels.

On Windows, the renderer prefers DX12. Three safeguards work together to keep the deferred HUD smooth and crash-free — preserve all three if modifying repaint logic:

1. **Deferred viewport isolation:** Keeps the HUD swapchain decoupled from the main window, avoiding dual-swapchain GPU driver timeouts observed with immediate viewports on high-refresh displays.
2. **Repaint yielding (`DeferredHudYieldTracker`):** Inserts a `2 ms` baseline yield whenever `delay.is_zero()` while the HUD is visible (extending to estimated VSync + `4 ms` near a HUD deadline and `>= 28 ms` if overdue), and caps an unfocused visible root window at `60 Hz` when sharing GPU time with the HUD.
3. **Overdue paint watchdog (`nudge_if_overdue`):** Called from both `ui()` and `logic()`. After `>= 30 ms` without a HUD paint, it calls `request_repaint_of(hud_viewport_id())` and — on Windows, rate-limited to `100 ms` — triggers [`request_redraw_by_title("StagePulse HUD")`](../crates/app/src/win32_window.rs) (`RedrawWindow` with `RDW_INTERNALPAINT`) to unstick `eframe` from `PassMode::LogicOnly`, where a latched zero `repaint_delay` would otherwise ignore `request_repaint_of`.

### Startup and shutdown

[main.rs](../crates/app/src/main.rs) handles [headless CLI commands](diagnostics.md) before running the [single-instance guard](../crates/app/src/single_instance.rs). The GUI keeps the runtime inside `HostState` so closing the window hides to the [system tray](../crates/app/src/tray.rs) while telemetry and haptics continue uninterrupted. Choosing **Quit StagePulse** saves config, stops the tray and overlay hosts, signals and joins the engine thread, flushes open recordings, stops audio, and calls `disconnect_cleanly()` to reset triggers, motors, and LEDs.

## DSX.Mod.v1 wire protocol

[`dsx-bridge`](../crates/dsx-bridge/src/lib.rs) implements StagePulse's local DSX transports (see [NOTICE](../NOTICE) for DSX protocol attribution to Paliverse):

| Transport | Endpoint and framing |
| --- | --- |
| **Windows Mod system** | Named pipe `\\.\pipe\DSX.Mod.v1` (verified with DSX 3.2 Beta + **Mod system** enabled). |
| **Linux Mod system** | Unix domain socket `$XDG_RUNTIME_DIR/dsx-linux/DSX.Mod.v1.sock` with `SO_PEERCRED` peer-UID verification (`/run/dsx-proxy/active` indicates proxy mode). |
| **Legacy UDP** | One JSON datagram per request, defaulting to `127.0.0.1:6969`. Resolution order: explicit non-default port → `%LOCALAPPDATA%\DSX\DSX_UDP_PortNumber.txt` → `6969`. |

Pipe and socket connections exchange sequential request/response frames prefixed by a little-endian `u32` byte length and UTF-8 JSON payload (empty payloads and lengths `> 65,507` bytes are rejected):

```json
{"ModId":"stagepulse.app","Instructions":[{"Type":0,"Parameters":[]}]}
```

The [wire models](../crates/dsx-bridge/src/models.rs) accept either string names or integers for `DeviceType` and `ConnectionType`. Always evaluate `Devices`, connection state, battery, and `Diagnostics` (`DisabledByUser`, `NotActivated`, `RateLimited`, `NoController`) independently.

| Instruction type | Parameters sent by StagePulse |
| --- | --- |
| `0` · Status | `[]` (empty array) |
| `1` · Trigger | `[index, side (1=left, 2=right), mode, ...mode_params]` |
| `2` · RGB | `[index, r, g, b, brightness]` (each `0–255`) |
| `6` · Player LEDs | `[index, mode]` (`0–4` for 1–5 LEDs, `5` for off) |
| `7` · Reset | `[index]` — restores DSX user settings immediately on clean disconnect |
| `9` · Rumble | `[index, large, small, duration_ms]` (`0–255`, `1–5,000 ms`; omits duration when both levels are `0`). Used by `--hil-dsx-verify`. |
| `10` · Haptics | Stop: `[index, 0]`. Preset: `[index, 1, waveform (0–5), hz (20–500), intensity (0–255), duration_ms (1–5,000)]`. |

| Trigger mode | Parameters following `mode` |
| --- | --- |
| `20` · Off | None |
| `21` · Feedback | `start (1–9)`, `strength (1–8)` |
| `22` · Weapon | `start (2–7)`, `end (3–8, > start)`, `strength (1–8)` |
| `23` · Vibration | `start (1–9)`, `amplitude (1–8)`, `frequency (1–40 Hz)` |
| `24` · Slope feedback | `start (1–8)`, `end (2–9, > start)`, `start_strength (1–8)`, `end_strength (1–8)` |
| `25` · Multiple-position feedback | 10 zone strengths (`0–8`) |
| `26` · Multiple-position vibration | 10 zone amplitudes (`0–8`), followed by `frequency (1–40 Hz)` |

Both transports pace rumble and haptic preset updates by at least `22 ms` to stay within DSX's `50 Hz` rate limit. When 4-channel PCM is unavailable, the [preset mapper](../crates/haptics-dsp/src/fallback.rs) prioritizes crashes, suspension impacts, dominant slip, and gravel/dirt texture over `Type=10` presets (actual support varies by DSX build and mode).
