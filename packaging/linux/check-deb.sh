#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Checks what a Debian package of Chrylux holds: every file and directory
# that this repository puts into it and no other, each owned by root and
# with the mode it is meant to have, and nothing that runs at installation
# or removal.
#
# The icons are the ones in assets/icon/hicolor, so the script is run from
# a copy of the repository.
#
# Usage: check-deb.sh PACKAGE

set -eu

if [ "$#" -ne 1 ] || [ ! -f "$1" ]; then
    echo "usage: check-deb.sh PACKAGE" >&2
    exit 2
fi
package=$1
root=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
failed=0

dpkg-deb --info "$package"
dpkg-deb --contents "$package"

# Only the description of the package, and no script.
control=$(dpkg-deb --ctrl-tarfile "$package" | tar -t | grep -v '/$' | sort | tr '\n' ' ')
if [ "$control" != "./control " ]; then
    echo "check-deb: the control part holds more than the control file: $control" >&2
    failed=1
fi

# Each entry as its type and mode, the numbers of its owner and group, and
# its path. The binary alone can be run.
files=$(
    echo "-rwxr-xr-x 0/0 ./usr/bin/chrylux"
    echo "-rw-r--r-- 0/0 ./usr/lib/udev/rules.d/70-chrylux.rules"
    echo "-rw-r--r-- 0/0 ./usr/share/applications/chrylux.desktop"
    echo "-rw-r--r-- 0/0 ./usr/share/doc/chrylux/THIRD-PARTY-LICENSES.txt"
    echo "-rw-r--r-- 0/0 ./usr/share/doc/chrylux/copyright"
    (cd "$root/assets/icon/hicolor" && find . -type f) |
        sed 's|^\./|-rw-r--r-- 0/0 ./usr/share/icons/hicolor/|'
)
# The directories above these files, and no others.
directories=$(echo "$files" | awk '{
    sub(/^[^ ]+ [^ ]+ /, "")
    count = split($0, part, "/")
    path = "."
    print "drwxr-xr-x 0/0 ./"
    for (i = 2; i < count; i++) {
        path = path "/" part[i]
        print "drwxr-xr-x 0/0 " path "/"
    }
}')

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
printf '%s\n%s\n' "$files" "$directories" | LC_ALL=C sort -u > "$work/expected"
# The size and the time of an entry are taken out of its line, and the
# path stays whole, also one with blanks in it.
dpkg-deb --fsys-tarfile "$package" | tar --numeric-owner -t -v |
    sed -E 's/^([^ ]+) +([^ ]+) +[^ ]+ +[^ ]+ +[^ ]+ /\1 \2 /' |
    LC_ALL=C sort > "$work/found"
if ! diff "$work/expected" "$work/found" > "$work/difference"; then
    echo "check-deb: the package differs from what is expected:" >&2
    echo "  (<: expected and not found, >: found and not expected)" >&2
    cat "$work/difference" >&2
    failed=1
fi

if [ "$failed" -ne 0 ]; then
    exit 1
fi
echo "check-deb: the package holds what is expected"
