StagePulse — Windows Quick Start
================================

1. Connect a DualSense or DualSense Edge over USB.
2. In Windows Sound settings (classic Playback devices -> Configure), set the
   controller playback device ("Wireless Controller") to Quadraphonic where
   available, and disable Audio Enhancements and Spatial Sound for that device.
   Keep your normal speakers/headphones as the default desktop output.
3. In RSF Launcher (with RBR closed), enable UDP Telemetry:
     IP address: 127.0.0.1
     UDP port:   6776
   Do not edit RichardBurnsRally.ini manually.
4. Optional FFB/wheel bridge: copy "rbr-plugin\StagePulse Plugin.dll" into
   your RBR "Plugins\" folder while RBR is closed.
5. Run stagepulse.exe.
   - Config is saved to:     %APPDATA%\Detoii\StagePulse\config\config.toml
   - Recordings are saved to: %LOCALAPPDATA%\Detoii\StagePulse\data\recordings

Full setup, DSX notes, and troubleshooting:
  https://github.com/Detoii/StagePulse/blob/main/docs/getting_started.md
