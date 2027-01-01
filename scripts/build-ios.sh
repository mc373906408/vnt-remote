#!/bin/sh
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
target=${VNT_IOS_TARGET:-aarch64-apple-ios-sim}
case "$target" in
  aarch64-apple-ios-sim) sdk=iphonesimulator; destination='generic/platform=iOS Simulator'; signing=YES ;;
  aarch64-apple-ios) sdk=iphoneos; destination='generic/platform=iOS'; signing=NO ;;
  *) printf 'Unsupported iOS target: %s\n' "$target" >&2; exit 1 ;;
esac
target_dir=${CARGO_TARGET_DIR:-$root/target}
output=${VNT_IOS_OUTPUT:-$root/dist/ios/VNTRemote.app}
ui=${VNT_MOBILE_UI_DIR:-$root/dist/mobile-ui}
if [ ! -f "$ui/bundle.json" ]; then
  python3 "$root/scripts/build-mobile-ui.py" --output "$ui"
fi
if [ "$ui" != "$root/dist/mobile-ui" ]; then
  mkdir -p "$root/dist/mobile-ui"
  cp -R "$ui/." "$root/dist/mobile-ui/"
fi
cd "$root"
xcodebuild -project mobile/ios/VNTRemote.xcodeproj -scheme VNTRemote \
  -configuration Release -sdk "$sdk" -destination "$destination" \
  -derivedDataPath "$target_dir/ios-release-$sdk" \
  ARCHS=arm64 ONLY_ACTIVE_ARCH=NO "CODE_SIGNING_ALLOWED=$signing" \
  CODE_SIGN_IDENTITY=- CODE_SIGNING_REQUIRED=NO \
  "VNT_RUST_CARGO=${VNT_RUST_CARGO:-$(command -v cargo)}" build
mkdir -p "$(dirname -- "$output")"
ditto "$target_dir/ios-release-$sdk/Build/Products/Release-$sdk/VNTRemote.app" "$output"
printf 'Built iOS app: %s\n' "$output"
