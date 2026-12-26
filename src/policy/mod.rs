//! Bounded Luau configuration and declarative dashboard evaluation.
//! All work runs on the control plane. Audio callbacks never enter the VM.
mod cache;
mod changes;
mod files;
mod overlay;
mod runtime;
mod system;
use anyhow::{Context, Result, anyhow, bail, ensure};
use audiorouter_core::Config;
use files::{Files, valid};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
pub use system::with_system_devices;

pub const OPS: &[&str] = &[
    "config.paths",
    "config.init",
    "config.show",
    "config.diff",
    "config.check",
    "config.test",
    "config.plan",
    "config.reload",
    "config.history",
    "config.rollback",
    "source.list",
    "source.read",
    "source.put",
    "source.delete",
    "role.list",
    "role.bind",
    "role.unbind",
    "role.explain",
    "preset.list",
    "preset.form",
    "preset.describe",
    "preset.apply",
    "preset.create",
    "preset.update",
    "preset.duplicate",
    "preset.delete",
    "scene.list",
    "scene.show",
    "scene.apply",
    "scene.save",
    "scene.rename",
    "scene.duplicate",
    "scene.delete",
    "param.list",
    "param.get",
    "param.set",
    "param.reset",
    "live.diff",
    "live.reset",
    "selection.show",
    "selection.auto",
    "startup.show",
    "startup.set",
    "processor.list",
    "processor.show",
    "processor.set",
    "processor.save",
    "processor.reset",
    "view.list",
    "view.describe",
    "view.tree",
    "view.get",
    "view.set",
    "view.validate",
    "view.preview",
    "view.reset",
];
#[derive(Clone, Serialize, Deserialize)]
struct Model {
    files: Files,
    roles: BTreeMap<String, String>,
    startup: Value,
    #[serde(skip)]
    selection: Value,
    #[serde(skip)]
    live: Value,
}
impl Default for Model {
    fn default() -> Self {
        Self {
            files: Files::new(),
            roles: BTreeMap::new(),
            startup: json!({}),
            selection: json!({}),
            live: json!({}),
        }
    }
}
#[derive(Clone)]
pub struct Policy {
    root: PathBuf,
    state: PathBuf,
    model: Model,
    inventory: Value,
    snapshot: Value,
    revision: u64,
    load_error: Option<String>,
    // A deleted source can be recreated byte-for-byte before adoption.
    retired: std::collections::BTreeSet<String>,
}
fn text<'a>(a: &'a Value, key: &str) -> Result<&'a str> {
    a[key].as_str().with_context(|| format!("expected {key}"))
}
fn form(s: &Value) -> Value {
    json!({"preset_id":s["preset"],"selection_generation":s["selection_generation"],"fields":s["form"],"params":s["params"]})
}
fn selected(s: &Value) -> Result<&str> {
    text(s, "key").context("no preset selected")
}
fn scene_path(id: &str) -> Result<String> {
    Ok(format!("scenes/{}.toml", valid(id)?))
}
fn processor<'a>(s: &'a Value, id: &str) -> Result<&'a Value> {
    s["processors"]
        .as_array()
        .and_then(|ps| ps.iter().find(|p| p["id"] == id))
        .context("unknown processor")
}
fn processor_state(s: &Value, id: &str) -> Result<Value> {
    let mut p = processor(s, id)?.clone();
    p["scene"] = s["scene"].clone();
    p["selection_generation"] = s["selection_generation"].clone();
    Ok(p)
}
fn shape(s: &Value) -> Value {
    let mut form = s["form"].clone();
    for field in form.as_array_mut().into_iter().flatten() {
        if let Some(obj) = field.as_object_mut() {
            obj.remove("value");
            obj.remove("source");
        }
    }
    let routes: Vec<_> = s["routes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            json!([
                r["id"],
                r["from"],
                r["to"],
                r["from_channels"],
                r["to_channels"]
            ])
        })
        .collect();
    json!([form, routes])
}
fn view_source(m: &Model) -> &str {
    m.files
        .get("dashboard.luau")
        .map_or(runtime::STANDARD, String::as_str)
}
impl Model {
    fn retire_scene(&mut self, id: &str) {
        if let Some(live) = self.live.as_object_mut() {
            live.remove(&format!("scene:{id}"));
        }
    }
    fn adopt_files(
        &mut self,
        candidate: Files,
        retired: &std::collections::BTreeSet<String>,
    ) -> Result<()> {
        // Live edits belong to a specific scene and preset definition. Keep
        // unrelated edits, including across a failed or preview-only reload.
        let unchanged =
            |path: &str| !retired.contains(path) && self.files.get(path) == candidate.get(path);
        let same_preset = |id: &str| {
            ["luau", "toml"]
                .iter()
                .all(|ext| unchanged(&format!("presets/{id}.{ext}")))
        };
        if let Some(live) = self.live.as_object_mut() {
            for key in live.keys().cloned().collect::<Vec<_>>() {
                let keep = if let Some(id) = key.strip_prefix("preset:") {
                    same_preset(id)
                } else if let Some(id) = key.strip_prefix("scene:") {
                    let path = scene_path(id)?;
                    if let Some(src) = candidate.get(&path).filter(|_| unchanged(&path)) {
                        let scene: Value = toml::from_str(src)?;
                        same_preset(text(&scene, "preset")?)
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !keep {
                    live.remove(&key);
                }
            }
        }
        self.files = candidate;
        Ok(())
    }
}
impl Policy {
    pub fn new(root: PathBuf, state: PathBuf) -> Self {
        let mut p = Self {
            root,
            state,
            model: Model::default(),
            inventory: json!({"all":[]}),
            snapshot: json!({}),
            revision: 0,
            load_error: None,
            retired: Default::default(),
        };
        let path = p.state.join("accepted.json");
        if path.exists() {
            match fs::read(&path)
                .map_err(anyhow::Error::from)
                .and_then(|b| Ok(serde_json::from_slice::<Model>(&b)?))
            {
                Ok(mut m) => {
                    m.selection = m.startup.clone();
                    m.live = json!({});
                    p.model = m
                }
                Err(e) => p.load_error = Some(e.to_string()),
            }
        }
        p
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn snapshot(&self) -> &Value {
        &self.snapshot
    }
    pub fn config(&self) -> Option<Config> {
        serde_json::from_value(self.snapshot["graph"].clone()).ok()
    }
    pub fn processors(&self) -> Value {
        self.snapshot["processors"].clone()
    }
    pub fn inventory(&mut self, devices: &Value) -> Result<(), String> {
        if &self.inventory == devices && self.snapshot.get("graph").is_some() {
            return Ok(());
        }
        let previous = std::mem::replace(&mut self.inventory, devices.clone());
        if let Err(e) = self.refresh() {
            self.inventory = previous;
            return Err(e.to_string());
        }
        Ok(())
    }
    fn refresh(&mut self) -> Result<()> {
        let m = self.model.clone();
        let s = runtime::evaluate(&m, &self.inventory, &json!({}), false)?;
        self.accept(m, s, false)?;
        if let Some(e) = &self.load_error {
            bail!("accepted configuration corrupt: {e}")
        }
        Ok(())
    }
    fn accept(&mut self, m: Model, mut s: Value, persist: bool) -> Result<()> {
        if view_source(&m) == view_source(&self.model) && self.snapshot.get("view").is_some() {
            s["view"] = self.snapshot["view"].clone();
            if let Some(e) = self.snapshot.get("view_error") {
                s["view_error"] = e.clone()
            }
        } else {
            s["view"] = match runtime::view(view_source(&m)) {
                Ok(v) => v,
                Err(e) => {
                    s["view_error"] = json!(e.to_string());
                    match self.snapshot.get("view") {
                        Some(prev) => prev.clone(),
                        None => runtime::view(runtime::STANDARD)?,
                    }
                }
            };
        }
        let generation = self.snapshot["selection_generation"]
            .as_u64()
            .unwrap_or_else(|| {
                use std::hash::{BuildHasher, RandomState};
                // New policy instance, including config.use. Keep generations safe for JSON clients.
                RandomState::new().hash_one("selection") & ((1u64 << 52) - 1)
            });
        let changed = s["key"] != self.snapshot["key"]
            || self.model.files != m.files
            || self.snapshot["roles"] != s["roles"]
            || shape(&s) != shape(&self.snapshot);
        s["selection_generation"] = json!(generation + u64::from(changed || generation == 0));
        if persist {
            let path = self.state.join("accepted.json");
            if path.exists() && self.load_error.is_none() {
                files::atomic(&self.state.join("previous.json"), &fs::read(&path)?)?
            }
            files::atomic(&path, &serde_json::to_vec(&m)?)?;
            self.load_error = None;
        }
        self.model = m;
        self.snapshot = s;
        self.revision += 1;
        Ok(())
    }
    pub fn call(&mut self, op: &str, args: &Value) -> Result<Value, String> {
        self.dispatch(op, args, None).map_err(|e| format!("{e:#}"))
    }
    pub fn reload_checked(&mut self, args: &Value, preview: &Value) -> Result<Value, String> {
        self.dispatch("config.reload", args, Some(preview))
            .map_err(|e| format!("{e:#}"))
    }
    fn dispatch(&mut self, op: &str, a: &Value, expected: Option<&Value>) -> Result<Value> {
        if a["dry_run"] == true
            && matches!(
                op,
                "config.init"
                    | "source.put"
                    | "source.delete"
                    | "preset.create"
                    | "preset.update"
                    | "preset.delete"
                    | "preset.duplicate"
            )
        {
            bail!("dry run unsupported for source edits")
        }
        let id = a["id"].as_str().unwrap_or("");
        let val = a["value"].as_str().or(a["name"].as_str()).unwrap_or("");
        let source = || {
            a["source"]
                .as_str()
                .or(a["content"].as_str())
                .or(a["value"].as_str())
                .context("missing source")
        };
        let root = &self.root;
        let s = &self.snapshot;
        let mut m = self.model.clone();
        let mut patch = a.get("set").cloned().unwrap_or(json!({}));
        ensure!(patch.is_object(), "expected set object");
        let mut persist = false;
        let mut staged: Option<(String, String, bool)> = None;
        let mut delete = None;
        if let Some(g) = a.get("selection_generation") {
            ensure!(g == &s["selection_generation"], "stale_form")
        }
        match op {
            "config.paths" => return Ok(json!({"root":root,"state":self.state})),
            "config.init" => {
                files::init(root)?;
                return Ok(json!({"root":root,"pending":true}));
            }
            "config.show" => return Ok(s.clone()),
            "config.history" => {
                return Ok(json!({"previous":self.state.join("previous.json").exists()}));
            }
            "config.rollback" => {
                m = serde_json::from_slice(&fs::read(self.state.join("previous.json"))?)?;
                m.selection = m.startup.clone();
                m.live = json!({});
                persist = true
            }
            "config.diff" | "config.check" | "config.test" | "config.plan" | "config.reload" => {
                m.adopt_files(files::collect(root)?, &self.retired)?;
                if op != "config.reload" {
                    let mut result = runtime::evaluate(
                        &m,
                        a.get("inventory").unwrap_or(&self.inventory),
                        &patch,
                        true,
                    )?;
                    if m.startup != json!({}) && m.startup != m.selection {
                        let mut startup = m.clone();
                        startup.selection = m.startup.clone();
                        startup.live = json!({});
                        runtime::evaluate(
                            &startup,
                            a.get("inventory").unwrap_or(&self.inventory),
                            &json!({}),
                            false,
                        )?;
                    }
                    changes::describe(self, &m, op, a, &mut result)?;
                    result["view"] = runtime::view(view_source(&m))?;
                    return Ok(result);
                }
                persist = true;
            }
            "source.list" => return Ok(json!(files::collect(root)?.keys().collect::<Vec<_>>())),
            "source.read" => {
                let src = files::read(root, id)?;
                return Ok(json!({"source":src,"path":root.join(id),"hash":files::hash(&src)}));
            }
            "source.put" => {
                let src = source()?;
                let token = a
                    .get("hash")
                    .map(|v| v.as_str().context("expected hash string"))
                    .transpose()?;
                files::put(root, id, src, token)?;
                return Ok(json!({"pending":true,"hash":files::hash(src),"path":root.join(id)}));
            }
            "source.delete" => {
                files::delete(
                    root,
                    id,
                    a["hash"]
                        .as_str()
                        .context("conflict: supply hash from source.read")?,
                )?;
                self.retired.insert(id.to_owned());
                return Ok(json!({"pending":true}));
            }
            "role.list" => return Ok(json!(m.roles)),
            "role.explain" => return Ok(json!({"role":id,"device":s["roles"][id]})),
            "role.bind" => {
                let device = a["device"].as_str().unwrap_or(val);
                ensure!(!device.is_empty(), "expected device id");
                m.roles.insert(valid(id)?.to_string(), device.to_string());
                persist = true
            }
            "role.unbind" => {
                m.roles.remove(valid(id)?);
                persist = true
            }
            "preset.list" => return Ok(s["presets"].clone()),
            "preset.describe" | "preset.form" | "preset.apply" => {
                ensure!(op != "preset.apply" || !id.is_empty(), "missing preset id");
                if !id.is_empty() && (op == "preset.apply" || s["preset"] != id) {
                    m.selection = json!({"preset":valid(id)?})
                }
                if op != "preset.apply" {
                    let mut preview = runtime::evaluate(&m, &self.inventory, &patch, true)?;
                    preview["selection_generation"] = s["selection_generation"].clone();
                    return Ok(form(&preview));
                }
            }
            "preset.create" | "preset.update" | "preset.duplicate" | "preset.delete" => {
                let exists = |key: &str| {
                    ["toml", "luau"]
                        .iter()
                        .any(|ext| root.join(format!("presets/{key}.{ext}")).exists())
                };
                valid(id)?;
                match op {
                    "preset.create" => ensure!(!exists(id), "preset already exists"),
                    "preset.update" => ensure!(exists(id), "unknown preset"),
                    "preset.duplicate" => ensure!(!exists(valid(val)?), "duplicate preset id"),
                    _ => {}
                }
                let expected = |path: &str| -> Result<Option<String>> {
                    if op == "preset.create" {
                        return Ok(None);
                    }
                    Ok(Some(files::hash(
                        m.files
                            .get(path)
                            .context("conflict: reload before editing preset")?,
                    )))
                };
                if let Some(graph) = a.get("graph") {
                    ensure!(
                        !root.join(format!("presets/{id}.luau")).exists(),
                        "cannot overwrite a dynamic preset with a static graph"
                    );
                    ensure!(
                        matches!(op, "preset.create" | "preset.update"),
                        "invalid graph operation"
                    );
                    let cfg: Config = serde_json::from_value(graph.clone())?;
                    // A static TOML graph has no processor declarations or bindings.
                    // Preserve unrelated graph imports, but never flatten a managed send.
                    for processor in s["processors"].as_array().into_iter().flatten() {
                        let endpoint = text(processor, "device")?;
                        let uid = text(processor, "uid")?;
                        for route in &cfg.routes {
                            let target = cfg
                                .devices
                                .iter()
                                .find(|d| d.name == route.to)
                                .map_or(route.to.as_str(), |d| d.device.as_str());
                            let raw = target.strip_prefix("id:").unwrap_or(target);
                            let managed = route.to == endpoint
                                || raw == endpoint.strip_prefix("id:").unwrap_or(endpoint)
                                || raw == uid
                                || self.inventory["all"].as_array().into_iter().flatten().any(
                                    |d| d["uid"] == uid && (d["id"] == raw || d["name"] == target),
                                );
                            ensure!(
                                !managed,
                                "processor_required: static presets cannot retain {uid}; use scene.save to preserve processor settings"
                            );
                        }
                    }
                    audiorouter_core::validate_config(cfg.clone())
                        .map_err(|e| anyhow!("{}", e.join("; ")))?;
                    let src = toml::to_string_pretty(&json!({"version":1,"graph":cfg}))?;
                    let path = format!("presets/{id}.toml");
                    files::put(root, &path, &src, expected(&path)?.as_deref())?;
                    return Ok(json!({"pending":true}));
                }
                let mut path = format!("presets/{}.luau", valid(id)?);
                if !root.join(&path).exists()
                    && (root.join(format!("presets/{id}.toml")).exists() || a["format"] == "toml")
                {
                    path = format!("presets/{id}.toml")
                }
                match op {
                    "preset.delete" => files::delete(
                        root,
                        &path,
                        &expected(&path)?.context("missing preset hash")?,
                    )?,
                    "preset.duplicate" => files::write(
                        root,
                        &format!(
                            "presets/{}.{}",
                            valid(val)?,
                            path.rsplit('.').next().unwrap()
                        ),
                        &files::read(root, &path)?,
                        false,
                    )?,
                    _ => files::put(root, &path, source()?, expected(&path)?.as_deref())?,
                }
                if op == "preset.delete" {
                    self.retired.insert(path);
                }
                return Ok(json!({"pending":true}));
            }
            "selection.show" => {
                return Ok(
                    json!({"selection":m.selection,"preset":s["preset"],"scene":s["scene"],"reason":s["reason"]}),
                );
            }
            "selection.auto" => m.selection = json!({}),
            "startup.show" => return Ok(m.startup),
            "startup.set" => {
                let (id, val) = if let Some(mode) = a["mode"].as_str() {
                    (mode, id)
                } else {
                    (id, val)
                };
                m.startup = match id {
                    "auto" => json!({}),
                    "preset" | "scene" => json!({(id):valid(val)?}),
                    _ => bail!("expected auto, preset or scene"),
                };
                let mut test = m.clone();
                test.selection = m.startup.clone();
                runtime::evaluate(&test, &self.inventory, &json!({}), true)?;
                persist = true
            }
            "scene.list" => return Ok(s["scenes"].clone()),
            "scene.show" => {
                return Ok(toml::from_str(
                    m.files.get(&scene_path(id)?).context("unknown scene")?,
                )?);
            }
            "scene.apply" => m.selection = json!({"scene":valid(id)?}),
            "scene.save" | "processor.save" => {
                let (target, data, replace) = if op == "processor.save" {
                    let path = scene_path(text(s, "scene")?)?;
                    let mut scene: Value =
                        toml::from_str(m.files.get(&path).context("unknown scene")?)?;
                    ensure!(
                        scene.is_object() && scene.get("params").is_none_or(Value::is_object),
                        "invalid scene"
                    );
                    for binding in processor(s, id)?["bindings"]
                        .as_object()
                        .context("unbound processor")?
                        .values()
                    {
                        let k = binding.as_str().context("invalid binding")?;
                        scene["params"][k] = s["params"][k].clone()
                    }
                    (path, scene, true)
                } else {
                    selected(s)?;
                    let mut data = json!({"preset":s["preset"],"version":1,"params":s["params"]});
                    overlay::save(&m, s, a.get("overlay"), &mut data)?;
                    m.retire_scene(id);
                    (
                        scene_path(id)?,
                        data,
                        a["replace"] == true || a["overwrite"] == true,
                    )
                };
                staged = Some((target, toml::to_string_pretty(&data)?, replace));
                persist = true
            }
            "scene.rename" | "scene.duplicate" | "scene.delete" => {
                let old = scene_path(id)?;
                let src = m.files.get(&old).context("unknown scene")?.clone();
                if op != "scene.delete" {
                    m.retire_scene(val);
                    staged = Some((scene_path(val)?, src, false))
                }
                if op != "scene.duplicate" {
                    ensure!(
                        m.startup["scene"] != id && s["scene"] != id,
                        "scene is in use"
                    );
                    m.retire_scene(id);
                    m.files.remove(&old);
                    delete = Some(old)
                }
                persist = true
            }
            "param.list" => return Ok(s["form"].clone()),
            "param.get" => return Ok(s["params"].get(id).context("unknown parameter")?.clone()),
            "param.set" => {
                if !id.is_empty() && a.get("value").is_some() {
                    patch[id] = a["value"].clone()
                }
                ensure!(patch != json!({}), "missing parameter")
            }
            "param.reset" | "live.reset" => {
                let key = selected(s)?;
                if id.is_empty() {
                    m.live[key] = json!({})
                } else if let Some(obj) = m.live[key].as_object_mut() {
                    obj.remove(id);
                }
            }
            "live.diff" => return Ok(m.live[selected(s)?].clone()),
            "processor.list" => return Ok(s["processors"].clone()),
            "processor.show" => return processor_state(s, id),
            "processor.set" | "processor.reset" => {
                let bindings = processor(s, id)?["bindings"]
                    .as_object()
                    .context("unbound processor")?;
                if op == "processor.reset" {
                    if let Some(obj) = m.live[selected(s)?].as_object_mut() {
                        for b in bindings.values() {
                            obj.remove(b.as_str().context("invalid binding")?);
                        }
                    }
                } else {
                    let input = patch;
                    patch = json!({});
                    for (k, v) in input.as_object().unwrap() {
                        let name = bindings
                            .get(k)
                            .and_then(Value::as_str)
                            .context("read-only processor parameter")?;
                        patch[name] = v.clone()
                    }
                }
            }
            "view.list" => return Ok(json!(["dashboard"])),
            "view.get" => return Ok(json!({"source":view_source(&m)})),
            "view.describe" | "view.tree" => return Ok(s["view"].clone()),
            "view.validate" | "view.preview" => {
                return runtime::view(source().unwrap_or(view_source(&m)));
            }
            "view.set" => {
                runtime::view(source()?)?;
                staged = Some(("dashboard.luau".to_string(), source()?.into(), true));
                persist = true
            }
            "view.reset" => {
                if m.files.remove("dashboard.luau").is_some() {
                    delete = Some("dashboard.luau".into())
                }
                persist = true
            }
            _ => bail!("unknown policy operation {op}"),
        }
        if persist
            && m.startup != json!({})
            && m.startup != m.selection
            && matches!(op, "config.reload" | "scene.delete" | "scene.rename")
        {
            let mut startup = m.clone();
            startup.selection = m.startup.clone();
            startup.live = json!({});
            runtime::evaluate(&startup, &self.inventory, &json!({}), false)?;
        }
        if let Some((path, src, replace)) = &staged {
            ensure!(
                *replace || (!m.files.contains_key(path) && !root.join(path).exists()),
                "file exists: {path}"
            );
            m.files.insert(path.clone(), src.clone());
        }
        if op == "scene.save"
            && let Some(graph) = a.get("overlay")
        {
            // Check round-trip equivalence before writing even an inactive scene.
            let mut test = m.clone();
            test.selection = json!({"scene":id});
            let restored = runtime::evaluate(&test, &self.inventory, &json!({}), false)?;
            let expected: Config = serde_json::from_value(graph.clone())?;
            let actual = &restored["graph"];
            ensure!(
                actual["routes"] == json!(expected.routes)
                    && actual["engine"] == json!(expected.engine)
                    && actual["virtual_devices"] == json!(expected.virtual_devices)
                    && expected.devices.iter().all(|device| actual["devices"]
                        .as_array()
                        .unwrap()
                        .contains(&json!(device))
                        || (device.name == device.device
                            && !device.limiter
                            && !expected
                                .routes
                                .iter()
                                .any(|r| r.from == device.name || r.to == device.name))),
                "cannot restore scene wiring safely: {}",
                restored["reason"]
            );
        }
        let next = runtime::evaluate(&m, &self.inventory, &patch, false)?;
        if patch != json!({}) {
            ensure!(
                matches!(
                    op,
                    "param.set" | "processor.set" | "preset.apply" | "scene.apply"
                ),
                "unexpected parameters"
            );
            let key = selected(&next)?;
            for (k, v) in patch.as_object().unwrap() {
                m.live[key][k] = v.clone()
            }
        }
        if let Some(expected) = expected {
            let mut preview = next.clone();
            changes::describe(self, &m, "config.plan", a, &mut preview)?;
            ensure!(preview == *expected, "conflict: source changed");
        }
        if a["dry_run"] == true {
            if op == "config.reload" {
                // plan.apply compares previews, including edits to inactive scripts.
                let mut preview = next;
                changes::describe(self, &m, "config.plan", a, &mut preview)?;
                return Ok(preview);
            }
            return Ok(next);
        }
        for target in delete
            .iter()
            .chain(staged.iter().filter(|x| x.2).map(|x| &x.0))
        {
            if let Some(original) = self.model.files.get(target) {
                ensure!(files::read(root, target)? == *original, "disk conflict")
            } else {
                ensure!(!root.join(target).exists(), "disk conflict")
            }
        }
        if let Some((path, src, replace)) = staged {
            let token = self
                .model
                .files
                .get(&path)
                .filter(|_| replace)
                .map(|s| files::hash(s));
            files::put(root, &path, &src, token.as_deref())?
        }
        if let Some(path) = delete {
            files::delete(
                root,
                &path,
                &files::hash(self.model.files.get(&path).context("disk conflict")?),
            )?
        }
        self.accept(m, next, persist)?;
        if op == "config.reload" {
            self.retired.clear();
        }
        if op.starts_with("processor.") {
            return processor_state(&self.snapshot, id);
        }
        Ok(self.snapshot.clone())
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[test]
    fn checked_reload_rejects_changed_files_and_duplicate_route_ids() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        let mut p = Policy::new(root.clone(), dir.path().join("state"));
        p.inventory(&json!({"all":[]})).unwrap();
        p.call("config.init", &json!({})).unwrap();
        let preview = p.call("config.reload", &json!({"dry_run":true})).unwrap();
        fs::write(
            root.join("main.luau"),
            "return {select=function(ctx) return ctx:preset('custom') end}",
        )
        .unwrap();
        let route = |to: &str| json!({"from":"mic","to":to,"from_channels":[1],"to_channels":[1]});
        let write = |id: Value| {
            let mut route_b = route("b");
            route_b["id"] = id;
            fs::write(
                root.join("presets/custom.toml"),
                toml::to_string(&json!({"routes":[route("a"),route_b]})).unwrap(),
            )
            .unwrap();
        };
        write(json!("unique"));
        assert!(
            p.reload_checked(&json!({}), &preview)
                .unwrap_err()
                .contains("source changed")
        );
        for id in [json!("0"), json!(" "), json!(4)] {
            write(id);
            assert!(p.call("config.reload", &json!({})).is_err());
        }
        write(json!("unique"));
        let preview = p.call("config.reload", &json!({"dry_run":true})).unwrap();
        p.reload_checked(&json!({}), &preview).unwrap();
        assert_eq!(p.snapshot()["routes"][0]["id"], "0");
    }

    #[test]
    fn japanese_names_accept_internal_spaces_and_decomposed_marks() {
        for name in [
            "配信・通話",
            "通話（低音）",
            "自分の声 2",
            "カ\u{3099}イト\u{3099}",
            "ハ\u{309a}ネル",
        ] {
            assert_eq!(valid(name).unwrap(), name);
        }
        for name in [
            "", "  ", "末尾 ", "../x", "a/b", r"a\b", "C:temp", "CON", "com1", "a\n", "..",
        ] {
            assert!(valid(name).is_err());
        }
    }

    #[test]
    fn reusing_an_inactive_scene_never_restores_an_old_unmute() {
        for action in ["scene.delete", "scene.rename", "overwrite"] {
            let dir = tempfile::tempdir().unwrap();
            let mut p = Policy::new(dir.path().join("config"), dir.path().join("state"));
            p.inventory(&json!({"all":[]})).unwrap();
            p.call("config.init", &json!({})).unwrap();
            p.call("config.reload", &json!({})).unwrap();
            p.call(
                "preset.apply",
                &json!({"id":"record","set":{"muted":true,"gain_db":-24}}),
            )
            .unwrap();
            let name = "通話（低音）";
            p.call("scene.save", &json!({"id":name})).unwrap();
            p.call("scene.apply", &json!({"id":name})).unwrap();
            p.call("param.set", &json!({"set":{"muted":false,"gain_db":0}}))
                .unwrap();
            p.call("preset.apply", &json!({"id":"record"})).unwrap();
            if action != "overwrite" {
                p.call(action, &json!({"id":name,"value":"配信・通話"}))
                    .unwrap();
            }
            p.call(
                "scene.save",
                &json!({"id":name,"overwrite":action=="overwrite"}),
            )
            .unwrap();
            p.call("scene.apply", &json!({"id":name})).unwrap();
            assert_eq!(p.snapshot()["params"]["muted"], true, "{action}");
            assert_eq!(p.snapshot()["params"]["gain_db"], -24, "{action}");
        }
    }

    #[test]
    fn replacing_a_preset_retires_its_own_and_dependent_scene_overrides() {
        let mut m = Model::default();
        m.files.insert("presets/x.luau".into(), "return {}".into());
        m.files.insert("scenes/y.toml".into(), "preset='x'".into());
        m.live = json!({"preset:x":{"mute":false},"scene:y":{"mute":false},"preset:z":{"gain":1}});
        let files = m.files.clone();
        m.adopt_files(files, &["presets/x.luau".to_owned()].into_iter().collect())
            .unwrap();
        assert_eq!(m.live, json!({"preset:z":{"gain":1}}));
    }
}
