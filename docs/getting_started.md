# First Run & Troubleshooting

StagePulse currently supports **Richard Burns Rally with NGP**, including RallySimFans. For the most responsive feedback, connect a DualSense or DualSense Edge over **USB**, [install `StagePulse Plugin.dll`](#6-optional-ffbwheel-bridge) alongside NGP telemetry and keep the default haptic profile. DSX is optional for this setup.

Already installed? Jump to [telemetry and relay](#2-enable-rbr-telemetry), [controller and audio](#3-connect-the-controller-and-audio), [HUD](#read-and-position-the-hud), [recording](#recording-storage), [replay](#replay-a-session), [DSX](#5-bluetooth-and-dsx) or [troubleshooting](#troubleshooting).

## 1. Install or build, then launch

Download a prebuilt package from [GitHub Releases](https://github.com/Detoii/StagePulse/releases), or build from source using the [Windows build guide](building_windows.md) or [Linux build guide](building_linux.md) (Rust **1.95+** with the current lockfile):

- **Windows:** Run the installer (`StagePulse-*-windows-x86_64-setup.exe`) or extract the portable `.zip` and launch `stagepulse.exe`.
  > [!NOTE]
  > **Windows SmartScreen:** Prebuilt Windows releases are currently unsigned, so Microsoft Defender SmartScreen may display *"Windows protected your PC"* on first launch. After verifying your download with `SHA256SUMS.txt` or GitHub Artifact Attestations on the release page, click **More info → Run anyway** (the installer uses per-user install by default and does not require Administrator privileges).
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

## 2. Enable RBR telemetry

Close RBR before changing launcher settings. In **RSF Launcher**, enable **Advanced options** if necessary, open **Telemetry**, and enable **UDP Telemetry** with:

| Setting | Value |
|---|---|
| IP address | `127.0.0.1` |
| UDP port | `6776` |

These are the launcher settings documented by the [RBR UDP telemetry logger](https://github.com/mika-n/RBRUDPTelemetryLogger). Use the launcher controls; do not manually edit `RichardBurnsRally.ini`. Other NGP distributions need the equivalent UDP telemetry output enabled through their supported configuration interface. Unmodified RBR does not provide this NGP stream.

In StagePulse, open **Overlay & Diagnostics** and find **RBR NGP UDP & Relay Forwarder**. Leave **Listen Port** at `6776`, leave relay targets empty initially, and click **Apply UDP / Relay**. The card should show **Listening on UDP port 6776**. This means the socket is ready; live telemetry starts when you enter a stage.

Only one application should listen on this port. To also feed SimHub or a dashboard, keep RBR sending to StagePulse on `6776`, configure the other application to listen on a different port (for example `6778`), and set StagePulse's **Relay Targets (CSV)** to `127.0.0.1:6778`. Use numeric IPv4 addresses and ports separated by commas, such as `127.0.0.1:6778,127.0.0.1:6779`. StagePulse skips malformed entries and hostnames. Never relay back to StagePulse's own listen port.

Click **Apply UDP / Relay** after editing the targets. Keep **Richard Burns Rally (NGP)** selected as the telemetry source while driving. The relay forwards incoming NGP datagrams only when that source is active. Switching to **Test Bench** or **Session Replay (.simrec)** stops live forwarding even if the card still shows a listening port.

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

In **Bench & IMU Calibration**, try **FL Lock** and **RR Spin** under **Instant Wheel-Slip Pulses**. Expect the front-left pulse in the left grip and the rear-right pulse in the right grip. The VCM (voice coil motor) meters show the synthesized signal. Feeling the pulse confirms the audio route. If it feels too strong, lower **Master Gain** in **Tactile Tuning & Profiles**.

**A bench pulse changes the telemetry source.** Press **Stop**, then open **Live Telemetry** and select **Richard Burns Rally (NGP)**. Start an RBR stage. Watch **Ground Speed**, wheel slip and suspension travel while driving. Look for **RBR Plugin :6777** in the header to confirm the DLL is active.

### Optional grip calibration

With Native USB active, open **Bench & IMU Calibration** and check for a live IMU reading. Rest the controller on a stable surface and choose **Run 40–180 Hz Resonance Sweep**. The sweep uses a fixed amplitude of 0.85, independent of Master Gain. Use **Cancel Sweep** to stop early.

Review the response plot before choosing **Apply Suggested Calibration**. This changes the front and rear frequency ranges and the rear gain. Loading a starting preset afterward replaces those values, so load your preferred preset before calibrating.

### Read and position the HUD

Under **Overlay & Diagnostics**, enable **Show In-Game HUD Overlay**. To preview it with the bench or a recording while the game is closed, uncheck **Auto-Hide When No RBR Game Window**. The RSF launcher alone does not count as the game. Three brief blinks on opening are normal.

- **4-Corner Chassis** shows each wheel. Positive slip means wheelspin and negative slip means braking slip. The outer rails show suspension compression and flash on impacts. **PUSH** indicates estimated front understeer and **SLIDE** indicates rear oversteer.
- **Horizontal Slip Strip** fits all four wheels in a single row.
- **Tuning Expanded (Δ km/h)** adds wheel speed relative to ground speed and the active trigger modes.

On Windows and X11, use borderless or windowed RBR. On Wayland, check **Active Overlay Host** and **Resolved Output**. With native layer-shell, use **Screen Anchor**, **Offset X** and **Margin Y** to position the click-through HUD. If **Auto (Follow RBR)** picks the wrong screen, select the display under **Target Monitor**. On desktops without layer-shell, including GNOME, fullscreen placement and click-through depend on the viewport support provided by the desktop.

### Save settings and quit

Click **Save Config** for confirmation and the exact file path. Linux normally uses `~/.config/stagepulse/config.toml` and Windows uses `%APPDATA%\Detoii\StagePulse\config\config.toml`. StagePulse also attempts to save on normal shutdown. Quit before editing the file manually. If the TOML cannot be parsed, the app loads defaults, so keep a backup when editing by hand.

Closing the window normally hides StagePulse to the tray. Use **Quit StagePulse** in the app or tray menu to release controller and audio resources.

### Recording storage

Select **Richard Burns Rally (NGP)** as the live source. Under **Overlay & Diagnostics → Recording & Replay**, choose one of two ways to capture incoming telemetry.

- **Record .simrec Session** starts a manual capture. Click **Stop .simrec Recording** to finish it.
- **Auto-record live RBR runs** starts on incoming packets, splits on a stage or car change and closes the file after five seconds without packets. It is off on a fresh install.

If a write fails, check the path and free space. The affected files may be incomplete. After fixing the problem, start a manual recording, re-enable automatic recording or apply a folder to resume capture.

Sessions use these folders regardless of the launch directory.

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

### Replay a session

1. Finish recording, then choose **Live Telemetry → Session Replay (.simrec)** under **Telemetry Source**.
2. Use **Select a recording...** to open a session. Click **Refresh** if you just copied files into the current folder. Playback starts when loading finishes. If a new file fails to load, the previous session remains available.
3. Use **Pause**, the time slider, **Play** and **Loop** to revisit a corner. Follow the slip trace to see when the wheels lost and regained grip. The **Surface** buttons on **Live Telemetry** override surface detection. Choose **Auto** to restore it. The similarly named tuning presets replace the haptic settings.
4. Switch back to **Richard Burns Rally (NGP)** before driving or using the live UDP relay again.

Replay regenerates haptics from the recorded telemetry using your current settings. It can use a matching `.ffb.csv` for wheel speed and force feedback. The `.imu.csv` contains measurements for analysis and is optional for playback. See the [file formats](rbr_telemetry_and_recordings.md) and [command-line replay instructions](diagnostics.md) for hardware comparisons.

## 5. Bluetooth and DSX

> [!WARNING]
> **Use a wired USB-C connection whenever possible.** HIL measurements on a DualSense Edge show `33.0–36.0 ms` end-to-end latency over USB-C (Native Direct or DSX v3 with loopback off), compared to **`~82–97 ms`** with Native Bluetooth `0x31` legacy rumble and **`~187–196 ms`** with DSX Linux Virtual DualSense 4-ch audio over Bluetooth.

| Connection/backend | Expected haptics | Setup |
|---|---|---|
| Native Direct, USB | 4-channel procedural PCM | HID access and a 4-channel controller audio endpoint |
| Native Direct, Bluetooth | Legacy rumble fallback plus native adaptive triggers/LEDs | Bluetooth HID access; no native 4-channel USB audio |
| DSX v3 | Procedural PCM when a suitable audio endpoint is exposed; otherwise DSX haptic preset fallback | Windows DSX **3.2 Beta, 3.2.0.13+**, with **Mod system / use_mod_pipe** enabled; or a compatible DSX Linux socket |
| DSX Legacy UDP | USB PCM when available. Older DSX builds may ignore preset fallback commands. | Older Windows DSX **3.1.x**: enable **Incoming UDP / use_incoming_udp** (default port `6969`) |

**Auto** tries DSX v3, then DSX Legacy UDP, then Native Direct. You can start StagePulse in **Auto** or **DSX v3** and launch DSX afterward. Keep **Use DSX Type=10 Haptics when 4-ch USB audio is unavailable (BT)** enabled for preset fallback; DSX Bluetooth haptics depend on DSX/DSX+ capabilities. Check the controller status for the backend actually selected. Disable DSX **Audio-to-Haptics** loopback — besides preventing desktop music/browser audio from mixing into the controller, HIL testing on Linux confirmed that keeping `DSX_Persistent` loopback active blocks the PipeWire low-FIFO bounce and adds `+28–30 ms` of latency (`64 ms` vs `35–36 ms`). DSX manages virtual-controller emulation and game bindings separately.

On Windows **DSX 3.2 Beta (`3.2.0.13+`)**, set DSX's virtual controller mode to **Xbox 360** or **DualShock 4** for full `DSX.Mod.v1` adaptive triggers, LEDs, and WASAPI 4-ch VCMs:
- **DSX `Native mode` (`Output off`):** DSX does not forward `DSX.Mod.v1` triggers or LEDs (only WASAPI 4-ch VCMs work). Close DSX for **Native Direct**, or switch DSX to **Xbox 360 / DualShock 4**.
- **DSX `Virtual DualSense`:** `DSX.Mod.v1` overrides do not apply in DSX `3.2.0.13`, and DSX audio conflicts with StagePulse's WASAPI Exclusive stream (`AudioDeviceExclusiveLock`).
- **Avoid `Native Direct` while DSX is emulating:** StagePulse pauses Native LEDs whenever DSX is open (unless *Yield Native LEDs to DSX* is unchecked), and DSX emulation writes overwrite Native trigger effects (`SlopeFeedback` chatters/vibrates).

For current hardware/OS/DSX test coverage, see the [Tested Compatibility Matrix](compatibility_matrix.md).

## 6. Optional FFB/wheel bridge

**Strongly recommended for driving.** StagePulse can run on NGP telemetry alone. The **32-bit** `StagePulse Plugin.dll` adds steering torque, continuous wheel speeds and per-wheel surface IDs. With the plugin, StagePulse [detected lockup 54–56 ms earlier](rbr_ffb_and_lateral_dynamics.md#empirical-live-gains-measured-on-paired-simrec--ffbcsv-runs) in tarmac and snow tests.

The Windows installer offers to copy the DLL if you select the RBR folder while the game is closed. Leave that field blank to skip it.

Prebuilt releases include `StagePulse Plugin.dll` (inside `rbr-plugin\` on Windows, `/usr/share/stagepulse/` in Linux `.deb`/`.rpm`/`.pkg.tar.zst` packages, and in the standalone `StagePulse-*-rbr-plugin.zip` with its license on [GitHub Releases](https://github.com/Detoii/StagePulse/releases)). To build it from source instead, use the [Windows commands](building_windows.md#rebuilding-the-plugin-on-windows) or, on Linux, run `bash plugins/rbr-stagepulse/build.sh` with Zig or `i686-w64-mingw32-gcc` installed. With RBR closed, copy **`StagePulse Plugin.dll`** into the game's **`Plugins/`** folder. During a stage, check **FFB / Wheel-Omega Bridge** in the UDP card. The plugin sends to `127.0.0.1:6777`. Changing **Listen Port** only changes the NGP receiver. On Linux, StagePulse can also read game memory when permissions allow.

## Troubleshooting

| Symptom | Check |
|---|---|
| Controller **Disconnected** | USB data cable/Bluetooth pairing, Linux udev permissions, and the selected backend. For DSX, confirm its Mod system or Incoming UDP option. |
| Meters move but USB haptics are silent | Controller endpoint exposes 4 channels; correct audio device selected; reconnect audio; close competing output apps or configure DSX. |
| Telemetry stays still | Select the RBR source, enter a stage, check the launcher IP/port, and check the displayed listen port/error. If Windows Firewall prompts, allow the required game/telemetry and StagePulse traffic for your trusted setup. |
| Another telemetry app stops working | Give that app its own port and relay to it from StagePulse. |
| Haptics stop when starting RBR | Check Steam Input/DS4Windows/DSX ownership and audio-device status; try **Apply / Reconnect Audio**. |
| HUD absent | Check [HUD visibility and monitor selection](#read-and-position-the-hud), especially auto-hide during bench tests and replay. |
| Recordings absent | Enable recording, check the current folder in **Recording & Replay**, and use **Open recordings folder**. For older sessions, copy them into that folder or apply their existing folder. |

For a text diagnostic report, quit StagePulse first and run `--self-check` from a terminal:

```powershell
.\target\release\stagepulse.exe --self-check
```

```bash
./target/release/stagepulse --self-check
```

See [how to read the self-check](diagnostics.md#check-the-environment) for audio, DSX and HUD diagnostics. For native HID status, check the controller indicator in the GUI. On Windows, GUI launches also write diagnostic logs and panic traces to `%LOCALAPPDATA%\Detoii\StagePulse\data\stagepulse.log`. HIL commands in the platform guides drive the controller and are intended for hardware characterization after the basic setup works.
