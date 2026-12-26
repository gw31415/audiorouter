# AudioRouter 0.6.0

AudioRouter routes and mixes audio channels in a user-session service.
Close the terminal or the native GPUI dashboard and the routes keep running.
Luau presets react to connected devices. The dashboard, terminal, and agents
control the same live parameters through local IPC.

## Install on macOS

On Apple Silicon with macOS 15 or later, run

```sh
brew install --cask gw31415/tap/audiorouter
open /Applications/AudioRouter.app
```

**Upgrading from 0.5?** Back up your configuration first. Version 0.6.0
uses an incompatible format and has no automatic migration. Recreate your
settings in the new format.

## Set up routing

Open **プリセット → 現在のプリセットを調整…** to set up the active preset.
The starter leaves **入力** unselected (`@none`) and chooses **出力** automatically
(`@auto`). A Luau preset can also expose switches, numeric controls and channel
mappings. Save a named version with **別名で保存…** or update it with
**上書き保存…** under **ファイル** on macOS. Drag a cable’s dB value to adjust gain, or click to mute. On macOS,
click the **Koe** node to adjust Pitch and Formant in Koe’s embedded SwiftUI
panel. This requires a separate compatible build of `/Applications/Koe.app`
with the signed `KoeUI.dylib`. AudioRouter does not bundle Koe.

The [macOS app bundle](docs/src/guide/installation.md#macos-menu-bar-app) provides one AudioRouter menu bar icon. Click
it to bring the dashboard forward or secondary-click for quick actions. Only
the open dashboard appears in the Dock. Koe.app can stay closed while AudioRouter
manages the voice processor.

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
[quick start](docs/src/guide/quick-start.md) to select devices and approve
specific routes. The [installation guide](docs/src/guide/installation.md)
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
