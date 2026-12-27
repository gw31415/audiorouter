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
CODE_SIGN_IDENTITY="$identity" scripts/stage-macos.sh target/release "$stage"
cp LICENSE "$stage/"
test "$("$stage/audiorouter" --version)" = "audiorouter $version"
for shell in bash fish zsh; do
    "$stage/audiorouter" completions "$shell" > "$stage/completions/audiorouter.$shell"
done
# Sign the CLI and menu helper separately before sealing the outer app.
daemon="$stage/AudioRouter.app/Contents/MacOS/audiorouter"
menu="$stage/AudioRouter.app/Contents/Helpers/AudioRouterMenu.app"
cmp "$daemon" "$menu/Contents/MacOS/AudioRouterMenu"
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
for item in AudioRouter.app AudioRouter.driver; do
    codesign --force --options runtime "$timestamp" --sign "$identity" "$stage/$item"
    codesign --verify --strict "$stage/$item"
done
touch "$stage/scripts/require-developer-id"
"$stage/scripts/install-driver.sh" --verify-only
codesign --verify --strict --all-architectures \
        -R='anchor apple generic and certificate leaf[subject.OU] = "P5X9736J6B" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists' \
        "$stage/AudioRouter.driver"
codesign --verify --deep --strict "$stage/AudioRouter.app"
apps/virtual-device/verify.sh "$stage/AudioRouter.app" --developer-id
codesign --verify --strict -R='anchor apple generic and certificate leaf[subject.OU] = "P5X9736J6B" and identifier "dev.amas.audiorouter.menu"' "$menu"
test "$("$menu/Contents/MacOS/AudioRouterMenu" --version)" = "audiorouter $version"
codesign --display --xml --entitlements - "$daemon" > "$temp/daemon-entitlements.plist"
test "$(/usr/libexec/PlistBuddy -c 'Print :com.apple.security.device.audio-input' "$temp/daemon-entitlements.plist")" = true
codesign --verify --strict -R='anchor apple generic and certificate leaf[subject.OU] = "P5X9736J6B" and identifier "audiorouter"' "$daemon"
