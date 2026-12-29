# Linux

## Building

Building the application on Linux needs the development packages of WebKitGTK 4.1 and GTK 3, besides Rust and Node.js. On Debian and Ubuntu:

```
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev
```

The tray icon needs the library `libayatana-appindicator3` or `libappindicator3` when the application runs. Without that library the application runs without the icon.

## Access to the device

Chrylux talks to a device through its `hidraw` node, which belongs to root. The udev rule in `packaging/linux/70-chrylux.rules` gives access to the user who is logged in at the computer, and to nobody else. It names each supported product together with the one USB interface that carries its HID++ reports, so it gives no access to the interfaces that deliver what is typed. It names two products: the G915 on its USB cable (`046d:c33e`) and the LIGHTSPEED receiver of the G915 (`046d:c541`), each with its interface 2. On Windows, that interface of both holds vendor-defined collections only. Another device needs a line of its own.

The rule applies to a device when it is connected, so a receiver or a keyboard that was plugged in before has to be plugged in again. Without the package, the rule can be copied to `/etc/udev/rules.d/` by hand.

## Debian package

The Debian package installs the application, its entry for the desktop, its icons and that rule. It also holds the licenses of what is compiled into the application. It runs nothing at installation. It is built on the kind of system it is for, after the user interface, and needs `dpkg-dev`, `binutils` and [cargo-about](https://github.com/EmbarkStudios/cargo-about) besides what building the application needs:

```
sh packaging/linux/build-deb.sh
sudo apt install ./target/package/chrylux_0.0.0_amd64.deb
```

`packaging/linux/check-deb.sh` checks a package: that it holds every file and directory this repository puts into it and no other, each owned by root and with the mode it is meant to have, and no script. CI builds the package and runs that check.

## What was tried

On Linux, Chrylux has been run without a device only, in a container with a virtual display and Debian 13: the package was built, installed and removed, the window came up, a scan found nothing, and a second start left the first one running. Closing the window, bringing it back with a second start and quitting from the window were tried there without the tray library, without a tray that shows icons, and without a run time directory. The rule passed the syntax check of `udevadm` and has not been used with a device.
