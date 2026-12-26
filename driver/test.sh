#!/bin/sh
set -eu
cd "$(dirname "$0")"
./build.sh
xcrun clang -std=c11 -Wall -Wextra -Werror -Wno-unused-parameter test.c -framework CoreAudio -framework CoreFoundation -o build/test
./build/test
