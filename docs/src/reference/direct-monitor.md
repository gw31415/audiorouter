# Direct monitoring on macOS

AudioRouter can ask a compatible full-duplex device for the most recent
completed postmix block. Configure the usual two routes, one into the device
and one out to the monitor. The TUI displays `Direct` while a provider reports
progress. At 48 kHz, advancing 15 frames saves 0.3125 ms on this leg.
Conversion, hardware and the rest of the route still take time.

The input and output must resolve to the same Core Audio UID, sample rate
and period. The two physical endpoints can differ. Every output fed by this
input sees the same monitor signal. The provider preserves the full mix. While a monitor is running,
other clients of the same input, including call and recording apps, can
also receive the same earlier block.
Disconnects and configuration reloads cause renegotiation. The existing
channel maps, gain, mute, meters and output limiter stay in effect.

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
