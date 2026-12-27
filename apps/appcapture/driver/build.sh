#!/bin/sh
set -eu
cd "$(dirname "$0")"
bundle=build/AppCapture.driver
mkdir -p "$bundle/Contents/MacOS"
cp Info.plist "$bundle/Contents/"
plutil -lint Info.plist
xcrun clang -fblocks -std=c11 -I../../../protocol/include -O3 -Wall -Wextra -Werror -Wno-unused-parameter \
    -arch arm64 -arch x86_64 -mmacosx-version-min=15.0 -bundle driver.c \
    -framework CoreAudio -framework CoreFoundation -o "$bundle/Contents/MacOS/AppCapture"
codesign --force --options runtime --sign "${CODE_SIGN_IDENTITY:--}" "$bundle"
codesign --verify --strict "$bundle"
echo "$PWD/$bundle"
