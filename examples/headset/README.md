# Headset project

This example uses a mock duplex endpoint. It selects a quiet direct monitor
when both directions are present and otherwise waits. The `voice` preset
is a manual option for a Mac with a compatible Koe app and driver.
It keeps Koe assigned while waiting for the microphone. Adjust voice on
the Koe card and save the complete scene to keep those changes.

From the repository root, use a fresh isolated service and a copy of the
project. This avoids changing the configuration root of your normal service.

```sh
(
  export AUDIOROUTER_HOME="$(mktemp -d /tmp/ar-example.XXXXXX)"
  cp -R examples/headset "$AUDIOROUTER_HOME/config"
  audiorouter service start
  audiorouter config test --inventory examples/headset/tests/duplex.json --json
  audiorouter service stop
)
```

The preview selects `quiet` and maps input channel 1 to output channels 1
and 2 at −24 dB. The preview leaves the active graph untouched. Both
presets check that the selected output is confirmed as headphones. The
voice preset selects its monitoring method automatically. To use the
project on hardware, set `input_device` and `output_device` in
`scenes/quiet.toml` to the IDs from `audiorouter device list --json`.
Check the input and output before reloading because audio may start immediately. Inspect
the active connection with `route explain record`.

`config use` on a running service switches to a different absolute root,
archives accepted sources and pauses the engine.
Reload and review the new configuration before resuming.
