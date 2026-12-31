# Quick start

[Install AudioRouter](installation.md), then start the service and set up
the configuration directory.

```sh
audiorouter service start
audiorouter config init
audiorouter config check --json
audiorouter config reload
audiorouter dashboard
```

Initialization writes `main.luau` containing `return {}` only if it is
missing. A new installation starts with no connections or presets.

1. Connect headphones and turn the listening volume down.
2. Use **オーディオ → デバイスを追加…** to add the desired devices. Drag from a green port to a blue port. Check the channels before applying the connection.
3. Check the cable meters and use **固定プリセットとして保存…** to save manual wiring.
4. Choose **プリセット → オフ** to pause routing. **オンにする** resumes it.

For an example with automatic selection, see the
[headset project](https://github.com/gw31415/audiorouter/tree/main/examples/headset).
Its instructions use an isolated configuration and a simulated device list.
See [Configuration](../reference/configuration.md) for dynamic presets,
scenes and publication of virtual endpoints.
