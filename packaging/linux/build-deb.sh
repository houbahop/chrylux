#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds the Debian package of Chrylux.
#
# The package holds the application, its entry for the desktop, its icons
# and the udev rule, all of them from this repository, the licenses of what
# is compiled into the application, and nothing else.
# The libraries it depends on are worked out from the binary.
#
# Run it on the kind of system the package is for, after the user interface
# was built (see the README). It needs the Rust toolchain, binutils,
# dpkg-dev and cargo-about.
# The package is written to target/package.

set -eu

# The modes of the directories in the package do not depend on who builds it.
umask 022

root=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$root"

if [ ! -f ui/dist/browser/index.html ]; then
    echo "build-deb: the user interface is not built, run 'npm run build' in ui first" >&2
    exit 1
fi

version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' Cargo.toml)
if [ -z "$version" ]; then
    echo "build-deb: no version found in Cargo.toml" >&2
    exit 1
fi
architecture=$(dpkg --print-architecture)

cargo build --release --locked -p chrylux-app

out=target/package
stage=$out/chrylux_${version}_${architecture}
rm -rf "$stage"
mkdir -p "$stage/DEBIAN"

install -D -m 0755 target/release/chrylux "$stage/usr/bin/chrylux"
strip --strip-unneeded "$stage/usr/bin/chrylux"
install -D -m 0644 packaging/linux/chrylux.desktop \
    "$stage/usr/share/applications/chrylux.desktop"
install -D -m 0644 packaging/linux/70-chrylux.rules \
    "$stage/usr/lib/udev/rules.d/70-chrylux.rules"
install -D -m 0644 packaging/linux/copyright "$stage/usr/share/doc/chrylux/copyright"

# The licenses of the crates in the binary, for this system only, and
# after them the licenses of the packages in the user interface, which
# its build wrote.
if [ ! -f ui/dist/3rdpartylicenses.txt ]; then
    echo "build-deb: the build of the user interface wrote no licenses" >&2
    exit 1
fi
target=$(rustc -vV | sed -n 's/^host: //p')
if [ -z "$target" ]; then
    echo "build-deb: rustc did not name the system it builds for" >&2
    exit 1
fi
notices=$stage/usr/share/doc/chrylux/THIRD-PARTY-LICENSES.txt
cargo about generate --locked --fail --target "$target" -m crates/app/Cargo.toml \
    -o "$notices" packaging/third-party-licenses.hbs
rule='=============================================================================='
{
    printf '\n%s\nPackages in the user interface\n%s\n\n' "$rule" "$rule"
    tr -d '\r' < ui/dist/3rdpartylicenses.txt
} >> "$notices"
chmod 0644 "$notices"
(cd assets/icon/hicolor && find . -type f) | LC_ALL=C sort | while IFS= read -r icon; do
    install -D -m 0644 "assets/icon/hicolor/$icon" "$stage/usr/share/icons/hicolor/$icon"
done

# The libraries the binary is linked against, as packages of this system.
# dpkg-shlibdeps wants to be run next to a debian/control file.
work=$out/shlibdeps
rm -rf "$work"
mkdir -p "$work/debian"
printf 'Source: chrylux\n\nPackage: chrylux\nArchitecture: any\n' > "$work/debian/control"
linked=$(cd "$work" && dpkg-shlibdeps -O "$root/$stage/usr/bin/chrylux" | sed -n 's/^shlibs:Depends=//p')
rm -rf "$work"
if [ -z "$linked" ]; then
    echo "build-deb: the libraries of the binary could not be worked out" >&2
    exit 1
fi

# The library for the tray icon is loaded when the application starts, so
# the binary does not name it.
tray="libayatana-appindicator3-1 | libappindicator3-1"
installed_size=$(du -k -s "$stage/usr" | cut -f1)

cat > "$stage/DEBIAN/control" <<CONTROL
Package: chrylux
Version: $version
Architecture: $architecture
Maintainer: houbahop <11884028+houbahop@users.noreply.github.com>
Installed-Size: $installed_size
Depends: $linked, $tray
Section: utils
Priority: optional
Homepage: https://github.com/houbahop/chrylux
Description: Lighting control for Logitech RGB devices
 Chrylux sets the lighting of Logitech devices: effects, the colors of
 single keys and the brightness. It talks to the devices itself and needs
 no other software of their maker.
 .
 The package installs a udev rule that lets the user who is logged in at
 the computer talk to the supported devices.
CONTROL

package=$out/chrylux_${version}_${architecture}.deb
dpkg-deb --root-owner-group --build "$stage" "$package" > /dev/null
rm -rf "$stage"
echo "$package"
