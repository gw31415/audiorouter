# AudioRouter release verification

Use isolated service directories and known test hardware. Record host,
backend, device IDs, channel map, sample rate, buffer size and build revision.

1. Run the [development checks](docs/src/development.md). Test malformed
   policy sources, stale writes, hotplug, automatic reconnection and emergency recovery.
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
6. Check both macOS apps and HAL drivers on fresh install, upgrade and
   removal. Verify one resident AudioRouter menu process, standalone-first
   and delegated-first AppCapture startup and restoration after owner loss.
7. With a direct reader and a preset mixing Koe and an AppCapture input,
   test selection, clearing, mute, sleep and feedback protection. Verify
   that a silent app input leaves voice audible. Check that discovery and
   dry runs never start acquisition.
8. Check that unpinned unused devices stay out of the diagram and removing
   a card preserves its registration. Move and arrange cards, undo a wiring
   edit and verify local layout survives.
9. Start with an empty graph. Check automatic restoration, deferred handoff
   and standalone Koe controls. Assign Koe without a microphone, adjust it,
   discard and save a whole scene. Verify standalone values independently.
10. Check that input lists omit private choices, stale panel edits fail and
    settings errors appear in dialogs. Exercise shared and unknown clients
    before DM02 negotiation and late joiners during active monitoring.
