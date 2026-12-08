# Building & Running StagePulse on Linux

StagePulse runs natively on Linux while RBR runs under Wine/Proton. It uses PipeWire for controller audio and hidraw for adaptive triggers, LEDs, and input feedback.

## Dependencies

Install Rust through [rustup](https://rustup.rs/) and use a stable compiler **1.95 or newer** with the current lockfile:

```bash
rustup update stable
rustup default stable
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
RUSTFLAGS="-D warnings" cargo check --locked --workspace --all-targets
cargo test --locked --release --workspace
cargo build --locked --release --bin stagepulse
./target/release/stagepulse
```

Recordings default to `$XDG_DATA_HOME/stagepulse/recordings` (normally `~/.local/share/stagepulse/recordings`), regardless of the launch directory. Change the folder under **Overlay & Diagnostics → Recording & Replay**. Some additional regression checks use local, ignored recordings in the checkout and skip when those files are absent.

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

## Headless diagnostics and HIL

Quit the GUI first so controller/audio resources are free. The self-check reports the environment; HIL commands actively drive the controller.

```bash
./target/release/stagepulse --self-check
./target/release/stagepulse --hil-characterize "recordings/hil_lab_run"
./target/release/stagepulse --hil-replay "recordings/<file>.simrec" <start_s> <dur_s> "recordings/<out>.imu.csv"
```

Do not manually edit `RichardBurnsRally.ini`. Enable UDP telemetry through the RSF launcher as described in the first-run guide.
