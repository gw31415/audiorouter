use super::cache::program;
use super::*;
use mlua::{Function, Lua, LuaSerdeExt, Table, VmState};
use std::time::{Duration, Instant};

pub const STANDARD: &str = include_str!("dashboard.luau");
fn sandbox() -> Result<Lua> {
    let lua = Lua::new();
    lua.set_memory_limit(16 * 1024 * 1024)?;
    for name in [
        "require",
        "loadstring",
        "print",
        "warn",
        "collectgarbage",
        "os",
        "debug",
        "getfenv",
        "setfenv",
        "pcall",
        "xpcall",
        "coroutine",
    ] {
        lua.globals().set(name, mlua::Value::Nil)?;
    }
    lua.sandbox(true)?;
    let end = Instant::now() + Duration::from_millis(150);
    lua.set_interrupt(move |_| {
        if Instant::now() > end {
            Err(mlua::Error::runtime("policy time budget exceeded"))
        } else {
            Ok(VmState::Continue)
        }
    });
    Ok(lua)
}
fn load(lua: &Lua, name: &str, src: &str) -> Result<mlua::Value> {
    let env = lua.create_table()?;
    let mt = lua.create_table()?;
    mt.set("__index", lua.globals())?;
    mt.set("__metatable", false)?;
    env.set_metatable(Some(mt))?;
    Ok(program(lua, name, src, Some(env))?.call(())?)
}
// Count expanded references, not only unique tables. Reject cycles, sparse
// indices and large shared strings before crossing the serde boundary.
fn export(lua: &Lua, table: Table) -> Result<Value> {
    let check:Function=program(lua,"budget",r#"
        return function(t)
            local bytes,count=0,0
            local function visit(v,d)
                count+=1
                if type(v)=="string" then bytes+=#v end
                assert(bytes<2000000 and count<50000 and d<48,"result budget exceeded")
                if type(v)=="table" then
                    for k,x in next,v do
                        assert(type(k)=="string" or (type(k)=="number" and k>0 and k<=50000 and k%1==0),"invalid result key")
                        visit(k,d+1);visit(x,d+1)
                    end
                elseif type(v)=="number" then assert(math.abs(v)<math.huge,"invalid number") end
            end
            visit(t,0)
        end"#,None)?.call(())?;
    check.call::<()>(table.clone())?;
    Ok(lua.from_value(mlua::Value::Table(table))?)
}
pub fn view(src: &str) -> Result<Value> {
    let lua = sandbox()?;
    let compiler: Function = program(&lua, "view", include_str!("view.luau"), None)?.call(())?;
    let tree = compiler.call::<Table>((
        load(&lua, "dashboard.luau", src)?,
        load(&lua, "standard", STANDARD)?,
    ))?;
    export(&lua, tree)
}
fn parse(s: &str) -> Result<Value> {
    Ok(toml::from_str(s)?)
}
pub fn evaluate(model: &Model, inventory: &Value, patch: &Value, preview: bool) -> Result<Value> {
    let lua = sandbox()?;
    let inventory = &with_system_devices(inventory);
    let presets = lua.create_table()?;
    let scenes = lua.create_table()?;
    for (path, src) in &model.files {
        let Some((folder, name)) = path.split_once('/') else {
            continue;
        };
        if folder == "composites" {
            let def: audiorouter_core::composite::Definition = toml::from_str(src)?;
            ensure!(
                name == format!("{}-{}.toml", def.id, def.revision),
                "invalid composite filename"
            );
            audiorouter_core::composite::Instance {
                id: def.id.clone(),
                definition: def,
                values: Default::default(),
            }
            .compile()?;
            continue;
        }
        let id = valid(name.rsplit_once('.').context("invalid source path")?.0)?;
        ensure!(
            matches!(folder, "presets" | "scenes"),
            "invalid source directory"
        );
        let target = if folder == "presets" {
            &presets
        } else {
            &scenes
        };
        ensure!(!target.contains_key(id)?, "duplicate {folder}/{id}");
        let val = if name.ends_with(".luau") {
            load(&lua, path, src)?
        } else {
            {
                let data = parse(src)?;
                ensure!(
                    data.get("params").is_none_or(Value::is_object),
                    "expected params table in {path}"
                );
                lua.to_value(&data)?
            }
        };
        ensure!(val.is_table(), "expected table in {path}");
        target.set(id, val)?;
    }
    let main = load(
        &lua,
        "main.luau",
        model
            .files
            .get("main.luau")
            .map_or("return {}", String::as_str),
    )?;
    let mut roles = model
        .files
        .get("devices.toml")
        .map(|s| parse(s))
        .transpose()?
        .unwrap_or(json!({}));
    if roles.get("roles").is_some() {
        roles = roles["roles"].take()
    }
    ensure!(
        roles
            .as_object()
            .is_some_and(|r| r.values().all(Value::is_string)),
        "expected roles table of device IDs"
    );
    let configured_roles = roles.clone();
    for (k, v) in &model.roles {
        roles[k] = json!(v)
    }
    let eval: Function = program(&lua, "policy", include_str!("evaluate.luau"), None)?.call(())?;
    let published = model
        .files
        .get("virtual.toml")
        .map(|src| toml::from_str::<crate::virtual_config::File>(src))
        .transpose()?
        .unwrap_or_default();
    let mut devices = BTreeMap::new();
    let names = lua.create_table()?;
    let mut virtual_devices = Vec::new();
    for entry in published.virtual_devices {
        virtual_devices
            .push(json!({"id":entry.id,"name":entry.device.name,"channels":entry.device.channels,"published":entry.device.published,"input_only":entry.device.input_only}));
        names.set(entry.id.as_str(), entry.device.name.as_str())?;
        ensure!(
            devices
                .insert(entry.id, (entry.device, entry.limiter))
                .is_none(),
            "duplicate virtual ID"
        );
    }
    let result = eval.call::<Table>((
        main,
        presets,
        scenes,
        lua.to_value(&roles)?,
        lua.to_value(inventory)?,
        lua.to_value(&model.selection)?,
        lua.to_value(&model.live)?,
        lua.to_value(patch)?,
        preview,
        names,
        lua.to_value(&virtual_devices)?,
        lua.to_value(&crate::device::Device::classes())?,
    ))?;
    let mut out = export(&lua, result)?;
    ensure!(out.is_object(), "invalid result");
    for key in [
        "presets",
        "scenes",
        "form",
        "routes",
        "processors",
        "inactive",
        "virtual_refs",
    ] {
        if out[key].is_null() || out[key] == json!({}) {
            out[key] = json!([])
        }
        ensure!(out[key].is_array(), "invalid {key}");
    }
    if out["params"].is_null() {
        out["params"] = json!({})
    }
    if out["graph"].is_null() {
        out["graph"] = json!({})
    }
    ensure!(out["graph"].is_object(), "expected graph table");
    ensure!(out["params"].is_object(), "expected parameter table");
    for field in ["processors", "routes", "form", "presets", "scenes"] {
        ensure!(
            out[field]
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_object)),
            "expected object entries in {field}"
        );
    }
    let mut processors = std::collections::BTreeSet::new();
    let mut control_uids = std::collections::BTreeSet::new();
    for row in out["processors"].as_array().unwrap() {
        let id = text(row, "id")?;
        ensure!(processors.insert(id), "duplicate processor id: {id}");
        let uid = text(row, "uid")?;
        ensure!(control_uids.insert(uid), "duplicate processor UID: {uid}");
    }
    for index in 0..out["form"].as_array().unwrap().len() {
        let field = &mut out["form"][index];
        if field["type"] == "multiselect" {
            let id = text(field, "id")?.to_owned();
            ensure!(
                patch.get(&id).is_none_or(Value::is_array),
                "expected list {id}"
            );
            for key in ["options", "default", "value"] {
                if field[key] == json!({}) {
                    field[key] = json!([]);
                }
                ensure!(field[key].is_array(), "expected list {id}.{key}");
            }
            if out["params"][&id] == json!({}) {
                out["params"][&id] = json!([]);
            }
        }
    }
    let mut ids = std::collections::BTreeSet::new();
    for (index, route) in out["routes"].as_array_mut().unwrap().iter_mut().enumerate() {
        if route.get("id").is_none() {
            route["id"] = json!(index.to_string());
        }
        let id = text(route, "id")?;
        ensure!(
            !id.trim().is_empty() && ids.insert(id.to_owned()),
            "invalid or duplicate route id {id}"
        );
    }
    if out["graph"]["routes"] == json!({}) {
        out["graph"]["routes"] = json!([])
    }
    // Bind only accepted source text. Never open a path or plug-in from a preset.
    let mut expanded = 0usize;
    if let Some(routes) = out["graph"].get_mut("routes").and_then(Value::as_array_mut) {
        for route in routes {
            let Some(fx) = route.get_mut("composite") else {
                continue;
            };
            expand(model, fx, &mut expanded)?;
        }
    }
    if let Some(outputs) = out["graph"].get("output_fx").cloned() {
        out["output_fx"] = outputs;
        for fx in out["graph"]["output_fx"]
            .as_object_mut()
            .context("expected output FX table")?
            .values_mut()
        {
            expand(model, fx, &mut expanded)?;
        }
    }
    let mut config: Config = serde_json::from_value(out["graph"].clone())?;
    // Static graph imports and Luau builds both carry references. Never
    // let a copied graph override publication metadata or channel counts.
    let mut references = out["virtual_refs"].take().as_array().unwrap().clone();
    references.extend(config.virtual_devices.drain(..).map(|v| json!(v.name)));
    let mut resolved = vec![];
    let mut seen = std::collections::BTreeSet::new();
    for reference in &references {
        let id = reference.as_str().context("expected virtual ID")?;
        ensure!(!id.starts_with("id:"), "reserved virtual ID");
        if !seen.insert(id) {
            continue;
        }
        let mut device = if let Some((d, limiter)) = devices.get(id) {
            resolved.push(json!({"id":id,"name":d.name,"channels":d.channels,"limiter":limiter}));
            d.clone()
        } else {
            resolved.push(json!({"id":id,"missing":true}));
            // Preserve wiring for offline devices. The daemon resolves only
            // published UIDs, never this ID as a hardware name.
            audiorouter_core::config::VirtualDeviceConfig {
                name: id.into(),
                channels: 16,
                low_latency: true,
                input_only: false,
                published: true,
            }
        };
        device.name = id.into();
        config.virtual_devices.push(device);
    }
    out["virtual_refs"] = json!(resolved);
    overlay::clear_virtual_limiters(&mut config);
    let validated =
        audiorouter_core::validate_config(config).map_err(|e| anyhow!("{}", e.join("; ")))?;
    out["graph"] = json!(validated.config);
    for (i, r) in validated.config.routes.iter().enumerate() {
        if !r.nodes.is_empty() {
            out["routes"][i]["nodes"] = json!(r.nodes);
        }
    }
    out["configured_roles"] = configured_roles;
    out["role_overrides"] = json!(model.roles);
    out["roles"] = roles;
    out["selection"] = model.selection.clone();
    out["startup"] = model.startup.clone();
    if let Some(scene) = out["scene"].as_str() {
        let data = parse(
            model
                .files
                .get(&scene_path(scene)?)
                .context("missing scene")?,
        )?;
        if let Some(required) = data.get("required_output_fx") {
            ensure!(
                output_pins(&out)?.as_ref() == Some(required),
                "conflict: scene output FX changed"
            );
        }
    }
    overlay::restore(model, inventory, &mut out)?;
    overlay::restore_fx(model, &mut out, &mut expanded)?;
    overlay::restore_nodes(model, &mut out, &mut expanded)?;
    Ok(out)
}

pub(super) fn expand(model: &Model, fx: &mut Value, expanded: &mut usize) -> Result<()> {
    let reference = &fx["ref"];
    let key = format!(
        "composites/{}-{}.toml",
        text(reference, "id")?,
        reference["revision"].as_u64().context("invalid revision")?
    );
    let src = model
        .files
        .get(&key)
        .context("missing composite revision")?;
    ensure!(
        files::hash(src) == text(reference, "digest")?,
        "composite digest mismatch"
    );
    *expanded += src.len();
    ensure!(*expanded <= 1024 * 1024, "composite expansion too large");
    let def: audiorouter_core::composite::Definition = toml::from_str(src)?;
    let values = if fx["values"] == json!([]) {
        json!({})
    } else {
        fx["values"].take()
    };
    *fx = json!({"id":text(fx,"id")?,"definition":def,"values":values});
    Ok(())
}

// Scene parameters can still drive controls. Pin only the instance and source,
// so changing a preset cannot silently turn a saved output into a dry one.
pub(super) fn output_pins(snapshot: &Value) -> Result<Option<Value>> {
    let Some(outputs) = snapshot["output_fx"].as_object() else {
        return Ok(None);
    };
    let mut pins = json!({});
    for (alias, instance) in outputs {
        pins[alias] = json!({"id":text(instance,"id")?,"ref":instance["ref"]});
    }
    Ok((!outputs.is_empty()).then_some(pins))
}

// Clients send expanded configs. Persist only references to accepted sources,
// the same shape consumed by the Luau evaluator and the static TOML loader.
pub(super) fn static_preset(model: &Model, cfg: &Config) -> Result<String> {
    let mut graph = json!(cfg);
    let pin = |fx: &mut Value| -> Result<()> {
        let definition = &fx["definition"];
        let key = format!(
            "composites/{}-{}.toml",
            text(definition, "id")?,
            definition["revision"]
        );
        let source = model
            .files
            .get(&key)
            .context("missing accepted FX source")?;
        let parsed: audiorouter_core::composite::Definition = toml::from_str(source)?;
        ensure!(json!(parsed) == *definition, "conflict: changed FX source");
        *fx = json!({"id":fx["id"],"ref":{"id":parsed.id,"revision":parsed.revision,"digest":files::hash(source)},"values":fx["values"]});
        Ok(())
    };
    for (i, row) in graph["routes"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .enumerate()
    {
        if !cfg.routes[i].nodes.is_empty() {
            row["nodes"] = json!(toml::Value::try_from(&cfg.routes[i].nodes)?);
        }
        if let Some(fx) = row.get_mut("composite") {
            pin(fx)?;
        }
    }
    if let Some(outputs) = graph.get_mut("output_fx").and_then(Value::as_object_mut) {
        for fx in outputs.values_mut() {
            pin(fx)?;
        }
    }
    let version = if cfg.output_fx.is_empty() { 1 } else { 2 };
    Ok(toml::to_string_pretty(
        &json!({"version":version,"graph":graph}),
    )?)
}

// Legacy graph forms drop unknown fields. Structural FX changes must use an
// explicit edit rather than silently replacing a processed cable with dry PCM.
pub(super) fn retain_static_fx(old: &str, new: &str) -> Result<()> {
    let old = parse(old)?;
    let before = old.get("graph").unwrap_or(&old);
    let new = parse(new)?;
    let after = &new["graph"];
    for (alias, fx) in before["output_fx"].as_object().into_iter().flatten() {
        ensure!(
            after["output_fx"][alias] == *fx,
            "conflict: retain output FX on {alias}"
        );
    }
    let mut matched = std::collections::BTreeSet::new();
    for row in before["routes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["composite"].is_object())
    {
        let (index, _) = after["routes"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .find(|(i, r)| {
                !matched.contains(i)
                    && r["from"] == row["from"]
                    && r["to"] == row["to"]
                    && r["composite"] == row["composite"]
            })
            .context("conflict: retain input FX")?;
        matched.insert(index);
    }
    Ok(())
}

#[cfg(test)]
mod device_tests {
    use super::*;
    #[test]
    fn luau_device_mixins_and_settings_are_composable() {
        let lua = sandbox().unwrap();
        let f: Function = lua.load(include_str!("evaluate.luau")).eval().unwrap();
        lua.globals().set("policy", f).unwrap();
        lua.globals()
            .set(
                "classes",
                lua.to_value(&crate::device::Device::classes()).unwrap(),
            )
            .unwrap();
        lua.load(r#"
            local main={select=function(ctx)
                assert(ctx:device("mic"):has("Physical"))
                assert(ctx.virtualDevices[1]:has("Internal"))
                local device=ctx:describeDevice("nested",{id="mix"},{"Effect","Published"})
                assert(device:has("Device") and device:has("Virtual") and device:has("Composite"))
                assert(device:has("Published") and device:has("Effect") and not device:has("Internal"))
                assert(table.concat(ctx:describeDevice("koe",{id="voice2"}):quickSettingsUI(),",")=="pitch,formant")
                assert(ctx:describeDevice("provider",{quick={"trim"}},{"Effect"}):quickSettingsUI()[1]=="trim")
                assert(ctx:describeDevice("gain",{id="trim"}):quickSettingsUI()[1]=="gain")
                assert(table.find(device:settingsUI(),"patchbay") and table.find(device:settingsUI(),"parameters"))
                return ctx:preset("check")
            end}
            policy(main,{check={build=function(ctx)
                local g=ctx:graph({sample_rate=48000})
                local fx=g:composite("bus",{id="a",revision=1,digest="test"},{})
                assert(fx:has("Composite") and fx:has("Internal") and rawget(fx,"traits")==nil)
                return g
            end}}, {}, {}, {all={{id="mic",physical=true}}}, {}, {}, {},false,{},{{id="bus",published=false}},classes)
        "#).exec().unwrap();
    }
}
