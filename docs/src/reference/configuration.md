# Configuration

## Configuration Path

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

Relative paths passed with `--config` are resolved against the current working
directory.

## Config Reference

### `[engine]`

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

### `[[virtual_devices]]` on macOS

Install the optional AudioRouter HAL driver once. Run `scripts/install-driver.sh`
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

### `[[devices]]`

| Key | Required | Description |
|-----|----------|-------------|
| `device` | yes | Exact device name as reported by `list-devices` |
| `name` | no | Config-local alias used in routes; defaults to `device` |
| `limiter` | no | Enable peak limiter when this device is used as an output; default `false` |

### `[[routes]]`

| Key | Required | Description |
|-----|----------|-------------|
| `from` | yes | Source device alias |
| `to` | yes | Destination device alias |
| `from_channels` | yes | 1-based source channel list |
| `to_channels` | yes | 1-based destination channel list |
| `gain_db` | no | Gain in dB; default `0.0` |
| `mute` | no | Mute this route; default `false` |

`from_channels` and `to_channels` must have the same length. Repeat a channel
index to duplicate it, for example:

```toml
from_channels = [1, 1]
to_channels   = [1, 2]
```

That maps mono input channel 1 to stereo output channels 1 and 2.

## Larger Example

```toml
[engine]
sample_rate = 48000
buffer_size = 15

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
