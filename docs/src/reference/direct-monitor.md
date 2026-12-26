# Monitoring on macOS

For live monitoring, connect the microphone to the processing device and
route its input to your headphones. AudioRouter automatically chooses a
compatible monitor path at stream startup, after a configuration reload,
and when devices reconnect. The channel maps, gains, mute and device
limiters in the existing routes apply in each mode.

| TUI label | Local playback |
| --- | --- |
| `Inline` | The source callback renders the monitor in process. It can reach the headphones without waiting for the virtual device to return it. |
| `Direct` | The device delivers a completed block early over its normal input. One period at 48 kHz and 15 frames saves 0.3125 ms. |
| No label | Standard device input. |

The label reflects active monitoring anywhere in the graph. Use `-vv` for
per-device state and playback queue counters. Hardware, conversion, and
scheduling still contribute to total latency.

## Inline routing

A physical input can feed a full-duplex virtual processor via one or more
routes. Only routes back to physical playback devices can use Inline. The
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

Opening the virtual mic in a call does not disable Inline. AudioRouter
checks for other writers and refreshes parameters on the control thread
about every 50 ms. The normal return stays open for fallback. On startup
and recovery, playback uses that return while the local processor warms
up. Disconnects, stale control state and missing providers do not route
unprocessed input to the monitor.

AudioRouter's own loopbacks use an internal pass-through processor with
zero warm-up frames. It applies the incoming mix and limiter locally and
uses the same exclusive-writer checks and fallback as external providers.
No library is loaded for this path.

## AudioMonitor ABI 1

A top-level app in `/Applications` can bundle a standalone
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
| `ParameterSelector` | String | Four printable ASCII characters for a global, unqualified CFPropertyList property advertised in `cust` |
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
