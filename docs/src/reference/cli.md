# CLI and automation

`audiorouter` defaults to `status`. It can report a stopped service without
starting one. Use `--help`, `capabilities --json` and `schema --json`
for discovery. The schema lists local commands separately from daemon methods.

## Read and inspect

```sh
audiorouter status --json
audiorouter device list --json
audiorouter role list --json
audiorouter policy list --json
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
for hardware, a processor lease or authorization. A grant is directional
and scoped to a pair of endpoint IDs. Use `policy revoke ROUTE_ID` or
`policy revoke --all` to remove grants.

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

`config check` validates the current selection and startup selection.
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
