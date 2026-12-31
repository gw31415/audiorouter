# macOS deployment profile

## Signed registration

Install the apps in `/Applications` and the root-owned drivers in
`/Library/Audio/Plug-Ins/HAL`. Official components use Developer ID
Application team `P5X9736J6B`. The distribution allows only the expected
identities for each native role.

| App | Provider ID | HAL bundle | Device |
| --- | --- | --- | --- |
| VirtualMix | `dev.amas.virtualmix` | VirtualMix.driver | Virtual mixes |
| AppCapture | `dev.amas.appcapture` | AppCapture.driver | Named 48 kHz stereo inputs, zero output channels |
| Koe (separate distribution) | `dev.amas.koe` | Koe.driver | Fixed processor, UID `Koe_UID` |

Follow [DeviceProvider](DeviceProvider.md) for the signed resource, its
digest and the driver declaration. Each official driver identifier is
the provider ID plus `.driver`. Verify the live HAL plug-in for each UID.
Discovery reads metadata only. Use [DeviceOptions](include/DeviceOptions.h)
for per-device settings. Sign each library before hashing its final bytes
and sealing the app. Never re-sign a nested library after recording its hash.
A failed native verification cannot authorize a fallback library.

## Audio and ownership

The [CLAP profile](SPEC.md) specifies Koe's signed plug-in and parameters.
Copy two potentially unaligned little-endian Float32 values from ac01
(exactly eight bytes, finite, absolute value at most 12). Keep the
exclusive-writer checks and HAL fallback. DM02 timing negotiation via
`dmon` works independently. Never combine the two latency adjustments.

When the selected preset assigns Koe, `processor.set` edits the live bindings and
`processor.reset` clears their temporary overrides. Only a full `scene.save`
stores those adjustments with the rest of the preset. Without that assignment, AudioRouterMenu can maintain standalone
control using Koe’s separate local settings, even without live routes.

AppCapture reads its capture ring internally and feeds [its own driver](https://github.com/gw31415/appcapture/blob/main/include/AppCapture.h).
AudioRouter reads the published inputs through Core Audio. The signed
`AudioDeviceService` entry names `AppCaptureService.dylib` with identifier
`dev.amas.appcapture.AppCaptureService`. The settings panel uses
`AppCaptureUI.dylib`. See [DeviceService](DeviceService.md) for the
service ABI, selection profile and automatic management.

A standalone owner or AudioRouter's resident menu process can manage
AppCapture. An existing owner stays in place. A second client uses an
authenticated proxy. The GUI resident restores registrations automatically.
Discovery alone never claims a service. Saved choices apply to all
readers automatically, subject to demand, OS access and feedback protection.
Changing a selection affects direct readers too. Clearing it silences that
input. A rename preserves its UID. Deletion and recreation allocate a new UID.

Confirm downstream protection and demand for the current owner before
forwarding. Include both old and new paths through callback drain. On
loss of confirmation, gate affected paths and preserve independent voice
routes. Refresh state after ownership changes. Third-party forwarding
outside the graph can escape detection.

## Local checks

From the repository root on Apple Silicon with Xcode and the matching
Developer ID Application identity, run

```sh
scripts/test-clap.sh
CLAP_TEST_APP=/Applications/Koe.app cargo test --locked --bin audiorouter signed_clap_stage -- --ignored
APP_VERSION="$(awk -F'"' '/^version = / {print $2; exit}' Cargo.toml)" cargo build --workspace --release --locked
stage="$(mktemp -d)/AudioRouter"
scripts/stage-cask.sh "$stage"
```

The CLI resolves its own location through Homebrew symlinks and uses
`execv` to enter the single Rust executable inside AudioRouterMenu.app.
The helper owns the denoiser library. Only a graphical daemon attaches a
status item. Headless sessions and ordinary commands use the same executable.
The stage signs the small CLI launcher as `audiorouter` and
`AudioRouter.app/Contents/Helpers/AudioRouterMenu.app` as
`dev.amas.audiorouter.menu` before sealing the dashboard. Both receive
the audio-input entitlement. In a normal bundled GUI session the menu
process owns the service and status icon. Staging checks AudioRouter.app without installing it. To test interoperability with
an independently built, signed AppCapture distribution, run

```sh
AUDIO_SERVICE_TEST_APP=/Applications/AppCapture.app \
AUDIO_SERVICE_TEST_DRIVER=/Library/Audio/Plug-Ins/HAL/AppCapture.driver \
cargo test --locked --bin audiorouter app_capture::service::tests::signed_stage -- --ignored --exact
```

Use `test-signed.sh` in the AppCapture repository with `CODE_SIGN_IDENTITY` for
the separate signed tests. OS prompts, real readers and latency require
[device checks](../PLAN.md).

## Release packaging

`scripts/package-cask.sh` with `NOTARY_PROFILE` builds the timestamped
AudioRouter distribution, verifies the extracted ZIP and submits it for
notarization. Use the SHA-256 of the final accepted
`target/AudioRouter-macos-arm64.zip`. The external cask must install
`AudioRouter.app` from `AudioRouter/`. Keep the CLI links and
completions. Quit the app and stop older services before upgrading.
Installation must leave app launch and OS permission prompts to the user.
VirtualMix ships its app, panel and HAL driver separately. To check the signed
distribution without installing it, run:

```sh
VIRTUALMIX_STAGE=../virtualmix/build/VirtualMix cargo test --locked --bin audiorouter staged_virtualmix -- --ignored
```

AppCapture has its own archive. `scripts/package.sh` in the AppCapture
repository tests, signs and notarizes `AppCapture/` into
`build/AppCapture-macos-arm64.zip`.

## Virtual mix identity

Before removing a bundled driver, run `scripts/preserve-mix-uids.py`
with the old service active. The script compares the accepted root, live
inventory, published IDs and registry UUIDs. It writes a private
`preserved-mix-uids.json` next to `virtual-registry.json`. Keep these together
in backups. It never edits presets, scenes, virtual.toml or the registry.
VirtualMix 0.1.1 recognizes bit 29 of the arv2 channel word to preserve
the original `dev.amas.audiorouter.` prefix and its hidden writer. New mixes
and existing VirtualMix IDs use `dev.amas.virtualmix.`. The live driver
must be VirtualMix for both namespaces. Remove the previous HAL driver
before restoring the original IDs. Duplicate publication is refused.
