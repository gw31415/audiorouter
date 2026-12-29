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
`scene apply night`. Applying a scene can start audio immediately.

In the supplied presets, `@none` leaves input unassigned. `@auto` follows
the chosen microphone's verified headphone output or a uniquely paired
hardware endpoint. A separate explicit output takes precedence even when
disconnected. The `voice` preset can keep sending to Koe without the
headphone return. Adjust Pitch and Formant in the Koe panel and levels on Gain cards.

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

Deleting an unused preset with `preset delete ID` or the dashboard removes it
from the catalog immediately. Presets in use by a scene, the current selection,
or the startup setting must be unlinked first. Direct source file edits remain
pending until `config reload`.
Use `config check` to validate and `config plan` to inspect the proposed
changes. `config test --inventory FILE --json` evaluates the candidate
against a simulated inventory. In the repository, the
[headset example](https://github.com/gw31415/audiorouter/tree/main/examples/headset)
includes a duplex fixture. With that project as the configuration root,
`config test --inventory examples/headset/tests/duplex.json --json` should
select `quiet` and map channel 1 to channels 1 and 2 at −24 dB.
The preview does not open audio streams.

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
supply its own processor lease or role mapping. Keep the managed
send and use exact `id:` references for additional endpoints. Additional
physical outputs must be verified headphones.

If the preset topology changes or an added physical output becomes unsafe,
the scene suspends its routes and retries on inventory changes. Inspect
`data.snapshot.reason` in `status --json`. For intentional changes to the
preset topology, reapply the preset, edit its wiring and save the scene
again. Routes waiting for missing devices can resume on reconnection.

## Assigning device roles

Open 「設定」 → 「機器の役割」. Choose an existing role or enter a new key
such as `headset_mic`. Choose a device and confirm its ID. The local
override persists in the service's accepted state across restarts. It
leaves `devices.toml` unchanged. 「上書きを解除」 restores the file value,
or leaves the role unset if there is none. Disconnected IDs stay listed.
A matching display name does not replace a missing ID.

A role affects only presets that reference it. If a preset uses the role
as a default, a live or saved device selection takes priority. Changing
a role used directly in routing or automatic selection can immediately
change the active output. Review the confirmation before applying it.

## Editing additional parameters

「現在のプリセットを調整…」 shows the visible controls declared by the
preset. It is omitted when there are none. Locked and disabled fields
remain read-only. Use `audiorouter param list --json` to inspect the
preset’s parameter IDs, including hidden fields.

Adjust pitch and formant on the Koe node. These changes are temporary.
「一時的な変更を取り消す…」 discards live parameter changes across the
preset. To discard only the starter preset’s voice adjustments, run
`audiorouter processor reset voice_fx`. Use 「別名で保存…」 or
「上書き保存…」 to save current values, including voice settings,
along with the applied wiring.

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
                nodes={g:gain("trim", p.mode=="manual" and g:bind("trim") or -24)},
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
IDs with `param set "talkback=$INPUT_ID" "cue=$OUTPUT_ID"`. Check the input and output
before unmuting. To select this preset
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
`ui.replace(ui.standard("dashboard"), "mute", ui.field("silence",ref.edge.mute))`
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
The VirtualMix driver is required to publish endpoints.

```toml
[[virtual_devices]]
id = "stream"
name = "Stream"
channels = 2
low_latency = true
limiter = true
```

Set `input_only = true` to publish a microphone without a public playback
endpoint (VirtualMix.driver). AudioRouter writes to a hidden
companion device using the same clock and sample buffer. The mix remains a
destination in the patchbay. Other apps can select the microphone, including
browsers using echo cancellation. The hidden sink is not an access control.
The default is duplex. Stop clients and temporarily change any system default
using the device before changing modes. The ID and UID are preserved.

The optional `limiter` setting defaults to `false`. Change LIM when creating
or editing the device. It applies once to the combined output for that UID
across all presets and scenes. A scene's `overlay.limiters` cannot override
the shared setting. A system output routed to a virtual device uses its LIM
setting and resumes its own setting when switched back to physical hardware.

`virtual list` shows the shared published devices. `virtual publish` sends the current
`virtual.toml` to the driver. The commands `virtual create stream --name
Stream --channels 2`, `virtual update stream --name Broadcast` and
`virtual remove stream` update the file as well. Use `driver status` to
inspect availability. You can bind published endpoints to roles.

### Using a published device in a preset

Create the device once with `audiorouter virtual create stream --name Stream
--channels 2` or publish the file above. All presets and scenes share the
same devices. With a connected Koe processor `fx`, route its mono output
to both channels of the published input.

```lua
local stream = g:virtual("stream")
g:route("voice", fx.capture, stream, {channels = {{1, 1}, {1, 2}}})
```

`g:virtual(id)` returns the stable logical ID. For labels use
`ctx:virtualName(id)`, which returns the published display name or
`nil` if missing. Renaming a device preserves the ID and wiring. The published
device determines the actual channel count.

Use `ctx.virtualDevices` to enumerate the shared published devices in file
order. This read-only list contains `id`, `name` and `channels`. For a
stereo picker, offer IDs with at least two channels. Keep any saved missing
ID in the form options and mark it unavailable. Changing an active destination can redirect audio immediately.

Inspect `virtual_refs` with `config plan`. A missing ID leaves its routes
unavailable even if another device has the same display name. Selecting
a preset, editing parameters, reloading or rolling back a configuration
never creates or removes a device. Publish pending edits to `virtual.toml`
explicitly. Select the published device as an input in the receiving app
or in System Settings → Sound → Input. AudioRouter leaves macOS input and
output preferences unchanged.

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

Create an input in [AppCapture](../guide/installation.md#appcapture-on-macos)
or the [dashboard](../guide/dashboard.md#app-audio-inputs). Each input has
two channels at 48 kHz and no output channels. AppCapture keeps the selected
applications per device. A scene stores wiring and parameter values.

For example, bind the role `music` to the input **アプリ音声** in
**設定 → 一般 → 機器の役割…**. Publish a stereo mix with ID `stream`
and display name **AU WET**. Inside a preset's build function, add these
routes to a graph with an existing Koe processor `fx`.

```lua
local mix = g:virtual("stream")
g:route("voice", fx.capture, mix, {channels = {{1, 1}, {1, 2}}})
if ctx.roles.music then
    g:route("music", ctx:input("music"), mix, {
        channels = {{1, 1}, {2, 2}}, nodes = {g:gain("trim", -6)}, mute = false,
    })
end
```

Select **AU WET** in the call app. Keep the music route outside any
microphone availability check if it should work without a microphone.
Bind a Gain device parameter with `g:gain("trim", g:bind("level"))`. Mute belongs to the connection.
Applying a preset or opening device settings can immediately restore
selected audio to an enabled route or direct reader. Muting one route leaves direct listeners and
other routes unaffected.

Renaming an input preserves its device ID. A same-name replacement needs
a new role assignment. AppCapture excludes selected players and helpers
whose input use would create a feedback loop. For example, a player
reading **AU WET** cannot join an input routed into that mix. It can
still join an independent input. Check which devices the player reads. Third-party
forwarding may escape detection.

Generic `multiselect` fields accept distinct string IDs from their
options. Saved choices stay visible when temporarily unavailable. They
do not select applications in AppCapture.
