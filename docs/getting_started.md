# First Run & Troubleshooting

StagePulse supports **ReRBR** and **Richard Burns Rally with NGP**, including RallySimFans. Start with a DualSense or DualSense Edge over **USB** for 4-channel procedural audio haptics. DSX is optional for this setup.

## 1. Install or build, then launch

Download a prebuilt package from [GitHub Releases](https://github.com/Detoii/StagePulse/releases), or build from source using the [Windows build guide](building_windows.md) or [Linux build guide](building_linux.md) (Rust **1.95+** with the current lockfile):

- **Windows:** Run the installer (`StagePulse-*-windows-x86_64-setup.exe`) or extract the portable `.zip` and launch `stagepulse.exe`.
- **Linux:** The prebuilt release baseline is glibc 2.36+ and PipeWire 0.3.50+.
  - **AppImage (including Arch, SteamOS, and Bazzite):** Download `StagePulse-*-x86_64.AppImage`, mark it executable (`chmod +x`), and launch it or open it in **Gear Lever** or **AppImageUpdate**. The AppImage embeds GitHub `zsync` update metadata (`Default` source in Gear Lever) and `X-AppImage-Version` for automatic delta updates.
  - **Debian 12+, Ubuntu 24.04+, Mint 22+, or Pop!_OS 24.04+:** `sudo apt install ./stagepulse_*_amd64.deb` (installs udev rules and desktop entry automatically).
  - **Fedora / Nobara / openSUSE:** `sudo dnf install ./stagepulse-*-1.x86_64.rpm` (or `zypper install`).
  - **Arch / CachyOS / EndeavourOS (native):** `sudo pacman -U ./stagepulse-*-1-x86_64.pkg.tar.zst`.

If building from source, launch the compiled binary directly (recordings are stored in your user data directory, independently of the launch directory):

```powershell
# Windows PowerShell, from the StagePulse checkout
.\target\release\stagepulse.exe
```

```bash
# Linux, from the StagePulse checkout
./target/release/stagepulse
```

Leave your normal speakers/headphones as the desktop audio output. StagePulse selects the controller's haptic audio endpoint separately.

## 2. Enable live telemetry

### ReRBR

In the ReRBR launcher, open **Settings → Telemetry**, enable **Send NGP telemetry**, and set **Address** to `127.0.0.1:6776`. For a command-line drive, pass `--telemetry-udp 127.0.0.1:6776` to `rbr-standalone --live`.

Start a live drive. ReRBR sends the same 664-byte NGP packets as original RBR during driving. The stream stops during pause and at the end of the drive. ReRBR replay playback sends no packets. To revisit a drive in StagePulse, record it live and open the resulting `.simrec` in Session Replay.

StagePulse estimates wheel speed and surfaces from UDP. ReRBR does not supply the optional RBR plugin's raw steering torque, wheel angular velocities or surface IDs. Skip the DLL installation.

### RallySimFans and other NGP installations

Close RBR before changing launcher settings. In **RSF Launcher**, enable **Advanced options** if necessary, open **Telemetry**, and enable **UDP Telemetry** with:

| Setting | Value |
|---|---|
| IP address | `127.0.0.1` |
| UDP port | `6776` |

These are the launcher settings documented by the [RBR UDP telemetry logger](https://github.com/mika-n/RBRUDPTelemetryLogger). Use the launcher controls; do not manually edit `RichardBurnsRally.ini`. Other NGP distributions need the equivalent UDP telemetry output enabled through their supported configuration interface. Unmodified RBR does not provide this NGP stream.

### StagePulse settings for either game

In StagePulse, open **Overlay & Diagnostics** and find **RBR / ReRBR UDP & Relay**. Leave **Listen Port** at `6776`, leave relay targets empty initially, and click **Apply UDP / Relay**. The card should show **Listening on UDP port 6776**. This means the socket is ready; live telemetry starts when you enter a stage.

Only one application should listen on this port. To also feed SimHub or a dashboard, keep the game sending to StagePulse on `6776`, configure the other application to listen on a different port (for example `6778`), and set StagePulse's **Relay Targets (CSV)** to `127.0.0.1:6778`. Separate multiple targets with commas. Never relay back to StagePulse's own listen port.

If applying a new port fails, StagePulse displays the error and continues listening on its previous port. If the initial port is occupied, free it or choose an unused port in both the launcher and StagePulse, then click **Apply UDP / Relay** again.

## 3. Connect the controller and audio

In **Overlay & Diagnostics**:

1. Under **Controller Backend & DSX Integration**, select **Native Direct (HID + 4-ch PCM)** for the initial USB test. Close competing controller output/remapping apps for this test. StagePulse does not provide virtual Xbox controller emulation in Native Direct mode.
2. Check that the controller status shows **Native USB** rather than **Disconnected**.
3. Under **4-Channel Procedural Audio Output**, leave **Audio Device** on **Auto (DualSense / DSX 4-ch)**, or select the controller endpoint marked **[4ch 48k]**. Click **Apply / Reconnect Audio**.
4. Check that **Active:** identifies the controller audio device at **48000 Hz, 4 ch**. If it does not, use the platform audio setup below.

### Windows audio

In Windows Sound settings, open the controller playback device (often named **Wireless Controller**). Use the classic playback-device **Configure** dialog to select **Quadraphonic** where available, disable **Audio Enhancements** and **Spatial Sound**, and keep **Allow applications to take exclusive control of this device** enabled (under **Properties → Advanced**) so StagePulse can use its `~33 ms` WASAPI Exclusive Low-FIFO mode (otherwise it falls back to `~86 ms` Shared mode; note Exclusive mode claims the controller's audio jack while StagePulse is active). Return to StagePulse, click **Refresh Devices**, choose the controller endpoint, and reconnect audio.

### Linux audio and permissions

Install the supplied [udev rules](building_linux.md#controller-access) for both controller models, then reconnect the USB cable. Run StagePulse as your normal desktop user.

Use your desktop's audio settings or `pavucontrol` to select the controller's **Pro Audio** or **Direct 4ch** profile, depending on what your system exposes. A stereo/mono profile hides the VCM channels. Return to StagePulse, refresh devices, and reconnect audio. PipeWire must be running in the same user session.

## 4. Check haptics, then drive

Open **Tactile Tuning** and start with a modest master gain. In **Bench & IMU Calibration**, try **FL Lock** and **RR Spin** under **Instant Wheel-Slip Pulses**. The controller should vibrate and the VCM meters should respond. Press **Stop** after testing. A responding meter alone confirms synthesis; feeling the pulse also confirms the audio route.

Return to **Live Telemetry**, select **RBR (NGP) / ReRBR** as the source, then start a live stage. Speed, wheel slip, and suspension readings should update while driving. The optional FFB bridge below is not required for this test.

Enable **HUD Overlay** if desired. On Windows/X11, use borderless or windowed RBR. Linux compositors with `wlr-layer-shell` use the native overlay; GNOME uses the viewport fallback, whose fullscreen placement/click-through behavior depends on the desktop. If the HUD is hidden, check RBR detection and **Auto-Hide When No RBR / ReRBR Game Window** in the overlay settings.

Click **Save Config** to persist your choices. Settings live in the OS user config directory; the save confirmation shows the exact path. Linux normally uses `~/.config/stagepulse/config.toml`; Windows uses `%APPDATA%\Detoii\StagePulse\config\config.toml`.

### Recording storage

Recording is optional: under **Overlay & Diagnostics → Recording & Replay**, enable **Auto-record live runs** or use **Record .simrec Session**. Sessions and their `.imu.csv` / `.ffb.csv` sidecars use these default folders, independently of the launch directory:

| OS | Default recordings directory |
|---|---|
| Linux | `$XDG_DATA_HOME/stagepulse/recordings`, or `~/.local/share/stagepulse/recordings` when unset or empty |
| Windows | `%LOCALAPPDATA%\Detoii\StagePulse\data\recordings` |

Enter an absolute path in **Recordings directory**, click **Apply Folder**, then **Save Config** to persist the override. **Use Default** (or applying an empty field) restores the standard location; save the config to keep that choice. **Current folder** shows the applied location, and **Open recordings folder** creates it if necessary and opens it in your file manager (`xdg-open` on Linux, Explorer on Windows).

To edit `config.toml` directly, quit StagePulse first and set the top-level `recordings_dir` key before any `[table]` headers. Use a full path, for example:

```toml
# Linux example
recordings_dir = "/home/alex/Rally recordings"
```

```toml
# Windows example: TOML single quotes preserve backslashes
recordings_dir = 'D:\Rally recordings'
```

Omit the key to use the default. Relative paths and an empty string in the TOML setting are invalid; shell shortcuts such as `~`, `$HOME`, and `%LOCALAPPDATA%` are not expanded in a custom path.

Changing the folder refreshes replay discovery immediately. The replay list reads `.simrec` files directly from the applied folder; an active recording finishes in its original folder, and subsequent sessions use the new one. Existing files are not moved automatically: copy older `.simrec` files and their matching `.imu.csv` / `.ffb.csv` sidecars from the checkout's `recordings/` folder into the new folder, keeping their shared filenames, or select the old folder by its absolute path.

`--hil-dsx-verify` and `--hil-characterize` use the configured folder when their output path is omitted (`hil_dsx_verify.csv` and `hil_lab/`, respectively). The FIFO probes also default there (`hil_fifo_reopen.csv` and `hil_fifo_stability.csv`). `--hil-replay` requires explicit input and output paths. All explicit CLI paths are used as supplied; relative paths resolve from the terminal's working directory. See the [Linux](building_linux.md#headless-diagnostics-and-hil) and [Windows](building_windows.md#3-headless-diagnostics--hil) HIL examples.

Closing the window normally hides StagePulse to the tray. Use **Quit StagePulse** in the app or tray menu to stop it and release controller/audio resources.

## 5. Bluetooth and DSX

> [!WARNING]
> **Use a wired USB-C connection whenever possible.** HIL measurements on a DualSense Edge show `33.0–36.0 ms` end-to-end latency over USB-C (Native Direct or DSX v3 with loopback off), compared to **`~82–97 ms`** with Native Bluetooth `0x31` legacy rumble and **`~187–196 ms`** with DSX Linux Virtual DualSense 4-ch audio over Bluetooth.

| Connection/backend | Expected haptics | Setup |
|---|---|---|
| Native Direct, USB | 4-channel procedural PCM | HID access and a 4-channel controller audio endpoint |
| Native Direct, Bluetooth | Legacy rumble fallback plus native adaptive triggers/LEDs | Bluetooth HID access; no native 4-channel USB audio |
| DSX v3 | Procedural PCM when a suitable audio endpoint is exposed; otherwise DSX haptic preset fallback | Windows DSX **3.2 Beta, 3.2.0.13+**, with **Mod system / use_mod_pipe** enabled; or a compatible DSX Linux socket |
| DSX Legacy UDP | USB PCM when available; DSX fallback otherwise | Older Windows DSX **3.1.x**: enable **Incoming UDP / use_incoming_udp** (default port `6969`) |

For DSX, select **Auto**, **DSX v3**, or **DSX Legacy UDP** as appropriate (you can start StagePulse first in **Auto** or **DSX v3** and launch DSX afterward). Keep **Use DSX Type=10 Haptics when 4-ch USB audio is unavailable (BT)** enabled for preset fallback; DSX Bluetooth haptics depend on DSX/DSX+ capabilities. Check the controller status for the backend actually selected. Disable DSX **Audio-to-Haptics** loopback — besides preventing desktop music/browser audio from mixing into the controller, HIL testing on Linux confirmed that keeping `DSX_Persistent` loopback active blocks the PipeWire low-FIFO bounce and adds `+28–30 ms` of latency (`64 ms` vs `35–36 ms`). DSX manages virtual-controller emulation and game bindings separately.

On Windows **DSX 3.2 Beta (`3.2.0.13+`)**, set DSX's virtual controller mode to **Xbox 360** or **DualShock 4** for full `DSX.Mod.v1` adaptive triggers, LEDs, and WASAPI 4-ch VCMs:
- **DSX `Native mode` (`Output off`):** DSX does not forward `DSX.Mod.v1` triggers or LEDs (only WASAPI 4-ch VCMs work). Close DSX for **Native Direct**, or switch DSX to **Xbox 360 / DualShock 4**.
- **DSX `Virtual DualSense`:** `DSX.Mod.v1` overrides do not apply in DSX `3.2.0.13`, and DSX audio conflicts with StagePulse's WASAPI Exclusive stream (`AudioDeviceExclusiveLock`).
- **Avoid `Native Direct` while DSX is emulating:** StagePulse pauses Native LEDs whenever DSX is open (unless *Yield Native LEDs to DSX* is unchecked), and DSX emulation writes overwrite Native trigger effects (`SlopeFeedback` chatters/vibrates).

For current hardware/OS/DSX test coverage, see the [Tested Compatibility Matrix](compatibility_matrix.md).

## 6. Optional FFB/wheel bridge (original RBR only)

The passive **32-bit** `StagePulse Plugin.dll` adds raw FFB, continuous wheel angular velocity, and per-wheel surface IDs. Pure NGP UDP works without it.

Prebuilt releases include `StagePulse Plugin.dll` (inside `rbr-plugin\` on Windows, `/usr/share/stagepulse/` in Linux `.deb`/`.rpm`/`.pkg.tar.zst` packages, and as a standalone file on [GitHub Releases](https://github.com/Detoii/StagePulse/releases)). To build it from source instead, use the [Windows commands](building_windows.md#rebuilding-the-plugin-on-windows) or, on Linux, run `bash plugins/rbr-stagepulse/build.sh` with Zig or `i686-w64-mingw32-gcc` installed. With RBR closed, copy **`StagePulse Plugin.dll`** into the game's **`Plugins/`** folder. The plugin sends to `127.0.0.1:6777`; the StagePulse diagnostics card should identify the plugin bridge when a stage is running. On Linux, the memory-reading fallback may be available instead.

## Troubleshooting

| Symptom | Check |
|---|---|
| Controller **Disconnected** | USB data cable/Bluetooth pairing, Linux udev permissions, and the selected backend. For DSX, confirm its Mod system or Incoming UDP option. |
| Meters move but USB haptics are silent | Controller endpoint exposes 4 channels; correct audio device selected; reconnect audio; close competing output apps or configure DSX. |
| Telemetry stays still | Select the RBR source, enter a stage, check the launcher IP/port, and check the displayed listen port/error. If Windows Firewall prompts, allow the required game/telemetry and StagePulse traffic for your trusted setup. |
| Another telemetry app stops working | Give that app its own port and relay to it from StagePulse. |
| Haptics stop when starting RBR | Check Steam Input/DS4Windows/DSX ownership and audio-device status; try **Apply / Reconnect Audio**. |
| HUD absent | Check **HUD Overlay**, RBR detection, monitor selection, and windowed/borderless mode on viewport backends. |
| Recordings absent | Enable recording, check the current folder in **Recording & Replay**, and use **Open recordings folder**. For older sessions, copy them into that folder or apply their existing folder. |

For a text diagnostic report, quit StagePulse first and run `--self-check` from a terminal:

```powershell
.\target\release\stagepulse.exe --self-check
```

```bash
./target/release/stagepulse --self-check
```

This reports controller/audio availability and DSX/overlay detection. On Windows, GUI launches also write diagnostic logs and panic traces to `%LOCALAPPDATA%\Detoii\StagePulse\data\stagepulse.log`. HIL commands in the platform guides drive the controller and are intended for hardware characterization after the basic setup works.
