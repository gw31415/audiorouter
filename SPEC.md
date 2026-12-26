# AudioRouter 0.6.0 runtime contract

A single user-session process runs `audiorouter daemon`. The CLI, TUI,
native dashboard and linked Koe panel are clients. The service owns the
device streams, applies validated changes and manages processor leases.
Control messages carry JSON. PCM stays in audio callbacks and device buffers.

## Policy

The configuration root contains `main.luau`, presets, scenes, optional
role defaults and an optional dashboard definition. `config init` creates
missing starter files. Explicit reload evaluates text sources in a fresh
sandbox, validates the resulting graph and persists accepted sources.
Hotplug reevaluates the accepted model. Live parameter changes are temporary
and scoped to the selected preset or scene. Scene save and startup selection
are separate operations. See [configuration](docs/src/reference/configuration.md).

## Control and audio

- The service resolves endpoints to device IDs. The user grants a directed
  endpoint pair. A graph can be valid while routes are awaiting approval.
- Engine pause, microphone mute and emergency stop are separate service
  state. A previous unclean shutdown latches the emergency gate.
- The processor path requires an active lease. Shared monitoring uses the
  driver's transformed stream. Inline monitoring computes a separate local
  return. See [monitoring](docs/src/reference/direct-monitor.md).
- The dashboard interprets a validated component tree. A broken custom view
  can fall back without invalidating the selected audio graph.
- `schema --json` enumerates supported commands. Requests use API version 1,
  an operation and JSON arguments. Responses carry a result or a structured
  error. Generation checks guard form writes across selection changes.
  See [CLI](docs/src/reference/cli.md).

## Boundaries

The service controls its own streams. It cannot silence unrelated audio
clients or revoke samples already handed to hardware. Only the supported
macOS drivers can provide AudioRouter virtual endpoints and Koe processing.
Login registration and recording authorization are distinct OS operations.
