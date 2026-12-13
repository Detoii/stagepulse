StagePulse — Windows Quick Start
================================

1. Connect a DualSense or DualSense Edge over USB-C.
2. In Windows Sound settings (classic Playback devices -> Configure), set the
   controller playback device ("Wireless Controller") to Quadraphonic where
   available, disable Audio Enhancements and Spatial Sound, and keep "Allow
   applications to take exclusive control of this device" enabled under
   Properties -> Advanced for ~33 ms WASAPI Exclusive haptics. Leave your normal
   speakers or headphones as the default desktop output.
3. With RBR closed, open RSF Launcher and enable UDP Telemetry:
     IP address: 127.0.0.1
     UDP port:   6776
   Do not edit RichardBurnsRally.ini manually.
4. Recommended FFB/wheel bridge: while RBR is closed, copy
   "rbr-plugin\StagePulse Plugin.dll" into your RBR "Plugins\" folder.
5. Run stagepulse.exe.
   - Config:     %APPDATA%\Detoii\StagePulse\config\config.toml
   - Recordings: %LOCALAPPDATA%\Detoii\StagePulse\data\recordings
   - Logs:       %LOCALAPPDATA%\Detoii\StagePulse\data\stagepulse.log

Full setup guide, DSX notes, and troubleshooting:
  https://github.com/Detoii/StagePulse/blob/main/docs/getting_started.md
