<p align="center">
  <img src="assets/icon/chrylux.svg" width="128" height="128" alt="Chrylux logo">
</p>

# Chrylux

Open-source lighting control for Logitech RGB devices on Windows and Linux, written in Rust.

Chrylux speaks HID++ 2.0 to the device directly. It does not need Logitech G HUB and does not use the Logitech SDK.

## Status

This repository contains the protocol foundation and a read-only probe. It does not control lighting.

- `crates/hidpp`: HID++ report framing and parsing, without any I/O
- `crates/policy`: the default-deny allowlist of HID++ features
- `crates/transport`: device I/O through `hidapi`, with a scripted mock for tests
- `crates/device`: HID++ 2.0 requests to one device, each checked against the allowlist
- `crates/probe`: a command line tool that lists the HID++ features of connected devices
- `assets/icon`: the Chrylux icon as SVG, PNG in the common sizes, Windows ICO and a freedesktop `hicolor` tree

## Probe

```
cargo run -p chrylux-probe
```

The probe finds connected Logitech devices and receivers and prints, for each device, its HID++ version, name and feature table, with a column showing whether the allowlist permits each feature.

It only reads. It sends ping, feature lookup, feature table and device name queries, and nothing that changes the device. It does not read serial numbers.

On Linux, the user running the probe needs read and write access to the device's `hidraw` node. A node that carries the HID++ collection together with a keyboard, mouse or other input collection is not opened, and the probe reports it as such.

## Security

Software that can write to a keyboard can also be abused to attack it, so Chrylux follows a few fixed rules:

- Only typed, validated commands reach the device layer. There is no interface for raw HID data.
- Requests are checked against a default-deny allowlist. Firmware update, receiver pairing and host switching are refused in code.
- No macros, key remapping or "run a program" actions.
- No network access, no background service, no administrator rights.
- Everything a device sends back is treated as untrusted input.

Details and known limits are in [docs/threat-model.md](docs/threat-model.md). To report a vulnerability, see [SECURITY.md](SECURITY.md).

## Building

Requires the Rust toolchain pinned in `rust-toolchain.toml` (rustup installs it automatically).

```
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## License

Chrylux is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version. See [LICENSE](LICENSE).

## Trademarks

Logitech, Logitech G, G HUB, LIGHTSPEED and LIGHTSYNC are trademarks of Logitech. Chrylux is an independent project. It is not affiliated with, endorsed by or supported by Logitech.
