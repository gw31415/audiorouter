#!/bin/sh
# Run as the login user. The default remains AudioRouter only.
set -eu
cd "$(dirname "$0")/.."
test "$(uname)" = Darwin || { echo 'Requires macOS.' >&2; exit 1; }
usage() {
    echo "usage: $0 [--audiorouter | --appcapture | --both] [--verify-only]" >&2
    exit 2
}
case "${1:-}" in
    --appcapture) selected=AppCapture; shift ;;
    --both) selected="AudioRouter AppCapture"; shift ;;
    --audiorouter) selected=AudioRouter; shift ;;
    ''|--verify-only) selected=AudioRouter ;;
    *) usage ;;
esac
verify_only=false
if [ "${1:-}" = --verify-only ]; then verify_only=true; shift; fi
[ "$#" -eq 0 ] || usage
hal=/Library/Audio/Plug-Ins/HAL
developer='anchor apple generic and certificate leaf[subject.OU] = "P5X9736J6B" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists'
driver_id() {
    case "$1" in
        AudioRouter) echo dev.amas.audiorouter.driver ;;
        AppCapture) echo dev.amas.appcapture.driver ;;
        *) exit 2 ;;
    esac
}
verify_driver() {
    id=$(driver_id "$1")
    plist="$2/Contents/Info.plist"
    test -d "$2" && test ! -L "$2" || exit 1
    # These drivers contain exactly three directories and three ordinary files.
    # Reject links, special files and unexpected additions, even if signed.
    unexpected=$(find "$2" ! -type f ! -type d -print)
    test -z "$unexpected" || { echo "Unexpected file type in $2" >&2; exit 1; }
    entries=$(find "$2" -print)
    test "$(printf '%s\n' "$entries" | wc -l)" -eq 7
    for item in Info.plist "MacOS/$1" _CodeSignature/CodeResources; do
        test -f "$2/Contents/$item"
    done
    requirement="identifier \"$id\""
    if [ "${3:-}" = candidate ]; then
        # Cask archives require official signatures even on first install.
        # The unsigned release tarball and local builds also support ad hoc.
        if [ -f scripts/require-developer-id ] || ! codesign -dv "$2" 2>&1 | grep -qx 'Signature=adhoc'; then
            requirement="$requirement and $developer"
            signed="$signed $1 "
        fi
    fi
    codesign --verify --strict --all-architectures -R="$requirement" "$2"
    test "$(plutil -extract CFBundleIdentifier raw "$plist")" = "$id"
    test "$(plutil -extract CFBundleExecutable raw "$plist")" = "$1"
    if [ "$1" = AppCapture ]; then
        test "$(plutil -extract AudioRouterDeviceProviderID raw "$plist")" = dev.amas.appcapture
    fi
}
pending=
signed=
for name in $selected; do
    case "$name" in
        AudioRouter) src=driver ;;
        AppCapture) src=apps/appcapture/driver ;;
    esac
    bundle="$name.driver"
    if [ -x "$src/build.sh" ]; then
        "$src/build.sh"
        bundle="$src/build/$name.driver"
    fi
    verify_driver "$name" "$bundle" candidate
    echo "Verified $bundle"
    if "$verify_only"; then continue; fi
    target="$hal/$name.driver"
    test ! -L "$target" || { echo "Refusing to replace symlink $target" >&2; exit 1; }
    if [ -e "$target" ]; then
        verify_driver "$name" "$target"
        if diff -qr "$bundle" "$target" >/dev/null; then
            echo "$name.driver is already up to date."
            continue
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
                continue
            fi
            codesign --verify --strict --all-architectures -R="$developer" "$bundle"
        fi
    fi
    pending="$pending $bundle"
done
[ -n "$pending" ] || exit 0

echo "Installing$pending will interrupt audio once while Core Audio restarts."
# Prepare every requested change before switching any live HAL bundle.
stage=$(sudo /usr/bin/mktemp -d "$hal/.hal-install.XXXXXXXX")
rollback() {
    for bundle in $pending; do
        file=${bundle##*/}
        if sudo /bin/test -e "$stage/$file.old"; then
            if sudo /bin/test -e "$hal/$file"; then
                sudo /bin/mv "$hal/$file" "$stage/$file"
            fi
            sudo /bin/mv "$stage/$file.old" "$hal/$file" || exit 1
        elif sudo /bin/test -e "$stage/$file.new" && ! sudo /bin/test -e "$stage/$file"; then
            sudo /bin/mv "$hal/$file" "$stage/$file"
        fi
    done
    # If restoration failed, leave the backup intact for manual recovery.
    for bundle in $pending; do
        sudo /bin/test ! -e "$stage/${bundle##*/}.old" || exit 1
    done
    sudo /bin/rm -rf "$stage"
}
trap rollback EXIT
trap 'exit 1' HUP INT TERM
for bundle in $pending; do
    file=${bundle##*/}
    id=$(driver_id "${file%.driver}")
    name=${file%.driver}
    requirement="identifier \"$id\""
    case "$signed" in *" $name "*) requirement="$requirement and $developer" ;; esac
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
done
for bundle in $pending; do
    file=${bundle##*/}
    test ! -L "$hal/$file" || exit 1
    if [ -d "$hal/$file" ]; then
        sudo /bin/mv "$hal/$file" "$stage/$file.old"
    else
        sudo /usr/bin/touch "$stage/$file.new"
    fi
    sudo /bin/mv "$stage/$file" "$hal/$file"
done
sudo /usr/bin/killall coreaudiod
trap - EXIT HUP INT TERM
sudo /bin/rm -rf "$stage"
