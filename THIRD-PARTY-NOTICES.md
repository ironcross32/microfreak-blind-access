# Third-party notices

MicroFreak Blind Access is MIT licensed (see `LICENSE`). The programs include
the following third-party software.

## Prism (statically linked)

[Prism](https://github.com/ethindp/prism) is licensed under the Mozilla
Public License 2.0. Its source code is available from that repository, and
the exact version built into this release is the one vendored by the
`prism-sys` crate (0.1.7). MPL-2.0 applies file by file to Prism's own
files; this project does not modify them.

Prism itself incorporates third-party code. Its NOTICE file describes it in
full; in brief: simdutf (Apache-2.0), the NVDA Controller Client RPC
interface definitions (relicensed by their copyright holder to MPL-2.0 for
Prism), Moderncom (MIT), dr_wav (public domain), concurrentqueue
(BSD-2-Clause), {fmt} (MIT), Google Highway (Apache-2.0 or BSD-3-Clause), and
utility functions from NVGT (zlib-style licence).

No NVDA controller DLL is shipped: Prism talks to NVDA through its built-in
RPC client.

## wxWidgets (statically linked through wxDragon)

[wxWidgets](https://www.wxwidgets.org/) 3.3 is licensed under the wxWindows
Library Licence, which permits distributing binaries that link it statically
under the terms of the distributor's choice.

## Microsoft Visual C++ runtime

The installer includes unmodified Visual C++ runtime DLLs (`msvcp140.dll`,
`msvcp140_atomic_wait.dll`, `vcruntime140.dll` and `vcruntime140_1.dll`).
They are Microsoft's redistributable files, distributed under the Visual
Studio licence terms, and are not covered by this project's MIT licence.

## Rust crates

These crates are linked into the programs, each under the licence stated in
its own package: wxdragon (MIT or Apache-2.0), prismer and prism-sys (MIT),
midir (MIT), tray-icon, muda and global-hotkey (MIT or Apache-2.0),
interprocess (MIT or Apache-2.0), serde, serde_json, toml (MIT or
Apache-2.0), sha2, hex, crc32fast (MIT or Apache-2.0), tracing and its
companions (MIT), crossbeam-channel (MIT or Apache-2.0), dirs (MIT or
Apache-2.0), windows-sys (MIT or Apache-2.0). Run `cargo tree` in the source
repository for the complete list, including transitive dependencies.

## Arturia

MicroFreak is a trademark of Arturia. This project is unofficial and is not
affiliated with or endorsed by Arturia. The firmware patcher ships only this
project's own patch code and the original bytes it checks; it never includes
Arturia's firmware. You supply the official update yourself.
