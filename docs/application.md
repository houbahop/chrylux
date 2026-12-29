# The application

What the desktop application does, part by part. How to build and start it is in the [README](../README.md).

## Effects and brightness

The application finds the connected devices with lighting and opens the first one. For each cluster of the device, such as the keys and the logo, it offers the effects off, static, breathe and cycle with a color and a speed, and it sets the brightness. Where the device reports a few levels of brightness, the window has a button for each, and a slider otherwise. The first effect puts the application in control of the lighting. Effects are sent with the request not to store them in the device.

## After a keyboard wakes up

A wireless keyboard that is left alone goes to sleep and wakes up with its own lighting. The application shows its lighting again when the keyboard reports that something changed, as it does when it wakes up, also while the window is closed. If a keyboard takes its lighting back without reporting it, the window says so when it is looked at again, and the next effect or key color takes the lighting once more.

## When a device is connected another way

A keyboard that is put on its cable leaves its receiver and shows up as a USB device of its own, and it goes back to the receiver when the cable is pulled. The application notices both. Every three seconds it looks at the list of connected Logitech interfaces that the operating system keeps, and nothing is sent to a device for that. The window then looks for devices again by itself, opens the first one and shows what was chosen for it, in three cases: the connection of the open device is gone, a device with lighting and the name of the open one answers on a connection that came, or a connection came or went while no device was open.

A device whose connection is still there is left alone, whatever else is plugged in, so a second device with lighting shows up after "Scan again" only. A wireless device that was asleep or switched off while the application looked for devices does not change that list when it wakes up. For that, the application listens to the connected Logitech interfaces after a look that found no device at all, and sends nothing: a receiver says on its own when a device links to it, as a keyboard does when a key wakes it up. The application then looks for devices by itself a moment later, and the window opens the device that is found. A keyboard that was asleep when Chrylux started, or whose receiver was plugged in a moment before the keyboard linked to it, is found that way without a click. After a look that found no device, the application also looks five more times by itself without having heard anything, after 1, 3, 7, 15 and 31 seconds, for a device that linked while it was reading. A wireless device that wakes up while another device is open still takes "Scan again".

## The list of devices

The window lists the devices it knows. First come the ones that answered when the application last looked for devices, marked "Connected", of which one is open and marked "Selected". "Select" opens another one, which hands the lighting of the open one back to that device.

After them come the devices that did not answer and have lighting or profiles kept for them, marked "Not connected", with what is kept for each. They are there from the start of the application, also when no device is connected. "Remove" gives up the lighting and the profiles of such a device, after a second click that confirms it, and this cannot be undone. A connected device is not removed as a whole: its lighting is given up with "Hand back to the device" and its profiles one by one.

"Connected" says what the last look for devices found. A wireless device that is asleep or switched off counts as not connected until it answers one, see "When a device is connected another way", and a device that is plugged in while another one is open shows up as connected after "Scan again". The list goes by the name a device reports, so two devices of the same model are one entry while they are not connected. A device that nothing was ever chosen for is in the list only while it is connected.

## What is kept

The application keeps what was chosen for a device, the effect of each cluster and the colors of the keys, and the device shows it again when the application opens it: when Chrylux is started, after "Scan again" and after the application looked for devices by itself. Opening such a device puts the application in control of its lighting. "Hand back to the device" ends that, and nothing is shown again on the device until the next choice. Quitting Chrylux does not end it. The brightness is not kept, because it is a setting of the device itself. What is kept goes by the name a device reports, so two devices of the same model share it. It is in the file `lighting.json`, in `%LOCALAPPDATA%\io.github.houbahop.chrylux` on Windows and in `io.github.houbahop.chrylux` below the configuration directory of the user on Linux. Removing the file removes what is kept, and "Remove" in the list of devices does so for one device.

## Profiles

What a device shows can be kept as a profile under a name, and a profile can be shown again and deleted. A device can have 16 profiles. A profile holds the effects and the colors of the keys, not the brightness, and it belongs to the devices that report the same name. Showing a profile gives each cluster of the profile its effect, and the colors it has for keys take the place of the ones the keys show. A cluster that the profile does not name keeps what it shows. So do the keys, colors of single keys included, if the profile has neither an effect nor colors for them. Profiles are in the same file.

The window marks the profile that the device shows as active. A profile is active while the device shows all of what the profile holds, so that showing it would change nothing. After a change of the lighting, the profile that was shown or saved last reads "Changed since" until a profile is active again. Which profile was shown last is not kept: after a start, the profile is active that holds what the device shows again.

## Key colors

For a keyboard with a color per key, the application shows a picture of the keyboard. Keys show one effect on all of them or a color each, never both, so the card of the keys has a side for each, "Effect" and "Key colors". The side that the keys show is marked, and the picture shows it. Looking at the other side changes nothing on the device. On the side of the key colors, a click gives a key the chosen color, and "Color all keys" gives it to every key. These colors take the place of the effect on the keys, and an effect takes the place of the colors. The picture comes in the ANSI and the ISO shape and takes its labels from the layout the user types with, where the web view knows it. It shows a full-size keyboard with G keys, and a key whose light the device does not report cannot be chosen. On a G915 with the ISO shape, every key of the picture lit the key it shows.

## The window

The window uses the width it has: the profiles and what the device reports about itself are next to the lighting, and below each other in a narrow window. The window is dark, and it asks the system for a dark frame as well, whatever the system is set to.

## Battery and firmware

Under "Battery and firmware" the window shows the voltage of the battery of the device, whether the battery is being charged, and the versions of its firmware. A device of this kind reports the voltage and not how full its battery is. The bar next to the voltage is therefore an estimate: Chrylux reads it off a general curve of a lithium cell, which is not the curve of this one battery, so it can be several percent away from what the software of the maker shows. While the battery is being charged its voltage says little about its charge, and the bar shows no figure. A battery that the device calls full is shown as full. This is read when the device is opened and with "Read again", not on a timer, because a wireless device stays awake while it is asked. Nothing of it is kept, and the serial number of a device is not read.

## Closing and quitting

Closing the window does not end the application. It keeps running behind its icon in the system tray, and the lighting stays as it was set. A click on the icon brings the window back, and so does starting Chrylux again: the application runs once per user. "Hand back to the device" in the window puts the device back in control, and so does quitting, with "Quit Chrylux" in the window or in the menu of the icon.

Not every Linux desktop shows tray icons, and Chrylux cannot tell whether one does. On Linux the window is therefore hidden only if a second start can bring it back, which needs a directory of the user alone for the lock file: the run time directory of the user, or the directory of the settings. Where there is neither, closing the window quits the application, and it says so in its window and when it starts. On Windows the window is then still hidden, because the tray icon brings it back, and it says that starting Chrylux again does not.
