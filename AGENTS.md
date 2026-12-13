# StagePulse — Workspace & Hardware Context

Cross-platform (Linux & Windows) Rust + `egui` procedural 4-ch DualSense / DualSense Edge VCM haptics, adaptive triggers, and telemetry HUD for **Richard Burns Rally (NGP / RallySimFans)**.

## Key Reference Docs
- [docs/architecture.md](docs/architecture.md) — System architecture, threading model, HUD/tactile physics spec, and DSX v3 wire protocol.
- [docs/dualsense_hil_report.md](docs/dualsense_hil_report.md) — Hardware-in-the-loop (HIL) DualSense Edge VCM measurements (frequency response, stiction deadzone, latency budget, Proton HID keepalive discovery, PipeWire low-FIFO bounce, DSX v3 vs. Native Direct USB parity, and stage replay benchmarks).
- [docs/compatibility_matrix.md](docs/compatibility_matrix.md) — Tested compatibility matrix & release acceptance record covering Standard DualSense vs. Edge, Windows/Linux, USB/Bluetooth, DSX versions, display systems, and fault-recovery/lifecycle scenarios (unplug/replug, suspend/resume, game restart, exit cleanup).
- [docs/rbr_telemetry_and_recordings.md](docs/rbr_telemetry_and_recordings.md) — `.simrec` binary, `.imu.csv`, and `.ffb.csv` schemas, exact 664-byte RBR NGP UDP struct offsets/sign conventions/quirks, surface & impact thresholds, empirical car/drivetrain/tire fingerprints across 22 baseline local recordings, and Python analysis snippets.
- [docs/rbr_ffb_and_lateral_dynamics.md](docs/rbr_ffb_and_lateral_dynamics.md) — Reverse-engineered RBR/NGP FFB physics pipeline (`car + 0xAEC`, NGP `1 - 0.975^x` curve, DirectInput `DICONSTANTFORCE`), verified UDP yaw/lateral sign conventions, online bicycle-model understeer/oversteer benchmarks across 22 baseline recordings, and the `StagePulse Plugin.dll` (`:6777`) / Linux `process_vm_readv` FFB bridge.

## Workspace Rules & Hygiene
- **Git identity:** Commits use the repo-local identity configured in `.git/config`.
- **Never edit game files:** Do not modify `<RBR>/RichardBurnsRally.ini`.
- **Keep local data untracked:** `recordings/`, `*.simrec`, `*.imu.csv`, `*.ffb.csv`, and `Linux handoff/` are gitignored and must never be committed.
- **User-installed launcher & config (Linux):**
  - Launcher script: `~/.local/bin/stagepulse` (invokes `target/release/stagepulse` from `<repo-root>`; recordings resolve independently of the launch directory).
  - Desktop entry: `~/.local/share/applications/stagepulse.desktop`.
  - Live config: `~/.config/stagepulse/config.toml` (keep `auto_record_live = true` unless the user asks to disable auto-recording).
  - Recordings: `$XDG_DATA_HOME/stagepulse/recordings` (normally `~/.local/share/stagepulse/recordings`), or the absolute `recordings_dir` override in config. Windows defaults to `%LOCALAPPDATA%\Detoii\StagePulse\data\recordings`.
  - Storage controls and migration: [docs/getting_started.md#recording-storage](docs/getting_started.md#recording-storage). Existing files are not moved automatically; regression fixtures remain in the ignored checkout `recordings/` folder.

## Critical Hardware & Runtime Invariants
- **PipeWire low-latency sizing (`crates/platform-io/src/audio.rs`):** Always use `buffer.requested()` (`pipewire` feature `v0_3_49`) so the callback writes 1 quantum (`5.33 ms` @ 256/48k) instead of overfilling the full buffer (`42.7 ms`).
- **Windows WASAPI Exclusive + Low-FIFO bounce (`crates/platform-io/src/audio.rs`):** Prefer `AUDCLNT_SHAREMODE_EXCLUSIVE` (`I16` Quadraphonic, `144` fr / `3.0 ms`, MMCSS `Pro Audio`, COM MTA owned strictly on the audio worker thread) + `4 ms` silent fast-bounce (`DEFAULT_LOW_FIFO_BOUNCE_MS = 4`, `~33 ms` total latency), with automatic fallback to `cpal` Shared Mode (`48 kHz`, `~86 ms`) if Exclusive is disallowed or in use.
- **Windows RBR UDP exclusivity (`crates/sim-telemetry/src/games/rbr_ngp.rs`):** `RbrNgpReceiver::bind` sets `SO_EXCLUSIVEADDRUSE` on Windows before binding `0.0.0.0:<port>` so conflicting `127.0.0.1:<port>` listeners fail cleanly instead of silently starving telemetry.
- **Proton/Wine HID contention (`crates/platform-io/src/controller.rs`, `crates/app/src/runtime.rs`):** Proton-GE's `winedevice.exe` shares `/dev/hidraw` and periodically sends legacy DS4 rumble `(0, 0)`, which mutes USB audio haptics. Keep `pump_usb_audio_keepalive()` running at `<= 8 ms` with zero flags (`valid_flag0 = 0x00, valid_flag1 = 0x00`) so USB audio haptics stay locked open without disturbing adaptive triggers or LEDs.
- **Trigger pacing (`crates/platform-io/src/controller.rs`):** Keep vibration-to-vibration parameter updates paced `>= 24 ms` so DualSense firmware does not reset the trigger actuator phase mid-cycle.
- **Impact peak latching (`AudioMetersAtomic::latch_impacts` / `take_latched_impacts`):** Always latch 720 Hz impact peaks between the engine thread and the audio callback so 1–2 tick rut/curb spikes are never overwritten before synthesis.
- **Windows deferred HUD viewport (`crates/app/src/overlay_viewport.rs`, `crates/app/src/win32_window.rs`, `crates/app/src/main.rs`):** Host the Windows/X11 HUD via `show_viewport_deferred` with `StagePulseApp::clear_color` returning `[0.0, 0.0, 0.0, 0.0]`, a `2–6 ms` Windows repaint yield whenever `delay.is_zero()` while the HUD is visible, and `nudge_if_overdue` (`>= 30 ms`) calling `request_repaint_of(hud_viewport_id())` plus a rate-limited (`100 ms`) Win32 `RedrawWindow(..., RDW_INTERNALPAINT)` (`request_redraw_by_title("StagePulse HUD")`) in both `ui()` and `logic()`. Removing the deferral risks dual-swapchain GPU driver timeouts on high-refresh setups; removing the yield or Win32 `RedrawWindow` watchdog leaves the deferred HUD stuck in `eframe`'s `PassMode::LogicOnly` (where `egui`'s latched `repaint_delay == Duration::ZERO` ignores `request_repaint_of`) until a manual focus change.
- **Windows runtime log (`crates/app/src/main.rs`):** GUI launches tee logs and panics to `%LOCALAPPDATA%\Detoii\StagePulse\data\stagepulse.log` (`warn,stagepulse=info,platform_io=info,dsx_bridge=info` by default).

## Verification & HIL Commands

Run `cargo fmt --all` after Rust edits. Before finishing, run the formatting check and validation commands below.

**Test both profiles.** GitHub CI (`.github/workflows/ci.yml`, Debian 12 + Windows) runs `cargo test --locked --workspace` in the **debug** profile, which enables `debug_assertions`. Dependencies such as `egui`/`epaint` panic only under `debug_assertions` (e.g. dropping an unapplied `TexturesDelta` from `ctx.run_ui` — call `output.textures_delta.clear()` in tests instead of `let _ =`). A `--release`-only pass can therefore hide CI failures. Always run **both** the debug and release test passes; do not report green on release alone.

```bash
# Formatting, strict compile + unit tests (auto-validates surface classifier against local recordings/*.simrec)
cargo fmt --all -- --check
RUSTFLAGS="-D warnings" cargo check --workspace --all-targets
cargo test --locked --workspace             # debug profile — exactly what CI runs
cargo test --locked --release --workspace   # release profile
cargo build --locked --release --bin stagepulse

# Headless diagnostics & Hardware-in-the-Loop (close GUI first so HID/audio are free)
stagepulse --self-check
stagepulse --hil-dsx-verify
stagepulse --hil-characterize --backend native
stagepulse --hil-fifo-stability 10 4 "<absolute-recordings-dir>/hil_fifo_stability.csv" --backend native
stagepulse --hil-replay "<absolute-recordings-dir>/<file>.simrec" <start_s> <dur_s> "<absolute-recordings-dir>/<out>.imu.csv" --backend native
```

Omitted optional HIL outputs use the saved recordings folder (`hil_dsx_verify.csv`, `hil_lab/`). `--hil-replay` requires explicit paths; relative CLI paths resolve from the terminal's working directory.
