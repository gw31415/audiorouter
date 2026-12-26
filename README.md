<p align="center">
  <img src="assets/audiorouter.svg" alt="audiorouter" height="46">
</p>

[![crates.io](https://img.shields.io/crates/v/audiorouter.svg)](https://crates.io/crates/audiorouter)
[![Documentation](https://img.shields.io/badge/docs-audiorouter.amas.dev-blue.svg)](https://audiorouter.amas.dev)
[![Orynth](https://img.shields.io/badge/Orynth-audiorouter-7c3aed.svg)](https://www.orynth.dev/projects/audiorouter)
[![Trade ARTR](https://img.shields.io/badge/Trade-ARTR-14b8a6.svg)](https://www.orynth.dev/projects/audiorouter)

![demo](assets/demo.gif)

`audiorouter` is a cross-platform audio router for mapping, mixing, and monitoring audio channels in real time. It reads a TOML configuration file, opens named audio devices, routes selected input channels to selected output channels, and can be controlled either from a terminal UI or a local web dashboard.

## Features

- Real-time channel remapping and mixing
  - many-to-one, one-to-many, stereo pair routing, mono-to-stereo duplication
- Per-route gain in dB and per-route mute
- Optional per-output peak limiter
- Terminal UI with live meters and a route graph
- Local web dashboard for config editing, validation, device listing, and live events
- Live route updates that preserve unchanged streams and queued audio
- Optional macOS virtual loopback devices managed from TOML or the dashboard
- Audio device polling for connection/default/channel-count changes
- Shell completion generation for Bash, Fish, Zsh, and other `clap_complete` shells
- XDG config path with platform-native fallback

## Installation

On Apple Silicon with macOS 15 or later, install the CLI, virtual audio
driver and Bash, Zsh and Fish completions together with Homebrew.

```sh
brew install --cask gw31415/tap/audiorouter
```

Installation and removal restart Core Audio and briefly interrupt audio.
Run `audiorouter dashboard` to add a virtual device. To upgrade, run
`brew upgrade --cask gw31415/tap/audiorouter`.

For a CLI-only installation, use Cargo.

```sh
cargo binstall audiorouter
```

Or build from source:

```sh
git clone https://github.com/gw31415/audiorouter.git
cd audiorouter
cargo install --path .
```

> The dashboard frontend is embedded into the Rust binary at build time. Building from source requires Node.js and pnpm unless you are intentionally reusing an existing dashboard build with `SKIP_DASHBOARD_BUILD=1`.

## Quick Start

Find your device names:

```sh
audiorouter list-devices
```

Print the default config location:

```sh
audiorouter config-path
```

Create a TOML config at that path, for example:

```toml
[engine]
sample_rate = 48000
buffer_size = 15

[[devices]]
name = "mic"
device = "MacBook Pro Microphone"

[[devices]]
name = "out"
device = "BlackHole 2ch"
limiter = true

[[routes]]
from = "mic"
to = "out"
from_channels = [1, 1]   # mono → stereo
to_channels   = [1, 2]
gain_db = -6.0
```

Validate the config, then start routing:

```sh
audiorouter check
audiorouter
```

`audiorouter` with no subcommand is equivalent to `audiorouter run`.

## Usage

### `audiorouter --help`

```text
Cross-platform command-line audio router with a terminal UI

Usage: audiorouter [OPTIONS] [COMMAND]

Commands:
  run           Start audio routing (default when no subcommand is given)
  check         Validate configuration and device availability, then exit
  list-devices  List available audio input/output devices, then exit
  config-path   Print the resolved configuration path, then exit
  dashboard     Launch the web dashboard (HTTP/SSE UI) in the default browser
  completions   Generate a shell completion script
  help          Print this message or the help of the given subcommand(s)

Options:
  -c, --config <CONFIG>
          TOML configuration file to read.
          
          If omitted, audiorouter reads the default XDG config path.

  -q, --quiet
          Suppress non-error output

  -v, --verbose...
          Print extra diagnostics. Repeat for more detail.
          
          -v:   debug-level tracing (open/close device, route resolution) -vv:  trace-level (audio frame counts every second)

  -h, --help
          Print help (see a summary with '-h')

  -V, --version
          Print version
```

### `audiorouter dashboard --help`

```text
Launch the web dashboard (HTTP/SSE UI) in the default browser.

By default the dashboard binds to localhost (127.0.0.1) on port 7822.

Usage: audiorouter dashboard [OPTIONS]

Options:
  -c, --config <CONFIG>
          TOML configuration file to read.
          
          If omitted, audiorouter reads the default XDG config path.

      --host
          Expose the dashboard on the local network (bind 0.0.0.0).
          
          Off by default, which keeps the dashboard reachable only from this machine. Pass `--host` to share it with other devices on the LAN.

  -p, --port <PORT>
          Port to bind the dashboard server on
          
          [default: 7822]

  -q, --quiet
          Suppress non-error output

      --no-open
          Do not open the dashboard in the default browser

  -v, --verbose...
          Print extra diagnostics. Repeat for more detail.
          
          -v:   debug-level tracing (open/close device, route resolution) -vv:  trace-level (audio frame counts every second)

  -h, --help
          Print help (see a summary with '-h')
```

### `audiorouter completions --help`

```text
Generate a shell completion script.

Writes to stdout by default; use --output to write to a file instead. When no shell is given the current shell is detected from $SHELL.

Usage: audiorouter completions [OPTIONS] [SHELL]

Arguments:
  [SHELL]
          Shell to generate completions for [default: current $SHELL]
          
          [possible values: bash, elvish, fish, powershell, zsh]

Options:
  -c, --config <CONFIG>
          TOML configuration file to read.
          
          If omitted, audiorouter reads the default XDG config path.

  -o, --output <OUTPUT>
          Output file [default: stdout]

  -q, --quiet
          Suppress non-error output

  -v, --verbose...
          Print extra diagnostics. Repeat for more detail.
          
          -v:   debug-level tracing (open/close device, route resolution) -vv:  trace-level (audio frame counts every second)

  -h, --help
          Print help (see a summary with '-h')
```

### Examples

Use an explicit config file:

```sh
audiorouter --config ./config.toml check
audiorouter run -c ./config.toml
```

Increase diagnostics:

```sh
audiorouter -v check
# -v  = debug-level tracing
audiorouter -vv run
```

With `-vv`, each second the engine reports callback counts across all streams
in each direction. `last_input_callback_frames` and `last_output_callback_frames`
show the most recent nonempty block observed in each direction, which can
differ from the requested buffer size and persists between reports.

The same report counts input frames dropped when queues
were full (`dropped`), missing output frames (`starved`), and stale frames
discarded to reduce latency (`trimmed`). Counts sum across routes, so routing
one input to two outputs can count the same frame twice. Separate xrun warnings
count device-reported underrun or overrun events, which can occur even when
all three route counters are zero.

Generate shell completions:

```sh
# Write to stdout and source immediately (fish example)
audiorouter completions fish | source

# Write to a file
audiorouter completions bash --output ~/.bash_completion.d/audiorouter
```

## Reading the routing graph

The terminal uses your foreground color for device names. A dashed border
marks missing hardware. **No active routes** means the device is present but
none of its routes can run. For stacked devices, follow the right side down
and the left side up. Each arrow points to the destination. Press `H` to toggle
missing devices and `h` to toggle unused devices.

## Web Dashboard

Launch the built-in dashboard:

```sh
audiorouter dashboard
```

The dashboard opens at `127.0.0.1:7822` in the default browser. If there is no
configuration yet, choose the input and output devices, review the channel
mapping and save to create the file. See the [dashboard guide](docs/src/guide/dashboard.md).

Useful options:

```sh
# Do not open a browser
audiorouter dashboard --no-open

# Use a different port
audiorouter dashboard --port 9000

# Expose on the local network by binding 0.0.0.0
audiorouter dashboard --host

# Use a specific config file
audiorouter dashboard --config ./config.toml
```

The dashboard serves the embedded React frontend and an HTTP/SSE API under `/api/*`.

### Dashboard API

The API is primarily for the bundled frontend, but is useful for development and automation:

| Endpoint | Method | Purpose |
|----------|--------|---------|
| `/api/config` | `GET` | Load the current config and raw TOML |
| `/api/config` | `PUT` | Validate and save a config |
| `/api/config/preview` | `POST` | Convert a config JSON payload to TOML without saving |
| `/api/config/status` | `POST` | Return validation state plus dashboard status helpers |
| `/api/validate` | `POST` | Validate config JSON |
| `/api/devices` | `GET` | List available input/output devices |
| `/api/runtime` | `GET` | Return the latest runtime snapshot |
| `/api/events` | `GET` | Server-sent events for config, device, runtime, and log changes |

There is also an API-only development binary:

```sh
cargo run -p audiorouter-dashboard --bin audiorouter-dashboard-api -- --addr 127.0.0.1:7822 --config ./config.toml
```

Environment variables accepted by the dashboard binaries:

| Variable | Default | Purpose |
|----------|---------|---------|
| `AUDIOROUTER_DASHBOARD_ADDR` | `127.0.0.1:7822` | Bind address for dashboard/API server binaries |
| `AUDIOROUTER_CONFIG` | platform config path | Config path used by dashboard/API server binaries |
| `SKIP_DASHBOARD_BUILD` | unset | Set to `1` to skip the frontend build in `build.rs` |

## Configuration

### Configuration Path

Resolution order when `--config` is not provided:

1. `$XDG_CONFIG_HOME/audiorouter/config.toml` — if `XDG_CONFIG_HOME` is set and non-empty
2. `~/.config/audiorouter/config.toml` — if the file already exists there
3. Platform-native config directory:
   - **Linux/BSD** `~/.config/audiorouter/config.toml`
   - **macOS** `~/Library/Application Support/audiorouter/config.toml`
   - **Windows** `%APPDATA%\audiorouter\config.toml`

Print the resolved path for your system:

```sh
audiorouter config-path
```

Relative paths passed with `--config` are resolved against the current working directory.

### Config Reference

#### `[engine]`

| Key | Default | Description |
|-----|---------|-------------|
| `sample_rate` | `48000` | Sample rate in Hz |
| `buffer_size` | `15` | Automatic at 15, otherwise a requested period in frames |

The entire `[engine]` table is optional. Missing fields use their defaults.

Omit `buffer_size` or set it to `15` for automatic selection. At 48 kHz,
15 frames take 0.3125 ms per block. Device and routing delays add to this.
AudioRouter picks the smallest common period starting at 15 for each group
of devices linked by active routes. A device with an unknown range starts
at 64. If ranges do not overlap, each stream stays within its own limits.

New streams negotiate periods while compatible running streams keep theirs. Unused devices
do not raise latency. `check` shows the planned sizes and the running TUI shows
the sizes reported by the streams when available. If audio crackles, set
`buffer_size` to 32, 64 or 128 to request that size explicitly. On macOS,
changing the device buffer size can affect other apps using it.

For routes between AudioRouter virtual devices at up to 32 frames, the
engine queues one extra block at startup to tolerate a late callback.
At 15 frames and 48 kHz this adds 0.3125 ms.

On macOS, compatible [monitor paths](docs/src/reference/direct-monitor.md)
activate automatically. `Inline` renders the monitor locally with a signed
provider while a call can keep using the virtual mic. `Direct` indicates
an early block returned by the device. The usual routes work in all modes.

#### `[[virtual_devices]]` on macOS

The Homebrew Cask includes the HAL driver. For a separate installation, run `scripts/install-driver.sh`
from the source checkout or the extracted macOS release archive. Installation
requires administrator access and briefly interrupts system audio. Building
from source requires Xcode command-line tools. The binary alone does not
install the driver.

```toml
[[virtual_devices]]
name = "Stream"
channels = 2
```

Start `audiorouter run`. Choose **Stream** as one app's output and another
app's input. A single device already loops back its own audio without a
route. To send a physical microphone to Stream, use `to = "Stream"` in a
route. Avoid routing the device back into itself.

AudioRouter.driver 0.1.9 automatically selects a timing offset for each
device when I/O starts. With equal buffer sizes it can return the next
complete block. With different sizes it uses the shorter period, the
relative timing of the two streams and the amount of audio already written.
It reserves a small margin for scheduling jitter. A faster writer can
provide additional frames depending on block alignment. For a faster
reader, the offset stays below one read period because the initial write
alignment can change. All readers share the same offset.

The driver holds the offset steady to avoid skipping or repeating samples
as the buffer fills and drains. If a write misses its deadline, the driver
can reduce or disable the offset for the rest of the session. This can
repeat samples. A stalled writer can still cause silence.

Core Audio timestamps stay unchanged, so a recording may be shifted
relative to other devices. For timestamp-aligned recording, set
`low_latency = false` in that device's
`[[virtual_devices]]` entry. The setting takes effect the next time I/O
starts after the last client stops. Other devices keep their timing.

- Each device has 1–16 input and output channels at the engine rate, 44100 or
  48000 Hz. The driver supports 32 configured devices across all files.
- Choose a unique name of up to 127 UTF-8 bytes. The canonical configuration
  path and device name determine the persistent Core Audio UID. Renaming a
  device creates a new identity. Remove devices before moving a configuration.
- Add or remove entries in the running configuration and save. The driver
  updates the system list without a restart. The engine reuses compatible
  open streams, their periods and queued audio, including a shared source
  or destination. Changes to the engine rate or buffer setting can reopen
  streams. Stop clients before changing a device's channel count or rate.
- Devices remain available when the router exits. Routes need a running
  engine. To remove a device, delete its routes and declaration together,
  then apply the file with `run`. If an app still has active I/O, the device
  retires when the last client stops. Removing a route stops its feed.
- `audiorouter check` never publishes devices. A newly declared device can
  appear offline until the running engine applies the configuration.

See [a two-device example](examples/virtual-devices.toml).

#### `[[devices]]`

| Key | Required | Description |
|-----|----------|-------------|
| `device` | yes | Exact device name as reported by `list-devices` |
| `name` | no | Config-local alias used in routes; defaults to `device` |
| `limiter` | no | Enable peak limiter when this device is used as an output; default `false` |

#### `[[routes]]`

| Key | Required | Description |
|-----|----------|-------------|
| `from` | yes | Source device alias |
| `to` | yes | Destination device alias |
| `from_channels` | yes | 1-based source channel list |
| `to_channels` | yes | 1-based destination channel list |
| `gain_db` | no | Gain in dB; default `0.0` |
| `mute` | no | Mute this route; default `false` |

`from_channels` and `to_channels` must have the same length. Repeat a channel index to duplicate it, for example:

```toml
from_channels = [1, 1]
to_channels   = [1, 2]
```

That maps mono input channel 1 to stereo output channels 1 and 2.

### Headset monitoring through a virtual effect

[This example](examples/kraken-koe.toml) sends the Kraken microphone to Koe and
returns the processed mono signal to both headphone channels at −12 dB. Start
Koe with its processing driver installed, then run the following command.

```sh
audiorouter run -c examples/kraken-koe.toml
```

The microphone and headphones can share a device name even when Core Audio
assigns them separate IDs. AudioRouter opens each direction independently.
Use headphones and keep the monitoring level low to avoid acoustic feedback.

### Larger Example

```toml
[engine]
sample_rate = 48000
buffer_size = 256

[[devices]]
name = "vt4"
device = "VT-4"

[[devices]]
name = "mic"
device = "MacBook Pro Microphone"

[[devices]]
name = "blackhole"
device = "BlackHole 2ch"
limiter = true

[[devices]]
name = "speaker"
device = "MacBook Pro Speakers"

[[routes]]
from = "vt4"
to = "blackhole"
from_channels = [3, 4]
to_channels = [1, 2]
gain_db = 0.0

[[routes]]
from = "mic"
to = "blackhole"
from_channels = [1, 1]
to_channels = [1, 2]
gain_db = -8.0

[[routes]]
from = "vt4"
to = "speaker"
from_channels = [3, 4]
to_channels = [1, 2]
gain_db = -12.0
mute = false
```

## Development

This repository is a Cargo workspace:

- `audiorouter` — CLI, terminal UI, routing runtime
- `crates/audiorouter-core` — shared config, validation, device inventory, watchers, and API DTOs
- `crates/audiorouter-dashboard` — dashboard HTTP/SSE API and embedded frontend host
- `crates/audiorouter-dashboard/dashboard` — React/Vite dashboard frontend

Common Rust commands:

```sh
cargo fmt --all
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Dashboard frontend development:

```sh
cd crates/audiorouter-dashboard/dashboard
pnpm install
pnpm dev
```

`pnpm dev` starts both:

- `audiorouter-dashboard-api` at `AUDIOROUTER_DASHBOARD_ADDR` or `127.0.0.1:7822`
- the Vite dev server, proxying `/api/*` to that API server

Frontend checks:

```sh
cd crates/audiorouter-dashboard/dashboard
pnpm check
pnpm test
pnpm lint
pnpm format
```

Build the embedded dashboard host directly:

```sh
cargo run -p audiorouter-dashboard
```

For pure Rust iterations where a previously built dashboard `dist` can be reused:

```sh
SKIP_DASHBOARD_BUILD=1 cargo test --workspace
```

### macOS loopback tests

Run `driver/test.sh` to build the universal plug-in and test its HAL interface
in isolation. The tests cover split blocks, ring wraps, parallel readers,
timestamp jumps and changes to the published device list.

Run `scripts/bench-loopback.sh` to compare the installed BlackHole 2ch and
AudioRouter drivers. To compare a local build before installing it, run

```sh
scripts/bench-loopback.sh /Library/Audio/Plug-Ins/HAL/BlackHole2ch.driver driver/build/AudioRouter.driver
```

For equal periods both drivers execute on the same thread, alternating
order each batch.
The benchmark verifies stereo Float32 samples at 48 kHz and reports elapsed
nanoseconds per WriteMix and ReadInput pair. Each time is a batch mean.
The paired median ratio divides the second driver's time by the first's
within each batch. Values below 1 favor the second driver. Hardware,
scheduling and routing queues are outside this measurement.

The mixed-period section replays the same simulated schedule through both
drivers at 51 starting phases. Each read follows enough writes to leave
at least the shorter period in reserve. It verifies every stereo sample and
reports the selected offset range and median processing time per frame.

After installing the driver and running `cargo build --release`, run
`AR_TEST_FRAMES=15 scripts/test-live-loopback.py 8`. It uses temporary
virtual devices, checks a continuous stereo signal during repeated fan-out
changes and removes its devices on exit. The default period request is 128.
Use `AR_TEST_FRAMES=512 AR_TEST_VERBOSE=1 scripts/test-live-loopback.py 6`
to check 512-frame operation. The probe rejects requests outside the HAL
buffer range. Verbose logs show the actual negotiated stream sizes.

To compare actual loopback delay in frames, run
`scripts/bench-live-loopback.py --frames 512 128 64 15`. This requires
an idle BlackHole 2ch at 48 kHz. It sends a stereo test signal through both
virtual devices, temporarily sets their buffer sizes and checks restoration.
Use `--reverse` to start BlackHole first or `--no-low-latency` to check
timestamp-aligned operation. The measured delay is the distance between
sending and receiving each sample in a duplex callback. Applications may
add their own buffering.

For independent processes, run
`scripts/bench-live-loopback.py --mixed 15:512 512:15 128:512 512:128`.
Each pair gives the writer and reader periods in frames. The test verifies
the actual callback sizes, checks stereo frame IDs and reports elapsed
microseconds from writer callback entry to reader callback entry for each
sample. It includes the first read after the writer starts. The sample
offset relative to the input timestamp appears separately as `advance_frames`.
The two devices may start at different phases. Repeat with `--reverse`
to check how timing varies. `available_frames` reflects the writer callback
and can overestimate the audio already published by the driver.

## Dashboard Demo

![dashboard demo](assets/dashboard.gif)

## License

Apache License 2.0 — see [LICENSE](LICENSE).
