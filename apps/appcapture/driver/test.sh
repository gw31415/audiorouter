#!/bin/sh
set -eu
cd "$(dirname "$0")"
./build.sh
xcrun clang -std=c11 -I../../../protocol/include -Wall -Wextra -Werror -Wno-unused-parameter test.c -framework CoreAudio -framework CoreFoundation -o build/test
cp build/AppCapture.driver/Contents/MacOS/AppCapture build/restart.bundle
./build/test
