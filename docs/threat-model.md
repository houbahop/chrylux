# Threat model and security requirements

Status: draft, without independent review. Update it whenever a feature adds a new way to reach the device.

## Changelog

- 2026-12-24: new.
- 2026-12-24: update. Added the device layer, the transport backend and the probe to the enforced controls, and the shared device node limit on Linux.
- 2026-12-26: update. Added the feature index check and the handling of unanswered requests to the enforced controls, and the order of replies on Windows to the known limits.
- 2026-12-26: update. Added the function allowlist of the lighting features, the checks of the lighting layer and the handback of lighting control to the enforced controls. Added host control after an abrupt stop, the device's own dimming and a device change between requests to the known limits, and revised the limit on stored lighting.
- 2026-12-26: update. Added the command layer for a user interface and the application shell with its permissions, content security policy and navigation rule to the enforced controls. Added the web view and its debugging interface to the known limits, and restated the dependency requirement. Added the rules for the npm packages of the user interface.
- 2026-12-26: update. Added the icon in the system tray, that the application keeps running when its window is closed and runs once per user, and the limit of several programs on one device.
- 2026-12-26: update. Added the rules for the directory of the lock file, the limit on waiting commands and the check of the control state before each effect.
- 2026-12-26: update. Added the command for key colors with its checks, and the limit that a device does not report which key a zone lights.
- 2026-12-26: update. Added the function that makes the lighting active again to the allowlist, and replaced the limit on the device's own dimming with what was seen on a keyboard that is left alone.
- 2026-12-26: update. Added the software IDs that the handles of one program share, and that each program starts with one picked by chance, to the enforced controls and to the limit of several programs on one device.
- 2026-12-26: update. Added that lighting is shown again after a device took it back and sent an event, with the checks before that, to the enforced controls, and revised the limits on a device that takes the lighting back and on a device change between requests.
- 2026-12-26: update. Revised how handles pick their software ID, and the checks before lighting is shown again: the feature indexes before the first question, a device without a name, and what a session gives up when another device answers.
- 2026-12-26: update. Added that the name of a device is compared after each of its events before any request, that a session whose device changed is closed and the number of its device dropped, and that every handle pings again after a request of any handle stayed unanswered. Revised the limit on a device change between requests.
- 2026-12-27: update. Added that every look without a command starts with the name, that events which cannot be read stop a command, when the number of a changed device is dropped, and when kept lighting is given up. Added events during a running command to the limit on a device change between requests.
- 2026-12-27: update. Added that waiting reports are read before each request, the number of reports read at a time, how a session is closed, and that a number which is not valid leaves the open session alone. Added key colors of a failed command to the limit on a device that takes the lighting back.
- 2026-12-27: update. Added that a request is not sent while more reports wait than are read at a time, and that a failed read before a request makes the feature indexes be looked up again. Revised when kept lighting is given up.
- 2026-12-27: update. Added that handles which share software IDs take turns, and that a failed read of the events is followed by a comparison of the name.
- 2026-12-27: update. Added that the name is compared after a request that failed, as after an event.
- 2026-12-27: update. Added that the name is compared before the control state is written back after a failed request for control.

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

- Few direct dependencies, each added for a stated purpose and without features that are not needed. Lockfiles committed, crates only from crates.io, npm packages only from the public npm registry and without install scripts.
- CI runs with read-only permissions and without secrets, and third-party actions are pinned to a commit.
- `cargo-deny` checks advisories, licenses and sources on every change.
- Release artifacts must be signed. Any update mechanism must verify signatures.

## Enforced in this repository

- `crates/policy` implements the allowlist. A test walks the whole feature ID range and confirms that nothing outside the list is allowed.
- The lighting features are open only for the functions Chrylux uses: reading, setting the brightness, setting an effect, switching lighting control between device and host, making the lighting active again after the device stopped showing it, and setting key colors. Their other functions, which include the ones that change the lighting stored in the device, are refused. A test checks every function ID of these features.
- `crates/lighting` builds every lighting request from typed values. A brightness outside the range the device reports, an effect a cluster does not list, a zone the device does not have and a period outside the fixed limits are refused before anything is sent, and tests confirm that nothing is written in these cases. Effects are sent with the request not to store them.
- What a device reports about its lighting is checked before it is used: the number of clusters and effects is capped, a reply that describes another cluster, effect or page than the one asked for is rejected, and zone bits beyond the last possible zone ID are ignored.
- Before the host takes control of the lighting, the control state of the device is read. Control is not taken if that fails, or if the reply is not the reply to a read. The state is written back when the work is done, also when a request in between fails or when taking control itself fails. A write of the control state counts as done only if the device sends the written state back. If the state cannot be written back, that is reported together with the advice to hand the lighting back to the device.
- A cluster and its effect list can only be obtained from the device and cannot be changed afterwards, so an effect is always sent to a position the device reported for it.
- `crates/device` is the only code that turns a request into bytes for a device. It checks the allowlist before it writes, and a test confirms that a refused request sends nothing.
- A feature index reported by a device is rejected if it lies in the range of HID++ 1.0 sub IDs. A device can therefore not turn a request to an allowed feature into a register access.
- `crates/transport` opens only vendor-defined collections of devices with the Logitech vendor ID. It never opens the keyboard or mouse collections that carry what the user types. On Linux, where one device node delivers every report of its interface, a node that carries a vendor collection next to any non-vendor collection is not opened at all. This is decided from the node's report descriptor, which is read without opening the node. A descriptor that cannot be classified with certainty, or that parsers may read differently, counts as shared.
- In the library crates, indexing, `unwrap`, `expect` and `panic!` are compile errors outside tests. `unsafe` is forbidden in the whole workspace.
- The frame parser in `crates/hidpp` rejects every report whose length does not match its report ID, and is tested against every report length and report ID. Windows pads reports with zeros to the longest report of a collection. That padding is removed on Windows only, and only if it is all zeros. Reports are read into a buffer longer than any report the operating system delivers, so a report is never cut down to a valid length.
- Requests to a device time out, and reports that are not the expected reply are skipped. After a timeout, a failed read or a failed write the following requests carry another software ID, and nothing but a ping is sent until the device has echoed one. A late reply is therefore not taken for the reply to a later request. The handles of one program share their software IDs, and each takes the ID when it sends a request, so that no handle uses the ID of a request that another one left unanswered. An ID is in use again after the thirteen others had their turn. The handles therefore also share how many requests stayed without a reply: after each of them, whichever handle sent it, every handle sends a ping of its own and waits for the echo before its next request, and a new handle does so before its first. The byte a ping carries is shared as well, so the echo of one handle's ping is not taken for the echo of another's. This holds for a device that answers in the order it was asked. Before a request is written, the reports that wait already are read and left aside. A reply that was there before the request is therefore not taken for its answer, also if another handle asked the same with the same software ID. At most 64 reports are read that way. If more wait, the request is not sent, and the next one reads on. If the read fails, the request is not sent either, and the feature indexes are looked up again afterwards. Handles that share their software IDs take turns: from a request, and a ping that has to go before it, to its reply or its timeout, no other handle sends one, also not from another thread. The feature indexes learned before are looked up again, because another device may answer at the same address afterwards. The same holds after a HID++ 1.0 error, which is how a receiver reports a device it cannot reach.
- Text that comes from a device, such as its name, has control characters removed before it is shown.
- `hidapi` is built with its pure Rust backends for Windows and Linux, so no C code is compiled or linked.
- The CI and `cargo-deny` rules above are in `.github/workflows/ci.yml` and `deny.toml`.
- The npm packages of the user interface come from the public npm registry, which `ui/.npmrc` names, in the versions of the committed lockfile. Install scripts of packages are switched off. CI installs with `npm ci`, verifies the registry signatures of the packages and checks them for known vulnerabilities.

- `crates/control` is the only way from a user interface to a device. It offers a scan, a session with one device, effects, brightness and the handback of the lighting. A device is named by a number that the scan hands out and that carries no path or address. There is no parameter for a HID++ feature, a function or report bytes.
- `crates/app` declares its seven commands in `build.rs`, and its only capability allows these seven for the main window. It grants no other permission: none of the framework's own commands for windows, events, paths or menus, and no plugin for the shell, the file system, HTTP, dialogs or updates is compiled in. The framework is built without its default features, so permissions cannot be changed while the application runs.
- Values that come from the user interface are read into types that reject unknown fields and out-of-range numbers, and are turned into values of the lighting layer before use. A color is parsed from text, and a cluster is looked up in what the device reported. Key colors arrive as a list of zone numbers and colors. The list cannot be longer than there are zone numbers, and a zone the device did not report or one that is named twice is refused before anything is sent.
- The user interface is compiled into the binary in every build. No address of a development server is configured. The window may load the pages of the application only: a navigation to any other address is stopped, and the window cannot open further windows.
- The content security policy allows scripts, styles, images and fonts from the application's own files only, and connections to the command interface only. Inline scripts, inline styles and `eval` are not allowed, and the default for everything else is to refuse. The framework's global script object is switched off and the prototype of `Object` is frozen.
- These rules were checked on Windows in the running application, by calling commands and loading resources from inside its window: commands outside the declared ones, an inline script, `eval`, an inline style, a request to another host and a navigation to another host were all refused.
- Closing the window hides it. The application keeps running behind its icon in the system tray, so that the lighting stays as it was set. The icon and its menu belong to the application core, and the user interface in the window has no command for them. When the application quits, the lighting is handed back to the device.
- The application runs once per user. It holds a lock on a file, and the operating system drops the lock when the process ends. A second start finds the lock taken, opens no device, leaves an empty file as a request and ends. The running application looks for that file, removes it and shows its window. The file is never read, and showing the window is all it can cause.
- The two files are in a directory of the user alone: the local application data on Windows, the run time directory of the user on Linux. On Linux the directory is created without access for others and is refused if others have access to it or if it is a link. The request file is only ever created, never opened if it exists, so a link in its place is not followed.
- All commands of the user interface are run by one thread, one after the other. At most 16 commands can wait for it, and a further one is refused at once. When the application quits, the command that is running is finished, the waiting ones are dropped, and the lighting is handed back.
- While a device shows lighting of the host, the same thread takes the events the device sent, four times a second and before each command, without waiting and without writing. A device sends an event when it is in reach again, and another device can have taken its place by then. After an event, the feature indexes are therefore looked up again and the device is asked for its name before anything else is asked of it or written to it. That holds for a command of the user interface as well as without one, for handing the lighting back, and for writing the control state back when a request for control failed. A request that failed counts like an event if another device can answer afterwards: one without a reply, one with a HID++ 1.0 error, and one that was not sent because the read before it failed. If the events cannot be read to the end, the command fails and nothing is sent, and the name is compared before the next request whether an event shows up afterwards or not. At most 64 waiting reports are read at a time. If more wait, that counts as an event, because one can be among them. If the name is another one or there is none, nothing more is sent. The session gives up the lighting and the control state it had saved and is closed, and the number the scan gave the device stops being valid, so that a scan is the only way to what answers there now. That number is dropped before another device is opened, also if the change is found only while the session is closed. Closing a session tries to hand the lighting back twice at most, and nothing is sent after that. A request to open a device with a number that is not valid leaves the open session as it is. After the name, and without a command, the device is asked whether the host is still in control and whether the lighting is still active, at most once in two seconds. Only if the device took the lighting back, the effects and key colors are sent again that the user interface had asked for and the device had confirmed since the host took control. The state is asked once more two seconds later, also after a failure, and not a third time without a new event. Each look starts with the feature indexes and the name, also the second one that no event came before. At that second look everything is sent again if the first attempt failed, or if the host had to take control once more in the middle of it. What is kept to be shown again is given up as soon as a command asks the device for control once more, also if that request or the command fails. On a device that reports no name, lighting is not shown again without a command at all. Nothing is shown again after the lighting was handed back, or after the state read for the user interface said that the device took the lighting back.
- Before each effect the device is asked whether the host still has control, because a device that was switched off and on has the lighting back.

## Known limits

- **Other local software.** Any program running as the same user can open the device and send HID++ itself. Chrylux can avoid adding attack surface. It cannot shield the device from other software on the computer. The same holds for the web view: on Windows, a program that controls the environment Chrylux is started in can switch on the debugging interface of the web view and call the commands of the application through it.
- **The web view.** The window is drawn by the web view of the operating system, WebView2 on Windows and WebKitGTK on Linux. Its flaws are fixed by updates of the operating system, not by Chrylux. The application framework and the libraries it needs make up most of the dependencies.
- **Firmware.** Chrylux cannot fix flaws in the device or receiver firmware, or in the radio link.
- **Undocumented protocol.** The lighting features are known from community reverse engineering, not from an official specification. A function assumed to be harmless could behave differently on some firmware. Each feature must be tested on real hardware before it is allowlisted. A device reports which zones it has, but not which key a zone lights. The picture of the keyboard takes that from the numbering known for these keyboards, so on a device that numbers its keys differently a click can color another key than the one shown. The worst this causes is a wrong color.
- **Order of replies on Windows.** After an unanswered request Chrylux waits for a ping echo, which relies on replies arriving in the order of the requests. Windows queues the short and the long reports of a device separately, so that order is not guaranteed between a short and a long reply.
- **Shared device nodes on Linux.** A device that puts its HID++ collection on the same USB interface as a keyboard, mouse or other input collection cannot be used on Linux, because Chrylux does not open such a node.
- **Stored lighting.** Chrylux asks the device not to store effects, and does not use the functions that write stored lighting. Whether a device keeps a brightness value or a control state after it is switched off is up to its firmware. That is accepted, because it affects appearance only.
- **Host control after an abrupt stop.** If Chrylux is ended without the chance to clean up, for example by ending its process, the device stays under host control. `chrylux-light release` hands the lighting back on every connected device with lighting effects.
- **The device takes the lighting back when it is left alone.** A keyboard that was tested stopped showing what the host sent after it was left alone for some minutes. From then on it showed its own lighting and took effects without showing them, while it still reported the host as in control. Chrylux asks for the power state of the lighting when it reads the state of the device, and makes the lighting active again before the next effect or key colors. It shows again what was shown before when the keyboard sends an event, which the tested keyboard does each time it wakes up from sleep. If a keyboard takes the lighting back without an event, the lighting is not shown again on its own. Key colors of a command that failed are not shown again, also if the device kept some of them and shows them with a later command. The application stays in control for as long as it runs, also while its window is hidden.
- **Several programs on one device.** The rule of one running application does not cover the command line tools, another user of the same computer, or an application that could not take its lock and says so when it starts, which is the case on Linux without a run time directory of the user. Two programs that talk to the same device at the same time do not know of each other. Each sees every reply and knows its own by the software ID in it, which is one of 14 values. Each Chrylux program starts with one picked by chance, so two of them use the same one in about 1 of 14 cases. A program can then take a reply that was meant for the other. The same holds for other software that talks HID++ to the device.
- **Device change between requests.** Chrylux learns that another device can answer at the same address from a failed request or from an event of that device, and compares the name after either. Notifications of a receiver about connecting devices are not evaluated. If a receiver slot is paired to another device between two requests that both succeed, and no event of the new device is seen in between, the second request goes to the feature index of the first device. The name is compared when a command or a look starts. An event that arrives while one is under way counts for the next one, not for the requests that are left of it. This is accepted: a slot would have to be paired to another device within the milliseconds between two requests that are both answered. The name does not tell two devices of the same model apart, and a device that reports no name cannot be compared.

## Not provided

Chrylux has no macros, key remapping, onboard profile writes, firmware updates, receiver pairing or automatic updates.
