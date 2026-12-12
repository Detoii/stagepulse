# Building & Running StagePulse on Linux

StagePulse runs natively on Linux while RBR runs under Wine/Proton. It uses PipeWire for controller audio and hidraw for adaptive triggers, LEDs, and input feedback.

## Dependencies

Debian 12 (Bookworm) is the minimum Linux release target. The supported baseline for prebuilt packages and the AppImage is host glibc 2.36 or newer and PipeWire 0.3.50 or newer. Debian 12 provides glibc 2.36 and PipeWire 0.3.65 in its standard repositories.

Install Rust through [rustup](https://rustup.rs/) and use a stable compiler **1.95 or newer** with the current lockfile:

```bash
rustup update stable
rustup default stable
rustup component add rustfmt
rustc --version
```

On Debian/Ubuntu, install the native build dependencies used by CI:

```bash
sudo apt-get update
sudo apt-get install -y git build-essential pkg-config libclang-dev libpipewire-0.3-dev libudev-dev libwayland-dev libxkbcommon-dev
```

On other distributions, install the equivalent C toolchain, pkg-config, libclang, and PipeWire/udev/Wayland/xkbcommon development packages. A running PipeWire desktop session and graphics drivers supported by wgpu are required to run the GUI/audio. `pavucontrol` is useful for choosing the controller's audio profile.

## Build and run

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

After Rust edits, run `cargo fmt --all` before repeating these checks. CI runs the debug tests on Linux and Windows. Keep both local passes because debug assertions in egui can catch issues that release tests miss.

Recordings and their `.imu.csv` / `.ffb.csv` sidecars default to `$XDG_DATA_HOME/stagepulse/recordings` (normally `~/.local/share/stagepulse/recordings`), regardless of the launch directory. Under **Overlay & Diagnostics → Recording & Replay**, enter an absolute folder path and click **Apply Folder**, then **Save Config**, or use **Open recordings folder** (requires `xdg-open`) to find your sessions. See [recording storage](getting_started.md#recording-storage) for the `recordings_dir` setting, restoring the default, and moving older files. Some additional regression checks use local, ignored recordings in the checkout and skip when those files are absent.

## Controller access

Install the supplied udev rules once, then unplug/reconnect the controller:

```bash
sudo cp packaging/70-stagepulse-dualsense.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
sudo udevadm trigger
```

The rules grant active desktop-session access to both Sony IDs: DualSense `054c:0ce6` and Edge `054c:0df2`. Run StagePulse as your normal desktop user, in that session.

For USB haptics, select the controller's **Pro Audio** or **Direct 4ch** profile in your desktop audio settings or `pavucontrol`. StagePulse must show an active **48000 Hz, 4 ch** endpoint. Leave your speakers/headphones as the normal desktop output.

Continue with the [first-run guide](getting_started.md) for RSF telemetry, backend selection, bench checks, and troubleshooting. Native Wayland overlays use `wlr-layer-shell` where available; X11/GNOME use the viewport fallback.

## Optional RBR plugin

With Zig or the 32-bit MinGW-w64 C compiler (`i686-w64-mingw32-gcc`) installed:

```bash
bash plugins/rbr-stagepulse/build.sh
```

This produces `plugins/rbr-stagepulse/dist/StagePulse Plugin.dll`. With RBR closed, copy it into the game's `Plugins/` directory, including when the game runs under Wine/Proton. It is a **32-bit Windows DLL**, not a native Linux library. See the [bridge setup](getting_started.md#6-optional-ffbwheel-bridge).

## Packaging Linux releases locally

Packaging requires Python 3.9+ and Cargo. The script generates `THIRD-PARTY-NOTICES.txt` from the locked Linux dependencies and installs it under `/usr/share/licenses/stagepulse/` in each package. It also creates `StagePulse-<version>-rbr-plugin.zip` with the DLL and its BSD license.

The packaging script builds the plugin with Zig or MinGW-w64 if the DLL is missing. With `nfpm` and `appimagetool` available (or using `--skip-nfpm` / `--skip-appimage`), you can build `.deb`, `.rpm`, `.pkg.tar.zst`, and `.AppImage` artifacts into `dist/linux/`:

```bash
bash packaging/linux/build-packages.sh --build
```

CI builds and tests the Linux release in a Debian 12 container and checks the binary's glibc symbol requirements before packaging. The AppImage uses the host's PipeWire and udev libraries. When `zsyncmake` is installed, the AppImage embeds `gh-releases-zsync` update metadata (`.upd_info`) and `X-AppImage-Version` and emits a matching `.AppImage.zsync` file for **Gear Lever** (`Source: Default`) and **AppImageUpdate**. The [release workflow](../.github/workflows/release.yml) packages tagged builds (`v*.*.*`).

## Headless diagnostics and HIL

Quit the GUI first. Start with the environment check. The remaining examples drive a stationary controller over USB and **overwrite existing HIL outputs**. Run them individually. The [diagnostics guide](diagnostics.md) explains the results, output paths and backend overrides.

```bash
./target/release/stagepulse --self-check

# Native USB with DSX closed
./target/release/stagepulse --hil-characterize --backend native
./target/release/stagepulse --hil-fifo-stability 10 4 --backend native

# Replace session.simrec with an existing file. Use your custom folder if configured.
recordings_dir="${XDG_DATA_HOME:-$HOME/.local/share}/stagepulse/recordings"
./target/release/stagepulse --hil-replay "$recordings_dir/session.simrec" 5 12 "$recordings_dir/hil_replay_native.imu.csv" --backend native

# DSX only, after starting DSX and confirming DSX.Mod.v1 status is OK
./target/release/stagepulse --hil-dsx-verify
```

See the [HIL characterization report](dualsense_hil_report.md) for measured DualSense Edge results and the [tested compatibility matrix](compatibility_matrix.md) for release acceptance status across controllers, DSX modes, display stacks, and lifecycle scenarios. Do not manually edit `RichardBurnsRally.ini`. Enable UDP telemetry through the RSF launcher as described in the first-run guide.
