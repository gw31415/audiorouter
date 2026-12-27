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

On macOS, run `scripts/test-audio-node.sh` for C and C++ compatibility,
Rust provider tests and synthetic AppCapture and driver checks. This path
does not install a driver, register a login service or request recording
access. The [macOS staging instructions](https://github.com/gw31415/audiorouter/blob/main/protocol/DEPLOYMENT.md)
cover the separate signed integration test.

AppCapture is a separate repository, [gw31415/appcapture](https://github.com/gw31415/appcapture),
pinned as a submodule at `apps/appcapture`. Clone with
`git clone --recurse-submodules`. An existing clone needs
`git submodule update --init`. Rust tests and the macOS scripts read it.
Build, test and package it from its own repository.

For latency work use the scripts under `scripts/` on a dedicated test host.
Measure callbacks, xruns and loopback latency separately. Record the build,
hardware, sample rate, buffer size and channel map for each result.
