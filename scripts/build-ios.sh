#!/bin/sh
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
target=${VNT_IOS_TARGET:-aarch64-apple-ios-sim}
case "$target" in
  aarch64-apple-ios-sim) sdk=iphonesimulator; triple=arm64-apple-ios17.0-simulator ;;
  aarch64-apple-ios) sdk=iphoneos; triple=arm64-apple-ios17.0 ;;
  *) printf 'Unsupported iOS target: %s\n' "$target" >&2; exit 1 ;;
esac
export IPHONEOS_DEPLOYMENT_TARGET=17.0
target_dir=${CARGO_TARGET_DIR:-$root/target}
output=${VNT_IOS_OUTPUT:-$root/dist/ios/VNTRemote.app}
ui=${VNT_MOBILE_UI_DIR:-$root/dist/mobile-ui}
if [ ! -f "$ui/bundle.json" ]; then
  python3 "$root/scripts/build-mobile-ui.py" --output "$ui"
fi
cd "$root"
cargo build --locked -p vnt-ios --target "$target" --release
mkdir -p "$output/mobile-ui"
cp -R "$ui/." "$output/mobile-ui/"
cp "$root/mobile/ios/Info.plist" "$output/Info.plist"
xcrun --sdk "$sdk" swiftc -swift-version 5 -O -sdk "$(xcrun --sdk "$sdk" --show-sdk-path)" \
  -target "$triple" -import-objc-header "$root/mobile/ios/include/vnt_mobile.h" \
  "$root"/mobile/ios/Sources/*.swift -L "$target_dir/$target/release" -lvnt_remote_ios \
  -framework UIKit -framework WebKit -framework AVFoundation -framework VideoToolbox \
  -framework CoreMedia -framework CoreVideo -framework AudioToolbox -framework QuartzCore \
  -framework Security -framework SystemConfiguration -framework CoreFoundation -lresolv \
  -o "$output/VNTRemote"
if [ "$sdk" = iphonesimulator ]; then codesign --force --sign - "$output"; fi
printf 'Built iOS app: %s\n' "$output"
