#!/bin/sh
# Build the native Apple Silicon archive for gw31415/tap/audiorouter.
set -eu
cd "$(dirname "$0")/.."
test "$(uname -m)" = arm64
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
identity=${CODE_SIGN_IDENTITY:-Developer ID Application}
profile=${NOTARY_PROFILE:?Set NOTARY_PROFILE to a notarytool keychain profile}
APP_VERSION="$version" cargo build --release --locked
driver/test.sh
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
stage="$temp/AudioRouter"
mkdir -p "$stage/completions"
cp target/release/audiorouter LICENSE "$stage/"
ditto --noextattr driver/build/AudioRouter.driver "$stage/AudioRouter.driver"
test "$("$stage/audiorouter" --version)" = "audiorouter $version"
for shell in bash fish zsh; do
    "$stage/audiorouter" completions "$shell" > "$stage/completions/audiorouter.$shell"
done
for item in audiorouter AudioRouter.driver; do
    codesign --force --options runtime --timestamp --sign "$identity" "$stage/$item"
    codesign --verify --strict "$stage/$item"
done
zip="$PWD/target/AudioRouter-macos-arm64.zip"
ditto -c -k --keepParent --noextattr "$stage" "$temp/release.zip"
xcrun notarytool submit "$temp/release.zip" --keychain-profile "$profile" --wait --output-format plist > "$temp/notary.plist"
plutil -p "$temp/notary.plist"
test "$(plutil -extract status raw "$temp/notary.plist")" = Accepted
mv "$temp/release.zip" "$zip"
shasum -a 256 "$zip"
