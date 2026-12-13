# Building StagePulse on Linux

StagePulse runs natively on Linux while Richard Burns Rally runs under Wine or Proton. It drives controller haptics directly through PipeWire (`48 kHz`, 4-channel `F32LE` with a `4 ms` low-FIFO startup bounce) and handles adaptive triggers, LEDs, and IMU input over `hidraw`.

## Dependencies

Prebuilt Linux packages and AppImages target **Debian 12 (Bookworm)** as the minimum baseline (**glibc 2.36+** and **PipeWire 0.3.50+**; Debian 12 ships glibc 2.36 and PipeWire 0.3.65).

Install a stable **Rust 1.95+** toolchain via [rustup](https://rustup.rs/) to match the checked-in lockfile:

```bash
rustup update stable
rustup default stable
rustup component add rustfmt
rustc --version
```

On Debian or Ubuntu, install the native build dependencies used by CI:

```bash
sudo apt-get update
sudo apt-get install -y git build-essential pkg-config libclang-dev libpipewire-0.3-dev libudev-dev libwayland-dev libxkbcommon-dev
```

On other distributions, install the equivalent C toolchain, `pkg-config`, `libclang`, and PipeWire/udev/Wayland/xkbcommon development headers. Running the GUI and haptics requires an active PipeWire desktop session and graphics drivers supported by `wgpu`. Installing `pavucontrol` is also handy for switching the controller's audio profile.

## Build and test

```bash
git clone https://github.com/Detoii/StagePulse
cd StagePulse

cargo fmt --all -- --check
RUSTFLAGS="-D warnings" cargo check --locked --workspace --all-targets
cargo test --locked --workspace
cargo test --locked --release --workspace
cargo build --locked --release --bin stagepulse
./target/release/stagepulse
```

Run `cargo fmt --all` after Rust edits before repeating these checks. Keep both the debug and release test passes: CI runs the debug suite on Linux and Windows, and `debug_assertions` in `egui` catch UI bugs that release builds silently skip.

Recordings and their `.imu.csv` / `.ffb.csv` sidecars save to `$XDG_DATA_HOME/stagepulse/recordings` (normally `~/.local/share/stagepulse/recordings`) independently of the launch directory. You can override or open this folder under **Overlay & Diagnostics → Recording & Replay** (click **Save Config** to persist changes); see [recording storage](getting_started.md#recording-storage) for `recordings_dir` details and moving older captures. Local, gitignored `.simrec` files in the checkout's `recordings/` directory unlock extra surface-classifier regression tests and are skipped automatically when absent.

## Controller access

Install the supplied udev rules once, then unplug and reconnect the controller:

```bash
sudo cp packaging/70-stagepulse-dualsense.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
sudo udevadm trigger
```

The rules grant active desktop-session HID access to both Sony USB IDs: standard DualSense (`054c:0ce6`) and DualSense Edge (`054c:0df2`). Run StagePulse as your normal desktop user in that session.

For 4-channel USB haptics, set the controller's profile to **Pro Audio** or **Direct 4ch** in your desktop sound settings or `pavucontrol` so StagePulse sees an active **`48000 Hz, 4 ch`** endpoint. Leave your speakers or headphones as the default desktop output.

To reproduce the maintainer's low-latency Linux audio setup (`~34 ms` end-to-end on DualSense Edge), follow the [low-latency PipeWire setup guide](linux_low_latency_audio.md) — it covers `pipewire` group realtime permissions, service limits, a 128-frame controller quantum, DualSense ALSA buffering (WirePlumber 0.5+ and 0.4), verification, and rollback.

Continue with the [Setup Guide](getting_started.md) for RSF telemetry, backend selection, bench tests, and troubleshooting. Native Wayland overlays use `wlr-layer-shell` where supported; X11 and GNOME fall back to the secondary viewport host.

## Optional RBR plugin

With Zig or the 32-bit MinGW-w64 C compiler (`i686-w64-mingw32-gcc`) installed, build the companion RBR bridge:

```bash
bash plugins/rbr-stagepulse/build.sh
```

This outputs `plugins/rbr-stagepulse/dist/StagePulse Plugin.dll`. Even on Linux, this is a **32-bit Windows DLL** loaded by RBR inside Wine/Proton — copy it into `<RBR>/Plugins/` while RBR is closed. Never edit `RichardBurnsRally.ini` by hand; see [the FFB/wheel bridge guide](getting_started.md#6-optional-ffbwheel-bridge) for details.

## Packaging releases locally

Local packaging requires Python 3.9+ and Cargo. The script generates `THIRD-PARTY-NOTICES.txt` from the locked Linux dependencies (installed to `/usr/share/licenses/stagepulse/` in each package), builds `StagePulse Plugin.dll` via Zig or MinGW-w64 if missing, and emits `StagePulse-<version>-rbr-plugin.zip` alongside the binary packages.

With `nfpm` and `appimagetool` on `PATH` (or passing `--skip-nfpm` / `--skip-appimage`), build `.deb`, `.rpm`, `.pkg.tar.zst`, and `.AppImage` artifacts into `dist/linux/`:

```bash
bash packaging/linux/build-packages.sh --build
```

CI builds and tests Linux releases inside a Debian 12 container and checks the binary's glibc symbol versions before packaging. The AppImage uses the host's PipeWire and udev libraries; when `zsyncmake` is installed, it embeds `gh-releases-zsync` update metadata (`.upd_info`) and `X-AppImage-Version` and emits a matching `.AppImage.zsync` file for **Gear Lever** (`Default` source) and **AppImageUpdate**. Tagged builds (`v*.*.*`) are packaged automatically by [release.yml](../.github/workflows/release.yml).

## Headless diagnostics and HIL

Quit the GUI completely first via **Quit StagePulse**. Start with `--self-check`; the remaining commands drive a stationary USB-C controller and **overwrite existing HIL outputs**, so run them one at a time. See [Command-Line Diagnostics](diagnostics.md) for interpreting results, output paths, and backend overrides.

```bash
./target/release/stagepulse --self-check

# Native USB-C with DSX closed
./target/release/stagepulse --hil-characterize --backend native
./target/release/stagepulse --hil-fifo-stability 10 4 --backend native

# Replace session.simrec with an existing capture (adjust path if recordings_dir is set)
recordings_dir="${XDG_DATA_HOME:-$HOME/.local/share}/stagepulse/recordings"
./target/release/stagepulse --hil-replay "$recordings_dir/session.simrec" 5 12 "$recordings_dir/hil_replay_native.imu.csv" --backend native

# DSX only, after starting DSX and confirming DSX.Mod.v1 status is OK
./target/release/stagepulse --hil-dsx-verify
```

See the [DualSense Edge HIL Report](dualsense_hil_report.md) for measured reference results and the [Tested Compatibility Matrix](compatibility_matrix.md) for current OS, controller, DSX, and display-stack coverage.
