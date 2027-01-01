#!/bin/sh
# Xcode runs this phase once for all requested architectures. Stage one archive
# containing exactly those slices, rather than linking every slice to arm64.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cargo=${VNT_RUST_CARGO:-cargo}
target_dir=${CARGO_TARGET_DIR:-$root/target}
output=${BUILT_PRODUCTS_DIR:?Xcode must provide BUILT_PRODUCTS_DIR}/vnt-rust
export IPHONEOS_DEPLOYMENT_TARGET=${IPHONEOS_DEPLOYMENT_TARGET:-17.0}
cd "$root"
test -f dist/mobile-ui/bundle.json || {
  echo 'Build shared assets with scripts/build-mobile-ui.py --output dist/mobile-ui' >&2
  exit 1
}
set --
for arch in ${ARCHS:?Xcode must provide ARCHS}; do
  case "${PLATFORM_NAME:?Xcode must provide PLATFORM_NAME}/$arch" in
    iphonesimulator/arm64) target=aarch64-apple-ios-sim ;;
    iphonesimulator/x86_64) target=x86_64-apple-ios ;;
    iphoneos/arm64) target=aarch64-apple-ios ;;
    *) echo "Unsupported iOS architecture: $PLATFORM_NAME/$arch" >&2; exit 1 ;;
  esac
  "$cargo" build --locked --release -p vnt-ios --target "$target"
  set -- "$@" "$target_dir/$target/release/libvnt_remote_ios.a"
done
mkdir -p "$output"
xcrun lipo -create "$@" -output "$output/libvnt_remote_ios.a"
xcrun lipo "$output/libvnt_remote_ios.a" -verify_arch $ARCHS
