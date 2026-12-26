#!/bin/sh
# Build the native Apple Silicon archive for gw31415/tap/audiorouter.
set -eu
cd "$(dirname "$0")/.."
test "$(uname -m)" = arm64
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
identity=${CODE_SIGN_IDENTITY:-Developer ID Application}
profile=${NOTARY_PROFILE:?Set NOTARY_PROFILE to a notarytool keychain profile}
APP_VERSION="$version" cargo build --workspace --release --locked
driver/test.sh
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
stage="$temp/AudioRouter"
mkdir -p "$stage/completions"
scripts/stage-macos.sh target/release "$stage"
cp LICENSE "$stage/"
ditto --noextattr driver/build/AudioRouter.driver "$stage/AudioRouter.driver"
test "$("$stage/audiorouter" --version)" = "audiorouter $version"
for shell in bash fish zsh; do
    "$stage/audiorouter" completions "$shell" > "$stage/completions/audiorouter.$shell"
done
# Sign the capture process first. Signing the outer app then signs its
# dashboard executable and seals the nested CLI without changing its rights.
daemon="$stage/AudioRouter.app/Contents/MacOS/audiorouter"
codesign --force --options runtime --timestamp --sign "$identity" \
    --entitlements scripts/audiorouter.entitlements "$daemon"
codesign --verify --strict "$daemon"
for item in AudioRouter.app AudioRouter.driver; do
    codesign --force --options runtime --timestamp --sign "$identity" "$stage/$item"
    codesign --verify --strict "$stage/$item"
done
codesign --verify --deep --strict "$stage/AudioRouter.app"
codesign --display --xml --entitlements - "$daemon" > "$temp/daemon-entitlements.plist"
test "$(/usr/libexec/PlistBuddy -c 'Print :com.apple.security.device.audio-input' "$temp/daemon-entitlements.plist")" = true
zip="$PWD/target/AudioRouter-macos-arm64.zip"
ditto -c -k --keepParent --noextattr "$stage" "$temp/release.zip"
xcrun notarytool submit "$temp/release.zip" --keychain-profile "$profile" --wait --output-format plist > "$temp/notary.plist"
plutil -p "$temp/notary.plist"
test "$(plutil -extract status raw "$temp/notary.plist")" = Accepted
mv "$temp/release.zip" "$zip"
shasum -a 256 "$zip"
