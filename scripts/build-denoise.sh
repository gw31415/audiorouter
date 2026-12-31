#!/bin/sh
set -eu
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-15.0}"
cd "$(dirname "$0")/.."
lib=vendor/libspecbleach
pffft=$lib/thirdparty/pffft
# Only the portable implementation is used on macOS.
# shellcheck disable=SC2046
"${CC:-cc}" -std=gnu11 -O3 -dynamiclib -install_name @rpath/libspecbleach.dylib \
    -I"$lib/include" -I"$lib/src" -I"$pffft/include" -I"$pffft/src" \
    src/denoise.c $(find "$lib/src" -name '*.c' ! -name '*_avx.c' | sort) \
    "$pffft/src/pffft.c" "$pffft/src/pffft_common.c" -o "$1"
