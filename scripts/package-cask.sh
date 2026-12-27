#!/bin/sh
# Build the native Apple Silicon archive for gw31415/tap/audiorouter.
set -eu
cd "$(dirname "$0")/.."
test "$(uname -m)" = arm64
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
profile=${NOTARY_PROFILE:?Set NOTARY_PROFILE to a notarytool keychain profile}
export APP_VERSION="$version"
cargo build --workspace --release --locked
scripts/test-audio-node.sh
CODE_SIGN_IDENTITY="${CODE_SIGN_IDENTITY:-Developer ID Application}" python3 protocol/tests/signed-helper.py
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
stage="$temp/AudioRouter"
# The stage also signs the AppCapture pair for the signed-stage test in
# stage-cask.sh. AppCapture ships from its own repository, so this archive
# holds AudioRouter only.
scripts/stage-cask.sh "$stage" --release
rm -rf "$stage/AppCapture.app" "$stage/AppCapture.driver"
zip="$temp/AudioRouter-macos-arm64.zip"
ditto -c -k --keepParent --noextattr "$stage" "$zip"
ditto -x -k "$zip" "$temp/check"
expanded="$temp/check/AudioRouter"
test -f "$expanded/scripts/require-developer-id"
cmp scripts/install-driver.sh "$expanded/scripts/install-driver.sh"
"$expanded/scripts/install-driver.sh" --audiorouter --verify-only
for item in AudioRouter.app AudioRouter.driver; do
    diff -qr "$stage/$item" "$expanded/$item"
    codesign --verify --deep --strict --all-architectures "$expanded/$item"
done
xcrun notarytool submit "$zip" --keychain-profile "$profile" --wait --output-format plist > "$temp/notary.plist"
plutil -p "$temp/notary.plist"
test "$(plutil -extract status raw "$temp/notary.plist")" = Accepted
mv "$zip" target/
shasum -a 256 "target/AudioRouter-macos-arm64.zip"
