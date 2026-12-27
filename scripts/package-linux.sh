#!/usr/bin/env bash
# Build on Ubuntu 24.04 so dpkg records the actual linked FFmpeg and glibc ABIs.
set -euo pipefail
cd "$(dirname "$0")/.."
test "$(dpkg --print-architecture)" = amd64
version=$(python3 -c 'import json; print(json.load(open("package.json"))["version"])')
cargo build --release --locked -p vnt-remote -p vnt-sdk
python3 scripts/package-sdk.py
out=target/release/bundle/deb
mkdir -p "$out"
stage=$(mktemp -d "$out/.stage.XXXXXX")
trap 'rm -rf -- "$stage"' EXIT
install -Dm755 target/release/vnt-remote "$stage/usr/bin/vnt-remote"
install -Dm644 desktop/icons/64x64.png "$stage/usr/share/icons/hicolor/64x64/apps/vnt-remote.png"
install -Dm644 desktop/vnt-remote.desktop "$stage/usr/share/applications/vnt-remote.desktop"
licenses="$stage/usr/share/doc/vnt-remote"
install -Dm644 LICENSE "$licenses/copyright"
install -m644 vendor/gpui/LICENSE-APACHE desktop/licenses/openh264-LICENSE.txt "$licenses/"
install -m644 vendor/vnt-core/LICENSE "$licenses/vnt-core.txt"
install -m644 vendor/opus/COPYING "$licenses/opus.txt"
install -m644 crates/vnt-regions/LICENSE "$licenses/uulan.txt"
depends=$(bash scripts/linux-depends.sh "$stage/usr/bin/vnt-remote")
mkdir "$stage/DEBIAN"
cat > "$stage/DEBIAN/control" <<EOF
Package: vnt-remote
Version: $version
Section: net
Priority: optional
Architecture: amd64
Maintainer: VNT Remote <vnt-dev@users.noreply.github.com>
Depends: $depends, libvulkan1, libxkbcommon-x11-0, libwayland-client0, libwayland-cursor0
Recommends: pipewire, xdg-desktop-portal, xdg-desktop-portal-backend, xdg-utils, fonts-noto-cjk, mesa-vulkan-drivers, default-dbus-session-bus | dbus-session-bus
Description: VNT Remote desktop controller and host for X11 and Wayland
EOF
dpkg-deb --root-owner-group --build "$stage" "$out/vnt-remote-$version-linux-x64.deb"
