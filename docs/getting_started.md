# Setup & Troubleshooting

StagePulse supports **Richard Burns Rally with NGP**, including RallySimFans. For the sharpest, lowest-latency feedback, connect a DualSense or DualSense Edge over **USB-C**, [install `StagePulse Plugin.dll`](#6-optional-ffbwheel-bridge) alongside NGP UDP telemetry, and start with the default haptic profile. No companion app (such as DSX) is required.

Already installed? Jump directly to [telemetry and relay](#2-enable-rbr-telemetry), [controller and audio](#3-connect-the-controller-and-audio), [HUD setup](#read-and-position-the-hud), [recording storage](#recording-storage), [session replay](#replay-a-session), [Bluetooth and DSX](#5-bluetooth-and-dsx), or [troubleshooting](#troubleshooting).

## 1. Install or build, then launch

Grab a prebuilt package from [GitHub Releases](https://github.com/Detoii/StagePulse/releases), or build from source using the [Windows](building_windows.md) or [Linux](building_linux.md) build guide (requires stable **Rust 1.95+** against the checked-in lockfile):

- **Windows:** Run the per-user installer (`StagePulse-*-windows-x86_64-setup.exe`), or extract the portable `.zip` and launch `stagepulse.exe`.
  > [!NOTE]
  > **Windows SmartScreen:** Prebuilt Windows releases are currently unsigned, so Microsoft Defender SmartScreen may show *"Windows protected your PC"* on first launch. Verify your download against `SHA256SUMS.txt` or GitHub Artifact Attestations on the release page, then click **More info → Run anyway**. The installer defaults to a per-user install and does not require Administrator privileges.
- **Linux:** Prebuilt packages target **glibc 2.36+** and **PipeWire 0.3.50+**. StagePulse runs natively alongside RBR under Wine or Proton.
  - **AppImage (SteamOS, Bazzite, Arch, generic):** Download `StagePulse-*-x86_64.AppImage`, make it executable (`chmod +x`), and run it directly or manage it with **Gear Lever** or **AppImageUpdate**. The AppImage embeds GitHub `zsync` update metadata (`Default` source in Gear Lever) and `X-AppImage-Version` for automatic delta updates.
  - **Debian 12+, Ubuntu 24.04+, Mint 22+, or Pop!_OS 24.04+:** `sudo apt install ./stagepulse_*_amd64.deb` (installs the udev rules, desktop entry, and bundled RBR plugin automatically).
  - **Fedora, Nobara, or openSUSE:** `sudo dnf install ./stagepulse-*-1.x86_64.rpm` (or `sudo zypper install`).
  - **Arch, CachyOS, or EndeavourOS:** `sudo pacman -U ./stagepulse-*-1-x86_64.pkg.tar.zst`.

If you built from source, launch the compiled binary directly (recordings resolve to your user data directory independently of the launch directory):

```powershell
# Windows PowerShell, from the StagePulse checkout
.\target\release\stagepulse.exe
```

```bash
# Linux, from the StagePulse checkout
./target/release/stagepulse
```

Keep your normal speakers or headphones as the desktop audio output; StagePulse addresses the controller's haptic audio endpoint separately.

## 2. Enable RBR telemetry

Close RBR before changing launcher settings. In **RSF Launcher**, enable **Advanced options** if needed, open **Telemetry**, and turn on **UDP Telemetry** with:

| Setting | Value |
| --- | --- |
| IP address | `127.0.0.1` |
| UDP port | `6776` |

These match the launcher settings documented by the [RBR UDP telemetry logger](https://github.com/mika-n/RBRUDPTelemetryLogger). Always configure telemetry through the launcher rather than editing `RichardBurnsRally.ini` by hand. Other NGP installations need the equivalent UDP telemetry output enabled through their own settings; unmodified stock RBR does not emit this stream.

In StagePulse, open **Overlay & Diagnostics** and locate **RBR NGP UDP & Relay Forwarder**. Leave **Listen Port** at `6776`, leave **Relay Targets (CSV)** empty for your first test, and click **Apply UDP / Relay**. The card should read **Listening on UDP port 6776**, confirming the socket is open and waiting for you to enter a stage.

### Forwarding to SimHub or other dashboards

Only one application can bind UDP port `6776` at a time. To run SimHub or an external dashboard alongside StagePulse:

1. Keep RBR sending UDP telemetry to StagePulse on `6776`.
2. Configure the other app to listen on a separate port (for example, `6778`).
3. In StagePulse, enter that destination in **Relay Targets (CSV)** as `127.0.0.1:6778` (comma-separated numeric `IPv4:port` entries, such as `127.0.0.1:6778,127.0.0.1:6779`), then click **Apply UDP / Relay**.

StagePulse ignores malformed entries and hostnames — never relay back to StagePulse's own listen port. Relay forwarding runs only while **Richard Burns Rally (NGP)** is the active telemetry source; switching to **Test Bench** or **Session Replay (.simrec)** pauses forwarding even though the socket remains open.

If changing the listen port fails, StagePulse surfaces the error and stays bound to its previous port. If `6776` is already occupied on startup, close the conflicting listener or move both RSF Launcher and StagePulse to an unused port, then click **Apply UDP / Relay**.

## 3. Connect the controller and audio

In **Overlay & Diagnostics**:

1. Under **Controller Backend & DSX Integration**, select **Native Direct (HID + 4-ch PCM)** for your initial USB-C test and close any competing controller remappers or output apps. *(Native Direct does not provide virtual Xbox controller emulation.)*
2. Confirm the controller status reads **Native USB** rather than **Disconnected**.
3. Under **4-Channel Procedural Audio Output**, leave **Audio Device** on **Auto (DualSense / DSX 4-ch)** or pick the controller endpoint tagged **[4ch 48k]**, then click **Apply / Reconnect Audio**.
4. Confirm **Active:** shows the controller audio device at **`48000 Hz, 4 ch`**. If it does not, apply the platform audio setup below.

### Windows audio

Open the classic Windows Sound playback settings for the controller (typically **Wireless Controller** or **DualSense Edge Wireless Controller**):

- Click **Configure** and select **Quadraphonic** where available.
- Disable **Audio Enhancements** and **Spatial Sound**.
- Under **Properties → Advanced**, keep **Allow applications to take exclusive control of this device** checked so StagePulse can run in **`~33 ms` WASAPI Exclusive Low-FIFO** mode instead of falling back to `~86 ms` Shared mode. *(Exclusive mode claims the controller's onboard headphone jack while StagePulse is active.)*

Return to StagePulse, click **Refresh Devices**, select the controller endpoint, and click **Apply / Reconnect Audio**.

### Linux audio and permissions

Install the supplied [udev rules](building_linux.md#controller-access) covering both DualSense and DualSense Edge, then unplug and reconnect the USB-C cable. Run StagePulse as your normal desktop user within an active PipeWire session.

In your desktop sound settings or `pavucontrol`, switch the controller's profile to **Pro Audio** or **Direct 4ch** (depending on what your system exposes); a stereo or mono profile hides the two voice-coil motor (VCM) channels. Return to StagePulse, refresh devices, and reconnect audio.

To cut an extra `~10 ms` of Linux host latency and eliminate PipeWire scheduling xruns under game load, follow the [low-latency PipeWire setup guide](linux_low_latency_audio.md) (covers `pipewire` group realtime permissions, a 128-frame controller quantum, DualSense ALSA buffering, and rollback).

## 4. Check haptics, then drive

Open **Bench & IMU Calibration** and click **FL Lock** and **RR Spin** under **Instant Wheel-Slip Pulses**. You should feel **FL Lock** in the left grip and **RR Spin** in the right grip while the VCM meters track the synthesized signal. Feeling both pulses confirms the 4-channel audio path is working end to end; if the output feels too strong, lower **Master Gain** under **Tactile Tuning & Profiles**.

> [!IMPORTANT]
> **Triggering a bench pulse switches the active telemetry source to the test bench.** Click **Stop**, then switch **Live Telemetry → Telemetry Source** back to **Richard Burns Rally (NGP)** before launching a stage.

Enter an RBR stage and verify that **Ground Speed**, wheel slip, and suspension travel respond live. If you installed `StagePulse Plugin.dll`, look for **RBR Plugin :6777** in the header to confirm the bridge is active.

### Optional grip calibration

With **Native USB** active, open **Bench & IMU Calibration** and verify that live IMU readings are moving. Set the controller down on a flat, stable surface and click **Run 40–180 Hz Resonance Sweep** (the sweep runs at a fixed `0.85` amplitude regardless of **Master Gain**; use **Cancel Sweep** to stop early).

Inspect the measured frequency response plot before clicking **Apply Suggested Calibration**, which updates your front/rear frequency ranges and rear gain. Loading a surface preset afterward overwrites those values, so pick your base preset before calibrating.

### Read and position the HUD

Under **Overlay & Diagnostics**, enable **Show In-Game HUD Overlay**. To preview the overlay while RBR is closed (for example, during bench tests or session replay), uncheck **Auto-Hide When No RBR Game Window** — the RSF Launcher window alone does not count as the running game. Three brief blinks when the HUD first appears are normal.

- **4-Corner Chassis:** Shows each wheel's slip (positive for wheelspin, negative for brake lockup), outer suspension compression rails that flash on impacts, and **PUSH** (front understeer) / **SLIDE** (rear oversteer) balance cues.
- **Horizontal Slip Strip:** Packs all four wheels and a surface badge into a single compact row.
- **Tuning Expanded (Δ km/h):** Adds per-wheel speed delta relative to ground speed alongside live trigger modes and actuator meters.

On **Windows** and **X11**, run RBR in borderless or windowed mode rather than exclusive fullscreen (use the Lock/Unlock drag toggle to move the HUD). On **Wayland**, check **Active Overlay Host** and **Resolved Output**: with native `wlr-layer-shell`, position the click-through overlay using **Screen Anchor**, **Offset X**, and **Margin Y**. If **Auto (Follow RBR)** chooses the wrong display, pick the monitor explicitly under **Target Monitor**. On Wayland desktops without layer-shell (such as GNOME), fullscreen placement and click-through depend on the compositor's viewport support.

### Save settings and quit

Click **Save Config** to write settings immediately and display the active config path (`~/.config/stagepulse/config.toml` on Linux, `%APPDATA%\Detoii\StagePulse\config\config.toml` on Windows). StagePulse also saves on normal shutdown. Always quit StagePulse before editing `config.toml` by hand, and keep a backup — if the file fails to parse, StagePulse falls back to defaults.

Closing the main window hides StagePulse to the system tray so haptics and telemetry keep running in the background. Use **Quit StagePulse** from the app or tray menu to cleanly release triggers, LEDs, audio, and HID handles.

### Recording storage

Select **Richard Burns Rally (NGP)** as the telemetry source, then choose a capture mode under **Overlay & Diagnostics → Recording & Replay**:

- **Record .simrec Session:** Starts a manual recording; click **Stop .simrec Recording** to close and flush it.
- **Auto-record live RBR runs:** Starts automatically when packets arrive, splits on stage or car changes, and closes after 5 seconds without telemetry. Disabled by default on a fresh install.

If a disk write fails, check the target path and free space — the affected capture may be incomplete. After resolving the issue, start a manual recording, re-enable auto-recording, or re-apply the folder to resume capture.

Recordings save to your user data directory independently of where StagePulse is launched:

| OS | Default recordings directory |
| --- | --- |
| Linux | `$XDG_DATA_HOME/stagepulse/recordings` (or `~/.local/share/stagepulse/recordings` if unset or empty) |
| Windows | `%LOCALAPPDATA%\Detoii\StagePulse\data\recordings` |

To use a custom location, enter an absolute path under **Recordings directory**, click **Apply Folder**, and click **Save Config** to persist it. **Use Default** (or applying an empty field) restores the standard path. **Current folder** displays the active directory, and **Open recordings folder** creates it if needed and opens it in your file manager (`xdg-open` on Linux, Explorer on Windows).

To configure the path directly in `config.toml`, quit StagePulse first and place a top-level `recordings_dir` key before any `[table]` headers:

```toml
# Linux example
recordings_dir = "/home/alex/Rally recordings"
```

```toml
# Windows example — TOML single quotes preserve backslashes
recordings_dir = 'D:\Rally recordings'
```

Omit `recordings_dir` to use the default. Relative paths and empty strings are rejected, and shell shortcuts such as `~`, `$HOME`, and `%LOCALAPPDATA%` are not expanded.

Applying a new folder updates replay discovery immediately — the replay dropdown reads `.simrec` files directly from the applied folder, while any in-progress recording finishes in its original folder. Existing captures are not moved automatically: copy older `.simrec` files along with their matching `.imu.csv` and `.ffb.csv` sidecars (keeping their shared basenames intact) into the new folder, or point **Recordings directory** at the old folder by absolute path.

### Replay a session

1. Stop any active recording, then set **Live Telemetry → Telemetry Source** to **Session Replay (.simrec)**.
2. Choose a capture from **Select a recording...** (click **Refresh** if you just copied files into the folder). Playback starts once loading finishes; if a file fails to load, the previous session stays loaded.
3. Use **Pause**, the timeline scrubber, **Play**, and **Loop** to inspect individual corners and watch the slip trace alongside the grip response. The **Surface** buttons on **Live Telemetry** temporarily override surface detection (**Auto** restores it), whereas the surface presets under **Tactile Tuning & Profiles** overwrite your haptic tuning parameters.
4. Switch **Telemetry Source** back to **Richard Burns Rally (NGP)** before driving or using the live UDP relay again.

Session replay synthesizes haptics from the recorded telemetry using your current tuning settings. If a matching `.ffb.csv` sidecar is present, replay uses its continuous wheel speeds and force-feedback signal; `.imu.csv` sidecars are optional and kept for offline analysis. See the [telemetry and recording reference](rbr_telemetry_and_recordings.md) for schemas and [command-line diagnostics](diagnostics.md) for headless HIL replay.

## 5. Bluetooth and DSX

> [!WARNING]
> **Use wired USB-C whenever possible.** DualSense Edge HIL testing measured **`33.0–36.0 ms`** end-to-end mechanical latency over USB-C (Native Direct or DSX v3 with loopback off), compared to **`~82–97 ms`** with Native Bluetooth `0x31` legacy rumble and **`~187–196 ms`** with DSX Linux Virtual DualSense 4-ch audio over Bluetooth.

| Connection / backend | Expected haptics | Setup requirements |
| --- | --- | --- |
| **Native Direct (USB-C)** | 4-channel procedural PCM | HID access and a 4-channel `48 kHz` controller audio endpoint |
| **Native Direct (Bluetooth)** | Legacy two-motor rumble plus native adaptive triggers and LEDs | Bluetooth HID access (no native 4-channel USB audio) |
| **DSX v3 (`DSX.Mod.v1`)** | 4-channel procedural PCM when a suitable audio endpoint is available; otherwise DSX haptic preset fallback | Windows **DSX 3.2 Beta (`3.2.0.13+`)** with **Mod system (`use_mod_pipe`)** enabled, or a compatible DSX Linux socket |
| **DSX Legacy UDP (`:6969`)** | 4-channel USB PCM when available; older DSX builds may ignore preset fallback | Older Windows **DSX 3.1.x** with **Incoming UDP (`use_incoming_udp`)** enabled (default port `6969`) |

**Auto** probes **DSX v3**, then **DSX Legacy UDP**, then **Native Direct**. You can start StagePulse in **Auto** or **DSX v3** and launch DSX afterward — check the controller status line to see which backend attached. Keep **Use DSX Type=10 Haptics when 4-ch USB audio is unavailable (BT)** checked for preset fallback (actual Bluetooth preset support depends on DSX/DSX+ capabilities).

Always disable DSX **Audio-to-Haptics** loopback: besides keeping desktop audio out of the grips, Linux HIL testing confirmed that an active `DSX_Persistent` loopback blocks StagePulse's PipeWire low-FIFO bounce and adds **`+28–30 ms`** of latency (`64 ms` vs. `35–36 ms`). DSX manages virtual-controller emulation and game bindings independently.

On Windows **DSX 3.2 Beta (`3.2.0.13+`)**, set DSX's virtual controller output to **Xbox 360** or **DualShock 4** for full `DSX.Mod.v1` adaptive triggers, LEDs, and WASAPI 4-ch VCMs:

- **DSX `Native mode` (`Output off`):** DSX does not forward `DSX.Mod.v1` triggers or LEDs (only WASAPI 4-ch VCMs run). Close DSX and use **Native Direct**, or switch DSX to **Xbox 360** or **DualShock 4**.
- **DSX `Virtual DualSense`:** `DSX.Mod.v1` overrides do not take effect in DSX `3.2.0.13`, and DSX's audio engine contends with StagePulse's WASAPI Exclusive stream (`AudioDeviceExclusiveLock`).
- **Avoid `Native Direct` while DSX is emulating:** StagePulse yields Native LEDs whenever DSX is running (unless **Yield Native LEDs to DSX** is unchecked), and DSX emulation writes overwrite Native trigger effects (causing `SlopeFeedback` to chatter).

See the [Tested Compatibility Matrix](compatibility_matrix.md) for full hardware, OS, and DSX coverage.

## 6. Optional FFB/wheel bridge

**Strongly recommended for driving.** While StagePulse works on NGP UDP telemetry alone, installing the **32-bit** `StagePulse Plugin.dll` streams raw steering-column torque, continuous wheel angular velocities, and exact per-wheel ground surface IDs. In paired tarmac and snow tests, the plugin [detected brake lockup 54–56 ms earlier](rbr_ffb_and_lateral_dynamics.md#empirical-live-gains-measured-on-paired-simrec--ffbcsv-runs) than NGP UDP alone.

The Windows installer can copy `StagePulse Plugin.dll` into your RBR `Plugins/` folder automatically if you select your RBR directory while the game is closed (leave the field blank to skip).

Prebuilt releases also bundle the DLL in `rbr-plugin\` (Windows portable ZIP), `/usr/share/stagepulse/` (Linux `.deb`, `.rpm`, and `.pkg.tar.zst` packages), and the standalone `StagePulse-*-rbr-plugin.zip` on [GitHub Releases](https://github.com/Detoii/StagePulse/releases). To compile it from source instead, follow the [Windows plugin build instructions](building_windows.md#rebuilding-the-plugin-on-windows) or run `bash plugins/rbr-stagepulse/build.sh` on Linux with Zig or `i686-w64-mingw32-gcc`.

With RBR closed, copy **`StagePulse Plugin.dll`** into **`<RBR>/Plugins/`** (works identically on Windows and Linux Wine/Proton). Once in a stage, check **FFB / Wheel-Omega Bridge** in the UDP card — the plugin streams to `127.0.0.1:6777` independently of StagePulse's NGP **Listen Port**. On Linux, StagePulse can also fall back to reading RBR process memory directly when `ptrace` permissions allow.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| Controller shows **Disconnected** | Verify your USB-C data cable or Bluetooth pairing, Linux udev rules, and the selected backend. For DSX, confirm **Mod system** or **Incoming UDP** is enabled. |
| VCM meters move but grips are silent | Confirm the controller audio endpoint exposes 4 channels at `48 kHz`, select it in **Audio Device**, click **Apply / Reconnect Audio**, and close competing controller/audio apps (or disable DSX Audio-to-Haptics). |
| Telemetry stays frozen at zero | Confirm **Richard Burns Rally (NGP)** is selected as the telemetry source, enter a live stage, check the RSF Launcher IP/port (`127.0.0.1:6776`), and check the UDP card for bind errors. On Windows, allow StagePulse and RBR through Windows Firewall if prompted. |
| Another telemetry app stops receiving data | Move the other app to a different port (e.g., `6778`) and forward to it via StagePulse's **Relay Targets (CSV)**. |
| Haptics cut out when launching RBR | Check Steam Input, DS4Windows, or DSX device ownership and the active audio device status, then click **Apply / Reconnect Audio**. |
| HUD does not appear | Check [HUD visibility and monitor selection](#read-and-position-the-hud) — especially **Auto-Hide When No RBR Game Window** during bench tests and replay, and borderless/windowed mode on Windows and X11. |
| Recordings are missing | Confirm recording is enabled, check **Current folder** under **Recording & Replay**, and click **Open recordings folder**. Copy older sessions into that folder or apply their existing folder path. |

For a quick text report of your environment, quit StagePulse completely and run `--self-check` from a terminal:

```powershell
.\target\release\stagepulse.exe --self-check
```

```bash
./target/release/stagepulse --self-check
```

See [Command-Line Diagnostics](diagnostics.md#check-the-environment) to interpret audio, DSX, and HUD output (check the GUI controller indicator for native HID status). On Windows, GUI runs also tee warnings, diagnostics, and panic traces to `%LOCALAPPDATA%\Detoii\StagePulse\data\stagepulse.log`.
