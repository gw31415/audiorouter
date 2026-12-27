# macOS deployment profile

## Signed registration

Install the apps in `/Applications` and the root-owned drivers in
`/Library/Audio/Plug-Ins/HAL`. Official components use Developer ID
Application team `P5X9736J6B`. The distribution allows only the expected
identities for each native role.

| App | Provider ID | HAL bundle | Device |
| --- | --- | --- | --- |
| AudioRouter | `dev.amas.audiorouter` | AudioRouter.driver | Built-in virtual mixes |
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

[AudioNode](SPEC.md) defines the real-time ABI. Koe uses the Effect role
at 48 kHz mono. Its AudioNodeProvider declares NodeID and DeviceUID
`Koe_UID`, DriverBundleID `dev.amas.koe.driver` and ParameterSelector
`ac01`. The signed library identifier is `dev.amas.koe.AudioNode`.
Copy two potentially unaligned little-endian Float32 values from ac01
(exactly eight bytes, finite, absolute value at most 12). Keep the
exclusive-writer checks and HAL fallback. DM02 timing negotiation via
`dmon` works independently. Never combine the two latency adjustments.

When the selected preset assigns Koe, `processor.set` edits the live bindings and
`processor.reset` clears their temporary overrides. Only a full `scene.save`
stores those adjustments with the rest of the preset. Without that assignment, AudioRouterMenu can maintain standalone
control using Koe’s separate local settings, even without live routes.

AppCapture runs its Source internally and feeds [its own driver](https://github.com/gw31415/appcapture/blob/main/include/AppCapture.h).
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

AppCapture is a separate repository, [gw31415/appcapture](https://github.com/gw31415/appcapture),
pinned as a submodule at `apps/appcapture`. Clone with
`git clone --recurse-submodules`. An existing clone needs
`git submodule update --init` before its build and test scripts can run.
From the repository root on Apple Silicon with Xcode and the matching
Developer ID Application identity, run

```sh
scripts/test-audio-node.sh
APP_VERSION="$(awk -F'"' '/^version = / {print $2; exit}' Cargo.toml)" cargo build --workspace --release --locked
stage="$(mktemp -d)/AudioRouter"
scripts/stage-cask.sh "$stage"
"$stage/scripts/install-driver.sh" --both --verify-only
```

The stage signs the nested CLI as `audiorouter` and
`AudioRouter.app/Contents/Helpers/AudioRouterMenu.app` as
`dev.amas.audiorouter.menu` before sealing the dashboard. Both receive
the audio-input entitlement. In a normal bundled GUI session the menu
process owns the service and status icon. Staging checks both HAL bundles,
the signed apps and the signed service/driver pair without installing them.
Use `test-signed.sh` in the AppCapture repository with `CODE_SIGN_IDENTITY` for
the separate signed tests. OS prompts, real readers and latency require
[device checks](../PLAN.md).

## Release packaging

`scripts/package-cask.sh` with `NOTARY_PROFILE` builds the timestamped
AudioRouter distribution, verifies the extracted ZIP and submits it for
notarization. Use the SHA-256 of the final accepted
`target/AudioRouter-macos-arm64.zip`. The external cask must install
`AudioRouter.app` and `AudioRouter.driver` from `AudioRouter/`, set the
driver to root:wheel, then restart Core Audio. Keep the CLI links and
completions. Quit the app and stop older services before upgrading.
Installation must leave app launch and OS permission prompts to the user.
The standalone installer defaults to AudioRouter only. Use `--appcapture`
for AppCapture alone or `--both` for both where that driver is present.

AppCapture has its own archive. `scripts/package.sh` in the AppCapture
repository tests, signs and notarizes `AppCapture/` into
`build/AppCapture-macos-arm64.zip`.
