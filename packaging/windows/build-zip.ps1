# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds the package of Chrylux for Windows: a zip archive with the
# application, its license and the licenses of what is compiled into it.
#
# The archive holds no installer. Nothing runs when it is unpacked, and
# nothing in it asks for administrator rights.
#
# Run it after the user interface was built (see the README). It needs the
# Rust toolchain and cargo-about.
# The archive is written to target\package.

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
Set-Location $root

if (-not (Test-Path 'ui\dist\browser\index.html')) {
    throw "build-zip: the user interface is not built, run 'npm run build' in ui first"
}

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
    throw 'build-zip: no version found in Cargo.toml'
}

$hostLine = rustc -vV | Where-Object { $_ -like 'host: *' }
if ($LASTEXITCODE -ne 0 -or -not $hostLine) {
    throw 'build-zip: rustc did not name the system it builds for'
}
$target = ($hostLine -replace '^host: ', '').Trim()
switch -Wildcard ($target) {
    'x86_64-*-windows-*' { $architecture = 'x64' }
    'aarch64-*-windows-*' { $architecture = 'arm64' }
    default { throw "build-zip: $target is not a system this package is built for" }
}

cargo build --release --locked -p chrylux-app
if ($LASTEXITCODE -ne 0) {
    throw 'build-zip: the application could not be built'
}

$out = Join-Path $root 'target\package'
$name = "chrylux_${version}_windows_${architecture}"
$stage = Join-Path $out $name
$package = Join-Path $out "$name.zip"
if (Test-Path $stage) {
    Remove-Item -Recurse -Force $stage
}
if (Test-Path $package) {
    Remove-Item -Force $package
}
New-Item -ItemType Directory -Force $stage | Out-Null

Copy-Item 'target\release\chrylux.exe' (Join-Path $stage 'chrylux.exe')
Copy-Item 'LICENSE' (Join-Path $stage 'LICENSE.txt')

# The licenses of the crates in the binary, for this system only, and
# after them the licenses of the packages in the user interface, which
# its build wrote.
$notices = Join-Path $stage 'THIRD-PARTY-LICENSES.txt'
cargo about generate --locked --fail --target $target -m crates/app/Cargo.toml `
    -o $notices packaging/third-party-licenses.hbs
if ($LASTEXITCODE -ne 0) {
    throw 'build-zip: the licenses of the crates could not be collected'
}
$ui = 'ui\dist\3rdpartylicenses.txt'
if (-not (Test-Path $ui)) {
    throw 'build-zip: the build of the user interface wrote no licenses'
}
$text = [System.IO.File]::ReadAllText($notices) +
    "`n" + ('=' * 78) + "`nPackages in the user interface`n" + ('=' * 78) + "`n`n" +
    [System.IO.File]::ReadAllText((Join-Path $root $ui))
[System.IO.File]::WriteAllText($notices, ($text -replace "`r`n", "`n"))

Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $package
Remove-Item -Recurse -Force $stage
Write-Output $package
