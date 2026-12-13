# Building StagePulse on Windows

StagePulse builds natively on Windows (`x86_64-pc-windows-msvc`). It drives USB-C haptics through native WASAPI Exclusive (`I16`, 4-channel `48 kHz`, `3.0 ms` period, `4 ms` low-FIFO startup bounce, MMCSS `Pro Audio`) with automatic `cpal` WASAPI Shared fallback, binds RBR UDP `:6776` with `SO_EXCLUSIVEADDRUSE`, and communicates with the controller via `hidapi` (`windows-native`). Linux-only modules (PipeWire, Wayland layer-shell, `libudev`, `process_vm_readv`) are excluded at compile time.

## Dependencies

| Dependency | Required | Purpose |
| --- | --- | --- |
| Visual Studio 2022 Build Tools ("Desktop development with C++" workload: MSVC + Windows SDK) | Yes | Linker and C runtime for Rust's MSVC target |
| Rust via [rustup](https://rustup.rs/), stable **1.95+** | Yes | Compiler and Cargo (required by the current locked `egui` dependencies) |
| Git | Yes | Source control |
| DualSense or DualSense Edge over **USB-C** | For live testing | Procedural haptics stream as 4-channel USB audio |
| Richard Burns Rally (NGP / RallySimFans) | For live testing | Live telemetry source (`UDP :6776`) |
| Zig **or** MinGW-w64 (`i686-w64-mingw32-gcc`) | Optional | Rebuild the 32-bit `StagePulse Plugin.dll` |
| Python 3.12+ (standard library only) | Optional | Packaging scripts and analysis snippets in `docs/rbr_telemetry_and_recordings.md` |

No `cmake`, `clang`, or extra system libraries are required on Windows.

### Install with winget (PowerShell)

```powershell
winget install Git.Git
winget install Microsoft.VisualStudio.2022.BuildTools --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
winget install Rustlang.Rustup

# Optional
winget install zig.zig
winget install Python.Python.3.13
```

Open a **new** terminal afterward so `PATH` refreshes, then initialize Rust:

```powershell
rustup default stable
rustup component add clippy rustfmt
rustc --version   # must be >= 1.95
```

> [!TIP]
> If running `python` opens the Microsoft Store, disable the stub alias under **Settings → Apps → Advanced app settings → App execution aliases**, or delete the stubs in `%LOCALAPPDATA%\Microsoft\WindowsApps`.

## Build and test

```powershell
git clone https://github.com/Detoii/StagePulse
cd StagePulse

cargo fmt --all -- --check
$env:RUSTFLAGS = "-D warnings"
cargo check --locked --workspace --all-targets
Remove-Item Env:RUSTFLAGS
cargo test --locked --workspace
cargo test --locked --release --workspace
cargo build --locked --release --bin stagepulse
.\target\release\stagepulse.exe
```

Run `cargo fmt --all` after Rust edits before repeating these checks. Keep both the debug and release test passes: CI runs the debug suite on Windows and Linux, and `debug_assertions` in `egui` catch UI bugs that release builds silently skip.

The compiled executable is `target\release\stagepulse.exe`. Recordings and their `.imu.csv` / `.ffb.csv` sidecars save to `%LOCALAPPDATA%\Detoii\StagePulse\data\recordings` independently of the launch directory. You can override or open this folder under **Overlay & Diagnostics → Recording & Replay** (click **Save Config** to persist changes); see [recording storage](getting_started.md#recording-storage) for `recordings_dir` details and moving older captures. Local, gitignored `.simrec` files in the checkout's `recordings\` directory unlock extra surface-classifier regression tests and are skipped automatically when absent.

Continue with the [Setup Guide](getting_started.md) for Windows Quadraphonic/Exclusive audio setup, RSF telemetry, and a quick bench test before driving.

## RBR setup

1. With RBR closed, open **RSF Launcher**, enable **Advanced options**, open **Telemetry**, and enable **UDP Telemetry** on `127.0.0.1:6776`. See [Enable RBR telemetry](getting_started.md#2-enable-rbr-telemetry) to verify the listen port and configure SimHub relay forwarding.
2. **Optional FFB/wheel bridge:** Copy `plugins\rbr-stagepulse\dist\StagePulse Plugin.dll` into `<RBR>\Plugins\` while RBR is closed. Because RBR is a 32-bit process, this DLL **must be 32-bit**. It streams to StagePulse on `127.0.0.1:6777`.
3. Always use launcher controls — never edit `RichardBurnsRally.ini` by hand.

### Rebuilding the plugin on Windows

`plugins/rbr-stagepulse/build.sh` requires `bash` plus either `zig` or `i686-w64-mingw32-gcc`. Without `bash`, build directly from `plugins\rbr-stagepulse` in PowerShell:

```powershell
New-Item -ItemType Directory -Force dist | Out-Null
zig cc -target x86-windows-gnu -shared -O2 -s -Wall -Wextra -o "dist\StagePulse Plugin.dll" stagepulse_rbr_plugin.c -lws2_32 -lwinmm
```

## Packaging releases locally

Run the Windows packaging script from the repository root using PowerShell 7 (`pwsh`) with Cargo and Python 3.9+ (`python`) on `PATH`. Both packages include `THIRD-PARTY-NOTICES.txt` alongside `stagepulse.exe`, and the script uses either a prebuilt plugin DLL from the step above, a path passed via `-PluginDllPath`, or `zig` on `PATH` to compile it automatically.

Build the portable `.zip` and (when Inno Setup 6 is installed) the `StagePulse-*-windows-x86_64-setup.exe` installer into `dist\windows\`:

```powershell
pwsh -NoProfile -File packaging\windows\build-packages.ps1 -Build
```

Tagged releases (`v*.*.*`) build both artifacts automatically in [release.yml](../.github/workflows/release.yml) using the 32-bit `StagePulse Plugin.dll` compiled in the Linux job.

## Headless diagnostics and HIL

Quit the GUI completely first via **Quit StagePulse**. Start with `--self-check`; the remaining commands drive a stationary USB-C controller and **overwrite existing HIL outputs**, so run them one at a time. See [Command-Line Diagnostics](diagnostics.md) for interpreting results, output paths, and backend overrides.

```powershell
.\target\release\stagepulse.exe --self-check

# Native USB-C with DSX closed
.\target\release\stagepulse.exe --hil-characterize --backend native
.\target\release\stagepulse.exe --hil-fifo-stability 10 4 --backend native

# Replace session.simrec with an existing capture (adjust path if recordings_dir is set)
$recordingsDir = Join-Path $env:LOCALAPPDATA 'Detoii\StagePulse\data\recordings'
.\target\release\stagepulse.exe --hil-replay "$recordingsDir\session.simrec" 5 12 "$recordingsDir\hil_replay_native.imu.csv" --backend native

# DSX only, after starting DSX and confirming DSX.Mod.v1 status is OK
.\target\release\stagepulse.exe --console --hil-dsx-verify
```

## Troubleshooting

- **`link.exe not found` or `LNK1181`:** The C++ build tools workload is missing; re-run the Visual Studio Build Tools installer with `Microsoft.VisualStudio.Workload.VCTools`.
- **Compiler or crate version errors:** The locked `egui` dependencies require stable **Rust 1.95+**. Run `rustup update stable` and `rustup default stable`.
- **Haptics go silent or stay at `~86 ms` Shared-mode latency:** Another application may hold the controller exclusively, or Exclusive mode may be disabled. Close DSX (or disable DSX Audio-to-Haptics), Steam Input remapping, and DS4Windows, and verify **Allow applications to take exclusive control of this device** is enabled under **Sound Settings → Properties → Advanced** for `~33 ms` WASAPI Exclusive Low-FIFO mode.
- **DSX on Windows:**
  - **`DSX v3 (DSX.Mod.v1)` / `Auto`:** Verified with Steam **DSX 3.2 Beta (`3.2.0.13+`, Steam `beta` branch)** with **Mod system (`use_mod_pipe`)** enabled and virtual output set to **Xbox 360** or **DualShock 4**.
  - **`DSX Legacy UDP (:6969)`:** Needed for older DSX `3.1.x` builds (which lack `\\.\pipe\DSX.Mod.v1`); enable **Incoming UDP (`use_incoming_udp`)** in DSX.
- **HUD overlay missing or frozen:** The Windows HUD runs in a transparent, click-through deferred viewport (`show_viewport_deferred` with `[0.0, 0.0, 0.0, 0.0]` clear color and a Win32 `WM_PAINT` anti-starvation watchdog). Run RBR in borderless or windowed mode rather than exclusive fullscreen.
- **Runtime logs:** GUI launches tee warnings, GPU/`wgpu` adapter diagnostics, audio/controller transitions, and deferred HUD paint/stall logs to `%LOCALAPPDATA%\Detoii\StagePulse\data\stagepulse.log` (override verbosity with `RUST_LOG`).

For the full first-run checklist, see the [Setup Guide](getting_started.md). For platform coverage and release acceptance criteria, see the [Tested Compatibility Matrix](compatibility_matrix.md). Linux users should follow the [Linux build guide](building_linux.md).
