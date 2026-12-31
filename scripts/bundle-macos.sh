#!/bin/sh
# Assemble a development app from existing binaries.
set -eu
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-15.0}"
root=$(CDPATH="" cd "$(dirname "$0")/.." && pwd)
if [ "$#" -gt 2 ]; then
    echo "usage: $0 [binary-directory [output.app]]" >&2
    exit 2
fi
bin=${1:-"$root/target/release"}
app=${2:-"$root/target/AudioRouter.app"}
case "$app" in
    *.app) ;;
    *) echo "Output path must end in .app" >&2; exit 2 ;;
esac
for exe in audiorouter audiorouter-dashboard; do
    if [ ! -f "$bin/$exe" ] || [ ! -x "$bin/$exe" ]; then
        echo "Missing executable $bin/$exe. Build the release workspace first." >&2
        exit 1
    fi
done
version=$(awk -F'"' '/^version = / {print $2; exit}' "$root/Cargo.toml")
build=$(printf '%s\n' "$version" | awk -F. '
    !/^[0-9]+\.[0-9]+\.[0-9]+$/ { exit 1 }
    { print $1 * 10000 + $2 * 100 + $3 }
')
mkdir -p "$(dirname "$app")"
# Create exclusively. Never update files inside an existing signed app.
mkdir "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$root/assets/AppIcon.icns" "$app/Contents/Resources/"
cp "$root/vendor/clap/LICENSE" "$app/Contents/Resources/CLAP-LICENSE.txt"
xcrun clang -Os -Wall -Wextra -Werror "$root/scripts/cli-macos.c" -o "$app/Contents/MacOS/audiorouter"
# Strip only staged copies. Keep local binaries intact for profiling.
stage_rust() {
    xcrun strip -x -o "$2" "$1"
    codesign --force --sign - "$2"
}
stage_rust "$bin/audiorouter-dashboard" "$app/Contents/MacOS/audiorouter-dashboard"
# The GUI resident runs both AppKit and the service under the existing menu identity.
menu="$app/Contents/Helpers/AudioRouterMenu.app"
mkdir -p "$menu/Contents/MacOS" "$menu/Contents/Resources"
stage_rust "$bin/audiorouter" "$menu/Contents/MacOS/AudioRouterMenu"
cp "$root/assets/AppIcon.icns" "$menu/Contents/Resources/"
mkdir -p "$menu/Contents/Frameworks"
dylib="$menu/Contents/Frameworks/libspecbleach.dylib"
sh "$root/scripts/build-denoise.sh" "$dylib"
timestamp=--timestamp=none
if [ "${AUDIOROUTER_NO_TIMESTAMP:-1}" = 0 ]; then timestamp=--timestamp; fi
codesign --force --options runtime "$timestamp" --sign "${CODE_SIGN_IDENTITY:--}" "$dylib"
cp "$root/vendor/libspecbleach/LICENSE" "$app/Contents/Resources/libspecbleach-LICENSE.txt"
cp "$root/vendor/libspecbleach/thirdparty/pffft/LICENSE.txt" "$app/Contents/Resources/pffft-LICENSE.txt"
cat > "$menu/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
    <key>CFBundleExecutable</key><string>AudioRouterMenu</string>
    <key>CFBundleIconFile</key><string>AppIcon.icns</string>
    <key>CFBundleIdentifier</key><string>dev.amas.audiorouter.menu</string>
    <key>CFBundleName</key><string>AudioRouter</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$build</string>
    <key>LSUIElement</key><true/>
    <key>NSMicrophoneUsageDescription</key><string>選択した入力の音声を、選択した出力に接続します。</string>
    <key>NSAudioCaptureUsageDescription</key><string>選択したアプリの音声を、指定した出力に接続します。</string>
</dict></plist>
PLIST
plutil -lint -s "$menu/Contents/Info.plist"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>audiorouter-dashboard</string>
    <key>CFBundleIconFile</key><string>AppIcon.icns</string>
    <key>CFBundleIdentifier</key><string>dev.amas.audiorouter</string>
    <key>CFBundleName</key><string>AudioRouter</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$build</string>
    <key>LSUIElement</key><true/>
    <key>NSMicrophoneUsageDescription</key><string>選択した入力の音声を、選択した出力に接続します。</string>
    <key>NSAudioCaptureUsageDescription</key><string>選択したアプリの音声を、指定した出力に接続します。</string>
</dict>
</plist>
PLIST
plutil -lint -s "$app/Contents/Info.plist"
printf '%s\n' "$app"
