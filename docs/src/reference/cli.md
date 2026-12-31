# CLI and automation

`audiorouter` defaults to `status`. It can report a stopped service without
starting one. Use `--help`, `capabilities --json` and `schema --json`
for discovery. The schema lists local commands separately from daemon methods.

The Rust service defaults to warning-level logs. Set `RUST_LOG` to a level
or a comma-separated list of target prefixes and levels, for example
`RUST_LOG=warn,audiorouter=debug`. Regular expressions and span field
filters are no longer supported.

## Read and inspect

```sh
audiorouter status --json
audiorouter device list --json
audiorouter route list --json
audiorouter route explain send --json
audiorouter preset form voice --set pitch=2 --json
audiorouter view tree --json
audiorouter metrics --json
audiorouter events --ndjson
```

`events` and `watch` commands poll repeatedly and reject `--request-id`.
Each poll needs a fresh response.

Inspect `data.runtime`, `data.route_reasons` and `data.error` after changes.
A successful change to the desired state can still leave an endpoint waiting
for hardware, a processor lease or OS recording access. A valid route can
start carrying audio as soon as its endpoints become available. Check the
proposed wiring with a dry run before applying it.

The RPC method `processor.list` reports the selected preset’s management
intent even when the microphone is absent. Read `processor.get` for
`active` and `healthy`. A failed processor lease silences its send and
return. Independent inputs to the same mix can continue. AudioRouter
never substitutes the unprocessed microphone on a failed return.

For the example voice preset, `audiorouter processor set voice_fx --set pitch=2`
changes the live sound. Use `audiorouter processor reset voice_fx` to discard
only this processor’s temporary changes. To save the current voice, device
choices and applied wiring together, run `audiorouter scene save my-call`.
Add `--overwrite` to replace an existing scene.

## Shared virtual devices

```sh
audiorouter virtual create mix --name "Voice Mix" --channels 2 --low-latency true --limiter true
audiorouter virtual list --json
audiorouter virtual update mix --limiter false
audiorouter virtual rate --sample-rate 48000
audiorouter virtual plan --json
audiorouter virtual publish --hash "$HASH" --if-revision "$REVISION"
```

The stable ID is at most 127 UTF-8 bytes. Leading and trailing whitespace,
control characters, the prefix `id:`, and the system input
and output IDs are reserved. Renaming changes the display name only.
The output limiter defaults to off and applies once to the combined
AudioRouter signal sent to the same registered UID through all aliases.
It does not limit other applications writing directly to the device.

The virtual rate is shared by AudioRouter virtual devices and must be 44100 or 48000 Hz.
Disconnect affected routes and switch away from referenced devices before
changing the format. Check `status.data.virtual_sample_rate` and use the
same engine rate when routing to these devices. An engine-only change can
be saved with `scene save` while keeping the preset controls available.
For example, use `audiorouter engine set --set sample_rate=48000`.

To return a single saved field to its preset default, call
`scene.param_clear` with the field `id`, current `scene` and
`selection_generation` from the active snapshot.

After editing `virtual.toml`, review `virtual plan` against `virtual list`.
The plan shows the proposed devices, rate, and any known blocking reason.
Use its `data.hash` and top-level `revision` to publish the reviewed file.
Ordinary device edits refuse to publish pending changes. Device availability
and external use are checked again during publication.

## Device providers on macOS

Read the catalog and check the current Koe controller with

```sh
printf '%s\n' '{}' | audiorouter rpc provider.list --input - --json
printf '%s\n' '{"uid":"Koe_UID"}' | audiorouter rpc provider.control_status --input - --json
```

The resident menu process [manages supported providers automatically](../guide/installation.md#automatic-device-management).
Listing alone reads metadata and cached state. For providers advertising
inventory inspection, `provider.inspect` takes `provider` and can read saved
identities without claiming ownership. Display-only rows cannot be edited.
Use `provider.refresh` with `provider` to prepare management and request
current devices. Check `provider.list` again for completion and errors.
A refresh can restore audio to existing readers.

Use the provider operations for device management. Match the `provider`
and `kind` to a catalog entry. For example, after checking for an existing
input, create one with a unique request ID for this intent.

```sh
intent="$(uuidgen)"
printf '{"provider":"dev.amas.appcapture","kind":"input","values":{"name":"アプリ音声"},"request_id":"%s"}\n' "$intent" |
  audiorouter rpc provider.create --input - --request-id "$intent" --json
```

Use the returned UID when the device appears. Creation leaves the graph
and system defaults unchanged. For `provider.rename` and `provider.update`
send `provider`, `uid`, integer `revision` and `values`. For `provider.remove`
omit `values`. Include the current `owner_epoch` on edits to service devices.
Only use operations advertised for the kind.

### Input selection

AppCapture uses selection profile 2. The public list contains device
identities and summaries. AppCapture supplies candidates to its signed
settings panel for one input at a time. Open it from the dashboard or use
`provider.open_ui` with `provider` and `uid`. Check
`provider.ui_status` with the same arguments first. The `opened` flag
indicates dispatch to the dashboard. The panel may still fail to load.

| Method | Arguments |
| --- | --- |
| `provider.panel` | `provider`, `uid`, integer `revision`, `owner_epoch`, `declarationHash`, fresh string `display_id` |
| `provider.put` | Same binding, replacing `display_id` with the provider-defined `payload` object |

Pass the opaque `panel` response only to the corresponding view. Discard
stale responses after a new read, device change or window close. After
a conflict or lost reply, refresh state before another edit. Selections
apply immediately to all readers. Clearing one silences that input.
Use [Gain devices and route mute](configuration.md#selected-application-audio)
for individual destinations.

### Standalone controls

`provider.control_status` takes `uid`. Inspect `mode`, `processor_id`,
`owned`, `delegated` and `error`. When assigned, use the processor commands
above and save the complete scene. For an unassigned standalone device,
send `uid` and the current `owner_epoch` with every edit.

- `provider.control_set` takes a `set` object of live parameter changes.
- `provider.control_reset` and `provider.control_save` also require the
  current string `revision` from control status. Saving runs asynchronously.
  Read status again to check the revision and any error.
- A pending or busy controller can delay editing. `provider.control_handoff`
  is for a cooperating prior controller transferring its `params`.

## Write and verify

```sh
audiorouter preset apply voice --set pitch=1 --dry-run --json
audiorouter plan show "$PLAN_ID" --json
audiorouter plan apply "$PLAN_ID" --if-revision "$REVISION" --json
audiorouter param set pitch=2 --request-id "$UNIQUE_ID" --json
audiorouter operation get "$UNIQUE_ID" --json
```

Take `data.plan_id` and `revision` from the preview response. Plans and
request records are bounded and local to one service session. Refresh and
review after a conflict. A missing operation record does not establish
whether the change took effect. Fetch current state before retrying.

Use `graph get`, `graph show` or `graph export` to obtain the editable
graph in `data`. Keep each route’s `id` when changing its channels or
reordering parallel cables. A replacement with a different source or
destination needs a new ID. You can omit the ID for a new connection.
The service rejects duplicate IDs and ambiguous matches. It derives mute
and Gain bindings from the selected preset.

Pass the graph as `{"graph": ...}` to `graph.validate` and use the
returned `data` as the graph for `graph.apply`. To review the change
first, add `"dry_run": true` to the outer arguments object. A node edit
also needs `node_patch: true`, the current `inventory_generation` and,
when a preset is active, its `selection_generation` for both operations.

Use `rpc METHOD --input -` with an arguments object for structured requests.

```sh
printf '%s\n' '{"id":"voice","set":{"pitch":1}}' |
  audiorouter rpc preset.form --input - --json
```

Use `selection_generation` from the current snapshot in parameter or
processor writes to detect a changed selection. Use `--if-revision` when
the write depends on other state as well. For source text, use
`source put presets/listen.luau --stdin`, then `config check` and
`config reload`. `view get dashboard --source` prints the raw definition.

A put without a hash only creates a new file. For an existing file, keep
`data.hash` from the exact `source read NAME --json` response you edited.
Use `source put NAME --hash TOKEN --stdin` to replace it or
`source delete NAME --hash TOKEN` to remove it. A conflict means the file
was changed or removed. Read it again and merge your draft before retrying.

`preset.create` and `preset.update` take an ID and exactly one of `graph`
or `source`. The `format` option (`luau` or `toml`) applies only to source.
Use `source put` to stage source edits that still depend on other files.

`config check` evaluates the candidate configuration, including inactive
selectable presets and scenes. Publish pending virtual changes before checking
or planning a reload.
`config diff` also lists changed files with paths and content hashes, route
edits by ID, and setting changes. `config plan` adds the intended reload
operation, state writes and graph, processor and view impact. None applies
the result. `config test --input FILE` accepts `inventory`, a parameter
patch in `set`, and an optional `expect` object whose keys must match
the corresponding top-level result values exactly, e.g. `{"expect":{"scene":"desk"}}`.

## Responses

With `--json`, normal commands return a single object with `ok` and
`data` or `error.code` and `error.message`. Diagnostics use stderr.
Use the exit status and structured code together. Streaming commands such
as `meter watch --ndjson` emit successive records until interrupted.

Local IPC uses one newline-terminated JSON request per connection.
Use API version 1, an operation in `op` and an object in `args`. Clients
can use the Rust library or the CLI. Keep the control channel local.

## Wait and batch

Use `--wait accepted`, `--wait applied` or `--wait flowing` with
`--timeout-ms` for a bounded wait. `operation wait "$UNIQUE_ID" --wait
applied` observes a retained request. Flowing checks callback progress
on active streams. A silent microphone can still produce callbacks,
and this observation cannot confirm that a remote participant heard audio.

The atomic batch command accepts parameter assignments for one selection.
Submit scene saves, source writes and other side effects separately.

```sh
audiorouter batch --input - --json <<'JSON'
{"operations":[
  {"op":"param.set","args":{"set":{"pitch":1}}},
  {"op":"param.set","args":{"set":{"formant":0.5}}}
]}
JSON
```
