# Command line tools

Two tools work without the application. Both are built with the workspace, and neither needs the user interface.

## Probe

```
cargo run -p chrylux-probe
```

The probe finds connected Logitech devices and receivers and prints, for each device, its HID++ version, name and feature table, with a column showing whether the allowlist permits each feature.

It only reads. It sends ping, feature lookup, feature table and device name queries, and nothing that changes the device. It does not read serial numbers.

On Linux, the user running the probe needs read and write access to the device's `hidraw` node, which the udev rule gives (see [linux.md](linux.md)). A node that carries the HID++ collection together with a keyboard, mouse or other input collection is not opened, and the probe reports it as such.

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

`info` only reads. It prints the lighting control state, the brightness and its range, the clusters with their effects, and the zones that can have their own color. It also prints the voltage of the battery, on battery an estimate of how full it is, whether the battery is being charged, and the versions of the firmware. It does not read serial numbers.

`static`, `breathe`, `cycle`, `off` and `keys` put the host in control of the lighting, show what was asked for, wait (10 seconds unless `--seconds` says otherwise) and then put the device back into the control state it was in before. Effects are sent with the request not to store them in the device. If the tool is stopped while it waits, the device stays under host control. `release` hands the lighting back then, on every connected device with lighting effects.

`brightness` without a value prints the brightness. With a value it sets it, after checking the value against the range the device reports.

A color is six hexadecimal digits. A zone is an ID from the list that `info` prints. An effect the device does not list, a zone it does not have and a value outside its range are refused before anything is sent.

Tested on Windows with a G915 keyboard connected through its LIGHTSPEED receiver: the static color and the key colors were shown, and the keyboard's own lighting came back afterwards. With the keyboard on its USB cable, the probe, `info` and the static color were tried. On that keyboard the zones 1 to 4 are the keys A to D.
