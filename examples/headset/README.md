# Headset project

This example uses a mock duplex endpoint. It selects a quiet direct monitor
when both directions are present and otherwise waits. The `voice` preset
is a manual option for a Mac with the Koe driver.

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
and 2 at −24 dB. Both presets check that the selected output is confirmed as headphones. The voice preset selects its monitoring method automatically. It does not adopt the configuration, grant audio or
open streams. To use the project on hardware, bind the roles to actual
device IDs, check and reload, review `route explain record`, then grant
the intended pair.

`config use` on a running service switches to a different absolute root,
archives accepted sources, clears route grants and pauses the engine.
Reload and review the new configuration before granting routes and resuming.
