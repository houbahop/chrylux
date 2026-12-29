# Security policy

## Supported versions

The latest release is the supported version. Security fixes go into the `main` branch, and a new release carries them.

## Reporting a vulnerability

Please do not open a public issue for a security problem.

Report it privately through GitHub: open the **Security** tab of this repository and choose **Report a vulnerability**. Include what you found, how to reproduce it, and the device, operating system and Chrylux version or commit involved.

Chrylux is a volunteer project. Reports are handled on a best-effort basis, and you will be credited in the fix unless you ask not to be.

## What counts as a vulnerability

- A way to make Chrylux send a HID++ request that the allowlist in `crates/policy` should refuse, for example firmware update, receiver pairing, host switching or stored macros
- A way for the user interface, a profile file or any other input to reach the device with unvalidated data
- A crash, hang or memory safety problem caused by data from a device or from a file
- Code execution, file access or network access beyond what the application needs
- A weakness in the build, release or update process

## What is out of scope

- Other software on the same computer talking to the device directly. Any program running as the same user can do that without Chrylux.
- Flaws in the device firmware or in the HID++ protocol itself. Please report those to Logitech.

The reasoning behind these boundaries is in [docs/threat-model.md](docs/threat-model.md).
