#!/bin/sh
# Common unsigned layout for the release tarballs and the notarized cask.
set -eu
if [ "$#" -ne 2 ]; then
    echo "usage: $0 binary-directory archive-root" >&2
    exit 2
fi
stage=$2
"$(dirname "$0")/bundle-macos.sh" "$1" "$stage/AudioRouter.app"
for exe in audiorouter audiorouter-dashboard; do
    ln -s "AudioRouter.app/Contents/MacOS/$exe" "$stage/$exe"
    test -x "$stage/$exe"
done
