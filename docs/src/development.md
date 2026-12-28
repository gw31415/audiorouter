# Development

Run commands from the repository root.

```sh
cargo fmt --all -- --check
cargo test --locked --workspace
cargo build --locked --workspace
mdbook build docs
```

The root package provides the CLI, IPC client and service. The core crate
covers graph validation and devices. The root package's `policy` module contains sandboxed
Luau, scene persistence, example presets and the standard dashboard tree.
The dashboard crate renders the native client using GPUI.

For a test session, set `AUDIOROUTER_HOME` to a new absolute directory
before starting the service and keep it set for every client. Use a short
path for Unix sockets. Finish with `audiorouter service stop`.
This isolates service files. Real audio devices and installed OS drivers
are still shared. Use synthetic inventories and avoid applying live graphs
during control-only tests.

On macOS, run `scripts/test-clap.sh` for CLAP lifecycle,
Rust provider and native layout tests. This path
does not install a driver, register a login service or request recording
access. The [macOS staging instructions](https://github.com/gw31415/audiorouter/blob/main/protocol/DEPLOYMENT.md)
cover the separate signed integration test.

The host tests use a local selection provider fixture. Build, test and
package [AppCapture](https://github.com/gw31415/appcapture) separately.
AudioRouter builds and tests require only this repository.

For latency work use the scripts under `scripts/` on a dedicated test host.
Measure callbacks, xruns and loopback latency separately. Record the build,
hardware, sample rate, buffer size and channel map for each result.

### CLAP hardware test

Use a Mac with the built-in microphone, wired headphone output and
the signed Koe driver installed. Stop any other test that changes
device settings first. The test uses synthetic samples, never reads
microphone PCM, and zeros playback before returning to Core Audio.
macOS microphone permission may be required.

```sh
scripts/build-clap-hardware.sh /path/to/Koe.app
# Run the printed temporary executable with period and seconds.
# For example, /path/to/audiorouter 15 3600
```

The temporary build substitutes the staged app directory in a private
copy of the source. It verifies the signed host, installed HAL driver,
app, plug-in bundle and digest, and requires CLAP with 88 frames of latency.
The controller dispatches activation and destruction to the main queue.
The test runs InputState, Tap, Alternate and OutputState with a silent
standby, a mono 160 Hz input and 0 / +1.5 semitone control values. Only
the passive playback buffer receives zeros. It bypasses route discovery
and exclusive-writer negotiation. Run a separate integrated route check.

The first second is labeled warmup. Subsequent lines report actual
periods, errors, silent or fallback blocks and dropped, starved and
trimmed frames. For each direction, hist_us is a list of upper-bound
microseconds and counts, with values over 4095 grouped in the last bin.
Aggregate the histograms before computing percentiles. Maxima are in
nanoseconds. The deadline is the actual block duration at 48 kHz.
These timings measure callback work and exclude the device path.

Use `scripts/clap-timing.py FILE...` to summarize one or more run logs,
keeping the initial second separate from steady operation.
