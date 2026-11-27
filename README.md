# StagePulse

**Cross-platform DualSense / DualSense Edge procedural haptics, adaptive triggers, and grip/chassis HUD for rally & racing simulators.**

*Works with DSX* — runs natively (zero external apps on Windows & Linux) **or** alongside Steam DSX v3 (`DSX.Mod.v1` Named Pipe / Unix Socket) & Legacy DSX v2 UDP for virtual Xbox 360 emulation and wireless Bluetooth haptics + 3.5 mm audio.

## Flagship Sim & Extensibility
- **Flagship adapter:** Richard Burns Rally (NGP / RallySimFans) UDP telemetry (`:6776`, plus built-in UDP relay forwarder for SimHub & dashboards)
- **Built for multi-sim growth:** Normalized `sim-telemetry` architecture ready for DiRT Rally 2.0, EA SPORTS WRC, Assetto Corsa, BeamNG, and more

## Key Features
- **3-Layer Orthogonal Procedural 4-Ch PCM Haptics (`48 kHz`):** Wheel-speed-coupled front/rear slip calibrated to the DualSense Edge's `70 Hz` VCM mechanical resonance peak, transient suspension/curb impacts, granular gravel/snow surface textures, **slip sidechain ducking**, and **airborne droop gating**—with silent speaker channels (`ch0 = ch1 = 0.0`) and zero clipping.
- **4 Adaptive Trigger Philosophies:** *Motorsport Purist* (whisper-light brake slope + lockup chatter), *Dynamic Load-Aware*, *Front-Corner 2×2 Spatial Anchor*, and *Featherweight Pure Cue*.
- **Click-Through Telemetry HUD Overlay:** Pure-`egui` grip, wheel-speed delta, and suspension travel/impact HUD—native **`wlr-layer-shell`** on Linux Wayland (floating cleanly over XWayland/Proton games) and transparent click-through viewports on Windows & X11.
- **Built-In Bench & IMU Calibration Lab:** 7 wheel patterns, 60 s stepped-sine, instant corner pulses, and an automated `40–180 Hz` VCM resonance sweep using the controller's onboard IMU.

## Documentation
- [Architecture & Protocol Blueprint](docs/architecture.md)
- [Implementation Plan](docs/implementation_plan.md)
- [Interactive HUD Overlay Mockup](docs/hud_mockup.html)
- [NOTICE](NOTICE) — Apache-2.0 protocol attribution for *DSX by Paliverse*
