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
test ! -e "$stage/AppCapture.app" && test ! -L "$stage/AppCapture.app" || exit 1
"$(dirname "$0")/../apps/appcapture/build.sh" "$stage/AppCapture.app"
"$(dirname "$0")/../apps/appcapture/scripts/verify.sh" "$stage/AppCapture.app"
for exe in audiorouter audiorouter-dashboard; do
    ln -s "AudioRouter.app/Contents/MacOS/$exe" "$stage/$exe"
    test -x "$stage/$exe"
done
# Both archives use the same top-level HAL layout. The installer selects
# only the requested driver(s) and does not need the source tree.
root=$(CDPATH="" cd "$(dirname "$0")/.." && pwd)
for bundle in "$root/driver/build/AudioRouter.driver" "$root/apps/appcapture/driver/build/AppCapture.driver"; do
    destination="$stage/${bundle##*/}"
    test ! -e "$destination" && test ! -L "$destination" || exit 1
    ditto --noextattr "$bundle" "$destination"
done
mkdir "$stage/scripts"
cp "$root/scripts/install-driver.sh" "$stage/scripts/"
"$stage/scripts/install-driver.sh" --both --verify-only
