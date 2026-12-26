#!/bin/sh
# Assemble a development app from existing binaries. Never sign, install or run it.
set -eu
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
cp "$bin/audiorouter" "$bin/audiorouter-dashboard" "$app/Contents/MacOS/"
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
    <key>NSAudioCaptureUsageDescription</key><string>選択したアプリの再生音を、許可した出力に接続します。</string>
    <key>NSMicrophoneUsageDescription</key><string>選択した入力の音声を、許可した出力に接続します。</string>
</dict>
</plist>
PLIST
plutil -lint -s "$app/Contents/Info.plist"
printf '%s\n' "$app"
