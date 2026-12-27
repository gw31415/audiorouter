# AudioRouter runtime contract

One user-session service owns streams, graph changes and processor leases.
In the macOS app bundle the resident process is AudioRouterMenu.app
(`dev.amas.audiorouter.menu`). It also owns the menu bar icon. The CLI,
TUI and dashboard are clients. Standalone command-line installations can
run `audiorouter daemon`. Local control messages carry JSON.

The service routes and mixes audio, evaluates Luau and TOML presets, and
manages devices. Provider discovery, device creation and route activation
are separate operations. A preset references existing devices.

## Policy

The configuration root contains `main.luau`, presets, scenes, optional
role defaults and an optional dashboard definition. `config init` creates
missing starter files. Explicit reload evaluates text sources in a fresh
sandbox, validates the resulting graph and persists accepted sources.
Hotplug reevaluates the accepted model. Live parameter changes are temporary
and scoped to the selected preset or scene. Scene save and startup selection
are separate operations. See [configuration](docs/src/reference/configuration.md).

## Control and audio

- The service resolves endpoints to device IDs. Applying a valid graph
  activates its available routes while the engine is running. Reconnection
  can restore a route automatically. There is no per-route permission state.
  Endpoint identity, channel validation and feedback checks still apply.
- Engine pause, microphone mute and emergency stop are separate service
  state. A previous unclean shutdown latches the emergency gate.
- The processor path requires an active lease. A common plan checks Inline
  rendering and Direct driver timing independently. Shared or uncertain
  device use defers new Direct requests. Late readers can inherit an
  existing timing adjustment. See [monitoring](docs/src/reference/direct-monitor.md).
- The dashboard interprets a validated component tree. A broken custom view
  can fall back without invalidating the selected audio graph.
- `schema --json` enumerates supported commands. Requests use API version 1,
  an operation and JSON arguments. Responses carry a result or a structured
  error. Generation checks guard form writes across selection changes.
  See [CLI](docs/src/reference/cli.md).

## Devices on macOS

The Add Device window excludes routed and pinned cards. It hides empty
categories and shows registered instances of repeatable types in the
searchable device list. Selecting a repeatable type opens its creation
form directly. Device management retains the full inventory.

[DeviceProvider](protocol/DeviceProvider.md) describes signed registration,
device kinds and available operations. [DeviceOptions](protocol/include/DeviceOptions.h)
defines embedded settings. [AudioNode](protocol/SPEC.md) covers real-time
Effects and Sources. [DeviceService](protocol/DeviceService.md) covers
optional management by a standalone or delegated owner. See the
[deployment profile](protocol/DEPLOYMENT.md) for the supported combinations.

The GUI resident reconciles supported providers automatically, including
with no active routes. It preserves busy owners and defers handoff until
safe. An unassigned Koe uses standalone control and persistence. A preset
assignment binds the processor even when its input is missing. Only a full
scene save persists changes to those bindings.

AppCapture owns source enumeration and selection. Profile 2 exposes a
summary in the inventory and opaque, per-device data through
`provider.panel` and `provider.put`. AppCapture provides one 48 kHz stereo input per named device via its own
driver. The owner restores saved selections and evaluates active readers,
feedback and OS access. Applying a preset or opening device settings can
prepare the service and restore sound automatically. Discovery and dry runs
do not prepare it. An empty selection silences that input for all readers.

Before forwarding, confirm downstream protection and unmuted route demand
for the current owner. Protect old and new paths through callback drain.
Loss of protection gates affected inputs while independent routes continue.
A direct reader may still use an input while AudioRouter routing is paused.

## Boundaries

The service controls its own streams. It cannot silence unrelated audio
clients or revoke samples already handed to hardware. Only the supported
macOS drivers can provide AudioRouter virtual endpoints and Koe processing.
Login registration and OS audio permissions are distinct OS operations.
