# AudioRouter 0.6 release verification

Use isolated service directories and known test hardware. Record host,
backend, device IDs, channel map, sample rate, buffer size and build revision.

1. Run the [development checks](docs/src/development.md). Test malformed
   policy sources, stale writes, hotplug, revocation and emergency recovery.
2. Exercise login startup and shutdown on macOS, Windows and Linux. Verify
   microphone permissions, Japanese input and GPU rendering in each session.
3. Compare callback cost, dropped frames, starvation and loopback latency
   under identical loads. Repeat with the dashboard hidden, visible and
   changing parameters. Keep hardware results separate from simulations.
4. On macOS, verify signed driver installation, processor lease expiry,
   multiple clients and switching between local and shared monitoring.
   Confirm that closing the linked Koe panel leaves processing active.
5. Check packaged CLI and dashboard binaries together on a clean machine.
   Verify that service registration uses their final install location.
