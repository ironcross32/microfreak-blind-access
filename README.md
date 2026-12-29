# MicroFreak Blind Access

MicroFreak Blind Access (MFBA) makes the Arturia MicroFreak usable with a
screen reader. It speaks what the synth reports, such as matrix focus, rates,
tempo, the Utility menu, preset names and mode changes. It also lets you edit
the main knob parameters and the modulation matrix from an accessible window.

This project is unofficial. It is not affiliated with or endorsed by Arturia.

## What you get

- **The agent** (`mfba-agent.exe`) starts when you log on and runs in the
  notification area. It owns the MIDI connection, speech and the global
  hotkeys. Other programs such as REAPER can use the MicroFreak at the same
  time when Windows MIDI Services allows it.
- **The window** (`mfba.exe`) has five tabs: Live edit, Matrix, Presets,
  Samples and Status. It also has the Preferences dialog and the firmware patcher.
- **The firmware patcher** (File > Create patched firmware) builds the patched
  MicroFreak update from your own copy of the official 5.0.0.2084 update.
  MFBA never ships Arturia's firmware.

Most of the speech needs the patched firmware. Live editing also works with
stock firmware.

## Installing

Download the installer from the
[Releases page](https://github.com/ironcross32/microfreak-blind-access/releases).
It needs 64-bit Windows and installs for your user account only. It is not
code signed, so SmartScreen may warn you.

To use the patched firmware, get Arturia's 5.0.0.2084 update, choose File >
Create patched firmware, and load the result with MIDI Control Center. This is
an unofficial modification that you flash at your own risk. To return to stock
firmware, hold Shift + Arp + Oct while powering on, then load the official
update in MIDI Control Center.

## Default hotkeys

| Action | Keys |
| --- | --- |
| MicroFreak screen reader on or off | Ctrl+Alt+Shift+K |
| Show or hide the window | Ctrl+Alt+K |
| Stop speech (only when speech is not a screen reader) | Ctrl+Shift+S |
| Preferences, inside the window | Ctrl+comma |

Training mode, read tempo and read rates have no default keys. Set them in
Preferences.

## Live editing

Each control sends its value 2 seconds after you stop changing it. Enter
sends it at once and Escape cancels it. Each value is written, then read
back. If the synth rejects it, you hear the Windows error sound and the
reason is spoken. A value that is sent successfully makes no sound.

Matrix depths can be set from 0 to 99 percent. The stock write message
cannot carry negative depths.

## Files

- Settings: `%APPDATA%\MicroFreak Blind Access\config.toml`
- Logs: `%LOCALAPPDATA%\MicroFreak Blind Access\logs` (no note data is logged)

## Building

You need Rust (stable), CMake and a C++ compiler; wxWidgets is downloaded by
the build.

```
cargo build --release --workspace
cargo test --workspace
cargo packager -c packager.toml --formats nsis   # per-user installer
```

The patcher test compares against `build.py` byte for byte when
`MFBA_STOCK_MFF` points to the stock update. Otherwise it is skipped.

`golden/generate.cjs` records transcripts from the original JavaScript
companion. `crates/core/tests/golden.rs` checks that the Rust core
reproduces them exactly.

## Licence

MIT. See `LICENSE`, and `THIRD-PARTY-NOTICES.md` for Prism (MPL-2.0),
wxWidgets and the Rust crates.
