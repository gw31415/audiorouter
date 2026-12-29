return function(main,presets,scenes,roles,inventory,selection,live,patch,preview,virtualNames,virtualDevices,classes)
    local ctx={devices=inventory.all or inventory, roles=roles}
    -- The runtime supplies the same trait and editor declarations as the native inventory.
    local Device = {}
    function Device:has(trait) return self.traits[trait] == true end
    function Device:isPublished() return self:has("Published") end
    function Device:isManaged() return self.managed == true end
    function Device:canInsert() return self:has("Through") end
    function Device:settingsUI() return self.editors end
    function Device:quickSettingsUI() return self.quick end
    local base = table.freeze({__index=table.freeze(Device)})
    function ctx:describeDevice(kind, instance, mixins)
        local spec = assert(classes[kind], "unknown device class")
        local traits,editors,quick = {},{},{}
        for _,key in ipairs(instance.quick or spec.quick) do
            assert(type(key)=="string" and #key>0 and not table.find(quick,key),"invalid quick control")
            table.insert(quick,key)
        end
        assert(#quick<=2,"a card supports up to two quick controls")
        local function inherit(c)
            for _,t in ipairs(c.traits) do traits[t]=true end
            for _,ui in ipairs(c.settings) do
                if not table.find(editors,ui) then table.insert(editors,ui) end
            end
        end
        inherit(spec)
        for _,k in ipairs(mixins or {}) do inherit(assert(classes[k],"unknown device mixin")) end
        local public = instance.published
        if public==nil and mixins then
            assert(not (table.find(mixins,"Published") and table.find(mixins,"Internal")),"conflicting visibility")
            if table.find(mixins,"Published") then public=true elseif table.find(mixins,"Internal") then public=false end
        end
        if public==nil then public=table.find(spec.traits,"Published")~=nil end
        traits.Published=public or nil
        traits.Internal=not public or nil
        return table.freeze(setmetatable({id=instance.id,kind=kind,managed=instance.managed==true or (instance.managed==nil and spec.managed==true),traits=table.freeze(traits),
            quick=table.freeze(quick),editors=table.freeze(editors),symbol=spec.symbol},base))
    end
    -- Preserve the wire format: behavior is inherited rather than serialized into the graph.
    local function attach(d,kind,mixins,visible,quick)
        local descriptor=ctx:describeDevice(kind,{id=d.id,published=visible,quick=quick,managed=d.managed},mixins)
        return setmetatable(d,table.freeze({__index=descriptor}))
    end
    local published={}
    for i,d in ipairs(virtualDevices) do
        published[i]=table.freeze(attach({id=d.id,name=d.name,channels=d.channels,published=d.published,input_only=d.input_only},"virtual",nil,d.published))
    end
    ctx.virtualDevices=table.freeze(published)
    function ctx:virtualName(id) return virtualNames[id] end
    ctx.system=table.freeze({input="system:input", output="system:output"})
    local function device(role) return roles[role] or role end
    local byId={}
    for _,d in ipairs(ctx.devices) do
        if type(d)=="table" and d.id then
            local kind=d.physical==false and "provider" or "hardware"
            if d.uid=="Koe_UID" then kind="koe" elseif type(d.uid)=="string" and string.match(d.uid,"^dev%.amas%.appcapture%.") then kind="capture" end
            local visible=d.published
            if kind=="koe" and visible==nil then visible=true end
            for _,v in ipairs(published) do
                if v.name==d.name and type(d.uid)=="string" and
                    (string.match(d.uid,"^dev%.amas%.virtualmix%.") or string.match(d.uid,"^dev%.amas%.audiorouter%.")) then
                    kind,visible="virtual",v.published
                    break
                end
            end
            byId[d.id]=attach(table.clone(d),kind,nil,visible)
        end
    end
    function ctx:device(id)
        if byId[id] then return byId[id] end
        for _,d in ipairs(self.devices) do
            if type(d)=="table" and d.id==id then return d end
        end
    end
    function ctx:available(role,direction)
        local id=device(role)
        for _,d in ipairs(self.devices) do
            if d==id then return true end
            if type(d)=="table" and (d.id==id or (not roles[role] and not d.id and d.name==id)) then
                if d.unavailable then return false end
                if direction=="input" then return (d.maxInputChannels or 0)>0 end
                if direction=="output" then return (d.maxOutputChannels or 0)>0 end
                return true
            end
        end
        return false
    end
    local endpoints={}
    local function endpoint(role,dir,id)
        id=id or roles[role]
        if not id then return role end
        assert(type(id)=="string" and id~="","invalid device id")
        if id==ctx.system[dir] then return id end
        local alias=dir..":"..role
        assert(not endpoints[alias] or endpoints[alias]=="id:"..id,"conflicting endpoint alias")
        endpoints[alias]="id:"..id
        return alias
    end
    function ctx:input(role,id) return endpoint(role,"input",id) end
    function ctx:output(role,id) return endpoint(role,"output",id) end
    function ctx:channels(role,dir)
        for _,d in ipairs(self.devices) do
            if type(d)=="table" and d.id==device(role) then
                return (dir=="input" and d.maxInputChannels or d.maxOutputChannels) or 0
            end
        end
        return 0
    end
    function ctx:scene(id) return {scene=id} end
    function ctx:preset(id) return {preset=id} end
    function ctx:idle(reason) return {reason=reason} end
    assert(type(main)=="table" and (main.api==nil or main.api==1),"unsupported main API")
    local list,sceneList={},{}
    if main.catalog then list=main.catalog(ctx) else
        for id,p in pairs(presets) do table.insert(list,{id=id,label=p.label or p.title or id}) end
        table.sort(list,function(a,b) return a.id<b.id end)
    end
    local offered={}
    for _,entry in ipairs(list) do
        assert(presets[entry.id] and not offered[entry.id],"invalid catalog id")
        offered[entry.id]=entry
    end
    for id,s in pairs(scenes) do
        local needsFX=s.fx~=nil or s.required_output_fx~=nil
        if type(s.overlay)=="table" and s.overlay.node_patch~=nil then
            assert(s.version==3 and type(s.overlay.node_patch)=="table","unsupported node patch version")
        else
            assert((needsFX and s.version==2) or (not needsFX and (not s.version or s.version==1)),"unsupported scene version")
        end
        assert(presets[s.preset],"missing preset for "..id)
        table.insert(sceneList,{id=id,preset=s.preset})
    end
    table.sort(sceneList,function(a,b) return a.id<b.id end)
    -- A template with one saved scene can also be the target of an old selection.
    local templates={}
    for _,entry in ipairs(sceneList) do
        if presets[entry.preset].scene_only then
            templates[entry.preset]=templates[entry.preset] and true or entry.id
        end
    end
    if next(templates) then
        local visible={}
        for _,entry in ipairs(list) do
            if not templates[entry.id] then table.insert(visible,entry) end
        end
        list=visible
    end
    local chosen=selection
    if not chosen.preset and not chosen.scene and main.select then chosen=main.select(ctx) end
    if type(chosen)=="string" then chosen=ctx:preset(chosen) end
    if not chosen.scene and type(templates[chosen.preset])=="string" then
        chosen=ctx:scene(templates[chosen.preset])
    end
    local scene=chosen.scene and assert(scenes[chosen.scene],"unknown scene")
    local id=scene and scene.preset or chosen.preset
    local result={presets=list,scenes=sceneList,preset=id,scene=chosen.scene,reason=chosen.reason}
    if not id then assert(next(patch)==nil,"no preset selected"); return result end
    local choice=assert(offered[id],"preset not in catalog")
    assert(choice.enabled~=false and choice.available~=false,choice.reason or "unavailable preset")
    local p=presets[id]
    assert(not p.version or p.version==1 or p.version==2,"unsupported preset version")
    local key=chosen.scene and "scene:"..chosen.scene or "preset:"..id
    local fields=type(p.params)=="function" and p.params(ctx) or p.params or {}
    local values,form={},{}
    local overrides=live[key] or {}
    for k in pairs(patch) do assert(fields[k],"unknown parameter "..k) end
    local function channel(n,limit)
        return type(n)=="number" and n>=1 and n<=limit and n%1==0
    end
    local function matrix(v,f)
        local rows,cols=f.input_channels or 4096,f.output_channels or 4096
        assert(channel(rows,4096) and channel(cols,4096),"invalid matrix dimensions")
        assert(type(v)=="table" and #v>=1 and #v<=4096,"expected nonempty channel matrix")
        local seen,count={},0
        for i,pair in pairs(v) do
            count+=1
            assert(channel(i,#v) and type(pair)=="table" and channel(pair[1],rows) and channel(pair[2],cols),"invalid matrix channel")
            for j in pairs(pair) do assert(j==1 or j==2,"expected channel pair") end
            local index=(pair[1]-1)*cols+pair[2]
            assert(not seen[index],"duplicate channel pair")
            seen[index]=true
        end
        assert(count==#v,"sparse channel matrix")
    end
    local function devices(v,f,values)
        assert(type(v)=="string" and v:find("%S") and not v:find("%c"),"expected device id")
        local direction=f.direction
        assert(direction==nil or direction=="input" or direction=="output","invalid direction")
        assert(channel(f.channels or 1,4096),"invalid channel count")
        local options={}
        local choices=type(f.choices)=="function" and f.choices(ctx,values) or f.choices or {}
        for _,choice in ipairs(choices) do
            assert(type(choice.id)=="string" and choice.id:match("^@%S+$") and type(choice.label)=="string","invalid device choice")
            table.insert(options,choice)
        end
        for _,d in ipairs(ctx.devices) do
            if type(d)=="table" and d.id then
                local inputs,outputs=d.maxInputChannels or 0,d.maxOutputChannels or 0
                local available=direction=="input" and inputs or direction=="output" and outputs or math.max(inputs,outputs)
                local pending=d.unavailable and (d.id==ctx.system.input or d.id==ctx.system.output)
                    and (not direction or d.id==ctx.system[direction])
                if (pending or available>=(f.channels or 1)) and (not f.accept or f.accept(d)) then
                    local label=d.name or d.id
                    if d.id==ctx.system.input or d.id==ctx.system.output then
                        local name=type(d.resolvedName)=="string" and d.resolvedName or "未接続"
                        label ..= "（"..name.."）"
                    end
                    table.insert(options,{id=d.id,label=label})
                end
            elseif type(d)=="string" and not direction and not f.channels and not f.accept then
                table.insert(options,{id=d,label=d})
            end
        end
        return options
    end
    local previous={}
    for k,f in pairs(fields) do
        assert(type(k)=="string" and type(f)=="table","invalid field")
        local v=f.default
        local source="default"
        if scene and scene.params and scene.params[k]~=nil then v=scene.params[k];source="scene" end
        if overrides[k]~=nil then v=overrides[k];source="live" end
        previous[k]=v
        if patch[k]~=nil then v=patch[k];source="live" end
        assert(v~=nil,"missing "..k)
        local field=table.clone(f)
        if f.type=="number" or f.type=="integer" then
            assert(type(v)=="number" and math.abs(v)<math.huge and v>=(f.min or -math.huge) and v<=(f.max or math.huge), "out of range "..k)
            if f.type=="integer" then assert(v%1==0,"integer required") end
            if f.step then
                local steps=(v-(f.min or 0))/f.step
                assert(f.step>0 and math.abs(steps-math.round(steps))<0.00001,"invalid step "..k)
            end
        elseif f.type=="boolean" then assert(type(v)=="boolean","expected boolean "..k)
        elseif f.type=="enum" or f.type=="string" then assert(type(v)=="string","expected string "..k)
        elseif f.type=="multiselect" then
            assert(type(v)=="table","expected list "..k)
            local seen,count={},0
            for i,id in pairs(v) do
                assert(channel(i,#v) and type(id)=="string" and id~="" and not seen[id],"invalid selection "..k)
                seen[id]=true;count+=1
            end
            assert(count==#v,"sparse selection "..k)
            v=table.freeze(table.move(v,1,#v,1,{}))
        elseif f.type=="matrix" then matrix(v,f)
        elseif f.type=="device" then assert(type(v)=="string","expected device id")
        else error("unknown parameter type "..tostring(f.type)) end
        if f.type=="device" and f.disconnected=="@none" and patch[k]==nil and v~="@none" then
            local d=ctx:device(v)
            if not d or d.unavailable then
                field.disconnected_id=v
                v="@none"
            end
        end
        values[k]=v
        field.saved=scene~=nil and scene.params~=nil and scene.params[k]~=nil
        field.id=k;field.value=v;field.source=source;field.label=f.label or k
        table.insert(form,field)
    end
    table.freeze(values)
    local changes=p.form and p.form(ctx,values) or {}
    for k in pairs(changes) do assert(fields[k],"unknown form field "..k) end
    for _,f in ipairs(form) do
        if f.type=="device" then
            f.options=devices(f.value,f,values)
            f.accept=nil
            f.choices=nil
        end
        for k,v in pairs(changes[f.id] or {}) do
            assert(table.find({"visible","enabled","reason","options","group","label","order","widget","description","locked"},k),"invalid override "..k)
            assert(f.type~="device" or k~="options","device options follow inventory")
            f[k]=v
        end
        assert((f.enabled==nil or type(f.enabled)=="boolean") and (f.visible==nil or type(f.visible)=="boolean"),"invalid form condition")
        if not preview and patch[f.id]~=nil then assert(f.enabled~=false and f.locked~=true,"disabled "..f.id) end
        if f.type=="multiselect" then
            local seen={}
            f.options=table.move(f.options,1,#f.options,1,{})
            for _,option in ipairs(f.options) do
                local id=type(option)=="table" and option.id or option
                assert(type(id)=="string" and id~="" and not seen[id],"invalid option "..f.id)
                seen[id]=true
            end
            for _,id in ipairs(f.value) do
                if not seen[id] then
                    assert(patch[f.id]==nil or table.find(previous[f.id],id),"unknown option "..f.id)
                    table.insert(f.options,{id=id,label=id.."（利用不可）",unavailable=true})
                end
            end
        elseif f.type=="enum" or f.type=="device" then
            local found=false
            local seen={}
            for _,option in ipairs(f.options) do
                local name=type(option)=="table" and option.id or option
                assert(not seen[name],"duplicate option");seen[name]=true
                found=found or name==f.value
            end
            if not found and f.type=="device" and patch[f.id]==nil then
                -- A saved ID may be unplugged. Keep it selected, never choose a substitute.
                f.unavailable=true
                f.reason=f.reason or "device_unavailable"
            else assert(found,"unknown option "..f.id) end
        end
    end
    table.sort(form,function(a,b)
        if (a.order or 0)==(b.order or 0) then return a.id<b.id end
        return (a.order or 0)<(b.order or 0)
    end)
    result.params=values;result.form=form;result.key=key
    local processors,routes,inactive={},{},{}
    local seen={}
    local function unpackValue(v,bindings,name)
        if type(v)=="table" and v.binding then bindings[name]=v.binding;return values[v.binding] end
        return v
    end
    local outputEffects={}
    function ctx:graph(opts)
        opts=opts or {}
        local g={engine={sample_rate=opts.sample_rate,buffer_size=opts.buffer~="auto" and opts.buffer or nil},routes=routes}
        local methods={}
        function methods:bind(name) assert(fields[name],"unknown binding");return {binding=name} end
        function methods:virtual(id,...)
            assert(type(id)=="string" and select("#",...)==0,"expected one virtual ID")
            result.virtual_refs=result.virtual_refs or {}
            table.insert(result.virtual_refs,id)
            return id
        end
        function methods:processor(name,spec)
            local target=roles[name] or spec.device or name
            local uid=spec.uid or target
            local requested=target
            if roles[name] then target="id:"..requested end
            for _,d in ipairs(ctx.devices) do
                if type(d)=="table" and ((not roles[name] and d.uid==uid) or (roles[name] and d.id==requested and (not spec.uid or d.uid==spec.uid))) then
                    target=roles[name] and target or d.id or d.name;uid=d.uid or uid;break
                end
            end
            local params,bindings={},{}
            for k,v in pairs(spec.params or {}) do params[k]=unpackValue(v,bindings,k) end
            if spec.quick then
                for _,k in ipairs(spec.quick) do
                    assert(bindings[k] and fields[bindings[k]].type=="number","quick controls require numeric bindings")
                end
            end
            table.insert(processors,{id=name,device=target,uid=uid,params=params,bindings=bindings,quick=spec.quick,
                pitch=params.pitch or 0,formant=params.formant or 0,monitor=spec.monitor or "auto"})
            local kind=if uid=="Koe_UID" or bindings.pitch or bindings.formant then "koe" else "provider"
            return attach({playback=target,capture=target},kind,{"Effect"},true,spec.quick)
        end
        function methods:composite(name,ref,values)
            assert(type(name)=="string" and type(ref)=="table" and ref.id and ref.revision and ref.digest,"expected a pinned composite")
            local params={}
            for k,v in pairs(values or {}) do params[k]=unpackValue(v,{},k) end
            return attach({id=name,ref=ref,values=params},"nested",{"Effect"},false)
        end
        function methods:output_fx(alias,instance)
            assert(type(alias)=="string" and type(instance)=="table","expected output and composite")
            outputEffects[g]=outputEffects[g] or {}
            assert(not outputEffects[g][alias],"duplicate output FX")
            outputEffects[g][alias]=instance
        end
        function methods:gain(id,db)
            return {id=id,builtin="gain",gain_db=db}
        end
        function methods:route(name,from,to,spec)
            assert(not seen[name],"duplicate route");seen[name]=true
            local a,b,bindings={},{},{}
            for i,pair in ipairs(spec.channels) do a[i]=pair[1];b[i]=pair[2] end
            table.insert(routes,{id=name,from=from,to=to,composite=spec.composite,from_channels=a,to_channels=b,bindings=bindings,
                nodes=spec.nodes,gain_db=spec.gain_db,mute=unpackValue(spec.mute,bindings,"mute") or false})
        end
        function methods:inactive(name,reason) table.insert(inactive,{id=name,reason=reason}) end
        return setmetatable(g,{__index=methods})
    end
    result.graph=p.build and p.build(ctx,values) or p.graph or {routes=p.routes,engine=p.engine,devices=p.devices,virtual_devices=p.virtual_devices,output_fx=p.output_fx}
    -- Old daemons fail on g:output_fx, but ignore an unknown static graph key.
    if rawget(result.graph,"output_fx")~=nil then assert(p.version==2,"static output FX require preset version 2") end
    if outputEffects[result.graph] then result.graph.output_fx=outputEffects[result.graph] end
    if next(endpoints) then
        local graph=result.graph
        graph.devices=graph.devices or {}
        local aliases={}
        for _,route in ipairs(graph.routes or {}) do
            for _,alias in ipairs({route.from,route.to}) do
                if endpoints[alias] and not aliases[alias] then
                    table.insert(graph.devices,{name=alias,device=endpoints[alias]})
                    aliases[alias]=true
                end
            end
        end
        if #graph.devices==0 then graph.devices=nil end
    end
    -- Import old presets once at the source boundary. No edge level is
    -- exposed to the editor, snapshots or audio engine.
    for i,r in ipairs(result.graph.routes or {}) do
        local binding=r.bindings or {}
        if r.gain_db~=nil then
            assert(not r.nodes,"duplicate route devices")
            local v=r.gain_db
            local key=type(v)=="table" and v.binding or nil
            if key or v~=0 then
                local id="gain_"..(r.id or i)
                if #id>64 or id:find("[^%w_%-]") then id="trim_"..(i-1) end
                r.nodes={{id=id,builtin="gain",gain_db=v}}
            end
            r.gain_db=nil
        end
        if r.nodes then
            local devices={}
            for j,node in ipairs(r.nodes) do
                local n=table.clone(node)
                if type(n.gain_db)=="table" then
                    binding.nodes=binding.nodes or {}
                    n.gain_db=unpackValue(n.gain_db,binding.nodes,n.id)
                end
                devices[j]=n
            end
            r.nodes=#devices>0 and devices or nil
            r.bindings=binding
        end
    end
    result.processors=processors;result.routes=result.graph.routes;result.inactive=inactive
    return result
end
