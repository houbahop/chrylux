<p align="center">
  <img src="assets/icon/chrylux.svg" width="128" height="128" alt="Chrylux logo">
</p>

# Chrylux

Open-source lighting control for Logitech RGB devices on Windows and Linux, written in Rust.

Chrylux speaks HID++ 2.0 to the device directly. It does not need Logitech G HUB and does not use the Logitech SDK.

## Status

This repository contains the protocol foundation, the lighting functions, two command line tools and a desktop application that sets effects and brightness.

- `crates/hidpp`: HID++ report framing and parsing, without any I/O
- `crates/policy`: the default-deny allowlist of HID++ features
- `crates/transport`: device I/O through `hidapi`, with a scripted mock for tests
- `crates/device`: HID++ 2.0 requests to one device, each checked against the allowlist
- `crates/lighting`: brightness, effects and per-key colors, with every value checked against what the device reports
- `crates/info`: what a device reports about its battery and its firmware, read only
- `crates/control`: the commands a user interface may use: scan, open a device, effects, brightness, hand back, battery and firmware
- `crates/store`: the file that keeps the lighting chosen for each device and the profiles of each device, as plain data in a fixed form with size limits
- `crates/app`: the desktop application, a Tauri window around `crates/control`
- `ui`: the user interface of the application, written with Angular and Tailwind CSS
- `crates/probe`: a command line tool that lists the HID++ features of connected devices
- `crates/light`: a command line tool that sets the lighting of a connected device
- `packaging/linux`: the udev rule for device access on Linux, and the scripts that build and check the Debian package
- `assets/icon`: the Chrylux icon as SVG, PNG in the common sizes, Windows ICO and a freedesktop `hicolor` tree

## Application

```
cd ui
npm ci
npm run build
cd ..
cargo run -p chrylux-app
```

The application finds the connected devices with lighting and opens the first one. For each cluster of the device, such as the keys and the logo, it offers the effects off, static, breathe and cycle with a color and a speed, and it sets the brightness. Where the device reports a few levels of brightness, the window has a button for each, and a slider otherwise. The first effect puts the application in control of the lighting. Effects are sent with the request not to store them in the device.

A wireless keyboard that is left alone goes to sleep and wakes up with its own lighting. The application shows its lighting again when the keyboard reports that something changed, as it does when it wakes up, also while the window is closed. If a keyboard takes its lighting back without reporting it, the window says so when it is looked at again, and the next effect or key color takes the lighting once more.

The application keeps what was chosen for a device, the effect of each cluster and the colors of the keys, and the device shows it again when the application opens it: when Chrylux is started and after "Scan again". Opening such a device puts the application in control of its lighting. "Hand back to the device" ends that, and nothing is shown again on the device until the next choice. Quitting Chrylux does not end it. The brightness is not kept, because it is a setting of the device itself. What is kept goes by the name a device reports, so two devices of the same model share it. It is in the file `lighting.json`, in `%LOCALAPPDATA%\io.github.houbahop.chrylux` on Windows and in `io.github.houbahop.chrylux` below the configuration directory of the user on Linux. Removing the file removes what is kept.

What a device shows can be kept as a profile under a name, and a profile can be shown again and deleted. A device can have 16 profiles. A profile holds the effects and the colors of the keys, not the brightness, and it belongs to the devices that report the same name. Showing a profile gives each cluster of the profile its effect, and the colors it has for keys take the place of the ones the keys show. A cluster that the profile does not name keeps what it shows. So do the keys, colors of single keys included, if the profile has neither an effect nor colors for them. Profiles are in the same file.

The window marks the profile that the device shows as active. A profile is active while the device shows all of what the profile holds, so that showing it would change nothing. After a change of the lighting, the profile that was shown or saved last reads "Changed since" until a profile is active again. Which profile was shown last is not kept: after a start, the profile is active that holds what the device shows again.

For a keyboard with a color per key, the application shows a picture of the keyboard. Keys show one effect on all of them or a color each, never both, so the card of the keys has a side for each, "Effect" and "Key colors". The side that the keys show is marked, and the picture shows it. Looking at the other side changes nothing on the device. On the side of the key colors, a click gives a key the chosen color, and "Color all keys" gives it to every key. These colors take the place of the effect on the keys, and an effect takes the place of the colors. The picture comes in the ANSI and the ISO shape and takes its labels from the layout the user types with, where the web view knows it. It shows a full-size keyboard with G keys, and a key whose light the device does not report cannot be chosen. On a G915 with the ISO shape, every key of the picture lit the key it shows.

The window uses the width it has: the profiles and what the device reports about itself are next to the lighting, and below each other in a narrow window. The window is dark, and it asks the system for a dark frame as well, whatever the system is set to.

Under "Battery and firmware" the window shows the voltage of the battery of the device, whether the battery is being charged, and the versions of its firmware. A device of this kind reports the voltage and not how full its battery is, and Chrylux shows what the device reports. This is read when the device is opened and with "Read again", not on a timer, because a wireless device stays awake while it is asked. Nothing of it is kept, and the serial number of a device is not read.

Closing the window does not end the application. It keeps running behind its icon in the system tray, and the lighting stays as it was set. A click on the icon brings the window back, and so does starting Chrylux again: the application runs once per user. "Hand back to the device" in the window puts the device back in control, and so does quitting, with "Quit Chrylux" in the window or in the menu of the icon.

Not every Linux desktop shows tray icons, and Chrylux cannot tell whether one does. On Linux the window is therefore hidden only if a second start can bring it back, which needs a directory of the user alone for the lock file: the run time directory of the user, or the directory of the settings. Where there is neither, closing the window quits the application, and it says so in its window and when it starts. On Windows the window is then still hidden, because the tray icon brings it back, and it says that starting Chrylux again does not.

The user interface is built first, because the application compiles it into its binary and loads nothing else. Building needs Node.js 24. On Linux it also needs the development packages of WebKitGTK 4.1 and GTK 3, and the tray icon needs the library `libayatana-appindicator3` or `libappindicator3` when the application runs. Without that library the application runs without the icon. With a device, the application has been run on Windows only: with a G915 keyboard connected through its LIGHTSPEED receiver. For Linux, see below.

## Probe

```
cargo run -p chrylux-probe
```

The probe finds connected Logitech devices and receivers and prints, for each device, its HID++ version, name and feature table, with a column showing whether the allowlist permits each feature.

It only reads. It sends ping, feature lookup, feature table and device name queries, and nothing that changes the device. It does not read serial numbers.

On Linux, the user running the probe needs read and write access to the device's `hidraw` node, which the udev rule under "Linux" gives. A node that carries the HID++ collection together with a keyboard, mouse or other input collection is not opened, and the probe reports it as such.

## Lighting tool

```
cargo run -p chrylux-light -- info
cargo run -p chrylux-light -- static ff8800
cargo run -p chrylux-light -- breathe 00a0ff --period 3000
cargo run -p chrylux-light -- cycle --seconds 30
cargo run -p chrylux-light -- keys ff0000 1 2 3 4
cargo run -p chrylux-light -- brightness 50
```

Apart from `release`, each command works on the first connected device that has the features it needs.

`info` only reads. It prints the lighting control state, the brightness and its range, the clusters with their effects, and the zones that can have their own color. It also prints the voltage of the battery, whether the battery is being charged, and the versions of the firmware. It does not read serial numbers.

`static`, `breathe`, `cycle`, `off` and `keys` put the host in control of the lighting, show what was asked for, wait (10 seconds unless `--seconds` says otherwise) and then put the device back into the control state it was in before. Effects are sent with the request not to store them in the device. If the tool is stopped while it waits, the device stays under host control. `release` hands the lighting back then, on every connected device with lighting effects.

`brightness` without a value prints the brightness. With a value it sets it, after checking the value against the range the device reports.

A color is six hexadecimal digits. A zone is an ID from the list that `info` prints. An effect the device does not list, a zone it does not have and a value outside its range are refused before anything is sent.

Tested on Windows with a G915 keyboard connected through its LIGHTSPEED receiver: the static color and the key colors were shown, and the keyboard's own lighting came back afterwards. On that keyboard the zones 1 to 4 are the keys A to D.

## Linux

Chrylux talks to a device through its `hidraw` node, which belongs to root. The udev rule in `packaging/linux/70-chrylux.rules` gives access to the user who is logged in at the computer, and to nobody else. It names each supported product together with the one USB interface that carries its HID++ reports, so it gives no access to the interfaces that deliver what is typed. The one product it names is the LIGHTSPEED receiver of the G915 (`046d:c541`). Another device needs a line of its own.

The Debian package installs the application, its entry for the desktop, its icons and that rule. It runs nothing at installation. It is built on the kind of system it is for, after the user interface, and needs `dpkg-dev` and `binutils` besides what building the application needs:

```
sh packaging/linux/build-deb.sh
sudo apt install ./target/package/chrylux_0.1.0_amd64.deb
```

The rule applies to a device when it is connected, so a receiver that was plugged in before has to be plugged in again. Without the package, the rule can be copied to `/etc/udev/rules.d/` by hand.

`packaging/linux/check-deb.sh` checks a package: that it holds every file and directory this repository puts into it and no other, each owned by root and with the mode it is meant to have, and no script. CI builds the package and runs that check.

On Linux, Chrylux has been run without a device only, in a container with a virtual display and Debian 13: the package was built, installed and removed, the window came up, a scan found nothing, and a second start left the first one running. Closing the window, bringing it back with a second start and quitting from the window were tried there without the tray library, without a tray that shows icons, and without a run time directory. The rule passed the syntax check of `udevadm` and has not been used with a device.

## Security

Software that can write to a keyboard can also be abused to attack it, so Chrylux follows a few fixed rules:

- Only typed, validated commands reach the device layer. There is no interface for raw HID data.
- Requests are checked against a default-deny allowlist of features and functions. Firmware update, receiver pairing and host switching are refused in code, and so are the functions that change the lighting stored in the device and the one that reads the serial number of a device.
- No macros, key remapping or "run a program" actions.
- The window of the application can call ten lighting commands, one that reads the battery and the firmware of a device and one that ends the application, and nothing else. It has no access to files, other programs or the network, and it cannot load pages from outside the application.
- No network access, no background service, no administrator rights.
- Everything a device sends back is treated as untrusted input.

Details and known limits are in [docs/threat-model.md](docs/threat-model.md). To report a vulnerability, see [SECURITY.md](SECURITY.md).

## Building

Requires the Rust toolchain pinned in `rust-toolchain.toml` (rustup installs it automatically).

```
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Both commands build the application as well, so the user interface has to be built before, as shown under "Application".

## License

Chrylux is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version. See [LICENSE](LICENSE).

## Trademarks

Logitech, Logitech G, G HUB, LIGHTSPEED and LIGHTSYNC are trademarks of Logitech. Chrylux is an independent project. It is not affiliated with, endorsed by or supported by Logitech.
