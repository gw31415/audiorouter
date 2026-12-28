# Signed CLAP inline effect

The host uses the [official CLAP 1.2.11 headers](../vendor/clap/include/clap)
from [e065777](https://github.com/free-audio/clap/tree/e0657772aac32bb40ab383d9bc2e342ee77aab6a).
The MIT [license](../vendor/clap/LICENSE) accompanies the headers.
AudioRouter 0.10 requires Koe 0.6 or later for Inline. There is no external
source plug-in or system-wide search. AppCapture publishes Core Audio inputs.
[DeviceService](DeviceService.md) and [DeviceOptions](include/DeviceOptions.h)
continue to provide independent management and embedded panels.

## Identity

Only the authorized AudioRouter CLI or resident process can load the DSP.
Verify the Developer ID, team, app identifier, root-owned driver, live UID and
driver association in the [deployment profile](DEPLOYMENT.md). Read the
following strings from the signed app Info.plist dictionary `CLAPProvider`.

| Key | Required value |
| --- | --- |
| DeviceUID | `Koe_UID` |
| DriverBundleID | `dev.amas.koe.driver` |
| PluginID | `dev.amas.koe.clap` |
| ParameterSelector | `ac01` |
| LibrarySHA256 | lowercase hex SHA-256 of the signed Mach-O |

The host copies the fixed files from
`/Applications/Koe.app/Contents/PlugIns/Koe.clap` into a private directory
without following symlinks. The executable is `Contents/MacOS/Koe`. Check
the digest, bundle seal, identifier and team before opening this snapshot.
Keep the snapshot and image alive until after destruction. Only the
`clap_entry` symbol in that image can provide the factory. A missing or
invalid component leaves the independent processed HAL return available.
Provider settings, filenames in user configuration and device properties
cannot select native code.

## Signal and lifecycle

The factory has one descriptor and one fixed profile. Require mono Float32
at 48 kHz, main input and output ID 0 paired for in-place operation. The
advertised block interval is 1 through the prepared input period. Pitch
(ID 1) and Formant (ID 2) are continuous, default 0, range −12 through +12.
Read exactly two little-endian Float32 values from ac01, reject malformed,
non-finite or out-of-range values. Both global parameter events arrive at
offset zero in each block, including after reset. No host-side DSP buffer
or additional scheduling period is introduced.

* The controller verifies the stage. The main queue initializes the entry,
  creates and initializes the instance, validates ports and parameters,
  activates it and reads latency. Koe 0.6 reports 88 frames.
* The input callback starts processing and calls process on the premixed
  mono slice. Session discontinuity resets and stops the instance. Activation
  survives a session restart. Parameter publication uses the existing SPSC
  queue. Warmup and exclusive ownership gate monitor selection.
* A failed start, invalid process status or nonfinite output clears the
  block, disables the instance and signals the controller. Only the
  independently processed HAL return can take over. The original microphone
  does not become an alternate playback input.
* After callback ownership returns to the controller, the final stop runs
  under CLAP's symbolic audio-thread role. The main queue deactivates,
  destroys and deinitializes before unload. A live edit returns retired
  graphs through the existing return queue.

Only a continuously processing effect with fixed ports, fixed latency, no
external work or main-thread callback requests is supported. Native code
runs in the host trust boundary. See [tests](tests/clap.c).
