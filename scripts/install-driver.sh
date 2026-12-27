#!/bin/sh
# Run as the login user. Installs or updates AudioRouter.driver only.
# Works from the source tree and from an extracted archive.
set -eu
cd "$(dirname "$0")/.."
test "$(uname)" = Darwin || { echo 'Requires macOS.' >&2; exit 1; }
usage() {
    echo "usage: $0 [--audiorouter] [--verify-only]" >&2
    exit 2
}
if [ "${1:-}" = --audiorouter ]; then shift; fi
verify_only=false
if [ "${1:-}" = --verify-only ]; then verify_only=true; shift; fi
[ "$#" -eq 0 ] || usage
hal=/Library/Audio/Plug-Ins/HAL
name=AudioRouter
id=dev.amas.audiorouter.driver
developer='anchor apple generic and certificate leaf[subject.OU] = "P5X9736J6B" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists'
signed=false
verify_driver() {
    plist="$1/Contents/Info.plist"
    test -d "$1" && test ! -L "$1" || exit 1
    # The driver contains exactly three directories and three ordinary files.
    # Reject links, special files and unexpected additions, even if signed.
    unexpected=$(find "$1" ! -type f ! -type d -print)
    test -z "$unexpected" || { echo "Unexpected file type in $1" >&2; exit 1; }
    entries=$(find "$1" -print)
    test "$(printf '%s\n' "$entries" | wc -l)" -eq 7
    for item in Info.plist "MacOS/$name" _CodeSignature/CodeResources; do
        test -f "$1/Contents/$item"
    done
    requirement="identifier \"$id\""
    if [ "${2:-}" = candidate ]; then
        # Cask archives require official signatures even on first install.
        # The unsigned release tarball and local builds also support ad hoc.
        if [ -f scripts/require-developer-id ] || ! codesign -dv "$1" 2>&1 | grep -qx 'Signature=adhoc'; then
            requirement="$requirement and $developer"
            signed=true
        fi
    fi
    codesign --verify --strict --all-architectures -R="$requirement" "$1"
    test "$(plutil -extract CFBundleIdentifier raw "$plist")" = "$id"
    test "$(plutil -extract CFBundleExecutable raw "$plist")" = "$name"
}
bundle=$name.driver
if [ -x driver/build.sh ]; then
    driver/build.sh
    bundle=driver/build/$name.driver
fi
verify_driver "$bundle" candidate
echo "Verified $bundle"
if "$verify_only"; then exit 0; fi
target="$hal/$name.driver"
test ! -L "$target" || { echo "Refusing to replace symlink $target" >&2; exit 1; }
if [ -e "$target" ]; then
    verify_driver "$target"
    if diff -qr "$bundle" "$target" >/dev/null; then
        echo "$name.driver is already up to date."
        exit 0
    fi
    current=$(plutil -extract CFBundleVersion raw "$target/Contents/Info.plist")
    candidate=$(plutil -extract CFBundleVersion raw "$bundle/Contents/Info.plist")
    if [ "$current" -gt "$candidate" ]; then
        echo "Refusing to downgrade $name.driver build $current to $candidate." >&2
        exit 1
    fi
    if codesign --verify --strict --all-architectures -R="$developer" "$target" 2>/dev/null; then
        if [ "$current" = "$candidate" ]; then
            echo "Keeping verified Developer ID $name.driver build $current (bundle bytes differ)."
            exit 0
        fi
        codesign --verify --strict --all-architectures -R="$developer" "$bundle"
    fi
fi

echo "Installing $bundle will interrupt audio once while Core Audio restarts."
# Prepare the change before switching the live HAL bundle.
stage=$(sudo /usr/bin/mktemp -d "$hal/.hal-install.XXXXXXXX")
rollback() {
    file=$name.driver
    if sudo /bin/test -e "$stage/$file.old"; then
        if sudo /bin/test -e "$hal/$file"; then
            sudo /bin/mv "$hal/$file" "$stage/$file"
        fi
        sudo /bin/mv "$stage/$file.old" "$hal/$file" || exit 1
    elif sudo /bin/test -e "$stage/$file.new" && ! sudo /bin/test -e "$stage/$file"; then
        sudo /bin/mv "$hal/$file" "$stage/$file"
    fi
    # If restoration failed, leave the backup intact for manual recovery.
    sudo /bin/test ! -e "$stage/$file.old" || exit 1
    sudo /bin/rm -rf "$stage"
}
trap rollback EXIT
trap 'exit 1' HUP INT TERM
file=$name.driver
requirement="identifier \"$id\""
if "$signed"; then requirement="$requirement and $developer"; fi
# Only the unprivileged shell opens source files. Never traverse a
# user-controlled tree as root, even if it changes after verification.
dest="$stage/$file/Contents"
sudo /bin/mkdir -p "$dest/MacOS" "$dest/_CodeSignature"
for item in Info.plist "MacOS/$name" _CodeSignature/CodeResources; do
    # shellcheck disable=SC2024
    sudo /usr/bin/tee "$dest/$item" < "$bundle/Contents/$item" >/dev/null
done
sudo /usr/sbin/chown -Rh root:wheel "$stage/$file"
sudo /bin/chmod -R u=rwX,go=rX "$stage/$file"
sudo /bin/chmod 755 "$dest/MacOS/$name"
sudo /usr/bin/codesign --verify --strict --all-architectures -R="$requirement" "$stage/$file"
test ! -L "$hal/$file" || exit 1
if [ -d "$hal/$file" ]; then
    sudo /bin/mv "$hal/$file" "$stage/$file.old"
else
    sudo /usr/bin/touch "$stage/$file.new"
fi
sudo /bin/mv "$stage/$file" "$hal/$file"
sudo /usr/bin/killall coreaudiod
trap - EXIT HUP INT TERM
sudo /bin/rm -rf "$stage"
