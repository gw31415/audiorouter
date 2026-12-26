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
are still shared. Use synthetic inventories and avoid granting routes
during control-only tests.

For latency work use the scripts under `scripts/` on a dedicated test host.
Measure callbacks, xruns and loopback latency separately. Record the build,
hardware, sample rate, buffer size and channel map for each result.
