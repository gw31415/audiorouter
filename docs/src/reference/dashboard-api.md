# Dashboard API

The API is primarily for the bundled frontend, but is useful for development and automation:

| Endpoint | Method | Purpose |
|----------|--------|---------|
| `/api/config` | `GET` | Load the current config and raw TOML |
| `/api/config` | `PUT` | Validate and save a config |
| `/api/config/preview` | `POST` | Convert a config JSON payload to TOML without saving |
| `/api/config/status` | `POST` | Return validation state plus dashboard status helpers |
| `/api/validate` | `POST` | Validate config JSON |
| `/api/devices` | `GET` | List available input/output devices |
| `/api/runtime` | `GET` | Return the latest runtime snapshot |
| `/api/events` | `GET` | Server-sent events for config, device, runtime, and log changes |

When the configuration file is missing, `GET /api/config` returns `exists: false`,
an empty draft with default engine settings and an empty `raw` string. Reading
this draft creates no files. An existing file returns `exists: true` on a
successful read. Parse and permission errors still fail the request.

Pass `"create_only": true` alongside `config` in the first `PUT /api/config`
to avoid overwriting a file created after the draft was loaded. The default
remains an ordinary save. Saving creates missing parent directories.

On macOS, `GET /api/config` returns `supports_virtual_devices: true`. This
describes platform support. The optional HAL driver is installed separately.
Preserve `name`, `channels` and the optional `low_latency` boolean on each
entry in `config.virtual_devices` when saving. A missing value means automatic
low latency. An explicit `false` keeps timestamp-aligned input. The running engine applies changes to its own configuration file.
