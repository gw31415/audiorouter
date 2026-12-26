# Configuration

Use `audiorouter config paths --json` to locate the configuration root and
private state directory. Unix uses `$XDG_CONFIG_HOME/audiorouter` or
`~/.config/audiorouter`. Windows uses the roaming AudioRouter directory.
For isolated testing, set an absolute `AUDIOROUTER_HOME` for both clients
and the service. This puts config and state in separate subdirectories.

## Adjust the current preset

Follow the [quick start](../guide/quick-start.md) to initialize the service.
The starter rule selects the named preset `desk` even when no microphone
is present. Inspect its generated controls and current values before editing.

```sh
audiorouter selection show --json
audiorouter param list --json
audiorouter preset form voice --set pitch=2 --json
```

A form preview has no effect on audio. Each field has its own ID, type,
value and source. Use option IDs for writes. For example, after choosing
a microphone ID from the input options, update the selected `desk` preset.

```sh
audiorouter param set "input_device=$INPUT_ID" output_device=@auto
audiorouter scene save desk --overwrite
```

This corresponds to changing **入力** and **出力** in the dashboard, then
choosing **上書き保存…**. The dashboard lists named copies alongside
their source presets. The CLI calls a named copy a scene. To make a new
one, use **別名で保存…** or `scene save night`, then select it with
`scene apply night`. Audio grants are separate from saved settings.

In the supplied presets, `@none` leaves input unassigned. `@auto` follows
the chosen microphone's verified headphone output or a uniquely paired
hardware endpoint. A separate explicit output takes precedence even when
disconnected. The `voice` preset can keep sending to Koe without the
headphone return. Adjust Pitch and Formant in the Koe panel and gain on the wire.

## Source and state

- `main.luau` returns a table with an optional `select(ctx)` and an optional
  `catalog(ctx)`. The latter returns a list of records with stable `id`,
  `label`, optional `enabled` and `reason`. IDs are preset file stems.
- `presets/<id>.luau` defines a dynamic preset. A static
  `presets/<id>.toml` can specify a `[graph]` including `[[graph.routes]]`.
  For a static copy send `preset.create` with `id` and `graph`.
- `scenes/<id>.toml` contains `preset = "voice"`, `version = 1` and a
  `[params]` table. Saving a scene leaves the current selection and startup
  choice unchanged. Use `--overwrite` to update an existing scene.
- `devices.toml` can define a `[roles]` table. Local `role bind` overrides
  those entries. The starter presets use `headset_mic` and `headset_out`
  as optional defaults. Scene values and live assignments take precedence.
  Other presets can choose their own defaults and field names.
  `virtual.toml` can contain `[[virtual_devices]]`.
- `dashboard.luau` overrides the bundled dashboard. Inspect its definition
  with `audiorouter view get dashboard --source --json` and its evaluated
  tree with `audiorouter view tree --json`.

Edits to preset source files remain pending until `config reload`.
Use `config check` to validate and `config plan` to inspect the proposed
changes. `config test --inventory FILE --json` evaluates the candidate
against a simulated inventory. In the repository, the
[headset example](https://github.com/gw31415/audiorouter/tree/main/examples/headset)
includes a duplex fixture. With that project as the configuration root,
`config test --inventory examples/headset/tests/duplex.json --json` should
select `quiet` and map channel 1 to channels 1 and 2 at −24 dB.
No assignment or authorization is needed for a preview.

The service stores the
accepted sources and the preceding revision in private state. Unplugging a
device evaluates the accepted sources again. Live parameters are scoped to
the scene or preset, can be discarded with `live reset`, and do not survive
a restart. Replacing a scene or changing its source preset clears affected
live overrides. Unrelated live changes remain. Use `selection auto` to resume automatic selection immediately.
Use `startup set auto` for future launches.

## Saving edited processor routes

With a processor preset active, apply pending wiring before running
`audiorouter scene save desk_mix`. This saves the applied engine settings
and routes alongside the parameters. Pending routes are excluded.
`audiorouter scene apply desk_mix` runs the original preset first. The
service restores the routes only when its device aliases, roles, route
structure and processor bindings still match. Selecting the preset
directly returns to its own routing.

The optional `[overlay]` table contains a generated `base` fingerprint,
`[overlay.engine]`, a device-name to boolean `[overlay.limiters]` table and
`[[overlay.routes]]` entries. Edit channels or
unbound levels there, then review `config plan` before `config reload`.
Bound gain and mute values follow the preset parameters. The scene cannot
supply its own processor lease, role mapping, or grants. Keep the managed
send and use exact `id:` references for additional endpoints. Additional
physical outputs must be verified headphones.

If the preset topology changes or an added physical output becomes unsafe,
the scene suspends its routes and retries on inventory changes. Inspect
`data.snapshot.reason` in `status --json`. For intentional changes to the
preset topology, reapply the preset, edit its wiring and save the scene
again. Missing endpoints and unapproved routes still require reconnection
and explicit grants as usual.

## A dynamic form with custom field names

Save this as `presets/listen.luau`. The form uses the same device picker
for any device parameter, with choices supplied by the inventory and preset.
Changing `mode` reveals or hides the level control. The graph independently
checks channel counts and headphone capability before creating a route.

```lua
return {
    version = 1,
    label = "Listen",
    params = function(ctx)
        return {
            talkback = {
                type="device", label="Microphone", direction="input",
                default="@none", choices={{id="@none", label="Choose input"}},
            },
            cue = {
                type="device", label="Headphones", direction="output", channels=2,
                default="@none", choices={{id="@none", label="Choose output"}},
                accept=function(d) return d.safeMonitor == true end,
            },
            mode = {
                type="enum", label="Mix", default="quiet",
                options={{id="quiet", label="Quiet"}, {id="manual", label="Manual"}},
            },
            trim = {type="number", label="Level", min=-60, max=0,
                    step=1, default=-18, unit="dB"},
            silence = {type="boolean", label="Mute", default=true},
        }
    end,
    form = function(ctx, p)
        return {trim={visible=p.mode=="manual"}}
    end,
    build = function(ctx, p)
        local g = ctx:graph()
        local mic, phones = ctx:device(p.talkback), ctx:device(p.cue)
        if mic and (mic.maxInputChannels or 0) >= 1 and phones
           and phones.safeMonitor == true and (phones.maxOutputChannels or 0) >= 2 then
            g:route("listen", ctx:input("source", mic.id), ctx:output("cue", phones.id), {
                channels={{1,1},{1,2}}, mute=g:bind("silence"),
                gain_db=p.mode=="manual" and g:bind("trim") or -24,
            })
        else
            g:inactive("listen", "endpoints_missing")
        end
        return g
    end,
}
```

```sh
audiorouter config check
audiorouter config reload
audiorouter preset form listen --set mode=manual --json
audiorouter preset apply listen --set mode=manual --set trim=-20
```

The preset starts muted with unassigned endpoints. Choose device option
IDs with `param set "talkback=$INPUT_ID" "cue=$OUTPUT_ID"`. Check the route
and grant only the intended pair before unmuting. To select this preset
automatically, a minimal `main.luau` is
`return {select=function(ctx) return ctx:preset("listen") end}`.

Channels are one-based pairs. The graph and form share the binding for
`trim` in manual mode. A static `params` table works as well as a function.
Supported types are number, integer, boolean, string, enum, multiselect, device and matrix.
A device holds an endpoint ID. Optional `direction` (input or output) and
`channels` (minimum count) filter the available choices. Disconnected
saved IDs stay selected with `unavailable=true`. New assignments must
match an available option. `accept(d)` filters inventory candidates.
`choices` adds named options with IDs beginning with `@`. It can be a list
or a function of `(ctx, p)`, for example to label the current automatic
output. The preset defines what those IDs mean. The resolved form exposes
a single `options` list. Set `locked=true` or `enabled=false` to reject
edits. Setting `visible=false` alone only hides the field.
A matrix holds a dense list of unique
one-based channel pairs such as `{{1,1},{1,2}}`. You can restrict the
dimensions with `input_channels` and `output_channels`. Each dimension
and the pair count must be between 1 and 4096.
An enum defines `options` as strings or records with `id` and `label`.
Use `group`, `order`, `widget`, `unit` and `label` as presentation hints.

The service evaluates text sources in a bounded Luau VM without filesystem
imports or process access. Each file may contain up to 512 KiB. Keep scripts
small and deterministic. A failed reload keeps the accepted configuration.
A broken dashboard falls back to the previous valid tree or the standard view.

## Minimal dashboard

To customize part of the existing tree, return
`ui.replace(ui.standard("dashboard"), "level", ui.field("gain",ref.edge.gain_db))`
from your view function. The replacement searches graph edge templates too,
rejects missing or ambiguous IDs, and switches to rendering the edited tree.


```lua
return function(ui,ref)
    return ui.column("voice",{
        ui.preset_picker("pick",ref.selection),
        ui.form("controls",ref.selection.form),
        ui.action("save","scene.save"),
    })
end
```

To replace one slot, pass `ui.standard("dashboard")`, its component ID
and your replacement component to `ui.replace`. Preview with
`audiorouter view preview --stdin < dashboard.luau`, apply with
`audiorouter view set --stdin < dashboard.luau`, or restore the bundled
view with `audiorouter view reset`.

## macOS virtual endpoints

Use a stable logical ID for each endpoint. The local registry assigns a
device UUID, allowing display names to change independently of the ID.
The AudioRouter driver is required to publish endpoints.

```toml
[[virtual_devices]]
id = "stream"
name = "Stream"
channels = 2
low_latency = true
```

`virtual list` reads the declarations. `virtual publish` sends the current
`virtual.toml` to the driver. The commands `virtual create stream --name
Stream --channels 2`, `virtual update stream --name Broadcast` and
`virtual remove stream` update the file as well. Use `driver status` to
inspect availability. Binding endpoints to roles and approving their audio
routes are separate steps.

### Preset virtual devices

Inside a Luau preset's `build`, declare endpoints only while needed.
For example, if your graph `g` already sends a microphone to a connected
Koe processor `fx`, route its mono output to both channels of a virtual
input. This leaves the system output unchanged.

```lua
local voice = g:virtual("Voice", 2)
g:route("voice", fx.capture, voice, {channels = {{1, 1}, {1, 2}}})
```

`g:virtual(name, channels)` returns the device name for use as a route
endpoint. Use 1–16 channels and unique names across the preset and
`virtual.toml`. The combined limit is 32 devices. Preset declarations
leave the file unchanged. Guard declarations with availability checks
when the mix requires specific hardware.

To keep a device available while a microphone is unplugged or no apps
are selected, declare it before any early returns. Preview
`preset_virtuals` with `config plan`. Select the published device as an
input in the receiving app or in System Settings → Sound → Input.
AudioRouter leaves macOS input and output preferences unchanged.

### Following the system input or output

Use `ctx.system.input` (`system:input`) as a source and
`ctx.system.output` (`system:output`) as a destination. For example,
send a processor's mono capture to the current stereo headphones.

```lua
local out = ctx:device(ctx.system.output)
if out.safeMonitor and out.maxOutputChannels >= 2 then
    g:route("listen", fx.capture, ctx.system.output, {channels = {{1, 1}, {1, 2}}})
else
    g:inactive("listen", "headphones_unconfirmed")
end
```

A directional `device` parameter offers its matching logical endpoint.
Use the logical ID as the parameter default to follow system changes, or
select a physical ID to pin that side independently. A logical row in
`ctx.devices` reports the current endpoint in `resolvedId` and
`resolvedName`. When `unavailable` is true, the row has zero channels.
Guard routes in `build` even when the picker has an `accept` filter.
For example, check `ctx:device(row.resolvedId)` when available to avoid
feeding a virtual mix back into itself. To simulate a switch with
`config test`, mark physical rows in `inventory.all` with
`isDefaultInput` or `isDefaultOutput`.

### Selected application audio

Use `ctx.applications` for the running application list. Each entry
contains a bundle ID in `id` and a display name in `label`. A
`multiselect` parameter holds a list of distinct option IDs. Previously
selected apps stay listed while unavailable and can be deselected.
New selections must match offered options.

```lua
return {
    params = function(ctx)
        return { apps = {
            type = "multiselect", label = "音声を共有するアプリ",
            options = ctx.applications, default = {},
        } }
    end,
    build = function(ctx, p)
        local g = ctx:graph()
        local mix = g:virtual("Mix", 2)
        if #p.apps > 0 then
            local source = g:application(g:bind("apps"))
            g:route("music", source, mix, {channels = {{1, 1}, {2, 2}}})
        end
        return g
    end,
}
```

This example starts with no apps selected and no capture route. It
requires macOS 14.2 or later and the AudioRouter virtual device driver.
Select running apps in the preset or pass their bundle IDs as a JSON
array. Replace the example ID with an offered ID from `param list`.

```sh
audiorouter param list --json
audiorouter param set 'apps=["com.example.Player"]'
audiorouter status --json
```

Verify the route from `app:selected` to `Mix` before running
`audiorouter policy grant music` if approval is required. The grant
covers that selector and destination pair across selection changes.
Allow macOS audio capture when prompted. Check `app_capture` in
`status --json` for pending playback or permission errors.

Use a live selection or a saved scene. A nonempty preset default cannot
authorize capture. Bind one stereo source directly to the selected IDs
and route it exactly once to a virtual device declared by this preset.
Select `Mix` in the receiving app. The `app:` prefix is reserved. If an app quits, its bundle
ID stays selected so capture can resume when it plays again. There is
no fallback to system audio. Run `audiorouter param set 'apps=[]'` to
clear the live selection. Update any saved scene separately if it
should also start empty.

On macOS, AudioRouter guards against sending a call's audio back into
its own microphone. When an app starts reading the mix, AudioRouter
hides it from the list and removes it from the live selection. Other
selected apps continue playing into the mix. Once the app stops reading
the mix, select it again to resume sharing its audio. This check cannot
detect a call using another microphone or distinguish individual tabs
in the same browser.
