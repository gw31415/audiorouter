# Monitoring on macOS

For live monitoring, connect the microphone to the processing device and
route its input to your headphones. AudioRouter automatically chooses a
compatible monitor path at stream startup, after a configuration reload,
and when devices reconnect. The channel maps, gains, mute and device
limiters in the existing routes apply in each mode.

| Status label | Local playback |
| --- | --- |
| `Inline` | The source callback renders the monitor in process. It can reach the headphones without waiting for the virtual device to return it. |
| `Direct` | The device delivers a completed block early over its normal input. A 15-frame period at 48 kHz is 0.3125 ms. |
| No label | Standard device input. |

The label reflects active monitoring anywhere in the graph. Use `audiorouter status --json` and
`audiorouter metrics --json` to check service state and counters. Hardware, conversion, and
scheduling still contribute to total latency.

## Capabilities and shared devices

AudioRouter builds one plan for Inline and Direct from the resolved device
UID, HAL plug-in, stream formats and route controls. An eligible device can
support either capability independently. Inline rendering and Direct timing
do not produce additive latency savings.

AudioRouter defers a new Direct (DM02) request if another client uses the
device or it cannot establish exclusive use, including uncertain aggregate
device membership. Both directions must be active in AudioRouter. Older
drivers may change timing for all readers. If a reader joins later, it can
inherit the adjusted timing. AudioRouter avoids repeatedly switching an
active request as clients join. Audio can still be interrupted during
transitions. Check the result with your actual call or recording clients.

## Output limiter

Enable **出力リミッター** on a destination to control peaks from all cables
feeding it. AudioRouter mixes the channels first and measures the output
after limiting. The limiter applies the same gain to every channel in
each frame to preserve stereo balance. For example, a stereo peak of
(2.0, −0.5) at unity gain can be scaled to (1.0, −0.25).

After the initial block, when more attenuation is needed, the limiter
uses up to about 1 ms of audio already available in the current block
to ramp down the gain before the first frame that would exceed full
scale. If that frame starts the block, the gain drops immediately.

The limiter holds the reduced gain for 25 ms after the block, then
returns toward unity with an 80 ms exponential time constant. Further
peaks can extend the reduction. The ceiling is a sample peak of 1.0.
Reconstruction between samples can still produce higher peaks.

The limiter works in place on the block already available to the audio
callback. It adds no queued frames or lookahead delay. Block boundaries
can affect the gain envelope. Inline applies the same algorithm to the
virtual device's local mix before processing, and the listening output
has its own independent limiter setting.

## Inline routing

A physical input can feed a full-duplex virtual processor via one or more
routes. Physical playback devices can use Inline. Koe can also share its
processed audio with a verified AudioRouter virtual output when no active
route reads from that output. The
virtual input and output must have the same device UID, sample rate and
Float32 channel layout. A signed provider must accept that format. A
second source device, an ambiguous alias, a virtual source or another
process playing into the virtual device requires the full HAL mix.

The original input still goes to the virtual device for calls. AudioRouter
mixes an independent copy for the local processor and fans the result out
to monitor routes. Each branch applies the effect once. This costs one
extra DSP instance. The timelines are independent, so a dropout or a live
parameter change can cause a temporary difference. Meters on the virtual
device continue to reflect its HAL signal.

A reader alone does not disqualify Inline. AudioRouter
checks for other writers and refreshes parameters on the control thread
about every 50 ms. The normal return stays open for fallback. On startup
and recovery, playback uses that return while the local processor warms
up. Disconnects, stale control state and missing providers do not route
unprocessed input to the monitor.

AudioRouter's own loopbacks use an internal pass-through processor with
zero warm-up frames. It applies the incoming mix and limiter locally and
uses the same exclusive-writer checks and fallback as external providers.
No library is loaded for this path.

## AudioNode 1.0

AudioRouter uses an in-place Effect for compatible Koe builds. Creation
negotiates a fixed processing delay. Invalid blocks, short Effect writes
and nonfinite samples disable that context and return playback to HAL.
AppCapture hosts a clocked Source internally. AudioRouter reads its
published stereo inputs through Core Audio. DM02 remains an independent
driver capability.

The [C ABI and contract](https://github.com/gw31415/audiorouter/tree/main/protocol)
describe both roles. The [deployment profile](https://github.com/gw31415/audiorouter/blob/main/protocol/DEPLOYMENT.md)
specifies the accepted paths, identities and signed manifests. The distributed host allows Koe’s 48 kHz mono Effect with the AC01
control codec (two little-endian Float32 values). Unknown control codecs
are rejected. A signed helper, HAL timing support or a valid declaration
alone cannot authorize an in-process Effect or embedded UI. Additional
native roles require explicit distribution support.

## AudioMonitor ABI 1 (legacy)

This compatibility path is restricted to the approved Koe role. It is
available only when both the newer AudioNode declaration and image are
absent. An invalid new image blocks fallback. The app in `/Applications` bundles
`Contents/Frameworks/AudioMonitor.dylib`. The app, library and installed
HAL driver must be Developer ID signed by the same team. AudioRouter
looks up the live driver through the HAL plugin device list and requires
a matching root-owned driver in `/Library/Audio/Plug-Ins/HAL`. It verifies
the signed manifest and SHA-256 digest of a private library copy before
loading. No configuration key or device-provided file path selects code.

The app's Info.plist contains an `AudioMonitorProvider` dictionary.

| Key | Type | Value |
| --- | --- | --- |
| `ABIVersion` | Integer | 1 |
| `DeviceUID` | String | Core Audio UID |
| `DriverBundleID` | String | HAL plugin bundle ID |
| `ParameterSelector` | String | `ac01`, a global, unqualified CFPropertyList property advertised in `cust` |
| `LibrarySHA256` | String | Lowercase SHA-256 hex digest of the signed dylib |

Export the following C symbols.

```c
#include <stdint.h>
uint32_t audio_monitor_abi(void);
void *audio_monitor_create(uint32_t rate, uint32_t channels, uint32_t max_frames);
uint32_t audio_monitor_latency_frames(void *ctx);
void audio_monitor_process(void *ctx, float *interleaved, uint32_t frames,
                           const uint8_t *parameters, uint32_t length);
void audio_monitor_destroy(void *ctx);
```

Return ABI 1 and create one exclusive, movable context per stream. Return
NULL for unsupported formats. Report the processing delay in frames, up to
one second. Process interleaved Float32 in place without blocking, logging,
allocating per block or retaining callback pointers. The parameter property
returns CFData of 1–64 bytes. An empty packet resets state and silences
the buffer. A malformed packet must also produce silence. Destroy the
context after processing stops. Treat provider code as trusted native code
with access to the host process and its authorized audio.

## DM02 provider contract

This is an optional project protocol. A driver advertises the global, main
element device property `dmon` in `cust` with type `plst` and no qualifier.
The value is a retained CFData on read. All messages have exactly 16 bytes.

| Offset | Representation | Meaning |
| --- | --- | --- |
| 0 | 4 ASCII bytes | `DM02` |
| 4 | UInt32 LE | 1 if the caller requested monitoring, 0 otherwise |
| 8 | UInt32 LE | Frames advanced on the latest block, 0 for ordinary input |
| 12 | UInt32 LE | Successfully advanced block count modulo 2³² |

Before negotiation an unregistered reader gets zeros after the magic.
After starting I/O the consumer writes a request with field 4 set to 1
and the last two fields zero. Writing zeros after the magic withdraws
the request. The provider binds requests to the caller using HAL client
identity, clears them on removal, and may pause and resume transparently.
The counter can be device-wide and cumulative. Sample successive reads to
detect progress. A successful write alone does not establish active monitoring.

Audio travels exclusively through the authorized HAL input. The provider
may replace a normal block with the next contiguous, complete postmix block
when available. The input timestamp stays on the HAL timeline. Do not infer
recording latency from the advanced stream without accounting for the shift.
A shared-input provider selects one timeline for all readers before fan-out.
A second reader joining a call must not switch the monitor back and forth
between adjacent blocks. Restore normal timing after the last requesting
client stops. The property never carries PCM.
