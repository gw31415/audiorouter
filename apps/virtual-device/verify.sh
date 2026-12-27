#!/bin/sh
set -eu
cd "$1/Contents"
lib=Frameworks/AudioRouterUI.dylib
manifest=Resources/AudioRouterDeviceProvider.json
digest() { shasum -a 256 "$1" | cut -d' ' -f1; }
test "$(plutil -extract AudioRouterDeviceProviderSHA256 raw Info.plist)" = "$(digest "$manifest")"
test "$(plutil -extract AudioDeviceOptions.LibrarySHA256 raw Info.plist)" = "$(digest "$lib")"
requirement='identifier "dev.amas.audiorouter.AudioRouterUI"'
if [ "${2:-}" = --developer-id ]; then
    requirement="$requirement and anchor apple generic and certificate leaf[subject.OU] = \"P5X9736J6B\""
fi
codesign --verify --strict -R="$requirement" "$lib"
