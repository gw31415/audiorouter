#!/bin/sh
# Stage already-built binaries in a new directory. Local signing is offline.
set -eu
cd "$(dirname "$0")/.."
test "$(uname -m)" = arm64
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
stage=$1
test ! -e "$stage" && test ! -L "$stage" || exit 1
identity=${CODE_SIGN_IDENTITY:-Developer ID Application}
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
timestamp=--timestamp=none
case "${2:-}" in
    "") export AUDIOROUTER_NO_TIMESTAMP=1 ;;
    --release) timestamp=--timestamp; export AUDIOROUTER_NO_TIMESTAMP=0 ;;
    *) exit 2 ;;
esac
mkdir -p "$stage/completions"
CODE_SIGN_IDENTITY="$identity" scripts/stage-macos.sh "${CARGO_TARGET_DIR:-target}/release" "$stage"
cp LICENSE "$stage/"
test "$("$stage/audiorouter" --version)" = "audiorouter $version"
for shell in bash fish zsh; do
    "$stage/audiorouter" completions "$shell" > "$stage/completions/audiorouter.$shell"
done
# Sign the CLI and menu helper separately before sealing the outer app.
daemon="$stage/AudioRouter.app/Contents/MacOS/audiorouter"
menu="$stage/AudioRouter.app/Contents/Helpers/AudioRouterMenu.app"
test -f "$menu/Contents/Frameworks/libspecbleach.dylib"
test ! -e "$stage/AudioRouter.app/Contents/Frameworks/libspecbleach.dylib"
test "$(plutil -extract LSUIElement raw "$menu/Contents/Info.plist")" = true
test "$(plutil -extract CFBundleExecutable raw "$menu/Contents/Info.plist")" = AudioRouterMenu
test -s "$menu/Contents/Resources/AppIcon.icns"
codesign --force --options runtime "$timestamp" --sign "$identity" \
    --identifier audiorouter --entitlements scripts/audiorouter.entitlements "$daemon"
codesign --verify --strict "$daemon"
for bundle in "$menu" "$stage/AudioRouter.app"; do
    for key in NSMicrophoneUsageDescription NSAudioCaptureUsageDescription; do
        test -n "$(plutil -extract "$key" raw "$bundle/Contents/Info.plist")"
    done
done
codesign --force --options runtime "$timestamp" --sign "$identity" \
    --entitlements scripts/audiorouter.entitlements "$menu"
codesign --display --xml --entitlements - "$menu" > "$temp/menu-entitlements.plist"
test "$(/usr/libexec/PlistBuddy -c 'Print :com.apple.security.device.audio-input' "$temp/menu-entitlements.plist")" = true
codesign --force --options runtime "$timestamp" --sign "$identity" "$stage/AudioRouter.app"
codesign --verify --strict "$stage/AudioRouter.app"
codesign --verify --deep --strict "$stage/AudioRouter.app"
codesign --verify --strict -R='anchor apple generic and certificate leaf[subject.OU] = "P5X9736J6B" and identifier "dev.amas.audiorouter.menu"' "$menu"
test "$("$menu/Contents/MacOS/AudioRouterMenu" --version)" = "audiorouter $version"
codesign --display --xml --entitlements - "$daemon" > "$temp/daemon-entitlements.plist"
test "$(/usr/libexec/PlistBuddy -c 'Print :com.apple.security.device.audio-input' "$temp/daemon-entitlements.plist")" = true
codesign --verify --strict -R='anchor apple generic and certificate leaf[subject.OU] = "P5X9736J6B" and identifier "audiorouter"' "$daemon"
# Exercise the installed link after sealing the enclosing app.
test "$("$stage/audiorouter" --version)" = "audiorouter $version"
