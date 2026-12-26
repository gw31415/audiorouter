#!/bin/sh
# By default compare both installed bundles. Pass one or two paths to override.
set -eu
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -f "$tmp/bench"; rmdir "$tmp"' EXIT
xcrun clang -std=c11 -O3 -Wall -Werror scripts/bench-loopback.c -framework CoreFoundation -framework CoreAudio -o "$tmp/bench"
if [ "$#" -eq 0 ]; then
    set -- /Library/Audio/Plug-Ins/HAL/BlackHole2ch.driver /Library/Audio/Plug-Ins/HAL/AudioRouter.driver
fi
if [ "$#" -gt 2 ]; then
    echo "usage: $0 [bundle [bundle]]" >&2
    exit 2
fi
for bundle in "$@"; do
    shift
    plist="$bundle/Contents/Info.plist"
    exe=$(plutil -extract CFBundleExecutable raw "$plist")
    version=$(plutil -extract CFBundleShortVersionString raw "$plist")
    echo "$bundle $version"
    set -- "$@" "$bundle/Contents/MacOS/$exe" "$exe"
done
"$tmp/bench" "$@"
