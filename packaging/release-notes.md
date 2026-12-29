First release of MicroFreak Blind Access, which makes the Arturia MicroFreak usable with a screen reader on 64-bit Windows.

## Install

1. Download and run the `-setup.exe` file below. It installs for your user account only.
2. The installer is not code signed, so Windows SmartScreen may warn you. Choose More info, then Run anyway.
3. Connect the MicroFreak by USB and start MicroFreak Blind Access.

Live editing works with stock firmware. Most speech needs the patched firmware.

## Patched firmware (optional)

This is an unofficial firmware modification. Flash it at your own risk.

1. Get the official MicroFreak 5.0.0.2084 update from Arturia. No other version works.
2. In the app, choose File, then Create patched firmware. This makes patch 1.1.
3. Load the resulting file with Arturia's MIDI Control Center.

To go back to stock firmware, hold Shift + Arp + Oct while powering on the synth, then load the official update in MIDI Control Center.

## Known limits

- Only tested with one MicroFreak on Windows 11. Not every feature of firmware patch 1.1 has been checked on hardware.
- Exporting, deleting and moving samples have not been tried on hardware. Back up your samples first.
- There is no macOS or Linux version.

This project is not affiliated with or endorsed by Arturia.
