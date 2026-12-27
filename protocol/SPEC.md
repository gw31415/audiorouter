# AudioNode 1.0

The [C header](include/AudioNode.h) defines layout. This document defines
behavior for the negotiated role and capabilities.

## Profiles and conformance

The core ABI covers the binary layout, lifecycle and synchronous render
contract. The Source role adds revocable leases and epochs. A Source with
capabilities zero needs no catalog, selection journal, JSON or refusal
protocol. The optional selection profile adds all of those requirements.
The optional preview capability adds read-only discovery to selection.
[Official macOS deployment](DEPLOYMENT.md) is separate and defines the
trusted product identities and device routing policy. AppCapture uses Source
internally. Its external control interface is separate from this ABI.
Conformance alone never causes a host to load a library.

## Decision and boundaries

Use an ordinary device API for a hardware clock or shared system endpoint.
An Audio Unit can already process or generate audio. A host that only needs
those operations should use its existing interface. The additional needs here
are a bounded pull into an existing callback, opaque control snapshots, and
an expiring source lease bound to a destination and a selection.
AudioMonitor v1 already handles in-place processing but has no output-only
contract, valid length, clock, or revocation signal. A small native boundary
lets a host share lifecycle and buffer checks across both roles. Existing
engines or Audio Units can sit behind it.

Accept this boundary only if a second effect and a source without a process
catalog can use the same host path, invalidation survives concurrent callbacks,
and a synchronous effect requires no extra queued block. Reject extensions
requiring provider names in the render loop. No graph editing, UI embedding,
discovery paths, authentication protocol, codec, transport, automatic clock
synchronization, arbitrary channel maps, MIDI, sidechains, variable-rate
effects, or sample-accurate parameter events in v1. This ABI conveys no
permission to capture or play audio.

## Binary contract

One image offers one role and may serve multiple externally advertised node
IDs. Host and image share an address space, native byte order, 64-bit LP64,
8-bit bytes, IEEE binary32, natural platform C layout and calling convention.
No packing, C++ exceptions, unwinding or language-owned types cross the ABI.
Pointers never cross process boundaries. Native code is fully trusted.

Call audio_node_get_api with (major << 16) | highest_supported_minor.
Return a static immutable table for the highest mutually supported minor of
that major, or NULL. The host checks size before each field, exact major,
minor no greater than requested, role and mandatory pointers before use.
Version 1.0 requires the whole v1.0 prefix including nullable pointers.
Callers zero-initialize records, set size in bytes and supply at least the
negotiated prefix. Every non-NULL record pointer guarantees at least its
aligned, initialized size word. In Rust read that word through a raw pointer
before forming a reference to the complete record. Use repr(C) and Option
of unsafe extern "C" function pointers for nullable entries. Separate shared
synchronization state from exclusive render state. Never create an exclusive
reference to a context concurrently accessed by renew or epoch. Ignore larger
tails. Future minors may append optional
fields. Changed meanings, required new fields or incompatible layouts need a
new major. Ignore unknown optional capability bits. Reject unsupported
requested features, unknown input flags and invalid role combinations.

All roles require create, destroy and render. Source also requires epoch and
renew. Only Source may advertise AN_CAP_SELECTION, requiring catalog and
acknowledge together. AN_CAP_PREVIEW requires AN_CAP_SELECTION. Unused function pointers are NULL in 1.0. Never
silently drop a requested selection. Unknown errors behave as AN_FAILED.

## Lifetime and format

Serialize control calls per image off the audio thread. Allow simultaneous
render on distinct contexts. One movable context has one exclusive render
caller at a time. epoch may run concurrently with render and itself. renew,
catalog, acknowledge and creation of other contexts may overlap RT calls.
No recursive calls or provider calls back into the host. Control calls must
have bounded waits and never depend on a future render. Host code keeps the
image loaded through the final call. Stop scheduling, invalidate queued work,
wait off RT for in-flight calls, then destroy exactly once per successful
creation. Destroy retires workers and pending callbacks before returning.
No background work may outlive image unload.

All arguments and pointed-to storage are borrowed only during a call. Copy
retained configuration during create. Caller provides disjoint, aligned,
live buffers including writable output pointers. IDs are opaque, nonempty
UTF-8 C strings of at most 4096 bytes excluding NUL, compared byte for byte.
node_id is mandatory. Source requires a concrete sink_id for one destination.
Effect uses NULL sink_id. No wildcards. For Effect and Source without selection
capability the array is NULL
and count, revision and selection_generation are zero.

rate is integer Hz, channels is 1 (mono) or 2 (LR), max_frames is positive.
Reject zero rate, unsupported formats and overflow before allocating.
Check all sample and byte products with widened checked arithmetic. Host sets
out=NULL and latency_frames=0 before create. Failure leaves them cleared and
releases provisional resources. Success transfers one non-NULL context.
latency_frames is a fixed nominal algorithmic delay at this rate, at most
one second, excluding device latency and variable transport jitter. Warmup
silence counts as valid. Recreate for format or fixed delay changes.

## Render and time

One host frame index per stream starts at zero, counts requested frames
including gaps and shortage, and never wraps within a context. Mark first
block, timeline jumps and resumption after discarded work AN_DISCONTINUITY.
Reset history and discard buffered pre-gap audio before using this block.
Keep fresh current-epoch data on first pull. Short reads alone never mark
a discontinuity. With AN_TIME_VALID, time_ns estimates the first frame's input
acquisition
time for Effect or output presentation time for Source. Otherwise set it to
zero. Use CLOCK_MONOTONIC in nanoseconds on the host for time and deadlines,
with no wall-clock epoch. Translate remote clocks internally. A presentation
estimate is never the clock used to test expiry. On sleep or clock reset
retire source leases and create fresh contexts. Split larger callbacks into
bounded blocks, advancing index and valid time by offsets from the original
block using floor(offset * 1e9 / rate) in widened arithmetic. Advance index
per chunk. Apply a callback discontinuity to its first chunk only. Without
enough preallocated staging space skip just this Source for the entire
callback, advance the timeline and mark the next pull discontinuous.

frames is 1..max_frames. samples covers frames * channels interleaved floats.
Finite values may exceed unity. Host supplies finite Effect input and
zero-initialized Source output. Only samples and valid_frames are writable.
Host initializes valid_frames=0. On AN_OK, Source writes a contiguous prefix
of 0..frames complete frames. Host zeroes the remainder and advances the full
timeline. Never replay a short block. Effect replaces all frames in place,
valid_frames=frames. Its epoch is zero. Parameter bytes are an opaque complete
snapshot for this block (1..64). NULL plus zero means reset state and output
a full silent block. Use the single byte 0x01 for a parameterless effect. For
reset pass an
actual NULL pointer even in languages with non-NULL empty slices.
Malformed snapshots reset and fail. Source always takes NULL plus zero.

On error, out-of-range count, partial Effect or nonfinite output, discard the
whole block, zero only this node’s scratch buffer and flag discontinuity. Never
forward
unprocessed input on failure. Invalidate queued Effect alternatives too.
Check for nonfinite results after gain and summation before submission. An
independent verified fallback can replace the failed path. AN_INVALID means malformed arguments, AN_UNSUPPORTED an
unavailable format or feature, AN_STALE an obsolete generation, AN_DENIED
a policy refusal, AN_BUSY a conflicting owner, AN_OFFLINE an unavailable
provider and AN_FAILED any other failure. AN_TOO_SMALL is for catalog only.
Underflow alone is AN_OK. On render failure retire the context off RT.

render and epoch must finish within the callback budget. No heap operations,
locks, waits, unbounded retry, logging, file or network access, HAL queries,
synchronous IPC or lazy setup. Preallocate and touch scratch memory, use
lock-free atomics with release/acquire publication and bounded ring reads.
SPSC writers acquire a free slot before writing and readers release it only
after use. Concurrent overwrite needs atomic payload access too. Neither
volatile nor retrying after a sequence check cures a data race.

## Source leases and epochs

The lease controls the lifetime of a producer session. The host negotiates
it automatically as part of activating a route. OS recording access and
the provider's operating mode are independent of the graph.

Create reserves a destination without starting capture. epoch returns zero
until the first renew succeeds. After graph publication the controller
requests an absolute future deadline at most one second from now. Renew
before expiry using strictly increasing deadlines. Expired requests fail.
Both endpoints use a one-way state machine (unarmed → armed → terminal,
or unarmed → terminal). First arm requires a matching successful reply
before its requested deadline. Subsequent renewals must be accepted by the
provider and confirmed at the host strictly before the previous deadline.
At or after that boundary a future deadline cannot rescue the old lease.
Expire independently of timer delivery. Check time on entry and commit.
Use one outstanding request per session and bind replies to session and
request. The host publishes an extension only upon timely matching success,
atomically conditional on the same still-live gate. Expiry wins ties.
Missing confirmation, late reply or error closes the session terminally,
with AN_STALE for attempts to revive it. If the peer never learns that
confirmation failed, its own last accepted deadline still bounds activity.

renew(ctx,0) terminally revokes even an unarmed context and is idempotent.
On shutdown close the host gate first, then revoke even if render has stalled.
Revocation overlaps RT calls safely. Defer unmapping and freeing until all
calls and writers quiesce. On failed renewal close the gate and retire. The
provider independently stops
production and releases resources on expiry, disconnect, permission loss or
revocation. No late message can rearm a retired context. Bind all messages
to a fresh session. Enforce deadlines on both sides of any transport.
Never auto-launch, request permission or take ownership from another mode
during discovery, create, renewal or retry.

A live epoch is a nonzero generation, never reused within that context.
Capture it before producing samples. Label completed data with the original
generation even if a write finishes after invalidation. Never recycle storage
while an old writer can access it. On invalidation publish zero immediately,
drop old blocks, reset interpolation and other history. Resume after a
recoverable producer interruption only with a new epoch and valid lease.
Changes to recording access or source identity require fresh creation.

Skip pulls at epoch zero. Mark first pull of each active epoch discontinuous.
For split callbacks stage the entire contribution separately under one epoch.
A mismatch discards every chunk including previously rendered chunks.
Host reads epoch before pull, passes it in ANBlock, and rechecks immediately
before committing the contribution. Zero, mismatch, expired lease or a closed
host gate discards that contribution. Provider checks before and after filling
samples and returns AN_OK with zero valid frames on a transient epoch
race. Terminal revocation returns AN_STALE. Tag any downstream queue by context
and epoch,
or pull directly at final mix. Already submitted hardware buffers cannot be
recalled. Stop guarantees start at the observed invalidation boundary. Specify
transport disconnect detection latency separately. Producer drift correction,
bounded FIFO, stale frame eviction and rate conversion belong to the source.
Never play late data for time already advanced by a short read.

## Optional selection control

The following requirements apply only to AN_CAP_SELECTION. The normal
catalog and every acknowledgment require an actual destination identity.
The separate preview call below is the only exception.

### Catalog and refusal journal

One outstanding selection per authenticated host, node_id and sink_id.
catalog is a non-RT, side-effect-free snapshot for this scope. The provider
returns a nonzero opaque revision and exact byte length up to 1 MiB.
NULL with zero capacity queries size and returns AN_OK with length and
revision. A non-NULL buffer with zero capacity follows the fill rules.
Insufficient capacity returns
AN_TOO_SMALL with required length and revision, writing no bytes. A successful
fill returns one coherent current snapshot. Retry a changed revision or size
at most three times per refresh. Other failures clear length and revision.
Unavailable or malformed snapshots mean unknown state. Never interpret them
as evidence of eligibility or an empty blocked list. On refresh failure including retry
exhaustion terminally close the host gate, stop renewal, revoke and retire.
A host gate belongs to one context and closes irreversibly. Reconciliation
requires fresh creation and discarding all old queues and history, even if
the catalog returns identical IDs. Never reuse a live or queued gate token.

Example JSON (all shown fields required):

    {"items":[{"id":"a","name":"One"}],
     "blocked":[{"id":"b","generation":"17"}]}

Use UTF-8, unique object keys, no embedded NUL, unique item IDs and unique
blocked (id,generation) pairs. Names are display text only. Unknown fields
may be ignored. generation is the canonical decimal string of a nonzero
uint64. Each new selection attempt has a fresh host selection_generation.
Host durably journals the intended IDs and generation before create. Pass
the whole intent, including temporarily absent IDs, as a distinct unordered set
of 1..1024 IDs and the snapshot revision to create. Empty create is invalid
with AN_CAP_SELECTION. Before accepting a selection reserve room for all
possible escaped refusal records plus the rest of the snapshot under the
1 MiB ceiling. Reject oversized requests with AN_INVALID. If later growth
exhausts capacity, fail closed with AN_FAILED, revoke and preserve refusals.
After capacity recovery reconcile records and require a fresh selection.
Never truncate or acknowledge an incomplete list. Validate revision,
identity, sink and eligibility atomically. items lists available options.
Accept an absent ID as dormant only after verifying its identity and
confirming it belongs to the current selection. Never silently discard
an intended ID. Monitor policy for the entire set including dormant IDs.
Register observation before checking current prohibitions. If an intended
ID is prohibited at initial check, during creation, before first arm or
later, persist a blocked record against this attempted generation, invalidate
the revision and refuse or revoke even if creation never succeeded. This
check precedes a stale-revision return for an authenticated valid intent.
If continuous observation or refusal history is uncertain, require fresh
explicit selection before retry. A changed snapshot before
commit returns AN_STALE. Renew rechecks authority. Unrelated inventory
changes after commit need no interruption. Loss of eligibility revokes the context
immediately, independent of polling. Mere inactivity preserves the selection.
Recheck before admitting a newly active ID and switch epochs on active-set
changes. An entirely dormant set produces no audio.

Revisions must change on snapshot or authority change and never repeat in
scope, even across restart. Retain refusal records through destroy, transient
reader disappearance and later catalog calls. Refuse new creation while
records remain. Host reconciles the affected generation with live state,
removes rejected IDs durably from automatic retry, and only then calls
acknowledge for the exact snapshot revision, including when none remain.
Atomically clear those records and advance revision or return AN_STALE
without clearing any. Do not overwrite newer user edits from stale events.
After lost session history require fresh explicit selection. Never
restore rejected IDs merely because a reader leaves. Changing selection
closes the old gate, revokes and destroys the context, then uses a fresh
snapshot and generation. Empty selection means stop.

### Read-only preview (AN_CAP_PREVIEW)

Call catalog with sink_id=NULL only if negotiated. This is a display
snapshot before any sink is available. Use the same size, retry and UTF-8
rules. Include a nonempty provider-defined status string, an items array
limited to information authorized for display and an empty blocked array.
Do not reveal another scope's refusals. The preview revision is a nonzero
coherency token in a separate namespace. Discard it after reading. Providers
must never accept it for creation or acknowledgment. No launch, mode
change, capture, permission prompt, lease or acknowledgment may
result from preview. A preview error is not evidence of an empty live
catalog. Live validation continues to use the actual sink, deadline,
epoch and scoped refusal records independently of UI polling.

Example when no choices are currently available:

    {"status":"ready","items":[],"blocked":[]}

## Independent examples

* A remote audio Source can omit selection, use a preconfigured stream ID,
  decode on a worker, adjust drift to sink time and report short reads on
  jitter. The local lease still expires. A stereo gain Effect can use
  one Float32 snapshot, zero latency and the same in-place callback. The
  controller supplies bytes from an external schema in both Effect examples.

## Conformance plan

The compiled fixture in tests/fixture.c exercises a stereo gain Effect,
a plain stereo Source with NULL selection and no control extensions,
and a selectable Source. All three use the same host render path.

1. Compile C11 and C++17 consumers. Compare sizeof, alignment, offsets and
   calls with a separate host binding. LP64 sizes in bytes for ANConfig,
   ANBlock and ANApi are 64, 56 and 72. Exercise truncated tables, future
   tails, incorrect versions, missing capabilities and failed creation.
2. Compare legacy and new Effect PCM after identical resets. Test finite
   limits, NaN, infinity, unaligned parameters, missing values, partial
   counts, 1/15/256/257 frames, callback splitting, clock gaps, initial
   delay and verified fallback with DM02 enabled and disabled.
3. Use simulated clocks and concurrent producer barriers for delayed commit,
   stale selection, refusal before poll, all IDs blocked, stale acknowledge,
   initial reader, dormant reader, refusal before arm, catalog loss and
   identical recovery, future renewal after expiry, delayed acknowledgment,
   restart, disconnect, suspend, stalled callbacks, late renewal, conflicting
   owners and teardown during control work. Assert no obsolete samples or
   active resources remain. Test independent drift of ±100 ppm over minutes.
4. Instrument allocations, waits and worst callback time under pressure.
   Check memory and race sanitizers in separate runs. Validate signing,
   permission denial, actual quit, crash and end-to-end latency on devices.
   Header compilation alone establishes none of these runtime guarantees.

### macOS host monitor planning

Prepare one non-realtime plan per graph using the resolved HAL device ID,
UID, actual plug-in owner, input/output formats, and per-UID route controls.
The host treats signed native code, control, and driver timing as separate
capabilities. A fixed distribution role constrains the signed app, driver,
node ID, kind, format, and allowed control codec. Optional integer
`SampleRate` and `Channels` in AudioNodeProvider must match the prepared
format. Existing fixed roles supply missing format constraints. Only the
AC01 adapter accepts two parameter fields and serializes exactly eight
bytes. Unknown transports are rejected. A permitted parameterless Effect
omits ParameterSelector and receives a null pointer with length zero.
Revocation and discontinuity are independent of parameter length.

Inline replaces a return only after warmup and exclusive writer checks.
Physical readers of the same virtual input do not cancel Inline. Keep the
processed HAL input ready. A lease failure closes its affected branches.
Never add both paths or expose the unprocessed source on fallback.

DM02 can operate without a node. It adjusts HAL device timing once, never
an Inline delay. Require a signed owner, matching custom property, idle
DM02 reply and both host directions observed without other active clients.
Unknown process or aggregate topology postpones a new request. Recheck
ownership on reconnect and before withdrawal. Poll for progress and client
changes. Legacy drivers can apply a PID's request to every reader, so a
late joiner may inherit adjusted timestamps. Do not repeatedly switch an
existing request as clients join or Inline falls back. Uninterrupted audio
during these transitions is not guaranteed.
