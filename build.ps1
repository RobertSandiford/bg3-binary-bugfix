# Tests and builds BinaryBugfix.dll as users get it, without hotkeys, into dll\dist\.
# release.ps1 runs this and then files the DLL under its version.
# For a development build with hotkeys, run this in dll\: cargo build --release --target x86_64-pc-windows-msvc --features dev-tools
param(
    # The game's bin folder, with the two exes the fixes are checked against.
    # If left out, it comes from the BG3_BIN environment variable, or else from game-folder.txt.
    [string]$GameFolder = $env:BG3_BIN
)
$ErrorActionPreference = 'Stop'

if (-not $GameFolder) {
    $gameFolderFile = Join-Path $PSScriptRoot 'game-folder.txt'
    if (-not (Test-Path $gameFolderFile)) {
        throw 'Where is the game? Copy game-folder.txt.sample to game-folder.txt and put the path of its bin folder in it.'
    }
    $GameFolder = (Get-Content $gameFolderFile -Raw).Trim()
}

$target = 'x86_64-pc-windows-msvc'
$dllFolder = Join-Path $PSScriptRoot 'dll'
$dist = Join-Path $dllFolder 'dist'

function Assert-Success([string]$step) {
    if ($LASTEXITCODE -ne 0) { throw "$step failed, dist not changed." }
}

$supportedVersion = (Get-Content (Join-Path $dllFolder 'supported-game-version.txt') -Raw).Trim()
$gameExes ='bg3_dx11.exe', 'bg3.exe' | ForEach-Object { Join-Path $GameFolder $_ }
foreach ($gameExe in $gameExes) {
    if (-not (Test-Path $gameExe)) { throw "Game exe not found: $gameExe" }
    $gameVersion = (Get-Item $gameExe).VersionInfo.ProductVersion
    if ($gameVersion -ne $supportedVersion) {
        Write-Warning "$gameExe is version $gameVersion, but the fixes were written for $supportedVersion. Expect failed tests."
    }
}

Push-Location $dllFolder
try {
    foreach ($gameExe in $gameExes) {
        Write-Host "Checking against $gameExe"
        $env:BG3_EXE = $gameExe
        cargo test --target $target --target-dir target -- --include-ignored
        Assert-Success "Tests against $gameExe"
    }
    # The compiler puts the paths of source files in the DLL, so shorten the ones on this computer.
    $shorterPaths = "$(rustc --print sysroot)=rust", "$dllFolder=dll" | ForEach-Object { "'--remap-path-prefix=$_'" }
    $addFlags = "target.$target.rustflags=[$($shorterPaths -join ', ')]"
    cargo build --release --target $target --target-dir target --config $addFlags
    Assert-Success 'Build'
}
finally {
    Remove-Item Env:BG3_EXE -ErrorAction SilentlyContinue
    Pop-Location
}

$built = Join-Path $dllFolder "target\$target\release\BinaryBugfix.dll"
$contents = [Text.Encoding]::GetEncoding('iso-8859-1').GetString([IO.File]::ReadAllBytes($built))
if ($contents.Contains('GetAsyncKeyState')) { throw 'The DLL can read the keyboard, so it has hotkeys. dist not changed.' }
if ($contents.Contains($HOME)) { throw "The DLL contains the path $HOME. dist not changed." }

New-Item -ItemType Directory -Force $dist | Out-Null
Copy-Item $built $dist
Get-Item (Join-Path $dist 'BinaryBugfix.dll') | Select-Object FullName, Length, LastWriteTime
