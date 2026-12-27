#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Checks what a Debian package of Chrylux holds: the files that are
# expected and no others, none of them writable by others or run with the
# rights of its owner, and nothing that runs at installation or removal.
#
# Usage: check-deb.sh PACKAGE

set -eu

if [ "$#" -ne 1 ] || [ ! -f "$1" ]; then
    echo "usage: check-deb.sh PACKAGE" >&2
    exit 2
fi
package=$1
failed=0

dpkg-deb --info "$package"
dpkg-deb --contents "$package"

# Only the description of the package, and no script.
control=$(dpkg-deb --ctrl-tarfile "$package" | tar -t | grep -v '/$' | sort | tr '\n' ' ')
if [ "$control" != "./control " ]; then
    echo "check-deb: the control part holds more than the control file: $control" >&2
    failed=1
fi

expected='^\./usr/(bin/chrylux|lib/udev/rules\.d/70-chrylux\.rules|share/applications/chrylux\.desktop|share/doc/chrylux/copyright|share/icons/hicolor/[0-9a-z]+/apps/chrylux(-symbolic)?\.(png|svg))$'
unexpected=$(dpkg-deb --fsys-tarfile "$package" | tar -t | grep -v '/$' | grep -v -E "$expected" || true)
if [ -n "$unexpected" ]; then
    echo "check-deb: files that are not expected:" >&2
    echo "$unexpected" >&2
    failed=1
fi
for needed in ./usr/bin/chrylux ./usr/lib/udev/rules.d/70-chrylux.rules \
    ./usr/share/applications/chrylux.desktop; do
    if ! dpkg-deb --fsys-tarfile "$package" | tar -t | grep -q -x -F "$needed"; then
        echo "check-deb: missing: $needed" >&2
        failed=1
    fi
done

# Owned by root, and the binary alone can be run.
wrong=$(dpkg-deb --fsys-tarfile "$package" | tar -t -v | grep -v '/$' |
    grep -v -E '^(-rwxr-xr-x root/root .* \./usr/bin/chrylux|-rw-r--r-- root/root )' || true)
if [ -n "$wrong" ]; then
    echo "check-deb: files with an owner or a mode that is not expected:" >&2
    echo "$wrong" >&2
    failed=1
fi

if [ "$failed" -ne 0 ]; then
    exit 1
fi
echo "check-deb: the package holds what is expected"
