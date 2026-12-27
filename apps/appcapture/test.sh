#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p build
xcrun clang -I../../protocol/include -fobjc-arc -Wall -Werror -O2 -framework AppKit -framework ServiceManagement -framework CoreAudio -framework CoreGraphics -framework Security Test.m -o build/test
build/test
xcrun clang -I../../protocol/include -fobjc-arc -Wall -Werror -O2 -framework AppKit -framework QuartzCore -framework ServiceManagement -framework CoreAudio -framework CoreGraphics -framework Security TestUI.m -o build/test-ui
build/test-ui ${APP_CAPTURE_UI_SCREENSHOTS:+"$APP_CAPTURE_UI_SCREENSHOTS"}
