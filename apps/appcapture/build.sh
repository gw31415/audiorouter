#!/bin/bash
set -euo pipefail
app="${1:-$(dirname "$0")/build/AppCapture.app}"
mkdir -p "$app/Contents/"{Frameworks,MacOS,Resources}
contents="$(cd "$app/Contents" && pwd)"
cd "$(dirname "$0")"
cp AudioRouterDeviceProvider.json "$contents/Resources/"
cc=(xcrun clang -std=gnu11 -O2 -Wall -Werror -fobjc-arc -fvisibility=hidden -mmacosx-version-min=15.0 -I../../protocol/include -framework Foundation -framework Security)
lib="$contents/Frameworks/AppCaptureService.dylib"
# An incremental rebuild must not leave the former public PCM entry point.
rm -f "$contents/Frameworks/AudioNode.dylib" "$contents/Frameworks/AppCaptureControl.dylib"
"${cc[@]}" -dynamiclib Service.m -framework AppKit -framework CoreAudio -framework CoreGraphics -install_name @rpath/AppCaptureService.dylib -o "$lib"
ui="$contents/Frameworks/AppCaptureUI.dylib"
"${cc[@]}" -dynamiclib Embedded.m -framework AppKit -framework QuartzCore -install_name @rpath/AppCaptureUI.dylib -o "$ui"
"${cc[@]}" App.m -framework AppKit -framework ServiceManagement -framework CoreAudio -framework CoreGraphics -o "$contents/MacOS/AppCapture"
sign=(codesign --force --options runtime --sign "${CODE_SIGN_IDENTITY:--}")
if [[ ${CODE_SIGN_IDENTITY:--} != - ]]; then
    if [[ ${APP_CAPTURE_NO_TIMESTAMP:-0} == 1 ]]; then sign+=(--timestamp=none); else sign+=(--timestamp); fi
fi
"${sign[@]}" --identifier dev.amas.appcapture.AppCaptureService "$lib"
"${sign[@]}" --identifier dev.amas.appcapture.AppCaptureUI "$ui"
provider_hash=$(shasum -a 256 "$contents/Resources/AudioRouterDeviceProvider.json" | cut -d' ' -f1)
ui_hash=$(shasum -a 256 "$ui" | cut -d' ' -f1)
hash=$(shasum -a 256 "$lib" | cut -d' ' -f1)
cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleName</key><string>AppCapture</string>
<key>CFBundleExecutable</key><string>AppCapture</string>
<key>CFBundleIdentifier</key><string>dev.amas.appcapture</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>1.0.0</string>
<key>CFBundleVersion</key><string>1</string>
<key>LSMinimumSystemVersion</key><string>15.0</string>
<key>LSUIElement</key><true/>
<key>NSAudioCaptureUsageDescription</key><string>選択したアプリの再生音を仮想入力に送ります。</string>
<key>AudioRouterDeviceProviderSHA256</key><string>$provider_hash</string>
<key>AudioDeviceOptions</key><dict>
<key>ManagerContentSize</key><dict><key>Width</key><integer>320</integer><key>Height</key><integer>306</integer></dict>
<key>PreferredContentSize</key><dict><key>Width</key><integer>320</integer><key>Height</key><integer>306</integer></dict>
<key>MinimumContentSize</key><dict><key>Width</key><integer>320</integer><key>Height</key><integer>306</integer></dict>
<key>ABIVersion</key><integer>1</integer>
<key>LibrarySHA256</key><string>$ui_hash</string>
<key>Library</key><string>AppCaptureUI.dylib</string>
<key>Identifier</key><string>dev.amas.appcapture.AppCaptureUI</string>
<key>SymbolPrefix</key><string>audio_device_ui</string>
</dict>
<key>AudioDeviceService</key><dict>
<key>Library</key><string>AppCaptureService.dylib</string>
<key>Identifier</key><string>dev.amas.appcapture.AppCaptureService</string>
<key>ABIVersion</key><integer>1</integer>
<key>LibrarySHA256</key><string>$hash</string>
</dict></dict></plist>
PLIST
"${sign[@]}" --entitlements entitlements.plist "$contents/.."
codesign --verify --strict "$contents/.."
