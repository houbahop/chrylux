<p align="center">
  <img src="assets/icon/chrylux.svg" width="128" height="128" alt="Chrylux logo">
</p>

<h1 align="center">Chrylux</h1>

<p align="center">
  Open-source lighting control for Logitech RGB devices on Windows and Linux, written in Rust.
</p>

<p align="center">
  <a href="https://github.com/houbahop/chrylux/actions/workflows/ci.yml"><img src="https://github.com/houbahop/chrylux/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="License: GPL-3.0-or-later"></a>
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux-lightgrey" alt="Platforms: Windows and Linux">
</p>

<p align="center">
  <img src="docs/screenshot.png" width="900" alt="The Chrylux window: the list of devices, three profiles, a color for each key, the effect of the logo, the brightness, and the battery and firmware of the keyboard">
</p>

Chrylux speaks HID++ 2.0 to the device directly. It does not need Logitech G HUB and does not use the Logitech SDK.

## Features

- **Effects and brightness.** Off, static, breathe and cycle for each part of a device, such as the keys and the logo, with a color and a speed.
- **A color for each key.** Keys are colored one by one on a picture of the keyboard, in the ANSI and the ISO shape.
- **Profiles.** What a device shows is kept under a name and shown again with one click. The profile that the device shows is marked as active.
- **Lighting that comes back.** A wireless keyboard wakes up with its own lighting. Chrylux shows the chosen lighting again, also while its window is closed.
- **Battery and firmware.** The voltage of the battery, an estimate of how full it is, whether it is being charged, and the versions of the firmware.
- **System tray.** Closing the window leaves Chrylux running behind its icon. Quitting hands the lighting back to the device.
- **Nothing stored in the device.** Effects are sent with the request not to store them, so the device keeps its own lighting for when Chrylux hands back.
- **Command line tools.** One lists the HID++ features of connected devices, one sets the lighting.

## Supported devices

Chrylux has been used with one device: a Logitech G915 keyboard, connected through its LIGHTSPEED receiver and by its USB cable, on Windows.

It goes by the features a device reports and not by its model, so another device with the same HID++ 2.0 lighting features can work. None has been tried.

On Linux, Chrylux has been run without a device only, and its udev rule names the G915 on its cable and the LIGHTSPEED receiver of the G915, and nothing else. See [docs/linux.md](docs/linux.md).

## Getting started

Packages are on the [releases page](https://github.com/houbahop/chrylux/releases): a zip archive and an installer for Windows, and a Debian package. What each one holds and how to check a download is in [docs/releases.md](docs/releases.md). The packages carry no signature of a code signing certificate, so Windows warns before it runs one.

Building Chrylux from source needs:

- [Rust](https://rustup.rs). The toolchain pinned in `rust-toolchain.toml` is installed by rustup on the first build.
- [Node.js](https://nodejs.org) 24, for the user interface.
- On Linux, the development packages of WebKitGTK 4.1 and GTK 3.

```
git clone https://github.com/houbahop/chrylux.git
cd chrylux/ui
npm ci
npm run build
cd ..
cargo run -p chrylux-app
```

The user interface is built first, because the application compiles it into its binary and loads nothing else.

On Linux, a udev rule gives the logged-in user access to the device, and a script builds a Debian package that installs the application together with that rule. Both are described in [docs/linux.md](docs/linux.md).

## Usage

Chrylux finds the connected devices with lighting and opens the first one. Choosing an effect or a key color puts Chrylux in control of the lighting, and "Hand back to the device" ends that.

A keyboard that goes from its receiver to its cable, or back, is found again without a click, and so is a wireless keyboard that was asleep when Chrylux looked for devices and wakes up with a key.

The list of devices shows the connected ones and, as not connected, every device that has saved lighting or profiles. "Select" opens another connected device, and "Remove" gives up what is saved for one that is not connected.

"Save what is shown" keeps the lighting as a profile, and "Show" brings a profile back. What was chosen last is kept as well, and the device shows it again when Chrylux starts.

Closing the window does not end Chrylux. Its icon in the system tray brings the window back, and "Quit Chrylux" ends it.

Every part of the window is described in [docs/application.md](docs/application.md).

## Command line tools

```
cargo run -p chrylux-probe
cargo run -p chrylux-light -- info
cargo run -p chrylux-light -- static ff8800
```

The probe only reads: it prints the HID++ version, the name and the feature table of each connected device. The lighting tool shows an effect or key colors for a few seconds and puts the device back as it was. All commands are in [docs/command-line.md](docs/command-line.md).

## Security

Software that can write to a keyboard can also be abused to attack it, so Chrylux follows a few fixed rules:

- Only typed, validated commands reach the device layer. There is no interface for raw HID data.
- Requests are checked against a default-deny allowlist of features and functions. Firmware update, receiver pairing and host switching are refused in code, and so are the functions that change the lighting stored in the device and the one that reads the serial number of a device.
- No macros, key remapping or "run a program" actions.
- The window of the application can call ten lighting commands, one that asks whether devices should be looked for again, two for what is kept for each device, one that reads the battery and the firmware of a device and one that ends the application, and nothing else. It has no access to files, other programs or the network, and it cannot load pages from outside the application.
- No network access, no background service, no administrator rights.
- Everything a device sends back is treated as untrusted input.

Details and known limits are in [docs/threat-model.md](docs/threat-model.md). To report a vulnerability, see [SECURITY.md](SECURITY.md).

## Project layout

| Path | What it is |
| ---- | ---------- |
| `crates/hidpp` | HID++ report framing and parsing, without any I/O |
| `crates/policy` | The default-deny allowlist of HID++ features |
| `crates/transport` | Device I/O through `hidapi`, with a scripted mock for tests |
| `crates/device` | HID++ 2.0 requests to one device, each checked against the allowlist |
| `crates/lighting` | Brightness, effects and per-key colors, checked against what the device reports |
| `crates/info` | Battery and firmware of a device, read only |
| `crates/control` | The commands a user interface may use |
| `crates/store` | The file that keeps the chosen lighting and the profiles |
| `crates/app` | The desktop application, a Tauri window around `crates/control` |
| `ui` | The user interface, written with Angular and Tailwind CSS |
| `crates/probe`, `crates/light` | The command line tools |
| `packaging/linux` | The udev rule and the scripts for the Debian package |
| `packaging/windows` | The scripts for the package and the installer for Windows |
| `fuzz` | Fuzz targets for what a device sends and for the file of the lighting |
| `assets/icon` | The Chrylux icon in the common formats and sizes |

## Development

```
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

These commands build the application as well, so the user interface has to be built before, as shown under "Getting started". In `ui`, `npm run format:check` checks the format of the user interface.

CI runs the same checks on Windows and Linux, builds the Debian package, audits the dependencies, and runs the fuzz targets for a short time.

The fuzz targets for everything that reads what a device or a file holds are in [fuzz](fuzz/README.md).

How the packages of a release are built, signed and checked is described in [docs/releases.md](docs/releases.md).

## Contributing

Bug reports and pull requests are welcome. For a problem with a device, the output of `cargo run -p chrylux-probe` helps: it holds no serial number.

Please do not open a public issue for a security problem. [SECURITY.md](SECURITY.md) says how to report one.

CI runs the checks under "Development" on every pull request. What may be sent to a device is decided in `crates/policy`, and [docs/threat-model.md](docs/threat-model.md) explains where the boundaries are and why, so it is the place to start for a change there.

## License

Chrylux is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version. See [LICENSE](LICENSE).

## Trademarks

Logitech, Logitech G, G HUB, LIGHTSPEED and LIGHTSYNC are trademarks of Logitech. Chrylux is an independent project. It is not affiliated with, endorsed by or supported by Logitech.
