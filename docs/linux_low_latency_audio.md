# Low-Latency PipeWire Setup on Linux

By default, PipeWire opens the DualSense Full-Speed USB audio sink with large ALSA and USB URB buffers (`128 × 256`, `headroom = 128`, batch mode enabled), adding **26.7 ms** of host-side delay before audio even reaches the controller.

This guide reproduces the low-latency PipeWire configuration used for StagePulse development (verified on **PipeWire 1.6.12** and **WirePlumber 0.5.17**):

- Grants PipeWire direct realtime scheduling via the `pipewire` group and systemd limits so it does not lose startup races with RTKit.
- Keeps the normal desktop graph quantum at **256 frames** (`5.33 ms` at 48 kHz) while allowing **128 frames** (`2.67 ms`) when the DualSense sink is active.
- Tunes ALSA buffering **only** on the DualSense output (`96 × 6`, `headroom = 64`, `disable-batch = true`), cutting roughly **10 ms** of host latency with zero xruns.

Paired with StagePulse's built-in 4 ms low-FIFO startup bounce, [DualSense Edge HIL testing](dualsense_hil_report.md#3-end-to-end-latency-budget-rise-time--ring-down) measured **~34 ms** end-to-end mechanical latency over Native USB and **~35–36 ms** over DSX USB with loopback disabled. *(Those HIL runs used a globally fixed 128-frame quantum; the setup below uses a 256-frame desktop default and forces 128 frames only on the controller sink. Standard DualSense hardware verification is still pending.)*

## Prerequisites

Check your installed PipeWire and WirePlumber versions:

```bash
pipewire --version
wireplumber --version
```

The main configuration below targets **WirePlumber 0.5+**. If you are on **WirePlumber 0.4** (including Debian 12), use the [Lua rule](#wireplumber-04-alternative) in Step 3 instead. WirePlumber 0.5 replaced Lua configuration files with `.conf` fragments ([migration guide](https://pipewire.pages.freedesktop.org/wireplumber/daemon/configuration/migration.html)).

Before changing audio settings:

- Connect the controller over **USB-C**, install the [udev rules](building_linux.md#controller-access), and select its **Pro Audio** or **Direct 4ch** profile in your desktop sound settings or `pavucontrol`. Leave your speakers or headphones as the default desktop output.
- If you run DSX, disable **Audio-to-Haptics**. Its persistent loopback keeps the controller sink open, preventing StagePulse's low-FIFO drain and adding **28–30 ms** of latency ([DSX HIL comparison](dualsense_hil_report.md#7-dsx-v3-dsxmodv1-vs-native-direct-usb-hil-comparison-dec-6-2026)).
- Quit StagePulse via its app or tray menu and pause desktop audio playback, as restarting PipeWire interrupts active streams.
- Back up any existing files you plan to edit (store backups outside the config directories or with a suffix other than `.conf`/`.lua`). Paths below assume `~/.config` (use `$XDG_CONFIG_HOME` if set) and leave distribution files under `/usr/share` untouched.

## 1. Grant realtime scheduling permissions

PipeWire's realtime module (`module-rt`) checks process `rlimits` first and falls back to RTKit over D-Bus only when `RLIMIT_RTPRIO` is zero. If RTKit is still starting when your desktop session launches PipeWire, the fallback can fail without retrying. PipeWire's graph driver then stays in non-realtime `SCHED_OTHER` for the entire session, causing xruns under gaming load.

Giving your user realtime limits via the `pipewire` group lets PipeWire acquire its default realtime priority (`88`) directly at startup.

### Add your user to the `pipewire` group

Check whether your distribution already provides the `pipewire` group and PAM limits:

```bash
getent group pipewire
grep -rnE 'rtprio|nice|memlock' /etc/security/limits.conf /etc/security/limits.d
```

Create the group if it does not exist, then add your desktop user:

```bash
if ! getent group pipewire >/dev/null; then
    sudo groupadd --system pipewire
fi
sudo usermod -aG pipewire "$(id -un)"
```

Most PipeWire packages ship `/etc/security/limits.d/25-pw-rlimits.conf` with these limits:

```text
@pipewire   - rtprio  95
@pipewire   - nice    -19
@pipewire   - memlock 4194304
```

If your system has no equivalent limits file, create `/etc/security/limits.d/95-stagepulse-pipewire.conf` with those three lines (e.g. via `sudoedit`). Leave distribution-owned files intact, or use your distribution's existing realtime group if it already provides equivalent ceilings.

These values are **permission ceilings** applied by PAM at login: up to realtime priority `95`, nice `-19`, and `4 GiB` (`4194304 KiB`) of locked memory ([`module-rt` docs](https://docs.pipewire.org/page_module_rt.html), [`limits.conf(5)`](https://man7.org/linux/man-pages/man5/limits.conf.5.html)). PipeWire still decides which audio threads to promote; you do not need to disable RTKit or run anything as root.

### Set PipeWire user-service limits

Create `~/.config/systemd/user/pipewire.service.d/10-rt.conf`:

```bash
mkdir -p ~/.config/systemd/user/pipewire.service.d
cat > ~/.config/systemd/user/pipewire.service.d/10-rt.conf <<'EOF'
[Service]
LimitRTPRIO=95
LimitRTTIME=200000
EOF
```

`LimitRTPRIO=95` covers PipeWire's default `rt.prio = 88`, and `LimitRTTIME=200000` (`200 ms`) preserves the runaway-thread watchdog RTKit normally provides.

Because PAM applies group limits at login (and a user service drop-in cannot exceed the user manager's hard limits; see [`systemd.exec(5)`](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html#LimitCPU=)), **log out and back in (or reboot)** before continuing. Opening a new shell or running `newgrp` does not update the running user service manager.

After logging back in, verify the new limits in a terminal:

```bash
id -nG
ulimit -r
ulimit -l
```

Expect `pipewire` in your group list, `95` for realtime priority, and `4194304` (or higher / `unlimited`) for locked memory.

## 2. Set the PipeWire graph quantum range

Create `~/.config/pipewire/pipewire.conf.d/99-low-quantum.conf`:

```bash
mkdir -p ~/.config/pipewire/pipewire.conf.d
cat > ~/.config/pipewire/pipewire.conf.d/99-low-quantum.conf <<'EOF'
context.properties = {
    default.clock.quantum      = 256
    default.clock.min-quantum  = 128
    default.clock.max-quantum  = 256
}
EOF
```

This keeps general desktop audio at **256 frames** (`5.33 ms` at 48 kHz) while permitting per-sink drops down to **128 frames** (`2.67 ms`) when the DualSense rule below activates.

## 3. Tune the DualSense ALSA sink

For **WirePlumber 0.5+**, create `~/.config/wireplumber/wireplumber.conf.d/99-dualsense-latency.conf`:

```bash
mkdir -p ~/.config/wireplumber/wireplumber.conf.d
cat > ~/.config/wireplumber/wireplumber.conf.d/99-dualsense-latency.conf <<'EOF'
monitor.alsa.rules = [
  {
    matches = [
      {
        node.name = "~alsa_output.usb-Sony_Interactive_Entertainment_DualSense.*"
      }
    ]
    actions = {
      update-props = {
        node.force-quantum     = 128
        node.lock-quantum      = true
        api.alsa.period-size   = 96
        api.alsa.period-num    = 6
        api.alsa.headroom      = 64
        api.alsa.disable-batch = true
      }
    }
  }
]
EOF
```

The regex matches the DualSense and DualSense Edge physical ALSA outputs across profile suffixes. Check your sink's exact `node.name` with `wpctl status -n` and `wpctl inspect <sink-id>` if your system exposes a different name. Virtual sinks created by DSX use different names and are unaffected by this rule.

| Property | Effect at 48 kHz |
| --- | --- |
| `node.force-quantum = 128` | Runs the audio graph at `2.67 ms` cycles while the controller sink is active. |
| `node.lock-quantum = true` | Prevents other streams from renegotiating the quantum mid-session. |
| `api.alsa.period-size = 96` | Sets `2.0 ms` ALSA periods, aligned to two `1 ms` (48-frame) Full-Speed USB packets. |
| `api.alsa.period-num = 6` | Caps the ALSA ring buffer at `576` frames (`12.0 ms`) instead of the default `32,768`. |
| `api.alsa.headroom = 64` | Reserves `1.33 ms` of ALSA scheduling headroom. |
| `api.alsa.disable-batch = true` | Removes extra buffering from ALSA batch-transfer padding. |

In DualSense Edge hardware testing, `96 × 6` with `headroom = 64` and `disable-batch = true` saved **~10 ms** of host latency (`26.7 ms → 18.8 ms` ALSA/URB delay, tighter click jitter) while keeping `3.3–5.3 ms` of free ring margin and zero xruns. Pushing smaller buffers (`96 × 4` / `headroom = 48`) dropped free margin to 16 frames and introduced jitter outliers ([HIL tuning data](dualsense_hil_report.md#pipewire--wireplumber-low-latency-tuning--bi-modal-dualsense-usb-fifo-discovery), [WirePlumber ALSA reference](https://pipewire.pages.freedesktop.org/wireplumber/daemon/configuration/alsa.html)).

> [!NOTE]
> **Quantum is shared across a PipeWire graph.** Forcing `128` on the DualSense sink can pull other nodes on the same graph to `128` while it runs; if two active sinks force different quanta, the most recently activated sink wins ([`pipewire-props(7)`](https://docs.pipewire.org/page_man_pipewire-props_7.html)).

### WirePlumber 0.4 alternative

On WirePlumber 0.4 (such as Debian 12), save the same controller rule in Lua as `~/.config/wireplumber/main.lua.d/99-dualsense-latency.lua` instead of the `.conf` file above. Steps 1 and 2 remain unchanged.

```bash
mkdir -p ~/.config/wireplumber/main.lua.d
cat > ~/.config/wireplumber/main.lua.d/99-dualsense-latency.lua <<'EOF'
local rule = {
  matches = {
    {
      { "node.name", "matches", "alsa_output.usb-Sony_Interactive_Entertainment_DualSense.*" },
    },
  },
  apply_properties = {
    ["node.force-quantum"] = 128,
    ["node.lock-quantum"] = true,
    ["api.alsa.period-size"] = 96,
    ["api.alsa.period-num"] = 6,
    ["api.alsa.headroom"] = 64,
    ["api.alsa.disable-batch"] = true,
  },
}
table.insert(alsa_monitor.rules, rule)
EOF
```

This is a direct syntax translation of the 0.5 rule (not separately HIL-benchmarked on 0.4). When upgrading to WirePlumber 0.5+, remove this `.lua` file and switch to the `.conf` fragment.

## 4. Restart and verify

After completing the logout/reboot from Step 1, reload systemd and restart the user audio services:

```bash
systemctl --user daemon-reload
systemctl --user restart pipewire.service pipewire-pulse.service wireplumber.service
```

On non-systemd desktops, restart your session's PipeWire and WirePlumber services (or log out and back in). Reopen any audio apps, launch StagePulse, and reconnect its audio endpoint.

### Verify realtime scheduling

Run these commands **while StagePulse's audio stream is active**:

```bash
systemctl --user show pipewire.service -p MainPID -p LimitRTPRIO -p LimitMEMLOCK -p LimitRTTIME
pipewire_pid=$(systemctl --user show pipewire.service -p MainPID --value)
cat "/proc/$pipewire_pid/limits"
ps -p "$pipewire_pid" -L -o pid,tid,comm,cls,rtprio,pri
```

Look for:

- `Max realtime priority` = `95` and `Max locked memory` = `4294967296` bytes in `/proc/$pipewire_pid/limits` (note that `module-rt` may adjust the soft `Max realtime timeout` from `200000` µs at runtime).
- The audio processing thread (typically `data-loop.0`) running in class **`FF`** (`SCHED_FIFO`) with a numeric `RTPRIO` (`88` by default). The main `pipewire` thread normally remains `TS` (`-`).

If `data-loop.0` stays in `TS`, check the user journal for `Operation not permitted`, PAM, or RTKit messages:

```bash
journalctl --user -b -u pipewire.service -u wireplumber.service --no-pager -n 100
```

### Verify the sink rule and live graph

```bash
wpctl status -n
wpctl inspect <sink-id>   # use the DualSense sink ID from wpctl status -n
pw-metadata -n settings
pw-top
```

Check three things:

1. **`wpctl inspect`:** Confirms 4 channels plus `node.force-quantum = 128`, `node.lock-quantum = true`, `api.alsa.period-size = 96`, `api.alsa.period-num = 6`, `api.alsa.headroom = 64`, and `api.alsa.disable-batch = true`.
2. **`pw-metadata -n settings`:** Shows `clock.quantum = 256`, `clock.min-quantum = 128`, `clock.max-quantum = 256`, and `clock.rate = 48000`.
3. **`pw-top` (press `q` to quit):** Shows **`QUANT 128` / `RATE 48000`** on the active DualSense driver, and **`ERR`** staying flat during a bench pulse or stage. A static non-zero count from boot is harmless; a climbing counter means active xruns.

### Check in StagePulse

In **Overlay & Diagnostics → 4-Channel Procedural Audio Output**, confirm the active endpoint shows **`48000 Hz, 4 ch`** and **`PipeWire F32LE [FL,FR,RL,RR] · Low-FIFO`** (confirming StagePulse's automatic 4 ms silent bounce ran), then [test the grips](getting_started.md#4-check-haptics-then-drive). To measure actual mechanical latency, quit the GUI and run the [HIL diagnostic commands](diagnostics.md#hardware-in-the-loop-commands) (`--self-check` verifies device discovery only).

If `ERR` climbs under gaming load, first verify `data-loop.0` is running `FF` and confirm the active quantum in `pw-top`. If underruns persist on a heavily loaded CPU, raise `node.force-quantum` in the DualSense rule to `256` and retest.

## 5. Roll back

Restore your backups, or disable the added fragments by appending `.disabled`:

- `~/.config/pipewire/pipewire.conf.d/99-low-quantum.conf`
- `~/.config/wireplumber/wireplumber.conf.d/99-dualsense-latency.conf` (or `~/.config/wireplumber/main.lua.d/99-dualsense-latency.lua`)
- `~/.config/systemd/user/pipewire.service.d/10-rt.conf`

Then reload and restart PipeWire:

```bash
systemctl --user daemon-reload
systemctl --user restart pipewire.service pipewire-pulse.service wireplumber.service
```

If you created `/etc/security/limits.d/95-stagepulse-pipewire.conf` or added your account to `pipewire` specifically for this guide, remove that custom file and run `sudo gpasswd -d "$(id -un)" pipewire`, then log out and back in (or reboot). Leave distribution-owned limits files and pre-existing group memberships untouched.
