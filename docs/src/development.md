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

### Passive route diagnostics at 48 kHz

Build the service with `--features route-profile` and sign the app in the
usual way. This feature is off by default. It adds `data.route_profile`
to `audiorouter metrics --json` when the running service includes it.
Collect snapshots at intervals of a few seconds. Audio callbacks write
preallocated counters, histograms and timestamps. No PCM is exported.
All profile counters reset when the corresponding route is replaced.

Match by source, destination, Inline flag and route occurrence. Separate
startup, changes, standby, long callback gaps and normal operation.
Compare deltas only for continuous streams. Service totals update on a
slower tick, so their sampling windows can differ slightly.

- `starved`, `quiet`, `excess` and `drop_active` count frames on the
  selected path. `drop_idle` counts failed writes to standby. `recovered`
  reports frames published while the consumer was preparing for silence.
  Missing frames still count even when another route supplies audio.
- `standby_skipped` and `takeover_skipped` count intentional timeline
  selection. `discarded` counts expired audio, including `expired_idle`
  on standby. Selected expired frames contribute to service trims.
- `period`, `queue` and `idle` use frame bins capped at 512, 120 and
  120. `gap_10us` saturates at 2 ms and `cost_us` at 400 µs. `late`
  compares elapsed callback work with the block duration at 48 kHz.
  Control-stage histograms use millisecond bins capped at one second.
- `latency_10us` estimates capture-to-playback time from the two device
  timestamps at the first consumed frame. Add the processor's intrinsic
  latency for Inline. `active_10us` includes any nonzero source channel
  before mapping and gain. Both saturate at 20 ms. Exclude mixed-period,
  saturated, unstamped and interrupted windows from latency comparisons.
  Use an isolated physical loopback to check acoustic delay.
- `short_after_quiet_10ms` groups shortages by time since the last quiet
  splice. The last bin includes all intervals of at least one second.
  Proximity alone cannot establish causation.

Replay synthetic jitter, drift, silence and sink stalls without opening
a device. Run both commands and compare PCM checksums and frame counts.
The wall-clock percentiles include the synthetic input and output work.

```sh
cargo test --release --locked --bin audiorouter period_replay -- --ignored --nocapture
cargo test --release --locked --bin audiorouter --features route-profile period_replay -- --ignored --nocapture
```
