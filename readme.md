# Binary Bugfix

BG3 engine patch DLL

## Layout

| folder | role |
| --- | --- |
| dll/src | source code |
| dll/target/x86_64-pc-windows-msvc/debug | debug builds for automated tests |
| dll/target/x86_64-pc-windows-msvc/release | optimized builds |
| dll/dist | final release ready .DLL |

## Building

You need Windows, [Rust](https://rustup.rs) with its default MSVC toolchain, and Baldur's Gate 3.

1. Copy `game-folder.txt.sample` to `game-folder.txt` and put the path of your game's `bin` folder in it.
2. Run `.\build.ps1` in PowerShell.

This tests the code against both of the game's exes, then writes `dll/dist/BinaryBugfix.dll`. The tests
expect the game version the fixes were written for, so they can fail after a game update.

To build without the tests or the game, run `cargo build --release` in `dll`. The DLL is written to
`dll/target/x86_64-pc-windows-msvc/release`.

To build a released version, check out its tag first, for example `git checkout v1.0.0`.

## Installing

1. Install Native Mod Loader: <https://www.nexusmods.com/baldursgate3/mods/944>
2. Create `BG3/bin/NativeMods` if it does not already exist.
3. With the game closed, copy the DLL you built, `dll/dist/BinaryBugfix.dll`, to `BG3/bin/NativeMods`.