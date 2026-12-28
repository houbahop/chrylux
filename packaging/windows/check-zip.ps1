# SPDX-License-Identifier: GPL-3.0-or-later
#
# Checks the package of Chrylux for Windows: it holds the files that are
# expected and no others, and its name carries the version.

param(
    [Parameter(Mandatory = $true)]
    [string] $Package
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if (-not (Test-Path -PathType Leaf $Package)) {
    throw "check-zip: $Package is not a file"
}
$Package = (Resolve-Path $Package).Path

Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [System.IO.Compression.ZipFile]::OpenRead($Package)
try {
    $found = @($archive.Entries | ForEach-Object { $_.FullName } | Sort-Object)
    $empty = @($archive.Entries | Where-Object { $_.Length -eq 0 } | ForEach-Object { $_.FullName })
} finally {
    $archive.Dispose()
}
$found | ForEach-Object { Write-Output $_ }

$expected = @('chrylux.exe', 'LICENSE.txt', 'THIRD-PARTY-LICENSES.txt') | Sort-Object
$difference = @(Compare-Object $expected $found -CaseSensitive)
if ($difference.Count -ne 0) {
    $difference | ForEach-Object {
        $side = if ($_.SideIndicator -eq '<=') { 'expected and not found' } else { 'found and not expected' }
        Write-Output "check-zip: $($_.InputObject): $side"
    }
    throw 'check-zip: the package differs from what is expected'
}
if ($empty.Count -ne 0) {
    throw "check-zip: empty in the package: $($empty -join ', ')"
}

# The name of the package carries the version of the workspace.
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$inPackage = $false
$version = $null
foreach ($line in Get-Content (Join-Path $root 'Cargo.toml')) {
    if ($line -match '^\[') {
        $inPackage = $line -eq '[workspace.package]'
    } elseif ($inPackage -and $line -match '^version = "(.*)"$') {
        $version = $Matches[1]
    }
}
$name = [System.IO.Path]::GetFileName($Package)
if ($name -notmatch "^chrylux_$([regex]::Escape($version))_windows_(x64|arm64)\.zip$") {
    throw "check-zip: the name $name does not carry the version $version"
}

Write-Output 'check-zip: the package holds what is expected'
