return function(definition, standard)
    local ui = {}
    local containers = {column=true,row=true,tabs=true,split=true,dialog=true}
    local components = {graph=true,port=true,meter=true,channel_matrix=true,device_picker=true,
        preset_picker=true,scene_picker=true,form=true,field=true,list=true,action=true,preview=true}
    local function reference(path)
        return setmetatable({path=path}, {__index=function(_,k)
            return reference(path == "" and k or path.."."..k)
        end})
    end
    local ref = reference("")
    function ui.standard(name)
        assert(name=="dashboard")
        return standard(ui,ref)
    end
    function ui.replace(node,id,replacement)
        local found=false
        local function visit(n,d)
            assert(d<32,"view too deep")
            if n.id==id then
                assert(not found,"ambiguous component "..id)
                found=true
                return replacement
            end
            for i,c in ipairs(n.children or {}) do n.children[i]=visit(c,d+1) end
            if n.options and n.options.edge then n.options.edge=visit(n.options.edge,d+1) end
            return n
        end
        local result=visit(node,1)
        assert(found,"missing component "..id)
        -- Render the edited tree instead of the standard compact presentation.
        if result.options then result.options.compact=nil end
        return result
    end
    setmetatable(ui,{__index=function(_,kind)
        assert(containers[kind] or components[kind],"unknown component "..kind)
        return function(id,a,b)
            local n = {kind=kind,id=id}
            if containers[kind] then
                n.children=b or a
                if b then n.options=a end
            elseif kind=="action" then n.action=a
            else n.ref=a.path; n.options=b end
            return n
        end
    end})
    local tree=definition(ui,ref)
    local count=0
    local function check(n,d)
        count+=1
        assert(d<32 and count<=512,"view too large")
        assert(type(n.id)=="string" and #n.id>0 and (components[n.kind] or containers[n.kind]),"invalid component")
        if n.kind=="action" then
            assert(table.find({"draft.apply","draft.discard","scene.save","selection.auto","live.reset","engine.pause","engine.resume","panic","config.reload"},n.action),"invalid action")
        elseif components[n.kind] then
            assert(table.find({"selection","selection.form","focus.form","focus.channels","graph","engine","devices","diagnostics","draft.diff","logs","edge.gain_db","edge.mute","meters"},n.ref) or string.match(n.ref,"^params%.[%w_-]+$"),"invalid reference")
        end
        local ids={}
        for _,c in ipairs(n.children or {}) do
            assert(not ids[c.id],"duplicate component id"); ids[c.id]=true; check(c,d+1)
        end
        if n.options and n.options.edge then check(n.options.edge,d+1) end
    end
    check(tree,1)
    return tree
end
