# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds the installer of Chrylux for Windows, next to the zip archive
# that build-zip.ps1 wrote, and with the same files as that archive.
#
# The installer is the one of the application framework: its packaging
# tool puts it together with NSIS. What it is told is in the bundle
# section of crates/app/tauri.conf.json and in installer.json: the
# installer runs with the rights of its user, it loads no web view
# runtime from the network, and it holds the licenses besides the
# application.
#
# Run it after build-zip.ps1, with the archive that script wrote. It needs
# the packaging tool of the framework (cargo install tauri-cli), in the
# version the release workflow names. At its first run, that tool loads
# NSIS and one plugin from GitHub and checks them against the checksums
# in its source.
# The installer is written to target\package.

param(
    [Parameter(Mandatory = $true)]
    [string] $Package
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if (-not (Test-Path -PathType Leaf $Package)) {
    throw "build-installer: $Package is not a file"
}
$Package = (Resolve-Path $Package).Path
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
Set-Location $root

$inPackage = $false
$version = $null
foreach ($line in Get-Content 'Cargo.toml') {
    if ($line -match '^\[') {
        $inPackage = $line -eq '[workspace.package]'
    } elseif ($inPackage -and $line -match '^version = "(.*)"$') {
        $version = $Matches[1]
    }
}
if (-not $version) {
    throw 'build-installer: no version found in Cargo.toml'
}
$name = [System.IO.Path]::GetFileNameWithoutExtension($Package)
if ($name -notmatch "^chrylux_$([regex]::Escape($version))_windows_(x64|arm64)$") {
    throw "build-installer: the name $name.zip does not carry the version $version"
}

# The files of the archive, where installer.json looks for the licenses.
$out = Join-Path $root 'target\package'
$files = Join-Path $out 'installer-files'
if (Test-Path $files) {
    Remove-Item -Recurse -Force $files
}
Expand-Archive -Path $Package -DestinationPath $files

# The packaging tool takes the application from where it was built. That
# has to be the application of the archive.
$built = Join-Path $root 'target\release\chrylux.exe'
if (-not (Test-Path -PathType Leaf $built)) {
    throw 'build-installer: the application is not built, run build-zip.ps1 first'
}
if ((Get-FileHash $built).Hash -ne (Get-FileHash (Join-Path $files 'chrylux.exe')).Hash) {
    throw 'build-installer: the application in target\release is not the one of the archive'
}

# Without --no-binary-patching the tool writes into the application which
# kind of package it came in, and the installer would hold another file
# than the archive.
$bundles = Join-Path $root 'target\release\bundle\nsis'
if (Test-Path $bundles) {
    Remove-Item -Recurse -Force $bundles
}
Push-Location (Join-Path $root 'crates\app')
try {
    cargo tauri bundle --bundles nsis --no-binary-patching `
        --config (Join-Path $root 'packaging\windows\installer.json')
    if ($LASTEXITCODE -ne 0) {
        throw 'build-installer: the installer could not be built'
    }
} finally {
    Pop-Location
}
if ((Get-FileHash $built).Hash -ne (Get-FileHash (Join-Path $files 'chrylux.exe')).Hash) {
    throw 'build-installer: the packaging tool changed the application in target\release'
}

$written = @(Get-ChildItem -Path $bundles -Filter '*.exe')
if ($written.Count -ne 1) {
    throw "build-installer: expected one installer in $bundles, found $($written.Count)"
}
$installer = Join-Path $out "${name}_setup.exe"
Move-Item -Force $written[0].FullName $installer
Remove-Item -Recurse -Force $files
Write-Output $installer
