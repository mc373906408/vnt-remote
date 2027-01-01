#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
test "$(uname -s)" = Darwin
mkdir -p target/native-tests
# Private-pasteboard fixtures do not request screen/input permissions. Compile the
# shared native sources too, so the test cannot silently diverge from the app.
clang -fobjc-arc -fblocks -mmacosx-version-min=14.0 -Wno-unused-parameter \
  -c crates/vnt-macos/tests/clipboard_provider.m -o target/native-tests/clipboard-provider.o
clang++ -std=c++17 -fobjc-arc -fblocks -mmacosx-version-min=14.0 \
  crates/vnt-macos/media.mm target/native-tests/clipboard-provider.o \
  -o target/native-tests/clipboard-provider \
  -framework AppKit -framework ApplicationServices -framework ScreenCaptureKit \
  -framework VideoToolbox -framework AVFoundation -framework AudioToolbox \
  -framework Security -framework CoreMedia -framework CoreVideo -framework CoreAudio -framework Metal
target/native-tests/clipboard-provider
if [ "${VNT_TEST_VIRTUAL_DISPLAY:-0}" = 1 ]; then
  clang -fobjc-arc -fblocks -mmacosx-version-min=14.0 \
    crates/vnt-macos/virtual_display.m crates/vnt-macos/tests/virtual_display.m \
    -framework AppKit -framework ApplicationServices -o target/native-tests/virtual-display
  target/native-tests/virtual-display
fi
if [ "${VNT_TEST_NATIVE_GPU:-0}" = 1 ]; then
  cargo test -p vnt-render --locked -- --include-ignored --nocapture --test-threads=1
  cargo test -p vnt-macos native_capture_and_encoding --locked -- --ignored --nocapture --test-threads=1
fi
