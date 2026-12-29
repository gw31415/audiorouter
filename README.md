# AudioRouter

AudioRouter runs in your login session. The dashboard, CLI and agents use
the same local service. Closing the dashboard leaves audio running.

- Route and mix audio with Gain devices, per-connection mute and channel maps.
  Compatible macOS devices can use Inline or Direct monitoring.
- Switch Luau or TOML presets and save adjustments as scenes.
- Manage devices from one dashboard. On macOS, install VirtualMix for virtual mixes,
  AppCapture for app inputs and Koe for voice processing.

See [the 0.15 guide](design/graph/USAGE.md) for patchbay Gain, Mix, Koe and composite nodes, grouping and expansion, the shared macOS patchbay editor for parallel branches, mixes and nested devices, shared input effects, post-mix output effects, publishing to VirtualMix and the optional CLAP bundles.

## Install on macOS

Starting with version 0.10, AudioRouter supports Apple Silicon Macs running macOS 15 or later. To install, run

```sh
brew install --cask gw31415/tap/audiorouter
open /Applications/AudioRouter.app
```

Optional providers have independent releases and drivers. Install only the
ones you need. For virtual mixes, install [VirtualMix](https://github.com/gw31415/virtualmix) and its HAL driver. The dashboard detects the signed app in /Applications automatically.

```sh
brew install --cask gw31415/tap/appcapture
brew install --cask gw31415/tap/koe
```

**Upgrading from the bundled HAL driver (0.8 or earlier)?** Before removing
or upgrading the old cask, run [preserve-mix-uids.py](scripts/preserve-mix-uids.py)
with Python 3 while the old service and its devices are running. Back up the
configuration and AudioRouter state together. After the old driver is removed,
install VirtualMix 0.1.1 or later. The original UID survives a rename and a
restart. Deleting and recreating a mix issues a new UID. If the original
driver was already removed, restore the old installation and registry to
capture its published identities first.

**Koe Inline** requires AudioRouter 0.10 and Koe 0.6 together. Older versions
can still use the processed HAL input. See [monitoring](docs/src/reference/direct-monitor.md).

**Upgrading from 0.5?** Back up your configuration first. Version 0.6.0
uses an incompatible format and has no automatic migration. Recreate your
settings in the new format.

**Before applying a configuration**, check its input and output choices.
When routing is on, a valid connection can carry audio immediately.
This also applies when a saved scene loads or a device reconnects.

## Set up routing

Open **プリセット → 現在のプリセットを調整…** to set up the active preset.
The starter leaves **入力** unselected (`@none`) and chooses **出力** automatically
(`@auto`). A Luau preset can also expose switches, numeric controls and channel
mappings. Save a named version with **別名で保存…** or update it with
**上書き保存…** under **ファイル** on macOS. Adjust the level on a Gain card. Use the cable menu to mute. On macOS,
click the **Koe** node to adjust Pitch and Formant in Koe’s embedded SwiftUI
panel. When assigned to a preset, these edits remain temporary until you
save the whole preset. The panel requires a compatible build of `/Applications/Koe.app`
with the signed `KoeUI.dylib`. AudioRouter does not bundle Koe.

The [macOS app bundle](docs/src/guide/installation.md#macos-menu-bar-app) provides one AudioRouter menu bar icon. Click
it to bring the dashboard forward or secondary-click for quick actions. Only
the open dashboard appears in the Dock. Koe.app can stay closed while AudioRouter
manages the voice processor.

## Mix app audio and voice on macOS

With the [matching signed apps and drivers](docs/src/guide/installation.md#appcapture-on-macos),
choose **デバイスを追加…** and create an **アプリ音声入力** named **アプリ音声**.
Open its settings and check the source apps. Create or reuse a stereo
**仮想ミックス** named **AU WET**. Wire both paths and choose **AU WET** as
the microphone in the call app. For a microphone-only endpoint, turn on
**入力専用（マイク）** in the mix settings. This keeps the mix available as
an AudioRouter destination while hiding its playback side from macOS output
pickers. It requires VirtualMix.driver.

```text
Microphone → Koe → AU WET
アプリ音声         → AU WET
```

A saved selection can become audible immediately when you apply a preset
or open settings with an active route or direct reader. Allow the relevant
macOS access when prompted. Muting a cable affects that route alone.
Uncheck every app to silence the input for all readers.

[AppCapture](https://github.com/gw31415/appcapture) can run independently with its own
driver. In the signed macOS distribution, AudioRouterMenu automatically
discovers supported providers and restores their devices, even without
routes. It can also manage Koe’s standalone controls. An active owner
keeps the device until a safe handoff is possible.

Browsing the device list can read saved names without starting management.
Opening an input’s settings refreshes its source apps while the panel is visible.
See the [wiring example](docs/src/reference/configuration.md#selected-application-audio).

Provider developers can start with [DeviceProvider](protocol/DeviceProvider.md),
[DeviceOptions](protocol/include/DeviceOptions.h), [DeviceService](protocol/DeviceService.md),
[CLAP](protocol/SPEC.md) and the [deployment profile](protocol/DEPLOYMENT.md).
Independent providers can expose fixed devices or signed helpers.
Native services are optional. The shipping host currently admits only the
signed AppCapture service. Native effects, embedded panels and processor
controls each require an allowed distribution role. See the
[monitoring limits](docs/src/reference/direct-monitor.md#capabilities-and-shared-devices).

## Start from source

```sh
cargo build --locked --release --workspace
export PATH="$PWD/target/release:$PATH"
audiorouter service start
audiorouter config init
audiorouter config check --json
audiorouter config reload
audiorouter dashboard
```

Use **オーディオ → デバイスを追加…** on macOS to add an existing device
or create a virtual one. Drag from a green input port to a blue output port
to draft a connection. Follow the
[quick start](docs/src/guide/quick-start.md) to select devices and check
the resulting routes. The [installation guide](docs/src/guide/installation.md)
covers prerequisites, login startup, and optional macOS drivers.

- [Configure Luau presets, scenes and views](docs/src/reference/configuration.md)
- [Use and customize the native dashboard](docs/src/guide/dashboard.md)
- [Use the CLI and JSON API](docs/src/reference/cli.md)
- [Monitor processed audio on macOS](docs/src/reference/direct-monitor.md)
- [Try a standalone configuration project](examples/headset/README.md)

Run `audiorouter status --json` to check the service and real routing state.
Choose **プリセット → オフ** to stop routing and **オンにする** to resume.
On macOS, **AudioRouter → AudioRouter を終了** (⌘Q) stops the service and
closes the dashboard.

Licensed under [Apache-2.0](LICENSE).
