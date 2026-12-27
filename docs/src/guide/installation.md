# Installation

## Homebrew on macOS

The cask requires Apple Silicon and macOS 15 or later. If you use 0.5,
back up your configuration before upgrading. The 0.6.0 format is incompatible
and there is no automatic migration. Recreate your settings in the new format.

```sh
brew install --cask gw31415/tap/audiorouter
open /Applications/AudioRouter.app
```

Use the [dashboard](dashboard.md) to select a preset and add devices.

## AppCapture on macOS

Check that your distribution includes `AppCapture.app` and
`AppCapture.driver`. AppCapture can run on its own with that driver.
AudioRouter integration requires matching Developer ID signed builds in
`/Applications` and the root-owned drivers in `/Library/Audio/Plug-Ins/HAL`.
Quit both apps and stop any older service before upgrading. Installing
drivers interrupts audio while Core Audio restarts.

1. In AudioRouter use **デバイスを追加…** to select an existing input or
   create an **アプリ音声入力**. Each name identifies a separate stereo
   input in the macOS device picker. Use **デバイスを管理…** to find
   devices outside the diagram.
2. In the input's settings, check the source apps. Grant macOS audio access
   to the requesting owner when prompted. Use the input directly in another
   app or [route it into a mix](dashboard.md#app-audio-inputs).
3. To silence this input for every reader, clear its selection. Muting
   one route only changes that route.

## Automatic device management

In a normal macOS GUI session, AudioRouterMenu discovers signed providers
at startup and during inventory checks. It restores devices from supported
services even with no preset or wiring. Installing a verified AppCapture
app and driver is enough for automatic management. You can leave the
standalone app closed. Login items are independent.

An existing AppCapture owner keeps serving readers. AudioRouter connects
to it and can take over once idle. Both processes may remain while devices
are busy or usage is uncertain. A restored input needs a selected source,
a direct reader or an enabled unmuted route, and macOS access to pass sound.
Headless, isolated and emergency startup skip automatic ownership.
Listing devices and previewing a preset do not initiate management.

## Build from source

Build from the repository root with the Rust toolchain selected by
`rust-toolchain.toml`, a native C++ compiler for Luau and the platform
audio development libraries. Linux builds need ALSA development headers
and pkg-config. The native dashboard additionally needs GPUI's platform
graphics and windowing dependencies.

```sh
cargo build --locked --release --workspace
```

AppCapture is a separate repository, [gw31415/appcapture](https://github.com/gw31415/appcapture),
pinned as a submodule at `apps/appcapture`. Clone with
`git clone --recurse-submodules`. An existing clone needs
`git submodule update --init`. The Rust tests and the macOS scripts read it;
`cargo build` alone does not. Build and package AppCapture from its own
repository.

Keep `audiorouter` and `audiorouter-dashboard` together in a stable
directory on PATH. On Windows both filenames end in `.exe`. A headless
build only needs `cargo build --locked --release -p audiorouter`.

## macOS menu bar app

On Apple Silicon, install each app and its driver separately with
`brew install --cask gw31415/tap/audiorouter` and
`brew install --cask gw31415/tap/appcapture`.

The macOS release tarballs include
`AudioRouter.app` and `AppCapture.app`. GitHub Actions tarballs contain an
ad hoc signed companion for standalone testing. Control from AudioRouter requires
the matching Developer ID signed distribution. The top-level `audiorouter` and `audiorouter-dashboard`
commands are relative links into that bundle. Keep the extracted directory
together and add it to PATH, or move the entire app and use its bundled CLI.
Copying just the two commands breaks the links.

For a local build, run `scripts/bundle-macos.sh` to assemble
`target/AudioRouter.app`. To choose paths, pass the directory containing
both executables and a new output path ending in `.app`. The script leaves
existing bundles untouched. It does not sign, install, or start the app.

The signed macOS distribution gives the nested CLI and menu app the
Audio Input entitlement. The resident service runs in
`Contents/Helpers/AudioRouterMenu.app` (`dev.amas.audiorouter.menu`) in
a normal GUI session. Click its icon to bring the dashboard forward or
secondary-click for quick actions. Closing the dashboard removes it from
the Dock and leaves the service running.

If a loose binary already owns the service, close the old dashboard and run
`audiorouter service restart` from the new path when a brief interruption is
acceptable. Run `audiorouter service enable` again to update login startup.

## Service

```sh
audiorouter service start
audiorouter service status --json
audiorouter service enable --now
```

The last command is optional. It registers the current executable at
login using a macOS LaunchAgent, a Linux systemd user unit or a Windows
scheduled task. Register after placing binaries at their final path.
`service stop` ends this session's process. `service disable --now`
also removes login registration. The OS may require separate recording
approval. Check the system's microphone privacy settings when opening a
capture device fails.

## Optional macOS components

From the source tree or extracted macOS archive, run
`scripts/install-driver.sh --both --verify-only` as the login user to check
both drivers without installing. To install, omit `--verify-only`. Use
`--appcapture` for AppCapture alone or `--audiorouter` (the default) for
AudioRouter mixes alone. Installation requests administrator access and
restarts Core Audio once if the selected drivers change. Manage mixes with
`audiorouter virtual list`, `audiorouter virtual create Stream --channels 2`
and `audiorouter virtual remove Stream`.

For processed voice, install the compatible signed
[Koe driver and app](https://github.com/gw31415/koe). Place the signed app
at `/Applications/Koe.app` for Inline processing and the embedded controls.
Koe is not bundled with AudioRouter. The embedded panel requires a compatible
Koe build. The dashboard verifies the signature of `Contents/Frameworks/KoeUI.dylib`
before loading the SwiftUI panel. AudioRouterMenu can maintain Koe’s
standalone controls without a route. If another controller is using the
device, automatic handoff may be deferred. Check the device settings for
the active controller before editing. See [voice controls](dashboard.md#choose-and-save-presets).
