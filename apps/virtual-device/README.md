# AudioRouter virtual mix provider

The daemon implements `dev.amas.audiorouter` through the built-in transport.
It reads the same [manifest](AudioRouterDeviceProvider.json) that ships in
AudioRouter.app. The manifest describes creation defaults. Each published
device reports its actual channel counts and the shared sample rate.

Use `provider.create` with kind `virtual`, a unique `request_id` and
`values.name`. The optional `values.id` is the permanent registry key. If
omitted, the provider derives it from the name and adds a numeric suffix
when a previous rename still reserves that key. Supported options are
`channels` (1–16), `input_only`, `low_latency` and `limiter`. Gain belongs to each route.

For `provider.rename`, `provider.update` or `provider.remove`, pass the UID
and revision returned by `provider.list`. Treat the revision as an opaque
snapshot of the published registry and sample rate. Refresh after a conflict.
The adapter delegates edits to the existing virtual registry transaction.
It preserves checks for unpublished file changes, active routes, system
defaults and busy devices. The common device list owns removal.

[AudioRouterUI.m](AudioRouterUI.m) implements the four DeviceOptions v1
entry points. The host passes a single device snapshot and its revision.
With `presentation: "manager"` the host owns the name and identity. The
panel uses the signed 320 × 202 pt minimum-width layout, expands with its
parent, and excludes the name from drafts, conflict checks and updates.
A rename preserves unsaved options and advances the revision.
Changing fields prepares a local draft. Confirming the edit emits a
`provider.update` request without changing the ID. The host returns the
result through the next snapshot. The library has no audio or file access.

Run from the repository root on macOS.

```sh
cargo test --locked --bin audiorouter daemon::builtin::
apps/virtual-device/test.sh
```

The first test substitutes a no-op HAL publication in a temporary registry.
The second creates an ad hoc signed library and exercises it in hidden
AppKit windows. Pass an existing absolute output directory to save previews.
The release build signs the library before recording both SHA-256 digests
in Info.plist. The outer bundle must be signed without re-signing the library.
