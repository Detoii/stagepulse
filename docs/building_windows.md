# Building & Running StagePulse on Windows

StagePulse builds natively on Windows (`x86_64-pc-windows-msvc`). On Windows it uses native WASAPI Exclusive (`I16`, 4-ch `48 kHz`, `3.0 ms` period + `4 ms` low-FIFO bounce, MMCSS `Pro Audio`) with automatic `cpal` WASAPI Shared fallback for USB audio haptics, `SO_EXCLUSIVEADDRUSE` on RBR UDP `:6776`, and `hidapi` (`windows-native`) for HID. The Linux-only pieces (PipeWire, Wayland layer-shell, `libudev`, `process_vm_readv`) are not compiled.

## 1. Dependencies

| Dependency | Required | Purpose |
|---|---|---|
| Visual Studio 2022 Build Tools, "Desktop development with C++" workload (MSVC + Windows SDK) | Yes | Linker and C runtime for Rust's MSVC target |
| Rust (via `rustup`), stable, **1.95+** (required by the current locked egui dependencies) | Yes | Compiler and cargo |
| Git | Yes | Source control |
| DualSense / DualSense Edge over **USB** | For live testing | Haptics are streamed as 4-ch USB audio |
| Richard Burns Rally (NGP / RallySimFans) | For live testing | Telemetry source (UDP `:6776`) |
| Zig **or** MinGW-w64 (`i686-w64-mingw32-gcc`) | Optional | Rebuild the 32-bit `StagePulse Plugin.dll` |
| Python 3.12+ (standard library only) | Optional | Analysis snippets in `docs/rbr_telemetry_and_recordings.md` |

No `cmake`, `clang`, or extra system libraries are needed on Windows.

### Install with winget (PowerShell)

```powershell
winget install Git.Git
winget install Microsoft.VisualStudio.2022.BuildTools --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
winget install Rustlang.Rustup
# optional
winget install zig.zig
winget install Python.Python.3.13
```

Open a **new** terminal afterwards so `PATH` updates, then:

```powershell
rustup default stable
rustup component add clippy rustfmt
rustc --version   # must be >= 1.95
```

> If `python` opens the Microsoft Store, disable the alias under Settings → Apps → Advanced app settings → App execution aliases, or delete the stubs in `%LOCALAPPDATA%\Microsoft\WindowsApps`.

## 2. Build & test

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
```

After Rust edits, run `cargo fmt --all` before repeating these checks. CI runs the debug tests on Linux and Windows. Keep both local passes because debug assertions in egui can catch issues that release tests miss.

The binary is `target\release\stagepulse.exe`. Recordings and their `.imu.csv` / `.ffb.csv` sidecars default to `%LOCALAPPDATA%\Detoii\StagePulse\data\recordings`, independently of the launch directory. Under **Overlay & Diagnostics → Recording & Replay**, enter an absolute folder path and click **Apply Folder**, then **Save Config**, or use **Open recordings folder** to find your sessions. See [recording storage](getting_started.md#recording-storage) for the `recordings_dir` setting, restoring the default, and moving older files. Recording files remain gitignored if you keep them in the checkout.

Some additional regression checks validate against local, ignored `recordings\*.simrec` files and skip when those files are absent. Continue with the [first-run guide](getting_started.md) for controller/audio setup, RSF telemetry, and a bench test before driving.

## 3. Headless diagnostics & HIL

Quit the GUI first. Start with the environment check. The remaining examples drive a stationary controller over USB and **overwrite existing HIL outputs**. Run them individually. The [diagnostics guide](diagnostics.md) explains the results, output paths and backend overrides.

```powershell
.\target\release\stagepulse.exe --self-check

# Native USB with DSX closed
.\target\release\stagepulse.exe --hil-characterize --backend native
.\target\release\stagepulse.exe --hil-fifo-stability 10 4 --backend native

# Replace session.simrec with an existing file. Use your custom folder if configured.
$recordingsDir = Join-Path $env:LOCALAPPDATA 'Detoii\StagePulse\data\recordings'
.\target\release\stagepulse.exe --hil-replay "$recordingsDir\session.simrec" 5 12 "$recordingsDir\hil_replay_native.imu.csv" --backend native

# DSX only, after starting DSX and confirming DSX.Mod.v1 status is OK
.\target\release\stagepulse.exe --console --hil-dsx-verify
```

## 4. RBR setup

1. In RSF Launcher, enable **Advanced options**, open **Telemetry**, and enable **UDP Telemetry** with IP **127.0.0.1** and port **6776**. Follow the [first-run guide](getting_started.md#2-enable-rbr-telemetry) to check the StagePulse listen port and share telemetry with other apps.
2. Optional FFB bridge: copy `plugins\rbr-stagepulse\dist\StagePulse Plugin.dll` into RBR's `Plugins\` folder. RBR is a 32-bit process, so this DLL **must be 32-bit**. The plugin sends UDP packets to StagePulse at `127.0.0.1:6777`.
3. Use the launcher controls; do not manually edit `RichardBurnsRally.ini`.

### Rebuilding the plugin on Windows

`plugins/rbr-stagepulse/build.sh` needs bash and either `zig` or `i686-w64-mingw32-gcc`. Without bash, run the equivalent command from `plugins\rbr-stagepulse`:

```powershell
New-Item -ItemType Directory -Force dist | Out-Null
zig cc -target x86-windows-gnu -shared -O2 -s -Wall -Wextra -o "dist\StagePulse Plugin.dll" stagepulse_rbr_plugin.c -lws2_32 -lwinmm
```

### Packaging Windows releases locally

Run the packaging script from the repository root using PowerShell 7 (`pwsh`) with Cargo and Python 3.9+ (`python`) on `PATH`. Both packages include `THIRD-PARTY-NOTICES.txt` alongside the executable. It needs the plugin DLL from the previous step, a path supplied with `-PluginDllPath`, or Zig on `PATH` to build it automatically.

To build the portable `.zip` and (when Inno Setup 6 is installed) the `StagePulse-*-windows-x86_64-setup.exe` installer into `dist\windows\`:

```powershell
pwsh -NoProfile -File packaging\windows\build-packages.ps1 -Build
```

Tagged releases (`v*.*.*`) build both artifacts automatically in `.github/workflows/release.yml` using the 32-bit `StagePulse Plugin.dll` built in the Linux job.

## 5. Troubleshooting

- `link.exe not found` / `LNK1181`: the C++ build tools workload is missing. Re-run the VS Build Tools installer.
- Compiler/version errors: the current locked egui dependencies require Rust **1.95+**. Run `rustup update stable` and `rustup default stable`.
- Haptics go silent or stay at `~86 ms` Shared-mode latency: another app may hold the controller exclusively, or Exclusive mode may be disabled. Close DSX (or turn DSX Audio-to-Haptics off), Steam Input remapping, and DS4Windows, and ensure **Allow applications to take exclusive control of this device** is enabled under Windows Sound Settings → Properties → Advanced for `~33 ms` WASAPI Exclusive Low-FIFO mode (otherwise StagePulse falls back to Shared mode).
- Using DSX on Windows:
  - **`DSX v3 (DSX.Mod.v1)` / `Auto`:** Verified with Steam **DSX 3.2 Beta (`3.2.0.13+`, Steam `beta` branch)** with **Mod system (`use_mod_pipe`)** enabled in DSX.
  - **`DSX Legacy UDP (:6969)`:** Required for older DSX `3.1.x` builds (which do not expose `\\.\pipe\DSX.Mod.v1`); enable **Incoming UDP (`use_incoming_udp`)** in DSX.
- HUD overlay missing or frozen: it uses a transparent click-through deferred viewport (`show_viewport_deferred` with `[0.0, 0.0, 0.0, 0.0]` clear color and a Win32 `WM_PAINT` anti-starvation guard). Run RBR in borderless/windowed mode, not exclusive fullscreen.
- Runtime logs on Windows: GUI sessions write warnings, GPU adapter/wgpu diagnostics, audio/controller status transitions, and deferred HUD paint/stall logs to `%LOCALAPPDATA%\Detoii\StagePulse\data\stagepulse.log` (override verbosity with `RUST_LOG`).

For the complete setup and symptom checklist, see [First Run & Troubleshooting](getting_started.md). For tested vs. open Windows/Linux combinations and release sign-off criteria, see the [Tested Compatibility Matrix](compatibility_matrix.md). Linux users should use the [Linux build guide](building_linux.md).
