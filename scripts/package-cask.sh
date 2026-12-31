#!/bin/sh
# Build the native Apple Silicon archive for gw31415/tap/audiorouter.
set -eu
cd "$(dirname "$0")/.."
test "$(uname -m)" = arm64
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
profile=${NOTARY_PROFILE:?Set NOTARY_PROFILE to a notarytool keychain profile}
export APP_VERSION="$version"
cargo build --workspace --release --locked
AR_TEST_PROFILE=release scripts/test-clap.sh
AR_TEST_PROFILE=release CODE_SIGN_IDENTITY="${CODE_SIGN_IDENTITY:-Developer ID Application}" python3 protocol/tests/signed-helper.py
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
stage="$temp/AudioRouter"
scripts/stage-cask.sh "$stage" --release
zip="$temp/AudioRouter-macos-arm64.zip"
ditto -c -k --keepParent --noextattr "$stage" "$zip"
ditto -x -k "$zip" "$temp/check"
expanded="$temp/check/AudioRouter"
diff -qr "$stage/AudioRouter.app" "$expanded/AudioRouter.app"
codesign --verify --deep --strict --all-architectures "$expanded/AudioRouter.app"
xcrun notarytool submit "$zip" --keychain-profile "$profile" --wait --output-format plist > "$temp/notary.plist"
plutil -p "$temp/notary.plist"
test "$(plutil -extract status raw "$temp/notary.plist")" = Accepted
out="${CARGO_TARGET_DIR:-target}/AudioRouter-macos-arm64.zip"
mv "$zip" "$out"
shasum -a 256 "$out"
