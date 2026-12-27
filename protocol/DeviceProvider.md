# Device Provider 1

Device management is independent of AudioNode, the realtime callback and audio
routing. Listing, creating and configuring a device must never implicitly change
system defaults or connect routes. Discovery, search and dry runs do not
prepare a service or initiate audio. Opening a device's settings or applying
a preset prepares the relevant service. Saved selections then flow
automatically to existing unmuted routes and direct readers, subject to OS
access. Editing a selection affects these readers immediately.
Only the user can choose to pin the UID returned by creation.

## Registration on macOS

An installed app under /Applications provides a UTF-8 JSON object at
`Contents/Resources/AudioRouterDeviceProvider.json` (64 KiB maximum).
Set `AudioRouterDeviceProviderSHA256` to its lowercase SHA-256 in Info.plist
before signing. The signed app identifier, CFBundleIdentifier and declaration
`id` must agree. The administrator-installed root-owned HAL driver named by
`driver` must carry the same Developer ID Application team signature and
explicitly name this app ID in its signed Info.plist
`AudioRouterDeviceProviderID`. Official bundles have pinned identities,
driver mappings and team P5X9736J6B. Third parties cannot claim their namespace.
Discovery checks signatures and declarations without launching the provider.
A missing or incompatible panel does not remove the audio endpoint.

See [third-party example](tests/device-provider.json),
[fixed-format inputs](https://github.com/gw31415/appcapture/blob/main/AudioRouterDeviceProvider.json)
and [mixes](../apps/virtual-device/AudioRouterDeviceProvider.json).
The example digest is a placeholder for a signed helper.

## Declaration and host requests

* `version` is 1. `name` is the provider label. `kinds` contains 1–32
  kinds, even with no existing devices. Each has a provider-local `id`,
  a localized purpose `title`, channel counts `inputs` and `outputs`,
  and sample `rate` in Hz. A device may override format defaults.
* For `transport: "fixed"`, each kind has a stable `uid` and no management
  operations. A single fixed device is selectable before routing. Other kinds
  use non-overlapping `uidPrefix` values beginning with the provider ID and
  a dot. A UID must survive rename and never be reused after deletion.
  The host checks live HAL ownership and suppresses conflicting claims.
* Each supported operation is a separate nonempty method name on the kind
  (`create`, `update`, `rename`, `remove`, `stop`). Omission removes that
  capability. Only kinds with create may offer creation. Existing devices
  remain selectable independently of creation. The integrated form uses
  `createFields` and `settings` arrays of at most 32 objects. Fields have
  unique `key`, `title`, `type`, optional `required` and `default`.
  Text uses `type: "text"`, trimmed UTF-8, no controls, optional `maxBytes`
  up to 4096. A common name uses key `name`. Other types are `integer`
  with inclusive `min` and `max`, `bool`, and `choice` with string `choices`.
  Unknown keys are rejected. Updates may send only changed fields.
* Optional `panel: "AudioDeviceOptions"` refers to the signed Info.plist
  metadata for [one device](include/DeviceOptions.h). The host provides
  verified `appPath`, `teamID` and `panelInfo`. No creation panel or arbitrary
  loader path is accepted. Hosts must verify the UI binary before loading.
  The optional signed `ManagerContentSize` dictionary opts into an inline
  layout. Its integer `Width` (280–1200 pt) is a minimum and `Height`
  (120–900 pt) is fixed. In the device manager and the dashboard’s individual settings window, the host sends
  `"presentation":"manager"` in the top-level update object and calls
  `frame` as the detail pane resizes. The host supplies the device title,
  outer margins and scrolling. The panel should fill the available width,
  omit duplicate headings and keep edits intact through resizes.
  Without a valid declaration the manager embeds the original panel at
  its preferred size. Provider applications launched independently keep their own layout.
* Daemon `provider.list` returns `discovering` and `providers`. Each provider
  carries the declaration and `devices`. Discovery, repeated reads and opening
  the device picker never run a helper, attach a service or claim ownership.
  `queried:false` means no confirmed device inventory. `pending:true` means
  an operation is in flight. An `error` can coexist with a previous snapshot,
  which stays visible but is unavailable for editing. An empty array means
  confirmed empty only after a successful query. A provider missing from the
  catalog has no verified registration. Periodic scans retain helper results
  only for the same signed declaration, signer and installation path.
* `provider.inspect` takes `{provider}` for services advertising
  `"inspect":"inventory"`. The host reads saved identities or reuses the
  current live list. Display-only rows omit revision and owner epoch.
  No inspection may attach or start management. Read `provider.list` to
  observe completion. The service's `status` belongs to that provider ID.
  A changed declaration invalidates previous display data.
* Explicit `provider.refresh` takes `{provider}`. Only that helper's list or
  that service's automatic preparation may run. Concurrent requests coalesce.
  Read `provider.list` to observe completion. A helper mutation schedules
  one reconciliation, including when its outcome is ambiguous.
* `provider.panel` requires exactly
  `{provider,uid,revision,owner_epoch,declarationHash,display_id}`. Generate
  a fresh string display_id for each read. The response echoes these fields
  with an opaque `panel` object. Check the full binding and current window
  token before display. Discard replies after closing, rebinding or a newer
  read. Never share panel state through the provider list.
* `provider.put` requires exactly
  `{provider,uid,revision,owner_epoch,declarationHash,payload}`. Bind the edit
  to the current view response. Payload is a provider-defined object up to
  64 KiB and cannot supply routing or control metadata. The signed service
  rechecks ownership, revision and the meaning of the edit.
* Rows contain `uid`, `kind`, `name`, integer `revision`, optional local
  `id`, `values`, and provider state. Merge HAL and provider rows by UID.
  A live HAL endpoint whose driver and UID match a signed declaration can
  be selected before a management query. Such `halOnly:true` rows have no
  edit revision. A prefix or display name alone never grants ownership.
* `provider.create` receives `{provider,kind,values,request_id}`. Use one
  unique request ID per user intent. Expect `{uid,...}` even before HAL
  publication. On ambiguous failure reconcile the list before retrying.
  `provider.update` and `provider.rename` take
  `{provider,uid,revision,values}`. `provider.remove` takes
  `{provider,uid,revision}`. For `transport: "service"`, include the
  current provider's `owner_epoch` in all three requests (update, rename
  and remove). A missing or stale epoch invalidates the request.
  `provider.stop` takes `{provider,uid}` and remains available without
  a revision or owner epoch.
  Never replace a missing target with another device.

## Helper transport

Third parties with mutable devices use `transport: "helper"`. Sign the
standalone executable `Contents/Helpers/AudioRouterDeviceProvider` with
identifier `<provider ID>.AudioRouterDeviceProvider`, set `helperSHA256`
to its lowercase SHA-256, then seal the declaration and app. The host
verifies a private snapshot before running it on a separate worker.
One process handles one JSON object on stdin (64 KiB) and returns an object
on stdout (128 KiB), with exit status zero on success. Timeout is two seconds.
Do not depend on inherited environment or the installation directory.

The request is `{version:1,action,op,kind?,args}`. For `action:"list"`,
`op` comes from the declaration's `list`, args is empty, and the response
contains a `revision` and a device array under the key named by `rows`.
Each row may override revision. For mutations, `op` comes from the kind's
method, `action` is the verb and `kind` is the local kind ID. Creation args
contain `values` and `request_id`. The helper must deduplicate this ID.
Edits include `uid`, local `id`, `expected_revision` and applicable `values`.
Stop omits the revision. Validate identity and revision atomically before
editing. Return the created UID on success and an object for other operations.
Run `CODE_SIGN_IDENTITY="Developer ID Application: …" python3 protocol/tests/signed-helper.py`
on macOS to test a disposable signed app, helper and driver bundle. The test
supplies the temporary driver path to the signature verifier and never installs
or opens it. It exercises list, edit, idempotent create, UID rejection, stale
revision, incorrect signer, modified bytes and a timed-out helper.

## Service and built-in adapters

The reserved `builtin` transport uses the local mix registry. The reserved
`service` transport requires a pinned signed AudioDeviceService role. The
selection profile declares distinct `selection.protect`, `selection.panel` and `selection.put`
methods alongside device operations and the status list. Panels may only
change selection for the bound device. The host resolves the signed methods
and handles protection and demand. Native panel loading requires an allowed
product, signing team and UI binary role. Other providers can expose
declarative settings.

Opening an individual device's settings automatically refreshes its provider.
The GUI resident prepares approved services automatically, even without routes.
Existing owners retain ownership. Service edits bind uid, revision
and owner_epoch. Selections apply immediately to all readers. Clearing the
selection silences the input. Muting one route affects only that route.
See [DeviceService](DeviceService.md) for generation and recovery rules.

The catalog supplies a localized `removeBlocked` reason when the device
is referenced by a current, draft or active route, the local virtual registry
configuration or a system default. The host checks those references again
before dispatching removal, including while paused. Providers must still
enforce live device use and default-device protection at commit time.

## Device settings and control ownership

`provider.ui_status` and `provider.open_ui` take exactly `{provider,uid}`.
They report `{available,discovering,opened}`. An initial scan may still be
in progress. Wait for completion before treating a missing target as absent.
The GUI resident requires a unique UID belonging to an approved signed panel
provider. Only the open operation requests dashboard activation. The dashboard
checks the pair again and verifies the library before loading. A successful
launch reports dispatch, not proof of window visibility or control ownership.
A fixed endpoint is addressable without a processor assignment.

### Independent values for a fixed device

An approved fixed control provider may include
`"standalone":{"load":"load","save":"save"}` and `helperSHA256` in the signed
declaration. This does not give it device creation methods or a native
service. Automatic execution requires a specific distribution role and
matching signed app, driver, helper and device identity. Use the helper
transport's executable name, signing convention and byte limits. The host
passes only absolute HOME and XDG_CONFIG_HOME values from its environment
when present. The provider decides where and how to store its settings.

The worker sends a single JSON object on stdin through EOF. For example,
`{"version":1,"op":"load","args":{"uid":"example.voice.input"}}`.
Save also requires `expected_revision` and the complete `params` object.
Return `{"ok":true,"data":{...}}` with uid, revision, params and origin.
Saved values have origin `config` and a 64-digit hex SHA-256 revision.
For an absent file both revision and origin are `default`. Return an error object with a
message on failure. Reject stale writes, keep damaged files untouched and
use provider defaults only when no saved values exist. Validate parameter
ranges against the signed control schema before applying values. Preset
changes remain temporary until the whole preset is saved. Neither panel
activation nor successful settings I/O confirms the live controller lease.

### Control session RPC

`provider.control_status` takes `{uid}` and returns `uid`, `mode` (pending,
busy, standalone or preset), `owner_epoch`, `owned`, `delegated`, nullable
`processor_id`, `params`, string `revision` and `error`. Only `owned:true`
confirms the host holds the control lease. A busy owner can keep processing
while forwarding its current values through `provider.control_handoff`
with `params` and renewing delegation at intervals shorter than five seconds.
The first handoff supplies current values. Recheck ownership after transition.

All control mutations include uid and owner_epoch. For independent operation,
`provider.control_set` adds a `set` object. `provider.control_save` and
`provider.control_reset` require the current string revision. An assigned
processor uses `processor.set` and `processor.reset` for temporary edits and
`scene.save` to persist the entire preset. Never persist a preset edit into
the provider's independent settings.
