# Architecture & Design Blueprint: StagePulse — Cross-Platform Sim DualSense Haptics & HUD (`egui` / Rust)

StagePulse uses a split control/audio architecture covering:
1. **Dual Output Architecture** — **Native Direct** (Windows & Linux, zero external dependencies) **and** **DSX Compatible** (Steam DSX v3 `DSX.Mod.v1` + Legacy v2 UDP, preserving DSX virtual Xbox 360 emulation, DSX Bluetooth audio/haptics, and **DSX Mods** page compatibility).
2. **Cross-Platform In-Game HUD Overlay** — Pure `egui` HUD widgets rendered natively via **`wlr-layer-shell`** on Linux Wayland (floating cleanly over XWayland/Proton RBR) and transparent click-through **`eframe` viewports** on Windows and X11.
3. **Bluetooth Handling** — Full wireless HD haptics + 3.5 mm audio via DSX v3 when in DSX mode, and automatic **Native Bluetooth Fallback** (native adaptive triggers + LEDs via Report `0x31` + DSP-mapped legacy rumble) when running Native mode wirelessly.

---

## 1. High-Level System Architecture & Threading Model

A real-time haptic synthesizer cannot be coupled to an immediate-mode GUI loop. UI frames run at 30–60 FPS (or pause when minimized), whereas the 4-channel audio callback has a hard **2.6–5.3 ms** deadline (128–256 frames at 48 kHz).

The architecture isolates the app into **4 execution domains** plus a dedicated **audio lifecycle worker**, a **pluggable Output Backend layer**, and a **dual-hosted Overlay**. Telemetry exchanges device state through non-blocking triple buffers and bounded channels; HID/DSX exchanges, device discovery, and audio start/stop/reconnect never run on the telemetry thread.

```mermaid
flowchart LR
    subgraph Telemetry["1. Telemetry Domain (Dedicated Thread)"]
        RBR["RBR NGP UDP :6776 (664 B) + SPFB :6777"]
        BENCH["Synthetic Bench / .simrec Replay"]
        RELAY["Optional UDP Relay Forwarder"]
        RBR -->|"Raw bytes"| RELAY
        RBR --> PARSE["Parser + Derived Slip / Damper / Lateral / RPM"]
        BENCH --> PARSE
    end

    subgraph DSP["2. Real-Time Haptics DSP (OS Audio Thread)"]
        SYNTH["Procedural 4-Ch PCM Synth (48 kHz f32)"]
        AUDIO["Audio Sink: Physical DualSense USB OR DSX Virtual Audio"]
        SYNTH --> AUDIO
    end

    subgraph Control["3. Controller Output Domain (60-125 Hz Thread)"]
        NATIVE["Native HID Backend (USB 0x02 / BT 0x31 + Fallback Rumble)"]
        DSX3["DSX v3 Backend (DSX.Mod.v1 Named Pipe)"]
        DSX2["DSX Legacy Backend (UDP :6969)"]
    end

    subgraph UI["4. UI & Overlay Domain (Shared Pure egui)"]
        MAIN["Main Tuning & Calibration App (eframe)"]
        HUD["In-Game Transparent HUD (Wayland Layer-Shell / Win & X11 Viewport)"]
    end

    PARSE -->|"triple_buffer (TelemetrySnapshot)"| SYNTH
    PARSE -->|"triple_buffer (TelemetrySnapshot)"| Control
    PARSE -->|"rtrb RingBuffer"| MAIN
    PARSE -->|"triple_buffer (HudSnapshot)"| HUD
    MAIN -->|"triple_buffer (RuntimeConfig)"| SYNTH
    MAIN -->|"triple_buffer (RuntimeConfig)"| Control
    SYNTH -->|"AtomicU32 L/R peaks + Rumble envelope"| Control
    SYNTH -->|"AtomicU32 L/R peaks"| MAIN
    NATIVE -->|"DeviceStatus + IMU"| MAIN
    DSX3 -->|"DSX Status / Battery"| MAIN
```

### Strict Real-Time & Concurrency Rules
| Domain | Rate / Priority | Synchronization Contract |
| :--- | :--- | :--- |
| **Telemetry Thread** | Blocking / 720.5 Hz drained UDP `recv_from` + `SPFB :6777` poll, or 60–120 Hz synthetic/replay tick | Publishes `Copy` `TelemetrySnapshot` to `triple_buffer` slots. Auto-idles cleanly if `TotalSteps` freezes or no packet arrives for >150 ms. |
| **Audio DSP Thread** | OS real-time audio callback (`128–256` frames @ `48 kHz`) | **Strictly wait-free.** Zero heap allocations, zero mutexes, zero syscalls. Reads `TelemetrySnapshot` + `HapticConfig` from `triple_buffer`. Exports L/R grip peak meters **and** smoothed L/R rumble envelopes via `AtomicU32` (used both by UI meters and by Native BT rumble fallback!). |
| **Controller Output Thread** | 2 ms poll, 8 ms USB keepalive, ~14 ms control tick; vibration parameter updates paced `>= 24 ms` | Owns `ControllerRuntime` (`NativeHid`, `DsxV3Pipe`, or `DsxLegacyUdp`), discovery, reconnect, and exit reset. Consumes the latest telemetry/config snapshot without queuing stale output. Publishes status via `triple_buffer`; forwards timestamped IMU/meter samples via a bounded 1024-sample channel using `try_send`. |
| **Audio Lifecycle Worker** | 500 ms stream watchdog; 3 s hotplug retry (first retry ~1 s after a detected fault) | Owns `AudioEngine`, device enumeration, loopback probes, and blocking start/stop/low-FIFO reconnect. Publishes health/device snapshots. Hands new DSP producer endpoints to telemetry through a bounded latest-session channel, so telemetry continues publishing directly to the real-time callback at full rate after reconnect. Audio lifecycle waits cannot delay native controller keepalives. |
| **Replay Loader Worker** | On file selection | Reads the entire `.simrec` and optional `.ffb.csv` off the engine thread. Keeps one pending selection, superseding older pending requests; the engine polls results and installs only the latest selection. Previous playback continues during loading or after an error. Replaced and superseded replay buffers are freed on the worker. Shutdown closes its channels without waiting for a stalled file read. |
| **UI & Overlay Domain** | Adaptive repaint (`60 Hz` or native refresh rate active; optional full-FPS or throttled when unfocused) | Never calls HID/Audio/UDP directly. Edits `RuntimeConfig` and pushes snapshots via `triple_buffer`; sends one-shot actions (quick pulse, VCM sweep, device switch) via bounded `crossbeam_channel`. |

Device workers are created inside the engine startup path and joined on shutdown. Reconnect and refresh requests are coalesced into the newest audio request, rather than accumulated behind a stalled device call. IMU sidecar timestamps use worker acquisition time relative to the recording start, and pre-recording samples are discarded. Queue overflow drops IMU samples with a diagnostic instead of blocking telemetry or controller output. Impact/crash peak latches remain on the direct telemetry-to-audio path.

---

## 2. Dual Output Backend Design (`Native` vs. `DSX`)

Separating **Control Output** (triggers, LEDs, device status, legacy rumble) from **Haptic Audio Output** (4-ch 48 kHz procedural PCM) allows our procedural wheel-speed haptics engine to work across **every** setup—including DSX v3 with Xbox 360 emulation and Bluetooth!

```rust
pub enum BackendPreference {
    /// Auto-select DSX v3 if `DSX.Mod.v1` or DSX proxy is active; otherwise Native Direct HID.
    Auto,
    /// Direct hidapi + 4-ch procedural audio (Windows & Linux, zero external apps)
    NativeDirect,
    /// Official Steam DSX v3 Mod System (DSX.Mod.v1 Named Pipe / Unix Socket)
    DsxV3,
    /// Legacy DSX v2 / DualSenseY-v2 UDP JSON (:6969, Windows/Wine)
    DsxLegacyUdp,
}
```

### Feature & Transport Matrix

| Capability | Native Direct (USB) | Native Direct (Bluetooth) | DSX v3 Mode (USB & Bluetooth) | DSX Legacy UDP (v2 / DualSenseY) |
| :--- | :--- | :--- | :--- | :--- |
| **OS Support** | Windows & Linux | Windows & Linux | **Windows & Linux** (`DSX.Mod.v1` Named Pipe on Win, Unix Socket on Linux!) | Windows & Linux (`127.0.0.1:6969`) |
| **Adaptive Triggers (L2/R2)** | Native HID `0x02` (exact firmware opcodes) | Native HID `0x31` + CRC32 | `DSX.Mod.v1` (`Type=1`, modes `20..=26`) | UDP `:6969` (`mode 23` / `21` / `24`, avoiding buggy `mode 11`) |
| **RGB Shift Lightbar + Player LEDs** | Native HID `0x02` | Native HID `0x31` + CRC32 | `DSX.Mod.v1` (`Type=2`, `Type=6`) | UDP `:6969` (`Type=2`, `Type=6`) |
| **4-Ch Procedural PCM Haptics** | Direct to physical DualSense USB Audio (`ch2/ch3`) | *(Hardware BT limitation)* | **Direct to DualSense / DSX 4-ch audio sink** (48 kHz independent L/R + front/rear) **OR** built-in **`DSX.Mod.v1` `Type=10` Haptics Preset** (`20–500 Hz`, works wired & over BT with DSX+) | Direct to DualSense USB Audio (completely bypassing `DSX.exe` v38's deadlocked WAV engine!) |
| **Rumble Fallback (No 4-Ch Audio)** | N/A | **Auto-enabled:** DSP L/R envelope → `motor_left`/`motor_right` (`valid_flag0 = 0xFF`) | Built-in `DSX.Mod.v1` `Type=10` Preset (50 Hz) or `Type=9` asymmetric `Rumble` (50 Hz) | Optional DSX UDP rumble fallback |
| **Virtual Xbox 360 / DS4 Emulation** | No (native DualSense) | No (native DualSense) | **Yes** (managed by DSX on Windows & DSX Linux proxy) | **Yes** (managed by DSX) |
| **IMU Resonance Calibration Sweep** | **Yes** (reads HID Report `0x01`) | **Yes** (reads HID Report `0x31` input) | **Yes** via read-only HID `ImuTap` under DualSense passthrough (unavailable when Xbox 360 emulation hides DualSense `hidraw`) | Optional (read-only HID `ImuTap` when DualSense `hidraw` is readable) |

*(For current physical-hardware verification status across controllers, OSes, transports, DSX versions, display systems, and lifecycle recovery, see [docs/compatibility_matrix.md](compatibility_matrix.md).)*

### Important DSX Compatibility Engineering Details
1. **Official DSX v3 Mod System (`DSX.Mod.v1`):**
   - Paliverse's DSX Engine architecture (**Windows DSX 3.2 Beta `3.2.0.13+`** on Steam's `beta` branch, plus DSX Linux beta) adds the **`DSX.Mod.v1`** IPC protocol (`Mod System (DSX v3)` in `Paliverse/DSX`) alongside transitional Legacy UDP (`:6969`). Earlier Windows `3.1.x` builds (`3.1.7.0` and below) only expose Legacy UDP (`use_incoming_udp`, instruction types `0..=8`) and do not create `\\.\pipe\DSX.Mod.v1`.
   - Supporting `DSX.Mod.v1` as a first-class backend ensures compliance for listing/promoting on the **DSX Mods** page, clean connection status/handshake feedback, `Type=9`/`Type=10` rumble & haptics fallback, and reliable trigger/LED updates alongside DSX's Xbox 360 emulation and BT audio/haptics.
2. **Bypassing WAV File IPC Even in DSX Mode:**
   - Rather than copying Aaron Fang's fragile WAV-path UDP instructions (`type = 20/21`, which deadlocked in `DSX.exe` v38 and was removed in DualSenseY v59), our procedural PCM synth streams directly to the selected 4-channel audio sink—either the physical DualSense USB device or **DSX v3's virtual DualSense audio device** (which DSX itself forwards over Bluetooth along with 3.5 mm jack audio!).
   - Keep a **DSX Rumble API fallback** toggle so users who don't enable DSX virtual audio still get smooth proportional haptics out of the box.
3. **Coexistence with DSX 3.2 Virtual Controller Modes & Native HID:**
   - **Xbox 360 / DualShock 4 Emulation (Recommended with DSX):** Virtual Xbox 360 emulation hides the DualSense HID/`hidraw` node from `ImuTap`, while `DSX.Mod.v1` trigger/LED control and 4-ch USB audio haptics remain fully functional (including delayed DSX startup after StagePulse via `Auto` / `DSX v3` controller-ready gating and cache-busting LED resync in `DsxSyncState`). Note that RBR itself only outputs DirectInput wheel FFB and does not send controller rumble, though any external XInput rumble source routed through DSX can still override USB audio haptics (`DSX.exe` bug #2).
   - **DSX 3.2 `Native mode` (`NATIVE_MODE` / `Output off`) & `Virtual DualSense`:** Tested Windows DSX `3.2.0.13` leaves `SendOutputData: false` (`Output off`) in `Native mode`, so `DSX.Mod.v1` acknowledges packets with `0` diagnostics while triggers/LEDs stay inactive (only direct WASAPI 4-ch VCMs play). In `Virtual DualSense` mode, `DSX.Mod.v1` overrides do not apply and DSX hits `AudioDeviceExclusiveLock` (`0x8889000A`) against StagePulse's WASAPI Exclusive stream.
   - **Never mix `Native Direct` with an active DSX emulation mode:** When StagePulse runs `Native Direct` while DSX is open, StagePulse yields Native HID LEDs to DSX by default (`yield_when_dsx_active = true`) to prevent lightbar/player-LED flickering, and if DSX has Xbox 360 / DS4 / Virtual DualSense output active, both apps race on USB HID `0x02` writes (making `SlopeFeedback` triggers chatter/vibrate instead of holding steady resistance). Use `Auto` / `DSX v3` with DSX in Xbox 360 / DS4 mode, or close DSX for `Native Direct`.

---

## 3. Cross-Platform In-Game HUD Overlay Architecture

Because RBR on Linux is widely played under **Wine/Proton via XWayland** on Wayland desktops (KDE Plasma, Hyprland, Sway, etc.) as well as native X11 and Windows, the overlay must work reliably across all three display stacks without duplicating UI code.

### Core Principle: Pure `egui` HUD + Platform-Dispatched Host

Put all HUD rendering in a pure **`egui`-only** module (`telemetry-ui::hud::draw_hud(ctx, &hud_snapshot, &hud_cfg)`) with zero dependency on `eframe`, `winit`, or Wayland. Then host that exact same `egui` UI in the optimal overlay surface per OS:

```mermaid
flowchart TD
    UI["telemetry-ui::hud::draw_hud(ctx, snapshot, cfg) — Pure egui"]

    UI --> WIN["Windows Host"]
    UI --> WL["Linux Wayland Host (wlr-layer-shell)"]
    UI --> X11["Linux X11 / GNOME Fallback Host"]

    WIN -->|"eframe secondary viewport"| W1["Borderless + Transparent + Always-On-Top + WS_EX_TRANSPARENT"]
    WL -->|"smithay-client-toolkit + egui-wgpu"| W2["Layer::Overlay + KeyboardInteractivity::None + Empty wl_region (Click-Through)"]
    X11 -->|"eframe secondary viewport"| W3["ARGB Transparent + Always-On-Top + XShape Mouse Passthrough"]
```

### Why This Solves Wayland + XWayland + Windows Cleanly
1. **Linux Wayland (`wlr-layer-shell` via `smithay-client-toolkit` + `egui-wgpu`):**
   - Standard `eframe`/`winit` windows use `xdg-shell` and **cannot** stay reliably click-through or above fullscreen XWayland games on Wayland.
   - A native `wlr-layer-shell` surface placed on **`Layer::Overlay`** with `KeyboardInteractivity::None` and an **empty `wl_surface.set_input_region`** floats transparently **above both native Wayland AND XWayland windows** (including RBR under Proton/Wine!) while passing 100% of mouse/keyboard input straight through to the game.
   - **Positioning UX:** Since a locked `Layer::Overlay` takes no clicks, the main `egui` window provides live **Anchor (Top/Bottom/Left/Right) + X/Y Margin + Scale + Opacity** controls that move the Wayland overlay smoothly in real time (plus an optional "Interactive Drag Mode" where applicable).
   - **Compositor Support:** Works natively on **KDE Plasma (KWin), Hyprland, Sway, River, COSMIC, and wlroots compositors**. On **GNOME Mutter** (which does not implement `wlr-layer-shell`), automatically detect the missing protocol at runtime and fall back gracefully to the X11/XWayland or windowed compact HUD mode with a clear info badge.
2. **Windows (`eframe` Secondary Deferred Viewport):**
   - Uses `ctx.show_viewport_deferred(...)` backed by its own `hud_rx` `triple_buffer` snapshot and `60 Hz` `HudFramePacer` (`.with_decorations(false).with_transparent(true).with_always_on_top().with_mouse_passthrough(locked)`), with `StagePulseApp::clear_color` set to `[0.0, 0.0, 0.0, 0.0]` so the HUD background stays transparent while `ROOT` draws opaque panels.
   - Running as a deferred viewport decouples the `60 Hz` HUD swapchain from high-refresh main-window repaints (`280 Hz` native refresh / `4 Hz` background throttle), preventing dual-swapchain `Fifo` lockstep (which caused AMD Vulkan driver timeouts / TDR `141` during multi-stage Windows live runs under `show_viewport_immediate`).
   - To prevent high-refresh `ROOT` repaints (`Duration::ZERO` -> `WM_USER`) or temporary game/DWM hitches from trapping the deferred HUD inside `eframe`'s `250 ms` `PassMode::LogicOnly` timeout (where `egui`'s cached `repaint_delay == Duration::ZERO` drops subsequent `request_repaint_of` calls until a focus change), Windows yields `2–6 ms` while the HUD is visible, and the watchdog calls `ctx.request_repaint_of(hud_viewport_id())` plus a rate-limited (`100 ms`) Win32 `RedrawWindow(..., RDW_INTERNALPAINT)` on `"StagePulse HUD"` (`win32_window::request_redraw_by_title`).
   - Includes a **"Lock / Unlock HUD"** toggle (and optional hotkey): unlocked = drag & resize directly over borderless-windowed RBR (`FixUp` borderless mode); locked = 100% click-through.
3. **Unified GPU Backend Recommendation: `wgpu` (`eframe` + `egui-wgpu`):**
   - Because the Wayland `smithay-client-toolkit` host uses `wgpu` + `egui-wgpu` cleanly via `raw-window-handle` (`wl_surface`), choosing **`wgpu`** as the rendering backend for `eframe` too keeps **one** GPU/shader stack across the entire binary (Vulkan on Linux, DX12/Vulkan on Windows) rather than maintaining both `glow`/EGL and `wgpu`.
   - *(Note: Verify DX12/Vulkan software fallback or `glow` optional Cargo feature only if targeting very old GPUs without Vulkan/DX12.)*

### In-Game HUD Widgets (Modular & Toggleable)
Every widget in the HUD can be independently toggled, scaled, and opacity-adjusted from the main app:
- **4-Corner Car / Wheel Slip Diagram:** Visual FL / FR / RL / RR tires lighting up proportionally (cyan/green for wheelspin, red/orange for brake lockup) with live slip % numbers.
- **Pedal & Trigger Force Bars:** Throttle, Brake, Clutch, Handbrake bars alongside live **L2 / R2 adaptive trigger resistance/vibration** indicators.
- **VCM Grip Meters:** Compact vertical L-Grip (`ch2`) & R-Grip (`ch3`) tactile output bars.
- **RPM Shift Bar + Gear / Speed:** Mirrors the DualSense RGB shift lightbar (`Green → Yellow → Red → Flash`) with current gear & km/h.
- **Minimal Mode Preset:** One-click toggle between *Full Telemetry HUD* and *Ultra-Compact Wheel-Slip Strip* so it never clutters the windshield.

---

## 4. Native Bluetooth Fallback & Procedural DSP Details

### A. Procedural 4-Ch PCM Haptics (`haptics-dsp`)
Calibrated directly against DualSense Edge HIL IMU measurements (see [docs/dualsense_hil_report.md](dualsense_hil_report.md)):
- **Measured VCM Resonance Calibration:** Rear axle `50–70 Hz` (+ 25% `f/2` sub-harmonic, anchored around the Edge's HIL-measured `60–65 Hz` mechanical resonance peak), Front axle `92–130 Hz` (+ `12–22 Hz` AM tire-scrub chatter), `+3.5 Hz` right-side fallback detune to prevent standing-wave mono collapse.
- **Equal-Force Axle Compensation:** Default `rear_gain = 0.60`, `front_gain = 1.00` to equalize perceived force across the `50–70 Hz` vs `92–130 Hz` mechanical sensitivity ratio (`1.79×`).
- **Composable Physics Layers:**
  1. *Layer 1 — Wheel-Speed Slip & Lateral Separation Synth* (per-wheel signed longitudinal slip + front understeer / rear oversteer separation).
  2. *Layer 2 — Suspension Damper, Curb & Chassis Impact* (`74 → 50 Hz` kick thump on heavy bottom-outs/landings, `120 Hz` discrete curb/rut knock, and directional `66 → 40 Hz` chassis crash slam).
  3. *Layer 3 — Surface Texture* (bandpass-filtered noise + stochastic stone micro-grains modulated by speed & per-wheel surface type).
- **Soft Limiter & Silent Speaker:** Per-grip `(front + rear).tanh() * 0.94` on `ch2`/`ch3`, strict `0.0` on `ch0`/`ch1`.

### B. Native Bluetooth Rumble Fallback Mapper
When running in **Native Direct** mode over Bluetooth (where USB 4-ch audio is unavailable):
- Keep **native adaptive triggers (L2/R2) and RGB shift lightbar** running at full fidelity via Bluetooth HID Report `0x31` (+ trailing CRC32 seeded with `0xA2`).
- Compute two smoothed `0..=255` rumble channels inside the DSP/telemetry pipeline:
  - **`motor_left` (heavy/low-frequency eccentric emulation):** Driven predominantly by rear-axle slip + heavy damper impacts (weight transfer / oversteer / landings).
  - **`motor_right` (light/high-frequency eccentric emulation):** Driven predominantly by front-axle slip / lockup scrub + gravel texture.
- Apply a gentle deadzone + gamma curve (`pow(x, 0.8)`) and rate-limit BT report updates (~60 Hz) to avoid Bluetooth HCI buffer congestion.
- Display a clear status badge: `Bluetooth (Native Fallback: Triggers + LEDs + Rumble)` vs `Bluetooth (DSX v3 Full HD Haptics)`.

---

## 5. Cargo Workspace Layout

Splitting into pure-logic crates vs. OS/UI crates keeps the core telemetry, DSP, and protocol logic unit-testable headlessly:

```text
stagepulse/
├── Cargo.toml
├── crates/
│   ├── sim-telemetry/      # NGP 664-byte UDP parser, bicycle-model lateral separation,
│   │                       # RbrFfbBridge (SPFB :6777 + process_vm_readv), UDP relay,
│   │                       # .simrec recorder/replayer, SyntheticBenchSource
│   ├── haptics-dsp/        # Zero-alloc 4-ch procedural PCM synth, surface/damper/crash layers,
│   │                       # BT rumble fallback mapper, 40-180 Hz IMU sweep generator
│   ├── dualsense-proto/    # Pure Rust HID protocol: USB 0x02, BT 0x31+CRC32,
│   │                       # native trigger opcodes, Input 0x01/0x31 battery & IMU parser
│   ├── dsx-bridge/         # DSX v3 (DSX.Mod.v1 Named Pipe / Unix Socket) + Legacy DSX v2 UDP (:6969)
│   │                       # client, handshake, trigger/LED/rumble/haptics mapping
│   ├── platform-io/        # hidapi hotplug & Proton keepalive manager, AudioEngine (native pipewire-rs
│   │                       # on Linux, native WASAPI Exclusive w/ cpal Shared fallback on Windows; 4 ms low-FIFO bounce)
│   ├── telemetry-ui/       # Pure egui views: Main Dashboard, Tuning, Test Bench & IMU Sweep,
│   │                       # Diagnostics, tray config, AND shared pure-egui HUD widgets (draw_hud)
│   └── app/                # Entrypoint binary, runtime loop, HIL lab CLI (--hil-* / --self-check),
│                           # single-instance lock, system tray, RBR window/monitor tracker,
│                           # Wayland wlr-layer-shell & Windows/X11 HUD hosts, TOML config
├── plugins/rbr-stagepulse/ # Passive 32-bit Windows RBR plugin (StagePulse Plugin.dll, SPFB v2 :6777)
└── packaging/              # Linux udev rules (054c:0ce6 & 054c:0df2)
```

---

## 6. Critical Cross-Platform Gotchas Checklist

| Platform / Area | Gotcha | Architectural Safeguard |
| :--- | :--- | :--- |
| **Linux HID** | `/dev/hidraw*` permission denied without udev rules; DualSense Edge (`0x0DF2`) often omitted | Ship udev rule with `TAG+="uaccess"` for **both** `054c:0ce6` and `054c:0df2`; detect & show actionable hint in Diagnostics tab. |
| **Linux PipeWire** | DualSense often defaults to 2-ch stereo or mono profile, hiding `ch2`/`ch3` VCMs; default cold open prefills ~46 ms internal USB FIFO | Audio Doctor detects `< 4` channels and surfaces `wpctl`/`pactl` profile guidance; `AudioEngine::start()` uses `buffer.requested()` (`v0_3_49`) and a `4 ms` silent fast-bounce to settle into the low-FIFO regime. |
| **Linux Wine/Proton + `hid-playstation`** | Proton `winedevice.exe` shares `/dev/hidraw` and periodically sends legacy DS4 rumble `(0, 0)`, muting USB audio haptics | `pump_usb_audio_keepalive()` sends zero-flag `0x02` (`valid_flag0 = 0x00, valid_flag1 = 0x00`) every `<= 8 ms` to keep USB audio haptics locked open without touching triggers/LEDs. |
| **Linux Wayland vs XWayland** | `winit` cannot create click-through overlays above XWayland games; GNOME lacks `wlr-layer-shell` | Dedicated `smithay-client-toolkit` `wlr-layer-shell` HUD host (`Layer::Overlay` + empty `wl_region`) for KDE/Hyprland/Sway/wlroots with target monitor tracking, and automatic X11/windowed fallback on GNOME. |
| **Windows WASAPI / DSX** | Shared-mode WASAPI locks to a 10 ms period (`~86 ms` latency); Spatial Sound / SysFx mangles `ch2`/`ch3` | Prefer native WASAPI Exclusive (`I16` Quadraphonic, `144 fr / 3.0 ms`, MMCSS `Pro Audio`) + `4 ms` low-FIFO bounce (`~33 ms` latency) with automatic `cpal` Shared fallback (`48 kHz`) and actionable diagnostics if Exclusive is disallowed or busy; allow explicit audio endpoint selection in UI and never latch `AudioDeviceNotFound` permanently. |
| **Windows HUD Viewport** | `show_viewport_immediate` couples `ROOT` and HUD Vulkan `Fifo` swapchains (risking GPU TDR on high-refresh monitors); if a deferred viewport misses `eframe`'s `250 ms` `MISSED_REDRAW_TIMEOUT`, `PassMode::LogicOnly` skips `end_pass()` and leaves `repaint_delay == Duration::ZERO`, silently ignoring `request_repaint_of`; deferred viewports default to opaque clear colors | Host the HUD via `show_viewport_deferred` with `[0.0, 0.0, 0.0, 0.0]` `clear_color`, `2–6 ms` Windows repaint yield while visible, and `nudge_if_overdue` calling `request_repaint_of` + Win32 `RedrawWindow(..., RDW_INTERNALPAINT)` (`overlay_viewport.rs`, `win32_window.rs`, `main.rs`). |
| **RBR UDP Port `6776`** | Exclusive bind blocks SimHub / other dashboards; without `SO_EXCLUSIVEADDRUSE` on Windows, binding `0.0.0.0:6776` alongside another app's `127.0.0.1:6776` silently starves telemetry | Bind `0.0.0.0` with `SO_EXCLUSIVEADDRUSE` on Windows so busy-port conflicts are surfaced cleanly; forward telemetry to arbitrary ports via the built-in UDP Relay Forwarder. |

---

## 7. `DSX.Mod.v1` Cross-Platform Wire Protocol Reference

1. **Transports (Identical Framing on Both OSes):**
   - **Windows:** Named Pipe `\\.\pipe\DSX.Mod.v1` (requires **DSX 3.2 Beta `3.2.0.13+`**, Steam `beta` branch, with **Mods > Mod system / `use_mod_pipe`** enabled). Paliverse's official C# SDK performs optional one-way client-side verification of the server via `WinVerifyTrust` against Paliverse publisher cert thumbprint `0691743431BBA4BA653CFC51DB5AD257134B7FE3` (`TokenImpersonationLevel.Identification`, fail-closed); the DSX server itself does **not** require client authentication, so `dsx-bridge` communicates directly without it (adding `WinVerifyTrust` is optional client hardening against pipe spoofing).
   - **Linux:** Unix Domain Socket `$XDG_RUNTIME_DIR/dsx-linux/DSX.Mod.v1.sock` (mode `0600` inside `0700` dir; verify peer UID via `SO_PEERCRED`).
   - **Legacy fallback:** UDP `127.0.0.1:6969` (unauthenticated, same JSON instruction schema; requires `use_incoming_udp` in DSX, and is the only mod transport on pre-3.2 Windows `3.1.x` builds).
2. **Exact Framing & Limits:**
   - Request & response: **`u32` little-endian byte length** (`1..=65_507`) followed by exact **UTF-8 JSON**.
   - Sequential request/response per open connection (max 128 instructions/packet, max 64 params/instruction, JSON depth ≤ 16).
   - **Root Envelope:** `{"ModId": "stagepulse.app", "Instructions": [ ... ]}` (`ModId`: 1–64 chars `[A-Za-z0-9._-]`; shows cleanly in DSX's Mod System live feed).
   - **Deserialization note:** On DSX Linux beta, `Devices[i].DeviceType` and `ConnectionType` can return **integers** (`0`) instead of strings—the Rust `serde` deserializer accepts **either string or integer**.
3. **Key `InstructionType` Commands & Rate Limits:**
   - `0` (`GetDSXStatus`): Keepalive + queries `Devices[]`, battery, capability flags (`IsSupportAT`, `IsSupportLightBar`, `IsSupportPlayerLED`, `IsSupportRumble`, `IsSupportHaptics`, `IsSupportSpeaker`).
   - `1` (`TriggerUpdate`): `[ctrl_idx, trigger(1=L, 2=R), mode, ...params]` — use DSX v3.1+ modes exclusively:
     - `20` (`OFF`): `[]`
     - `21` (`FEEDBACK`): `[start(1..=9), strength(1..=8)]`
     - `22` (`WEAPON`): `[start(2..=7), end(3..=8), strength(1..=8)]`
     - `23` (`VIBRATION`): `[start(1..=9), amp(1..=8), freq(1..=40)]`
     - `24` (`SLOPE_FEEDBACK`): `[start(1..=8), end(2..=9), start_str(1..=8), end_str(1..=8)]`
     - `25` (`MULTIPLE_POSITION_FEEDBACK`): 10 region strengths (`0..=8`)
     - `26` (`MULTIPLE_POSITION_VIBRATION`): `[...10 region amps(0..=8), freq(1..=40)]`
   - `2` (`RGBUpdate`): `[ctrl_idx, r, g, b, brightness]` (`0..=255`).
   - `6` (`PlayerLEDNewRevision`): `[ctrl_idx, mode(0..=4 = One..Five, 5 = AllOff)]`.
   - `7` (`ResetToUserSettings`): `[ctrl_idx]` — **always send on app exit or stage stop** so DSX restores the user's profile immediately (otherwise DSX holds overrides for its 60 s lease).
   - `9` (`Rumble`): `[ctrl_idx, large(0..=255), small(0..=255), duration_ms(1..=5000)]` — **20 ms (50 Hz) rate limit** per controller.
   - `10` (`Haptics`, DSX 3 Beta 3+):
     - Form `0` Stop: `[ctrl_idx, 0]`
     - Form `1` Preset: `[ctrl_idx, 1, waveform(0=Sine..5=PinkNoise), freq(20..=500), intensity(0..=255), duration_ms(1..=5000)]` — **20 ms (50 Hz) rate limit**, routed natively over USB **and** Bluetooth (DSX+).
   - **Diagnostics handling:** Surface `DisabledByUser` with the exact DSX setting path (`Settings > Networking > Mod system`), `NotActivated` (DSX+ needed for BT audio/haptics), `RateLimited` (throttle cleanly), and `NoController`.
4. **DSX Mods Page & Trademark Compliance (`TRADEMARKS.md` + Apache-2.0 `NOTICE`):**
   - Do **not** name the app `"DSX"` or start its name with `"DSX"`; do **not** use the DSX logo without permission.
   - **Allowed & recommended:** Say *"Works with DSX"* / *"for DSX"* (or suffix `_DSX` if desired), include an Apache-2.0 `NOTICE` crediting **"DSX by Paliverse"**, and emit a clean `ModId`.
5. **Auto-Detection of DSX Linux Proxy (`/etc/udev/rules.d/70-dsx-input.rules`):**
   - When `/run/dsx-proxy/active` exists, DSX hides the raw physical DualSense (`MODE="0600"`) and exposes its own virtual `uhid` DualSense proxy.
   - **Startup UX:** Detect `$XDG_RUNTIME_DIR/dsx-linux/DSX.Mod.v1.sock` + `/run/dsx-proxy/active` automatically and default to **DSX v3 Mode** when DSX is active, or **Native Direct Mode** when DSX is not running.

---

# HUD & Tactile Physics Specification

---

## Part 1: In-Game HUD & Main Window UI Design

### Design Philosophy: Show Only What RBR Hides
StagePulse's overlay deliberately **omits** speed, RPM, gear, and pedal inputs (already shown in standard cockpit HUDs). Instead, it surfaces the **invisible tire & chassis dynamics** driving the DualSense:

1. **4-Corner Bi-Directional Wheel Slip Pods (`FL`, `FR`, `RL`, `RR`):**
   - **Center-zero fill:** Grows **upward** in yellow/cyan for **wheelspin** (`+slip`), and **downward** in orange/red for **brake lockup** (`-slip`, pulsing red border above ~55–60% lockup).
   - **Toggleable numeric readout:** Either signed `% slip` or **wheel speed delta (`Δ km/h`)** relative to car ground speed (instantaneous lockup/spin magnitude).
2. **Outer Suspension Travel & Impact Rails (4 px vertical bar beside each tire):**
   - **Height = Spring deflection:** Full droop (airborne over a crest) drops to an empty dashed outline so unloaded tires are immediately visible; bump-stop compression fills to the top.
   - **Flash = Damper velocity spike:** Flashes warm amber/white for ~120 ms on curb hits, ruts, or jump landings.
3. **Micro Surface Badge (`TARMAC` / `GRAVEL` / `SNOW` / `AIRBORNE`):**
   - Single-word badge showing the active road texture profile (and visibly flipping to `AIRBORNE` when all 4 wheels droop).
4. **Optional Actuator Mirror Strip (`L2` | `L-VCM` | `R-VCM` | `R2`):**
   - Toggleable 4-bar strip at the bottom of the HUD for tuning sensitivity or gameplay capture.
5. **Three Built-In Layout Presets (all shared pure `egui`):**
   - **4-Corner Chassis (~188×145 px):** Default—slots cleanly into the dashboard dead space between pedal bars and speedometer.
   - **Horizontal Slip Strip (~265×42 px):** Ultra-low-profile strip for top/bottom windshield edge.
   - **Tuning Expanded (~320×145 px):** Adds per-wheel `Δ km/h` speed bars + active `L2`/`R2` trigger mode readouts for stage tuning.

### Main Control Window Layout (`eframe`)
Organized into **4 tabs** (`MainTab` in `telemetry-ui`):
1. **Live Telemetry:** Large 4-corner grip/suspension view + rolling `egui_plot` waveforms (4-wheel slip + damper spikes + L/R VCM output).
2. **Tactile Tuning & Profiles:** Preset selector (*Tarmac*, *Gravel*, *Snow*, *DualSense Edge* / *Standard*), Adaptive Trigger Philosophy selector, 3-layer Haptics mixer (Slip / Suspension / Surface gains + sidechain ducking slider), and RPM Shift Lightbar thresholds.
3. **Bench & IMU Calibration:** 7 wheel patterns + 60 s stepped-sine + quick corner pulse buttons, plus the automated **40–180 Hz VCM Resonance Sweep** using the DualSense's onboard IMU.
4. **Overlay & Diagnostics:** HUD preset/opacity/scale/anchor/target-monitor controls (live Wayland `wlr-layer-shell` margin sliders + Windows/X11 Lock/Unlock drag toggle), Backend selector (*Auto*, *Native Direct*, *DSX v3*, *DSX Legacy UDP*), PipeWire/WASAPI 4-ch sink picker, UDP Relay (`6776 → ...`), **Recording & Replay** controls (manual/automatic recording, configurable directory, **Open recordings folder**), and `StagePulse Plugin.dll` / FFB bridge status.

### Recording Storage & Replay Discovery

`AppConfig::recordings_dir()` (`crates/app/src/config.rs`) resolves the optional absolute `recordings_dir` override, or `ProjectDirs::from("io", "Detoii", "StagePulse").data_local_dir().join("recordings")`:

| OS | Default recordings directory |
|---|---|
| Linux | `$XDG_DATA_HOME/stagepulse/recordings`, or `~/.local/share/stagepulse/recordings` when unset or empty |
| Windows | `%LOCALAPPDATA%\Detoii\StagePulse\data\recordings` |

The TOML key is omitted for the default; custom paths must be absolute. Resolution failures disable recording and replay discovery until a valid path is supplied, while the rest of the runtime continues. There is no fallback to the working directory. Configuration remains in the separate OS config directory (`ProjectDirs::config_dir()/config.toml`).

Selecting a replay loads it in the background and shows the pending filename or a load error in the replay card. A successful load starts at the beginning, preserving the current surface override and loop setting; Play/Pause changes made during loading also apply to the incoming replay. The synchronous `SimRecPlayer` API remains available for headless HIL setup before device output starts.

Manual and automatic recordings create `.simrec`, `.imu.csv`, and optional `.ffb.csv` files together in the resolved folder. **Apply Folder** validates the path and creates the directory, then sends `RuntimeCommand::SetRecordingsDirectory` to the engine; replay discovery refreshes immediately, while existing writers retain their original paths until the session ends. **Use Default** clears the override, and **Save Config** persists the applied setting. **Open recordings folder** creates the applied folder if necessary and launches `xdg-open` on Linux or Explorer on Windows without a shell.

Recording creation, write, and flush failures stop the capture and remain visible in **Overlay & Diagnostics → Recording & Replay**, with the affected path and an incomplete-file warning. All streams are flushed on stop, including stage splits, idle saves, disabling auto-record, and shutdown. Automatic recording stays suspended after a failure until the user starts a manual capture, re-enables auto-record, or applies a recordings folder.

`list_simrec_files(directory)` scans only the supplied folder for `.simrec` files. Existing checkout recordings are not migrated or included automatically; users can copy sessions and their matching sidecars into the selected folder or configure their old folder explicitly. Developer regression fixtures remain in the ignored checkout `recordings/` directory.

HIL commands with optional output paths use the saved recordings setting when no output is supplied: `hil_dsx_verify.csv`, `hil_lab/`, `hil_fifo_reopen.csv`, and `hil_fifo_stability.csv`. `--hil-replay` requires explicit input and output paths. Explicit CLI paths are used as supplied, with relative paths resolved from the caller's working directory. See [recording storage](getting_started.md#recording-storage) for the user-facing configuration and migration steps.

---

## Part 2: Adaptive Trigger Design — 4 Selectable Philosophies (Item 4A)

Stiff brake springs fight fine trail-braking modulation and cause finger fatigue, while a static 45% mechanical detent feels artificial (and wrong on gravel/snow/crests where the real lockup threshold constantly shifts).

Instead, treat L2 and R2 as **high-precision tactile information channels** rather than heavy gym weights, offering **4 selectable trigger profiles**:

| Profile | L2 (Brake) Behavior | R2 (Throttle) Behavior | Best For |
| :--- | :--- | :--- | :--- |
| **1. Motorsport Purist** *(Recommended Default)* | Very light linear spring (`SLOPE_FEEDBACK`, strength `1→2/8`—never stiff). At incipient front slip (`-10%..-25%`), introduces fine **high-freq scrub chatter** (`VIBRATION`, `22–38 Hz`, amp `2–4`). At deep lockup (`<-30%`), shifts to deeper slower chatter (`12–18 Hz`, amp `5–7`) **without** stiffening—signaling *"bleed off 10% brake!"* | `OFF` (or feather-light `1/8`) during clean grip. Smooth proportional `VIBRATION` (`14–32 Hz`, amp `1–6`) scaling with excess wheelspin so you can feather throttle out of hairpins. Optional crisp rev-limiter pulse. | Everyday rallying across all surfaces; zero finger fatigue, natural modulation. |
| **2. Dynamic Load-Aware** *(Physics-Driven Grip Feel)* | Uses real **front suspension load** to modulate light resistance (`0–4/8` max): goes **completely free/weightless** over crests when front tires unload (instant *"no grip!"* warning), builds light proportional weight under front dive on tarmac, then breaks into scrub vibration at actual tire lockup. | Light resistance scaled softly with rear axle load, breaking into crisp wheelspin chatter when traction breaks. | Drivers who want maximum "weight transfer in the fingertips" without a fake hardcoded 45% wall. |
| **3. Front-Corner 2×2 Spatial Anchor** | Maps **`FL` slip → L2** fingertip vibration (`16–38 Hz`). Rear axle stays strictly in the palms (`ch2`/`ch3`). | Maps **`FR` slip → R2** fingertip vibration (`16–38 Hz`). | Unmistakable 4-corner spatial awareness (knowing immediately if left-front or right-front locked or hit a wet patch). |
| **4. Featherweight Pure Cue** | Completely `OFF` during normal travel (zero spring interference with muscle memory); wakes **only** with crisp `VIBRATION` bursts above slip threshold. | Completely `OFF` until wheelspin exceeds threshold, then crisp proportional `VIBRATION`. | Competitive time-trial purists who want zero mechanical drag on the triggers. |

> [!TIP]
> **Optional "Threshold Hint" Slider (Off by Default):** For drivers who *did* enjoy a subtle brake bite-point cue on tarmac, expose an optional, disabled-by-default **Soft Bite-Point Detent** (`MULTIPLE_POSITION_FEEDBACK`, strength `1–2/8` at user-chosen `%` travel—never a hard wall) strictly as an accessibility/preference option, never forced on.

---

## Part 3: Graceful Multi-Layer Haptics Mixing (Item 4B)

Dumping slip, road surface, and suspension into one frequency band produces muddy static. The key to making all three feel **clear, organic, and unmistakable** on DualSense Foster VCMs is **spectral + temporal separation** paired with **sidechain ducking** and **airborne droop gating**.

### 1. Three Orthogonal Layers (Per Corner: `FL/RL → ch2`, `FR/RR → ch3`)

```mermaid
flowchart LR
    subgraph Inputs["Per-Corner RBR Telemetry"]
        W["Wheel Speed + Slip %"]
        D["Damper Piston Velocity + Droop"]
        S["Surface Type + Ground Speed"]
    end

    W --> L1["Layer 1: Slip Synth (Front 92-130Hz AM / Rear 50-70Hz+Sub)"]
    D --> L2["Layer 2: Suspension Impacts (74->50Hz Thump + 120Hz Curb Tick)"]
    S --> L3["Layer 3: Surface Texture (Gravel 115-175Hz Grains / Snow 75-110Hz)"]

    L1 -->|"Sidechain: ducks surface 60-80% during slip"| DUCK["Surface Ducker"]
    L3 --> DUCK
    D -->|"Full droop = 0.0 gate"| GATE["Airborne Gate"]
    L1 --> GATE
    DUCK --> GATE

    GATE --> MIX["Per-Grip Sum (FL+RL -> ch2, FR+RR -> ch3)"]
    L2 --> MIX
    MIX --> LIM["Soft tanh Limiter (0.94 ceiling, ch0/ch1 = 0.0)"]
```

| Layer | Spectral Band & Synthesis | Temporal Envelope | Per-Grip Budget | Why It Separates Cleanly |
| :--- | :--- | :--- | :--- | :--- |
| **Layer 1: Wheel Slip** *(Continuous Primary)* | **Rear:** `50–70 Hz` + 25% `f/2` sub-harmonic (calibrated to HIL-measured `60–65 Hz` Edge peak, default `rear_gain = 0.60`)<br>**Front:** `92–130 Hz` + `12–22 Hz` AM chatter (`front_gain = 1.00`)<br>`+3.5 Hz` right-side fallback detune | Smooth `8 ms` attack/release, perceptual `norm^0.75` curve, `0.10` stiction breakaway floor | Up to `~0.70` continuous | Tonal + rhythmic AM modulation—instantly readable as grip loss. |
| **Layer 2: Suspension, Curbs & Chassis Crashes** *(Transient Percussion)* | **Heavy compressions / jump landings:** Swept `74 → 50 Hz` kick thump through the `60–65 Hz` resonance peak.<br>**Sharp tarmac curbs / ruts:** Crisp `120 Hz` knock (`14 ms` decay, `8.1 ms` mechanical rise).<br>**Chassis crashes (`> 5.5 G`):** Coherent `66 → 40 Hz` body slam + `95 Hz` crunch. | Instant attack (`<2 ms`), fast exponential decay, zero steady drone; momentary `-80%` slip / `-92%` surface ducking | Up to `~1.02` peak burst | Short percussive impulses cut right through continuous slip and vanish—no muddying. |
| **Layer 3: Road Surface Texture** *(Subtle Ambient Bed)* | **Tarmac:** Near-silent (`0–4%` subtle high-speed tire hum + occasional expansion-joint micro-clicks).<br>**Gravel:** Bandpass-filtered noise (`115–175 Hz`) + stochastic **"stone ping" micro-grains** (`130–180 Hz`, `8–15 ms` envelopes triggered at speed-proportional Poisson rate!).<br>**Snow:** Soft low-mid velvet rustle (`75–110 Hz`, very low amplitude). | Low-level steady granular bed (`0.06–0.18` max amplitude) | Capped at `0.18` | Granular/stochastic texture feels like loose stones rather than a tonal hum—and stays quiet. |

### 2. Two Signature Rally-Specific Mixing Rules
1. **Slip Sidechain Ducking (`surface_gain *= 1.0 - duck_amount * grip_slip_norm`):**
   - On a fast gravel straight with clean grip, you feel the pleasant granular stone texture (`Layer 3`) and every crest/rut (`Layer 2`).
   - The instant a tire breaks into slip or lockup (`Layer 1`), the mixer smoothly **ducks the surface bed down by 65–80%** so tire slip clarity **always** pops cleanly into the foreground.
2. **Airborne Droop Gating + Touchdown Punch:**
   - When a corner's suspension reaches full droop (wheel airborne over a Finland crest), `Layer 1` and `Layer 3` for that wheel smoothly gate to **`0.0`** within ~15 ms.
   - Your hands experience genuine **weightless silence mid-jump**, followed immediately by a deep, localized `42–55 Hz` touchdown thump per corner as the dampers compress on landing!
3. **DSX v3 Bluetooth (`Type=10` Preset) Graceful Downmix:**
   - When running in DSX v3 Bluetooth mode without a 4-ch audio sink (using `DSX.Mod.v1` `Type=10` Haptics Preset at 50 Hz): prioritize **Layer 2 impact spikes** (short 50 ms `45–60 Hz` sine burst) > **Layer 1 dominant slip** (rear `65 Hz` / front `115 Hz` sine) > **Layer 3 subtle gravel** (`PinkNoise`/`WhiteNoise` at low intensity `15–35/255`), preserving the exact same hierarchy even over the 50 Hz command channel!
