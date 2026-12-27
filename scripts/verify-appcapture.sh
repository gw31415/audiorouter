#!/bin/sh
# Inspect the sealed image without opening a connection or starting capture.
set -eu
app=${1:?AppCapture.app path required}
lib="$app/Contents/Frameworks/AppCaptureService.dylib"
plist="$app/Contents/Info.plist"
codesign --verify --deep --strict "$app"
codesign --verify --strict "$lib"
test "$(plutil -extract CFBundleIdentifier raw "$plist")" = dev.amas.appcapture
test "$(plutil -extract AudioDeviceService.ABIVersion raw "$plist")" = 1
test "$(plutil -extract AudioDeviceService.LibrarySHA256 raw "$plist")" = "$(shasum -a 256 "$lib" | cut -d' ' -f1)"
test -n "$(plutil -extract NSAudioCaptureUsageDescription raw "$plist")"
entitlements=$(mktemp)
trap 'rm -f "$entitlements"' EXIT
codesign --display --xml --entitlements - "$app" > "$entitlements"
test "$(/usr/libexec/PlistBuddy -c 'Print :com.apple.security.device.audio-input' "$entitlements")" = true
test "$(nm -gU "$lib" | awk '$2=="T"{print $3}')" = _audio_device_service_get_api
test ! -e "$app/Contents/Frameworks/AppCaptureControl.dylib"
test "$(plutil -extract AudioDeviceService.Library raw "$plist")" = AppCaptureService.dylib
test "$(plutil -extract AudioDeviceService.Identifier raw "$plist")" = dev.amas.appcapture.AppCaptureService
if [ "${2:-}" = --developer-id ]; then
    req='anchor apple generic and certificate leaf[subject.OU] = "P5X9736J6B" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists'
    codesign --verify --strict -R="$req and identifier \"dev.amas.appcapture\"" "$app"
    codesign --verify --strict -R="$req and identifier \"dev.amas.appcapture.AppCaptureService\"" "$lib"
fi
ui="$app/Contents/Frameworks/AppCaptureUI.dylib"
codesign --verify --strict "$ui"
test "$(plutil -extract AudioDeviceOptions.ABIVersion raw "$plist")" = 1
test "$(plutil -extract AudioDeviceOptions.Library raw "$plist")" = AppCaptureUI.dylib
test "$(plutil -extract AudioDeviceOptions.Identifier raw "$plist")" = dev.amas.appcapture.AppCaptureUI
test "$(plutil -extract AudioDeviceOptions.SymbolPrefix raw "$plist")" = audio_device_ui
test "$(plutil -extract AudioDeviceOptions.LibrarySHA256 raw "$plist")" = "$(shasum -a 256 "$ui" | cut -d' ' -f1)"
for fn in create frame update destroy; do
    nm -gU "$ui" | grep -q " T _audio_device_ui_${fn}_v1$"
done
if [ "${2:-}" = --developer-id ]; then
    codesign --verify --strict -R="$req and identifier \"dev.amas.appcapture.AppCaptureUI\"" "$ui"
fi
provider="$app/Contents/Resources/AudioRouterDeviceProvider.json"
test "$(plutil -extract version raw "$provider")" = 1
test "$(plutil -extract id raw "$provider")" = dev.amas.appcapture
test "$(plutil -extract driver raw "$provider")" = dev.amas.appcapture.driver
test "$(plutil -extract panel raw "$provider")" = AudioDeviceOptions
test "$(plutil -extract kinds.0.createFields.0.maxBytes raw "$provider")" = 127
test "$(plutil -extract AudioRouterDeviceProviderSHA256 raw "$plist")" = "$(shasum -a 256 "$provider" | cut -d' ' -f1)"
test "$(plutil -extract transport raw "$provider")" = service
test "$(plutil -extract service raw "$provider")" = AudioDeviceService
test "$(plutil -extract selectionProfile raw "$provider")" = 2
test "$(plutil -extract selection.panel raw "$provider")" = appcapture.panel
test "$(plutil -extract selection.put raw "$provider")" = appcapture.put
test "$(plutil -extract inspect raw "$provider")" = inventory
