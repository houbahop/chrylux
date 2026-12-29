#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Sets the version of Chrylux in the working tree: in Cargo.toml, and in
# Cargo.lock for the crates of this workspace.
#
# The repository carries the version 0.0.0. A release gets its version
# from its tag: the release workflow calls this script with it before it
# builds, and commits nothing. To build a release from its source, call
# it with the same version first:
#
#   sh packaging/set-version.sh 1.2.3
#
# The version comes from the name of a tag, so it is checked before it is
# written anywhere: three numbers of up to four digits, without leading
# zeros, and nothing else.

set -eu

if [ "$#" -ne 1 ]; then
    echo "usage: set-version.sh <version>" >&2
    exit 2
fi
version=$1

number='(0|[1-9][0-9]{0,3})'
if ! printf '%s' "$version" | grep -Eqx "$number\.$number\.$number" ||
    [ "$(printf '%s' "$version" | wc -l)" -ne 0 ]; then
    echo "set-version: not a version of the form 1.2.3" >&2
    exit 1
fi

root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$root"

# The version of the workspace, which every crate takes over.
awk -v version="$version" '
    /^\[/ { in_package = ($0 == "[workspace.package]") }
    in_package && /^version = "/ {
        print "version = \"" version "\""
        changed++
        next
    }
    { print }
    END { if (changed != 1) exit 1 }
' Cargo.toml > Cargo.toml.new || {
    rm -f Cargo.toml.new
    echo "set-version: no version of the workspace found in Cargo.toml" >&2
    exit 1
}
mv Cargo.toml.new Cargo.toml

# The crates of the workspace are the packages without a source in
# Cargo.lock. Their names all start with "chrylux-".
awk -v version="$version" '
    own && /^version = "/ {
        print "version = \"" version "\""
        changed++
        own = 0
        next
    }
    { own = ($0 ~ /^name = "chrylux-[a-z]+"$/) }
    { print }
    END { if (changed < 1) exit 1 }
' Cargo.lock > Cargo.lock.new || {
    rm -f Cargo.lock.new
    echo "set-version: no crate of the workspace found in Cargo.lock" >&2
    exit 1
}
mv Cargo.lock.new Cargo.lock

echo "set-version: $version"
