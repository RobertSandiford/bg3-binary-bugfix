# Releases a new version. Commit your changes first, then:
#
#   .\release.ps1 patch     1.2.3 -> 1.2.4 (or minor -> 1.3.0, or major -> 2.0.0)
#   .\release.ps1 1.5.0     that exact version
#
# It raises the version in dll\Cargo.toml, runs build.ps1, commits the new version and tags it
# v<version>. The DLL goes to dll\dist\BinaryBugfix-<version>\, and that folder is zipped beside it,
# ready to upload. If the build fails, the old version is put back. It does not push.
#Requires -Version 7
# Older versions write zips that do not unpack properly on Linux.
param(
    [Parameter(Mandatory)]
    [ValidatePattern('^(major|minor|patch|\d+\.\d+\.\d+)$')]
    [string]$NewVersion,
    # The game's bin folder, passed on to build.ps1.
    [string]$GameFolder = $env:BG3_BIN
)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

function Assert-Success([string]$step) {
    if ($LASTEXITCODE -ne 0) { throw "$step failed." }
}

$changes = git status --porcelain
Assert-Success 'git status'
if ($changes) { throw "Commit or stash your changes first:`n$($changes -join "`n")" }

$cargoToml = Join-Path $PSScriptRoot 'dll\Cargo.toml'
$versionLine = '(?m)^version = "(\d+)\.(\d+)\.(\d+)"'
$contents = [IO.File]::ReadAllText($cargoToml)
if ($contents -notmatch $versionLine) { throw "No version found in $cargoToml." }
$major, $minor, $patch = [int]$Matches[1], [int]$Matches[2], [int]$Matches[3]
$version = switch ($NewVersion) {
    'major' { "$($major + 1).0.0" }
    'minor' { "$major.$($minor + 1).0" }
    'patch' { "$major.$minor.$($patch + 1)" }
    default { $NewVersion }
}

$tag = "v$version"
$versionFolder = "dll\dist\BinaryBugfix-$version"
$zip = "$versionFolder.zip"
if ([version]$version -le [version]"$major.$minor.$patch") { throw "$version is not above the current $major.$minor.$patch." }
if (git tag --list $tag) { throw "Tag $tag already exists." }
foreach ($output in $versionFolder, $zip) {
    if (Test-Path $output) { throw "$output already exists." }
}

$versionFiles = 'dll/Cargo.toml', 'dll/Cargo.lock'
try {
    [IO.File]::WriteAllText($cargoToml, ($contents -replace $versionLine, "version = `"$version`""))
    & .\build.ps1 -GameFolder $GameFolder
    git commit --quiet -m "release $version" -- $versionFiles
    Assert-Success 'git commit'
}
catch {
    git restore --staged --worktree -- $versionFiles
    throw "$_ Nothing released, the version is still $major.$minor.$patch."
}
git tag -a $tag -m "Binary Bugfix $version"
Assert-Success "The release is committed, but tagging it $tag"

New-Item -ItemType Directory $versionFolder | Out-Null
Copy-Item 'dll\dist\BinaryBugfix.dll' $versionFolder
Compress-Archive $versionFolder $zip
Write-Host "Released $tag, ready to upload: $zip"
