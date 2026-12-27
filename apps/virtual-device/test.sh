#!/bin/sh
set -eu
out=${1:-}
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
app="$tmp/AudioRouter.app"
mkdir -p "$app/Contents/Resources"
plutil -create xml1 "$app/Contents/Info.plist"
CODE_SIGN_IDENTITY=- ./build.sh "$app"
./verify.sh "$app"
test "$(plutil -extract AudioDeviceOptions.ManagerContentSize.Width raw "$app/Contents/Info.plist")" = 320
test "$(plutil -extract AudioDeviceOptions.ManagerContentSize.Height raw "$app/Contents/Info.plist")" = 202
lib="$app/Contents/Frameworks"
xcrun clang -Wall -Werror -fobjc-arc -I../../protocol/include -framework AppKit -framework QuartzCore \
    test.m "$lib/AudioRouterUI.dylib" -Wl,-rpath,"$lib" -o "$tmp/test"
"$tmp/test" ${out:+"$out"}
# The manifest digest must also fail closed independently of code signing.
printf '\n' >> "$app/Contents/Resources/AudioRouterDeviceProvider.json"
if ./verify.sh "$app"; then
    echo "accepted a modified manifest" >&2
    exit 1
fi
