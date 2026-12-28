# SPDX-License-Identifier: GPL-3.0-or-later
#
# Checks the installer of Chrylux for Windows against the zip archive it
# was built next to: it holds the files of the archive, each of them
# unchanged, the parts of the installer itself that are named below and
# nothing else, it asks for no administrator rights, and its name is the
# name of the archive.
#
# It needs 7-Zip, which unpacks an installer of this kind.

param(
    [Parameter(Mandatory = $true)]
    [string] $Installer,
    [Parameter(Mandatory = $true)]
    [string] $Package
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

foreach ($file in $Installer, $Package) {
    if (-not (Test-Path -PathType Leaf $file)) {
        throw "check-installer: $file is not a file"
    }
}
$Installer = (Resolve-Path $Installer).Path
$Package = (Resolve-Path $Package).Path

$sevenZip = Get-Command 7z -ErrorAction Ignore | Select-Object -First 1 -ExpandProperty Source
if (-not $sevenZip) {
    $sevenZip = Join-Path $env:ProgramFiles '7-Zip\7z.exe'
}
if (-not (Test-Path -PathType Leaf $sevenZip)) {
    throw 'check-installer: 7-Zip was not found'
}

$work = Join-Path ([System.IO.Path]::GetTempPath()) "chrylux-check-$([System.Guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory $work | Out-Null
$failed = $false
try {
    $fromArchive = Join-Path $work 'archive'
    $fromInstaller = Join-Path $work 'installer'
    Expand-Archive -Path $Package -DestinationPath $fromArchive
    # A file that is not an installer of this kind ends the check here.
    $log = & $sevenZip x -y -bd "-o$fromInstaller" $Installer
    if ($LASTEXITCODE -ne 0) {
        $log | ForEach-Object { Write-Output $_ }
        throw "check-installer: $Installer could not be unpacked"
    }

    $names = {
        param($folder)
        @(Get-ChildItem -Recurse -File -Force $folder | ForEach-Object {
            $_.FullName.Substring($folder.Length + 1).Replace('\', '/')
        })
    }
    $files = & $names $fromArchive
    # What the installer shows and runs while it works: its pages, and the
    # plugins for the start menu, for calls to Windows and for finding a
    # Chrylux that runs. A plugin that loads files from the network is not
    # among them.
    $own = @(
        '$PLUGINSDIR/modern-wizard.bmp',
        '$PLUGINSDIR/nsDialogs.dll',
        '$PLUGINSDIR/nsis_tauri_utils.dll',
        '$PLUGINSDIR/StartMenu.dll',
        '$PLUGINSDIR/System.dll'
    )
    # Not every version of 7-Zip lists the uninstaller.
    $found = @(& $names $fromInstaller | Where-Object { $_ -ne 'uninstall.exe' } | Sort-Object)
    $expected = @($files + $own | Sort-Object)
    $found | ForEach-Object { Write-Output $_ }
    foreach ($entry in @(Compare-Object $expected $found -CaseSensitive)) {
        $side = if ($entry.SideIndicator -eq '<=') { 'expected and not found' } else { 'found and not expected' }
        Write-Output "check-installer: $($entry.InputObject): $side"
        $failed = $true
    }

    foreach ($file in $files) {
        $inInstaller = Join-Path $fromInstaller $file
        if ((Test-Path -PathType Leaf $inInstaller) -and
            (Get-FileHash $inInstaller).Hash -ne (Get-FileHash (Join-Path $fromArchive $file)).Hash) {
            Write-Output "check-installer: ${file}: differs from the file of the archive"
            $failed = $true
        }
    }
} finally {
    Remove-Item -Recurse -Force $work
}

# The installer says in its manifest with which rights it wants to run.
$bytes = [System.IO.File]::ReadAllBytes($Installer)
$text = [System.Text.Encoding]::GetEncoding(28591).GetString($bytes)
if (-not $text.Contains('requestedExecutionLevel level="asInvoker"')) {
    Write-Output 'check-installer: the installer does not ask to run with the rights of its user'
    $failed = $true
}
if ($text.Contains('level="requireAdministrator"') -or $text.Contains('level="highestAvailable"')) {
    Write-Output 'check-installer: the installer asks for administrator rights'
    $failed = $true
}

$name = [System.IO.Path]::GetFileNameWithoutExtension($Package) + '_setup.exe'
if ([System.IO.Path]::GetFileName($Installer) -cne $name) {
    Write-Output "check-installer: the name of the installer is not $name"
    $failed = $true
}

if ($failed) {
    throw 'check-installer: the installer differs from what is expected'
}
Write-Output 'check-installer: the installer holds what is expected'
