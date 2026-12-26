# Web Dashboard

Launch the built-in dashboard:

```sh
audiorouter dashboard
```

By default it binds to `127.0.0.1:7822` and opens the default browser.

![dashboard demo](assets/dashboard.gif)

## Create a route

1. Choose an input and output in the first-route form. For an existing graph,
   select **ルート追加**. You can also drag between device handles.
2. Review the suggested channel mapping. A single input channel can feed both
   left and right outputs. Select a route in the list to adjust individual
   channel pairs, gain and mute.
3. Select **保存** to write the file. A missing configuration starts as a draft.
   The dashboard creates the file and any missing parent directories on save.
   If a file already contains malformed TOML, fix it and select **再読込**.
4. Run `audiorouter` with the same configuration to start audio routing.
   A running engine watching that file picks up changes on save.

Use **一覧に戻る** to return to the list, including devices hidden on the graph.
The **未使用** filter shows devices outside any route. **未検出** shows devices
that could not be found. Select **デバイス追加** and **既存のデバイス** to choose a device
from the list or enter the name of an offline device. Selecting an existing
graph node brings it back into view.

## Virtual devices on macOS

Install the [loopback driver](../reference/configuration.md#virtual_devices-on-macos)
once. Open **デバイス追加**, choose **仮想デバイスを作成**, enter a name,
choose 1–16 channels and select **作成して追加**. You can route to the new
device before saving. Select **保存** to write the configuration. A running
`audiorouter run` using that file publishes the device to macOS.

To remove the virtual device, open **デバイス追加** and select **削除**
under **設定中の仮想デバイス**. Review the affected routes, close the
dialog and save. **グラフから外す** keeps the virtual device definition.

## Options

```sh
# Do not open a browser
audiorouter dashboard --no-open

# Use a different port
audiorouter dashboard --port 9000

# Expose on the local network by binding 0.0.0.0
audiorouter dashboard --host

# Use a specific config file
audiorouter dashboard --config ./config.toml
```

The dashboard serves the embedded React frontend and an HTTP/SSE API under
`/api/*`. For the full endpoint reference see [Dashboard API](../reference/dashboard-api.md).

## API-only binary

There is also an API-only development binary:

```sh
cargo run -p audiorouter-dashboard --bin audiorouter-dashboard-api -- \
  --addr 127.0.0.1:7822 --config ./config.toml
```

## Environment variables

| Variable | Default | Purpose |
|----------|---------|---------|
| `AUDIOROUTER_DASHBOARD_ADDR` | `127.0.0.1:7822` | Bind address for dashboard/API server binaries |
| `AUDIOROUTER_CONFIG` | platform config path | Config path used by dashboard/API server binaries |
| `SKIP_DASHBOARD_BUILD` | unset | Set to `1` to skip the frontend build in `build.rs` |
