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

## Build from source

Build from the repository root with the Rust toolchain selected by
`rust-toolchain.toml`, a native C++ compiler for Luau and the platform
audio development libraries. Linux builds need ALSA development headers
and pkg-config. The native dashboard additionally needs GPUI's platform
graphics and windowing dependencies.

```sh
cargo build --locked --release --workspace
```

Keep `audiorouter` and `audiorouter-dashboard` together in a stable
directory on PATH. On Windows both filenames end in `.exe`. A headless
build only needs `cargo build --locked --release -p audiorouter`.

## macOS menu bar app

The macOS release tarballs and Apple Silicon cask archive include
`AudioRouter.app`. The top-level `audiorouter` and `audiorouter-dashboard`
commands are relative links into that bundle. Keep the extracted directory
together and add it to PATH, or move the entire app and use its bundled CLI.
Copying just the two commands breaks the links.

For a local build, run `scripts/bundle-macos.sh` to assemble
`target/AudioRouter.app`. To choose paths, pass the directory containing
both executables and a new output path ending in `.app`. The script leaves
existing bundles untouched. It does not sign, install, or start the app.

The cask packaging script signs the nested CLI with the
[Audio Input entitlement](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.device.audio-input)
before signing the app and submitting the archive for notarization.
The release tarball and local bundle scripts skip these steps. For a local
installation, sign the app as appropriate and place it at a stable path. Use its bundled CLI for the service commands below. For example,
if you placed it under your home Applications folder, use this path.

```sh
export PATH="$HOME/Applications/AudioRouter.app/Contents/MacOS:$PATH"
```

If a loose binary already owns the service, close the old dashboard and run
`audiorouter service restart` from the new path when a brief interruption is
acceptable. Run `audiorouter service enable` again if you want login startup
to use the new path. The bundled service owns one menu bar icon and stays
out of the Dock. Click the icon to open or bring forward the dashboard.
Secondary-click for quick actions. The dashboard appears in the Dock until
you close it. Closing it leaves the service running.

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

To install the AudioRouter loopback driver from source, review and run
`scripts/install-driver.sh` as a regular user. Installation requires
administrator approval and restarts Core Audio, interrupting playback
and recording. Manage endpoints with `virtual list`,
`virtual create Stream --channels 2` and `virtual remove Stream`.

For processed voice, install the compatible signed
[Koe driver and app](https://github.com/gw31415/koe). Place the signed app
at `/Applications/Koe.app` for Inline processing and the embedded controls.
Koe is not bundled with AudioRouter. The embedded panel requires a compatible
Koe build. The dashboard verifies the signature of `Contents/Frameworks/KoeUI.dylib`
before loading the SwiftUI panel. When AudioRouter manages Koe, Koe.app releases
its own helper and exits. A separately started standalone `koe` CLI must be
stopped by its owner before AudioRouter can acquire the driver.
