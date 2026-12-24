# Chrylux

Open-source lighting control for Logitech RGB devices on Windows and Linux, written in Rust.

Chrylux speaks HID++ 2.0 to the device directly. It does not need Logitech G HUB and does not use the Logitech SDK.

## Status

This repository contains the protocol foundation. It is not a usable application.

- `crates/hidpp`: HID++ report framing and parsing, without any I/O
- `crates/policy`: the default-deny allowlist of HID++ features
- `crates/transport`: the device I/O abstraction, with a scripted mock for tests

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