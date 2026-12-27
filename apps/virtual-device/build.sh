#!/bin/sh
# Called once per fresh bundle. Only the outer app is signed by stage-cask.
set -eu
contents=$(cd "$1/Contents" && pwd)
cd "$(dirname "$0")"
mkdir "$contents/Frameworks"
lib="$contents/Frameworks/AudioRouterUI.dylib"
manifest="$contents/Resources/AudioRouterDeviceProvider.json"
plist="$contents/Info.plist"
cp AudioRouterDeviceProvider.json "$manifest"
xcrun clang -std=gnu11 -O2 -Wall -Werror -fobjc-arc -fvisibility=hidden \
    -mmacosx-version-min=15.0 -I../../protocol/include -framework AppKit \
    -dynamiclib AudioRouterUI.m -install_name @rpath/AudioRouterUI.dylib -o "$lib"
identity=${CODE_SIGN_IDENTITY:--}
timestamp=--timestamp=none
if [ "$identity" != - ] && [ "${AUDIOROUTER_NO_TIMESTAMP:-0}" != 1 ]; then
    timestamp=--timestamp
fi
identifier=dev.amas.audiorouter.AudioRouterUI
codesign --force --options runtime "$timestamp" --sign "$identity" --identifier "$identifier" "$lib"
codesign --verify --strict "$lib"
digest() { shasum -a 256 "$1" | cut -d' ' -f1; }
plutil -insert AudioRouterDeviceProviderSHA256 -string "$(digest "$manifest")" "$plist"
plutil -insert AudioDeviceOptions -json "{
    \"ABIVersion\":1,
    \"ManagerContentSize\":{\"Width\":320,\"Height\":202},
    \"PreferredContentSize\":{\"Width\":320,\"Height\":202},
    \"MinimumContentSize\":{\"Width\":320,\"Height\":202},
    \"Library\":\"AudioRouterUI.dylib\",
    \"LibrarySHA256\":\"$(digest "$lib")\",
    \"Identifier\":\"$identifier\",
    \"SymbolPrefix\":\"audio_device_ui\"
}" "$plist"
