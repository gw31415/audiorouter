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
    version=1,
    label="入力 → 出力",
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
            gain_db={type="number",label="入力ゲイン",min=-60,max=20,step=0.5,default=-12,unit="dB"},
            muted={type="boolean",label="ミュート",default=false},
        }
    end,
    build = function(ctx,p)
        local g=ctx:graph()
        local output,reason=monitor(ctx, p)
        if output then
            g:route("record",ctx:input("headset_mic", p.input_device),ctx:output("headset_out", output.id),{
                channels=output.maxOutputChannels>=2 and {{1,1},{1,2}} or {{1,1}},nodes = {g:gain("gain_record", g:bind("gain_db"))},mute=g:bind("muted"),
            })
        else
            g:inactive("record",reason or "input_missing")
        end
        return g
    end,
}
