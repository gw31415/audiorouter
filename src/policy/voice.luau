-- Roles seed defaults only. An explicit device ID remains selected across disconnects.
local function physical(ctx, id)
    local d = ctx:device(id)
    if id == ctx.system.input or id == ctx.system.output then
        return d and not d.unavailable and ctx:device(d.resolvedId) or nil
    end
    return d
end

local function selectable(d)
    local uid = d.uid or d.id:gsub("^coreaudio:", "")
    return uid ~= "Koe_UID" and not uid:match("^dev%.amas%.audiorouter%.")
        and not uid:match("^dev%.amas%.appcapture%.")
end

local function source(d)
    return selectable(d) and (d.maxInputChannels or 0) >= 1
end

local function safe(d)
    return selectable(d) and d.safeMonitor == true and (d.maxOutputChannels or 0) >= 1
end

local function monitor(ctx, p)
    local mic = physical(ctx, p.input_device)
    if not mic or not source(mic) then return nil, "input_missing" end
    local id = p.output_device
    if id == "@auto" then
        if safe(mic) then return mic end
        id = mic.monitorOutputId
        if not id then return nil, mic.monitorReason or "headphones_unconfirmed" end
    end
    local d = physical(ctx, id)
    if not d then return nil, "headphones_missing" end
    if not safe(d) then return nil, d.monitorReason or "headphones_unconfirmed" end
    return ctx:device(id)
end

return {
    version = 1,
    title = "通話",
    params = function(ctx)
        return {
            input_device = {
                type = "device", label = "入力", direction = "input", order = -2,
                default = ctx.roles.headset_mic or "@none", accept = function(d) return d.id == ctx.system.input or source(d) end,
                choices = {{id = "@none", label = "未選択"}},
            },
            output_device = {
                type = "device", label = "出力", direction = "output", order = -1,
                default = ctx.roles.headset_out or "@auto", accept = function(d) return d.id == ctx.system.output or safe(d) end,
                choices = function(ctx, p)
                    local out = monitor(ctx, {input_device = p.input_device, output_device = "@auto"})
                    local label = out and ("自動 · " .. (out.name or out.id)) or "自動"
                    return {{id = "@auto", label = label}}
                end,
            },
            pitch = {
                label = "Pitch", group = "声質", order = 1, widget = "knob", visible = false,
                type = "number", unit = "st", min = -12, max = 12, step = 0.1, default = 0,
            },
            formant = {
                label = "Formant", group = "声質", order = 2, widget = "knob", visible = false,
                type = "number", unit = "st", min = -12, max = 12, step = 0.1, default = 0,
            },
            send_db = {
                label = "入力ゲイン", visible = false, type = "number", unit = "dB",
                min = -60, max = 20, step = 0.5, default = 0,
            },
            send_mute = { label = "入力をミュート", type = "boolean", default = false, visible = false },
            return_mute = { label = "出力をミュート", type = "boolean", default = false, visible = false },
            monitor_db = {
                label = "出力ゲイン", visible = false, type = "number", unit = "dB",
                min = -60, max = 20, step = 0.5, default = -12,
            },
        }
    end,
    form = function(ctx, p)
        local output, reason = monitor(ctx, p)
        return {
            return_mute = { enabled = output ~= nil, reason = reason },
            monitor_db = { enabled = output ~= nil, reason = reason },
        }
    end,
    build = function(ctx, p)
        local g = ctx:graph({ sample_rate = 48000, buffer = "auto" })
        local mic = physical(ctx, p.input_device)
        -- Menu ownership follows the selected preset even without live I/O.
        local output, reason = monitor(ctx, p)
        local fx = g:processor("voice_fx", {
            device = "Koe", uid = "Koe_UID",
            monitor = output and "auto" or "off",
            params = { pitch = g:bind("pitch"), formant = g:bind("formant") },
        })
        if not mic or not source(mic) then
            g:inactive("send","input_missing")
            return g
        end
        g:route("send", ctx:input("headset_mic", p.input_device), fx.playback, {
            channels = {{1, 1}}, nodes = {g:gain("gain_send", g:bind("send_db"))}, mute = g:bind("send_mute"),
        })
        if output then
            g:route("return", fx.capture, ctx:output("headset_out", output.id), {
                channels = output.maxOutputChannels >= 2 and {{1, 1}, {1, 2}} or {{1, 1}},
                nodes = {g:gain("gain_return", g:bind("monitor_db"))}, mute = g:bind("return_mute"),
            })
        else
            g:inactive("return", reason)
        end
        return g
    end,
}
