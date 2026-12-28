#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
xcrun clang -std=c11 -Wall -Wextra -Werror -Isrc -Ivendor/clap/include \
    -framework CoreFoundation src/clap_host.c protocol/tests/clap.c -o "$tmp/clap"
"$tmp/clap"
cargo test --locked --profile "${AR_TEST_PROFILE:-test}" --bin audiorouter
for fixture in host_layout settings_layout preset_layout route_actions library_layout patch_editor; do
    xcrun clang -fobjc-arc -fblocks -framework AppKit -Iprotocol/include \
        "crates/audiorouter-dashboard/tests/$fixture.m" -o "$tmp/$fixture"
    if [ "$fixture" = patch_editor ]; then "$tmp/$fixture" "$tmp"; else "$tmp/$fixture"; fi
done
test -s "$tmp/patch.json"
AR_PATCH_FIXTURE="$tmp/patch.json" cargo test --locked --profile "${AR_TEST_PROFILE:-test}" -p audiorouter-dashboard --bin audiorouter-dashboard
