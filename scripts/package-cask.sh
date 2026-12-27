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
CODE_SIGN_IDENTITY="${CODE_SIGN_IDENTITY:-Developer ID Application}" apps/appcapture/test-signed.sh
CODE_SIGN_IDENTITY="${CODE_SIGN_IDENTITY:-Developer ID Application}" python3 protocol/tests/signed-helper.py
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
stage="$temp/AudioRouter"
scripts/stage-cask.sh "$stage" --release
capture="$temp/AppCapture"
mkdir "$capture"
mv "$stage/AppCapture.app" "$stage/AppCapture.driver" "$capture/"
cp -R "$stage/scripts" "$stage/LICENSE" "$capture/"
for product in AudioRouter AppCapture; do
    zip="$temp/$product-macos-arm64.zip"
    ditto -c -k --keepParent --noextattr "$temp/$product" "$zip"
    ditto -x -k "$zip" "$temp/check"
    expanded="$temp/check/$product"
    test -f "$expanded/scripts/require-developer-id"
    cmp scripts/install-driver.sh "$expanded/scripts/install-driver.sh"
    flag=$(echo "$product" | tr '[:upper:]' '[:lower:]')
    "$expanded/scripts/install-driver.sh" "--$flag" --verify-only
    for item in "$product.app" "$product.driver"; do
        diff -qr "$temp/$product/$item" "$expanded/$item"
        codesign --verify --deep --strict --all-architectures "$expanded/$item"
    done
    xcrun notarytool submit "$zip" --keychain-profile "$profile" --wait --output-format plist > "$temp/notary.plist"
    plutil -p "$temp/notary.plist"
    test "$(plutil -extract status raw "$temp/notary.plist")" = Accepted
    mv "$zip" target/
    shasum -a 256 "target/$product-macos-arm64.zip"
done
