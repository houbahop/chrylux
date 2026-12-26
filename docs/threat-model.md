# Threat model and security requirements

Status: draft, without independent review. Update it whenever a feature adds a new way to reach the device.

## Changelog

- 2026-12-24: new.
- 2026-12-24: update. Added the device layer, the transport backend and the probe to the enforced controls, and the shared device node limit on Linux.
- 2026-12-26: update. Added the feature index check and the handling of unanswered requests to the enforced controls, and the order of replies on Windows to the known limits.
- 2026-12-26: update. Added the function allowlist of the lighting features, the checks of the lighting layer and the handback of lighting control to the enforced controls. Added host control after an abrupt stop, the device's own dimming and a device change between requests to the known limits, and revised the limit on stored lighting.

## What Chrylux protects

- **The device.** Its firmware, its stored configuration, its pairing with a receiver and the keys it sends to the computer.
- **The computer.** Chrylux must not become a way to run code, read files or reach the network.
- **The user's trust.** What the application shows must match what it sends to the device.

## Why a lighting tool is a security topic

HID++ is one protocol for everything a device can do. The same channel that sets a key color can also start a firmware update, pair a new device to a receiver, move the keyboard to another host, or store macros that type keystrokes on their own. A keyboard that types by itself can run commands on any computer it is plugged into. Chrylux therefore treats "can talk HID++" as a privileged capability and narrows it as far as possible.

## Trust boundaries

1. **User interface to Rust core.** A user interface is the least trusted part. It may be affected by a bug or by a compromised dependency.
2. **Files to Rust core.** Configuration files can come from other people.
3. **Device to Rust core.** Replies come from firmware Chrylux does not control, possibly from a counterfeit or malicious device.
4. **Build and release.** Dependencies, CI and release artifacts.

## Threats and requirements

### A compromised user interface tries to misuse the device

- A user interface must not be able to send HID data. It may only call typed commands, and the Rust core must validate every argument.
- Every HID++ request must pass a default-deny allowlist of feature IDs and function IDs. Anything not listed is refused, known or unknown.
- Firmware update, host switching, manufacturing and hidden features are refused. HID++ 1.0 register access, which covers receiver pairing, is refused completely.
- A web view must have no shell, file system or network permissions, must load no remote content and must run under a strict content security policy.

### A file carries something harmful

- Files read by Chrylux must be plain data with a strict schema and size limits. Unknown fields are rejected.
- There is no scripting, plugin or "run a program" feature.
- There is no macro or key remapping feature. The HID++ features behind them are refused by the allowlist.

### A device sends malformed or hostile data

- All parsing must be bounds checked and must not be able to panic.
- Reports with an unexpected length are rejected, not padded or truncated.
- Reads from a device must have timeouts.

### Chrylux gets more rights than it needs

- No administrator rights, no driver, no background service, no listening socket.
- On Linux, device access must come from a udev rule limited to the supported product IDs and to the logged-in user (`uaccess`), not from world-writable device nodes.
- No network access: no telemetry and no automatic updates.

### The supply chain is compromised

- Few dependencies, lockfiles committed, crates only from crates.io.
- CI runs with read-only permissions and without secrets, and third-party actions are pinned to a commit.
- `cargo-deny` checks advisories, licenses and sources on every change.
- Release artifacts must be signed. Any update mechanism must verify signatures.

## Enforced in this repository

- `crates/policy` implements the allowlist. A test walks the whole feature ID range and confirms that nothing outside the list is allowed.
- The lighting features are open only for the functions Chrylux uses: reading, setting the brightness, setting an effect, switching lighting control between device and host, and setting key colors. Their other functions, which include the ones that change the lighting stored in the device, are refused. A test checks every function ID of these features.
- `crates/lighting` builds every lighting request from typed values. A brightness outside the range the device reports, an effect a cluster does not list, a zone the device does not have and a period outside the fixed limits are refused before anything is sent, and tests confirm that nothing is written in these cases. Effects are sent with the request not to store them.
- What a device reports about its lighting is checked before it is used: the number of clusters and effects is capped, a reply that describes another cluster, effect or page than the one asked for is rejected, and zone bits beyond the last possible zone ID are ignored.
- Before the host takes control of the lighting, the control state of the device is read. Control is not taken if that fails, or if the reply is not the reply to a read. The state is written back when the work is done, also when a request in between fails or when taking control itself fails. A write of the control state counts as done only if the device sends the written state back. If the state cannot be written back, that is reported together with the advice to hand the lighting back to the device.
- A cluster and its effect list can only be obtained from the device and cannot be changed afterwards, so an effect is always sent to a position the device reported for it.
- `crates/device` is the only code that turns a request into bytes for a device. It checks the allowlist before it writes, and a test confirms that a refused request sends nothing.
- A feature index reported by a device is rejected if it lies in the range of HID++ 1.0 sub IDs. A device can therefore not turn a request to an allowed feature into a register access.
- `crates/transport` opens only vendor-defined collections of devices with the Logitech vendor ID. It never opens the keyboard or mouse collections that carry what the user types. On Linux, where one device node delivers every report of its interface, a node that carries a vendor collection next to any non-vendor collection is not opened at all. This is decided from the node's report descriptor, which is read without opening the node. A descriptor that cannot be classified with certainty, or that parsers may read differently, counts as shared.
- In the library crates, indexing, `unwrap`, `expect` and `panic!` are compile errors outside tests. `unsafe` is forbidden in the whole workspace.
- The frame parser in `crates/hidpp` rejects every report whose length does not match its report ID, and is tested against every report length and report ID. Windows pads reports with zeros to the longest report of a collection. That padding is removed on Windows only, and only if it is all zeros. Reports are read into a buffer longer than any report the operating system delivers, so a report is never cut down to a valid length.
- Requests to a device time out, and reports that are not the expected reply are skipped. After a timeout, a failed read or a failed write the following requests carry another software ID, and nothing but a ping is sent until the device has echoed one. A late reply is therefore not taken for the reply to a later request. The feature indexes learned before are looked up again, because another device may answer at the same address afterwards. The same holds after a HID++ 1.0 error, which is how a receiver reports a device it cannot reach.
- Text that comes from a device, such as its name, has control characters removed before it is shown.
- `hidapi` is built with its pure Rust backends for Windows and Linux, so no C code is compiled or linked.
- The CI and `cargo-deny` rules above are in `.github/workflows/ci.yml` and `deny.toml`.

## Known limits

- **Other local software.** Any program running as the same user can open the device and send HID++ itself. Chrylux can avoid adding attack surface. It cannot shield the device from other software on the computer.
- **Firmware.** Chrylux cannot fix flaws in the device or receiver firmware, or in the radio link.
- **Undocumented protocol.** The lighting features are known from community reverse engineering, not from an official specification. A function assumed to be harmless could behave differently on some firmware. Each feature must be tested on real hardware before it is allowlisted.
- **Order of replies on Windows.** After an unanswered request Chrylux waits for a ping echo, which relies on replies arriving in the order of the requests. Windows queues the short and the long reports of a device separately, so that order is not guaranteed between a short and a long reply.
- **Shared device nodes on Linux.** A device that puts its HID++ collection on the same USB interface as a keyboard, mouse or other input collection cannot be used on Linux, because Chrylux does not open such a node.
- **Stored lighting.** Chrylux asks the device not to store effects, and does not use the functions that write stored lighting. Whether a device keeps a brightness value or a control state after it is switched off is up to its firmware. That is accepted, because it affects appearance only.
- **Host control after an abrupt stop.** If Chrylux is ended without the chance to clean up, for example by ending its process, the device stays under host control. `chrylux-light release` hands the lighting back on every connected device with lighting effects.
- **The device's own dimming.** Whether a device still dims or switches off its lights on its own while the host is in control has not been tested. On a battery powered device this can affect battery life.
- **Device change between requests.** Chrylux learns that another device answers at the same address only from a failed request. Notifications of a receiver about connecting devices are not evaluated. If a receiver slot is paired to another device between two requests that both succeed, the second request goes to the feature index of the first device.

## Not provided

Chrylux has no macros, key remapping, onboard profile writes, firmware updates, receiver pairing or automatic updates.
