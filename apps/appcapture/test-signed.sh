#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
: "${CODE_SIGN_IDENTITY:?requires Developer ID Application}"
dir=$(mktemp -d /tmp/ac-test.XXXXXXXX)
trap 'if [[ -n ${pid:-} ]]; then kill "$pid" 2>/dev/null || true; fi; rm -rf "$dir"' EXIT
xcrun clang -I../../protocol/include -fobjc-arc -Wall -Werror -O2 -framework AppKit -framework ServiceManagement -framework CoreAudio -framework Security TestIPC.m -o "$dir/bad"
for role in host standalone; do
  cp "$dir/bad" "$dir/$role"
  codesign --force --timestamp=none --options runtime --sign "$CODE_SIGN_IDENTITY" --identifier "dev.amas.appcapture.test.$role" "$dir/$role"
done
export XDG_CONFIG_HOME="$dir/config"
"$dir/host" inspect "$dir/s" unused
for owner in host standalone; do
    if [[ $owner == host ]]; then client=standalone; else client=host; fi
    "$dir/$owner" server "$dir/s" "$dir/$owner.ready" &
    pid=$!
    for i in {1..200}; do [[ ! -f "$dir/$owner.ready" ]] || break; sleep .03; done
    "$dir/bad" bad "$dir/s" unused
    "$dir/$client" client "$dir/s" "$dir/$owner.ready.released"
    wait "$pid"
    pid=
done
echo "Signed bidirectional service, peer rejection, ownership, cancellation and restart passed"
for scenario in handoff fallback; do
    "$dir/standalone" "$scenario" "$dir/s" "$dir/$scenario.ready" &
    pid=$!
    for i in {1..200}; do [[ ! -f "$dir/$scenario.ready" ]] || break; sleep .03; done
    "$dir/host" "$scenario" "$dir/s" "$dir/$scenario.ready"
    wait "$pid"
    pid=
done
echo "Idle handoff, transient control loss, same-generation renewal and failed takeover recovery passed"
