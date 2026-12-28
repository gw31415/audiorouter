# Audio Device Service v1.0

[DeviceService.h](include/DeviceService.h) is the complete native interface.
This optional capability is independent of CLAP, DeviceOptions and the
HAL audio path. A provider can supply a fixed endpoint, a helper or an effect
without implementing a service. A service does not require a capture engine.
The [independent fixture](tests/service.c) accepts JSON without any device,
selection capability, application code or OS permission.

## Registration and trust

The signed [DeviceProvider](DeviceProvider.md) resource names the capability
with `"service":"AudioDeviceService"` and uses `"transport":"service"` for
in-process management. The signed app Info.plist contains the dictionary
`AudioDeviceService`. It has integer `ABIVersion` 1, `Library` (a single dylib
filename in Contents/Frameworks), `Identifier` (the library's code signing
identifier) and `LibrarySHA256` (lowercase SHA-256 hex of the signed file).
The declaration digest is `AudioRouterDeviceProviderSHA256`.

Hosts decide which roles they permit. AudioRouter's distribution policy admits
the selection profile of dev.amas.appcapture, its dev.amas.appcapture.driver
and dev.amas.appcapture.AppCaptureService, all Developer ID signed by the same
team as dev.amas.audiorouter.menu. The dedicated driver must have the matching
AudioRouterDeviceProviderID and reside in the root-owned HAL directory. Live
UIDs are checked against their actual HAL plug-in. Additional native roles
need a distribution policy entry. Other vendors may implement this ABI in
their own hosts. AudioRouter supports their signed helpers and fixed endpoints
without admitting their native code.

Discovery reads signed metadata. It must never invoke the service, revive an
app or register devices. A host loads a private snapshot after verifying its
hash, signing identifier and team, resolves symbols in that image only, and
pins the image for process lifetime. Updates require a restart. Keep close available
on the old handle. Do not fall back to a different image or
a legacy transport on verification failure. Ship system library dependencies
only. An in-process provider shares the crash and memory safety boundary.

## Calls and ownership

1. Resolve only `audio_device_service_get_api(0x00010000)`. Require a non-null
   immutable table covering the v1.0 prefix, the requested version and all three
   non-null functions. Check requested capability bits and ignore unknown bits.
   Serialize one handle per provider on a non-real-time worker. No API call
   belongs on a render callback, graph writer or UI thread.
2. Initialize both structure sizes. Generate a nonzero random 16-byte
   host_instance per host launch. Choose ADS_HOST or ADS_STANDALONE.
   ADS_ATTACH_ONLY connects to an existing authenticated owner or fails.
   ADS_CLAIM_IF_IDLE also permits local ownership after successful provider
   exclusion. An existing owner remains in place with its UI and audio.
   A lock holder whose IPC is unready yields ADS_BUSY. Only a successful local
   claim can restore the device table. Preparation alone does not require a tap.
3. A successful open returns ADS_LOCAL or ADS_PROXY and a nonzero 16-byte
   owner_epoch chosen by the owner for that lifetime. The provider authenticates
   peers and enforces exclusion. Epochs reject stale intent and confer no
   authority. Reconnect requires a fresh snapshot and protection. Read the current selection and demand before resuming.
   Discard stale permission callbacks and superseded edits.
4. Allocate ADS_MAX_JSON bytes before sending. Request and response are UTF-8
   JSON objects, each at most 1 MiB without a trailing NUL. The caller retains
   both disjoint buffers for the duration of call. On output use exactly
   `written` bytes. Every request includes a declared op, object args, opaque
   request_id of 1–128 UTF-8 bytes and owner_epoch as 32 lowercase hex digits.
   For example, a provider advertising `example.list` accepts
   `{"op":"example.list","args":{},"request_id":"list-1","owner_epoch":"abababababababababababababababab"}`.
   Return the result object directly. The integer return code determines
   success. An error may supply a human-readable message in the object.
5. ADS_INVALID, ADS_UNSUPPORTED, ADS_CONFLICT, ADS_DENIED, ADS_BUSY,
   ADS_UNAVAILABLE, ADS_TOO_SMALL and ADS_OUTCOME_UNKNOWN have the values
   in the header. Reject inadequate capacity before applying an edit.
   After a lost reply, report uncertainty, re-read state and never retry a
   mutation automatically. Keep the original creation request_id through
   the control socket, provider adapter and service. A duplicate must not
   create a second device. An opaque request_id does not replace a revision.
6. Stop accepting work before close, invalidate outstanding work, drain asynchronous
   work and call close exactly once per successful open. A proxy releases
   only its own work. Local exit stops all locally hosted acquisition.
   Never unload the image. The host cannot forcibly recover a hung native
   thread safely.

## Base device profile

An approved native provider can omit `selection`. Its signed declaration names
a `list` method, a `rows` key and the methods supported by each kind. For
example, a mono input can return `{"revision":3,"ports":[{"uid":"example.input.port.one","name":"Voice"}]}`
when `rows` is `ports`. Each device needs a revision in the row or at the top
level. The provider chooses channel counts, rate and UID namespace through
[DeviceProvider](DeviceProvider.md). Calls use the signed method for the
selected kind. Create receives `kind` and optional validated `values` and
returns a UID. Rename, update and remove receive `kind`, `uid`, optional
local `id` (null if absent), `expected_revision` and any declared `values`.
Request ID and owner epoch travel in the service envelope.

Each approved ID gets its own serial worker, pinned image, session, status,
retry state and operation completion. Recheck the declaration, method, UID
ownership and epoch before editing. Native service support by itself grants
no selection or protection operations. The current distribution approves
only the selection role listed above. The independent mono-input and
eight-output declarations in the daemon tests exercise base dispatch
without adding production entries.

## Optional read-only inventory (ADS_CAP_INSPECT)

A provider can advertise `"inspect":"inventory"`. Check the signed role, table
size through the optional `inspect` field, capability bit and non-null function.
For older v1 tables the required prefix ends after `close`. Never read the
suffix or fall back to opening a session when inspection is unsupported.
Call `inspect(out, ADS_MAX_JSON, &written)` on the provider worker without
a handle. Apply the same buffer and result conventions as `call`. Return an
object with the declared rows key and only `uid`, `kind` and `name` per row.
Return an empty array for an absent registry and fail for ambiguous or invalid
data. Inspection must not create files, claim ownership, publish endpoints,
enumerate source apps, prompt for access or start I/O. The host offers
these rows for display without granting edit authority.

## Selection profile 2 (ADS_CAP_SELECTION)

The [signed selection declaration](https://github.com/gw31415/appcapture/blob/main/AudioRouterDeviceProvider.json)
names the list operation, per-kind create, rename and remove operations,
and three distinct methods in `selection` named `protect`, `panel` and `put`.
Declare `selectionProfile: 2` independently of the unchanged C ABI version.
A host may map local aliases to
these methods. It accepts no library path, arbitrary operation, feed key or
PCM from a panel or preset. AudioRouter's control socket permits same-user
clients, including scripts.

* Ordinary discovery and list reads use signed metadata and cached state.
  Opening device settings sends `provider.refresh` for that provider. This,
  effective routing, device administration and GUI startup use
  claim-if-idle automatically. An existing owner stays in place. On transient
  loss, reconnect automatically and take a new status snapshot. A live,
  unmuted fixed input route can prepare a missing registration with empty
  demand before the HAL publishes the UID. Inactive routes and previews
  never trigger preparation.
* Missing bundles retry after two seconds. A failed signature check blocks
  use and retries verification after fifteen seconds. A denied service or
  changed pinned image suspends automatic attempts. Restart the host to
  accept a new image. On verification failure, the pinned session may only
  withdraw demand while retaining the last downstream protection.
* List receives empty args. Return state `ready`, integer revision and a
  device array under the declared `rows` key. A row supplies uid, name and
  `display` with string summary, boolean empty and optional string message.
  The host infers kind from the verified UID prefix and adds the owner epoch.
  Its public inventory projects only identity, revision and display fields.
  Service-local IDs, candidate identifiers and selection details stay private.
* Panel receives `{uid,expected_revision}`. Respond with
  `{uid,revision,panel}`. The panel object belongs exclusively to the
  provider and its signed view. Keep this request bounded so protection
  renewals can run. For expensive enumeration, return cached state or an
  in-progress indication and refresh asynchronously. A panel error never
  replaces inventory or counts as a protection acknowledgement.
* Put receives `{uid,expected_revision,payload}`. The provider validates
  the complete private payload for that exact device and revision, rejects
  unknown fields and stale or disallowed choices, and enforces feedback
  restrictions independently of the view. Only the provider may interpret
  the payload. The host never flattens its keys into call args. Rename uses
  `{uid,expected_revision,name}`, remove uses `{uid,expected_revision}` and
  create takes `{name}` and returns a UID. The request ID and owner epoch
  remain in the service envelope. A successful edit affects all readers.
  Closing settings retains the selection and audio.
* Compute reachability through the complete graph before partitioning
  protected input keys by verified provider. Each session receives only
  its own input keys and their reachable downstream UIDs. Apply expiry,
  demand withdrawal, callback drain and acknowledgement independently per
  session. A missing or ambiguous protected input stays silent.
* Protect sends one object with positive generation, downstream (input UID
  to reachable reader UIDs), and demand (distinct input UIDs with enabled
  unmuted host routes). For example, a physical output with no readable
  intermediate endpoint may have
  `{"generation":7,"downstream":{"input-A":[]},"demand":["input-A"]}`.
  The next generation may remove demand while retaining the old downstream
  protection until callback drain. Increment generation when either changes.
  Reject older generations or different content at equal generation.
  ADS_OK confirms both values for this owner epoch. Repeating the same
  generation and content renews demand. While active the host schedules
  renewal after 500 ms on a nominal 40 ms control tick. After three seconds
  without renewal the provider withdraws host demand while retaining
  downstream protection. A later valid renewal can restore demand.
* Protect the union of old and new readers before forwarding. Open input I/O
  after confirmation even if no app is selected or access is pending. Loss
  of confirmation blocks affected inputs while independent routes continue.
  Muting a route, pausing or emergency shutdown withdraws host demand. Other
  direct readers continue to use the input. The provider evaluates saved
  selection, actual I/O, direct readers, feedback and OS access. A physical
  output needs no further reader downstream. Invalidate stale samples on
  removal, disconnect, sleep and loss of demand.

Run `cargo test --bin audiorouter app_capture` for the independent fixture.
The ignored `app_capture::service::tests::signed_stage` test takes AUDIO_SERVICE_TEST_APP
and AUDIO_SERVICE_TEST_DRIVER paths to a Developer ID signed stage. It checks
the signed pair, a mismatched driver and an altered private copy without
opening a service handle or touching installed HAL devices. With an
inventory-capable stage, run the ignored
`app_capture::service::tests::signed_inventory_without_open` test separately
using the same two paths and an isolated configuration. Use a fresh test
process per stage test to avoid loading duplicate Objective-C classes.

## Automatic management

The GUI resident reconciles the verified catalog at startup and during
normal inventory checks. Each approved service gets one worker that
revalidates its signed declaration and uses claim-if-idle. A running
standalone owner continues serving its readers through the proxy. The
resident can restore registered inputs even with an empty configuration
and no routes. Headless, isolated and emergency startup skip ownership.
Discovery, a CLI query or a preview alone never initiates management.

Registration alone grants no demand. AppCapture still requires saved source
selection, a protected route or a direct reader, and OS access before
forwarding. A fixed processor can maintain an independent control lease
using [DeviceProvider](DeviceProvider.md) without a DeviceService session.
