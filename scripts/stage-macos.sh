#!/bin/sh
# Common layout for the release tarballs and the notarized cask.
set -eu
if [ "$#" -ne 2 ]; then
    echo "usage: $0 binary-directory archive-root" >&2
    exit 2
fi
stage=$2
"$(dirname "$0")/bundle-macos.sh" "$1" "$stage/AudioRouter.app"
"$(dirname "$0")/../apps/virtual-device/verify.sh" "$stage/AudioRouter.app"
for exe in audiorouter audiorouter-dashboard; do
    ln -s "AudioRouter.app/Contents/MacOS/$exe" "$stage/$exe"
    test -x "$stage/$exe"
done
root=$(CDPATH="" cd "$(dirname "$0")/.." && pwd)
"$root/driver/build.sh"
test ! -e "$stage/AudioRouter.driver" && test ! -L "$stage/AudioRouter.driver"
ditto --noextattr "$root/driver/build/AudioRouter.driver" "$stage/AudioRouter.driver"
mkdir "$stage/scripts"
cp "$root/scripts/install-driver.sh" "$stage/scripts/"
"$stage/scripts/install-driver.sh" --verify-only
