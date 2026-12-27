#!/usr/bin/env bash
set -euo pipefail
binary=$(realpath "$1")
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
cd "$work"
mkdir debian
printf 'Source: vnt-remote\nSection: net\nPriority: optional\n' > debian/control
dpkg-shlibdeps -O -e"$binary" | sed -n 's/^shlibs:Depends=//p' | grep .
