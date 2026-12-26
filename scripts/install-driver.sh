#!/bin/sh
# Run as a regular user. Only the HAL installation needs administrator access.
set -eu
cd "$(dirname "$0")/.."
test "$(uname)" = Darwin || { echo 'Requires macOS.' >&2; exit 1; }
if [ -x driver/build.sh ]; then
    driver/build.sh
    bundle=driver/build/AudioRouter.driver
else
    bundle=AudioRouter.driver
fi
codesign --verify --strict "$bundle"
test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$bundle/Contents/Info.plist")" = dev.amas.audiorouter.driver
hal=/Library/Audio/Plug-Ins/HAL
target=$hal/AudioRouter.driver
test ! -L "$target" || { echo "Refusing to replace a symlink at $target" >&2; exit 1; }
if [ -d "$target" ] && diff -qr "$bundle" "$target" >/dev/null; then
    echo 'AudioRouter.driver is already up to date.'
    exit 0
fi
echo 'Installing AudioRouter.driver will interrupt audio once while Core Audio restarts.'
# Stage and verify the complete bundle before replacing the running version.
stage=$(sudo /usr/bin/mktemp -d "$hal/.audiorouter.XXXXXXXX")
sudo /usr/bin/ditto --noextattr "$bundle" "$stage/new.driver"
sudo /usr/sbin/chown -Rh root:wheel "$stage/new.driver"
sudo /bin/chmod -R go-w "$stage/new.driver"
sudo /usr/bin/codesign --verify --strict "$stage/new.driver"
if [ -d "$target" ]; then
    sudo /bin/mv "$target" "$stage/previous"
fi
if ! sudo /bin/mv "$stage/new.driver" "$target"; then
    sudo /bin/mv "$stage/previous" "$target" || true
    exit 1
fi
sudo /usr/bin/killall coreaudiod
sudo /bin/rm -rf "$stage/previous"
sudo /bin/rmdir "$stage"
