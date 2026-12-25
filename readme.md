# Binary Bugfix

A Baldur's Gate 3 patch to fix engine bugs.

## Installing

1. Install Native Mod Loader: <https://www.nexusmods.com/baldursgate3/mods/944>
2. Download the latest zip from the [releases page](https://github.com/RobertSandiford/bg3-binary-bugfix/releases/latest).
3. Create `BG3/bin/NativeMods` if it does not already exist.
4. Copy `BinaryBugfix.dll` from the zip to `BG3/bin/NativeMods`. Close the game first if replacing an existing copy.

## Changes

See [spec.md](spec.md).

## Layout

| folder | role |
| --- | --- |
| dll/src | source code |
| dll/target/x86_64-pc-windows-msvc/debug | debug builds for automated tests |
| dll/target/x86_64-pc-windows-msvc/release | optimized builds |
| dll/dist | final release ready .DLL |

## Building

Building requires Windows, [Rust](https://rustup.rs) with the default MSVC toolchain, and an installation of
Baldur's Gate 3.

1. Copy `game-folder.txt.sample` to `game-folder.txt` and replace its contents with the path of the game's
   `bin` folder.
2. Run `.\build.ps1` in PowerShell.

The script tests the code against both game executables and then writes `dll/dist/BinaryBugfix.dll`. The
tests are specific to the supported game version, 4.1.1.7854485, and may fail after a game update.

To build without running the tests, run `cargo build --release` in the `dll` folder. This does not require
the game. The DLL is written to `dll/target/x86_64-pc-windows-msvc/release`.

To build a specific release, first check out the corresponding tag, for example `git checkout v1.0.0`.