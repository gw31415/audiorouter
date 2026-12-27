#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
xcrun clang++ -std=c++17 -x c++ -Wall -Wextra -Werror -pedantic -Iprotocol/include -fsyntax-only - <<'CPP'
#include "AudioNode.h"
#include <cstddef>
static_assert(sizeof(ANConfig) == 64 && alignof(ANConfig) == 8);
static_assert(sizeof(ANBlock) == 56 && offsetof(ANBlock, samples) == 32);
static_assert(sizeof(ANApi) == 72 && offsetof(ANApi, acknowledge) == 64);
CPP
# The AppCapture submodule keeps byte-identical copies of the shared headers.
for header in AudioNode.h DeviceOptions.h DeviceService.h; do
    cmp "protocol/include/$header" "apps/appcapture/include/$header"
done
cargo test --locked --bin audiorouter -- audio_node:: inline_monitor:: inline_loader:: direct_monitor:: daemon::builtin:: \
    daemon::control:: daemon::providers:: app_capture::
cargo test --locked -p audiorouter-dashboard --bin audiorouter-dashboard
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for fixture in host_layout settings_layout preset_layout route_actions; do
    xcrun clang -fobjc-arc -fblocks -framework AppKit -Iprotocol/include \
        "crates/audiorouter-dashboard/tests/$fixture.m" -o "$tmp/$fixture"
    "$tmp/$fixture"
done
CODE_SIGN_IDENTITY=- driver/test.sh
CODE_SIGN_IDENTITY=- apps/appcapture/driver/test.sh
AC_TEST_HAL=1 apps/appcapture/test.sh
apps/virtual-device/test.sh
