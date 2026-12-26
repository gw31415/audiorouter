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
        "preset_virtuals",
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
    if let Some(src) = model.files.get("virtual.toml") {
        out["graph"]["virtual_devices"] = parse(src)?["virtual_devices"].clone()
    }
    let mut config: Config = serde_json::from_value(out["graph"].clone())?;
    let temporary = out["preset_virtuals"].as_array().unwrap();
    for device in temporary {
        config
            .virtual_devices
            .push(serde_json::from_value(device.clone())?);
    }
    let validated =
        audiorouter_core::validate_config(config).map_err(|e| anyhow!("{}", e.join("; ")))?;
    out["graph"] = json!(validated.config);
    out["configured_roles"] = configured_roles;
    out["role_overrides"] = json!(model.roles);
    out["roles"] = roles;
    out["selection"] = model.selection.clone();
    out["startup"] = model.startup.clone();
    overlay::restore(model, inventory, &mut out)?;
    validate_app_capture(&out)?;
    Ok(out)
}

fn validate_app_capture(snapshot: &Value) -> Result<()> {
    const ALIAS: &str = "app:selected";
    let graph = &snapshot["graph"];
    let capture = &snapshot["app_capture"];
    let reserved = |name: &Value| name.as_str().is_some_and(|n| n.starts_with("app:"));
    for v in graph["virtual_devices"].as_array().unwrap() {
        ensure!(!reserved(&v["name"]), "reserved application endpoint");
    }
    for d in graph["devices"].as_array().unwrap() {
        if reserved(&d["name"]) || reserved(&d["device"]) {
            ensure!(
                d["name"] == ALIAS && d["device"] == ALIAS && !capture.is_null(),
                "application endpoint must be declared and cannot be remapped"
            );
        }
    }
    if capture.is_null() {
        return Ok(());
    }
    let key = text(capture, "binding")?;
    let ids = capture["bundle_ids"]
        .as_array()
        .context("expected application list")?;
    ensure!(
        capture["alias"] == ALIAS
            && snapshot["params"][key] == capture["bundle_ids"]
            && snapshot["form"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["id"] == key
                    && f["type"] == "multiselect"
                    && f["value"] == capture["bundle_ids"]
                    && (f["source"] == "live" || f["source"] == "scene")),
        "invalid application binding"
    );
    let mut seen = std::collections::BTreeSet::new();
    for value in ids {
        let id = value.as_str().context("expected bundle ID")?;
        ensure!(
            id.len() <= 255
                && id.split('.').all(|part| !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
                && seen.insert(id.to_ascii_lowercase()),
            "invalid or duplicate bundle ID"
        );
    }
    let routes = graph["routes"].as_array().unwrap();
    let mut sources = routes.iter().filter(|r| r["from"] == ALIAS);
    let route = sources.next().context("missing application route")?;
    ensure!(
        !ids.is_empty()
            && sources.next().is_none()
            && routes.iter().all(|r| r["to"] != ALIAS)
            && route["from_channels"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| c == 1 || c == 2)
            && snapshot["preset_virtuals"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["name"] == route["to"]),
        "application capture requires a single route to a preset virtual device"
    );
    Ok(())
}
