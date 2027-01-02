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
pub use overlay::match_routes;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
pub use system::with_system_devices;

pub use crate::operations::OPS;

// Route metadata is preserved in the editable graph but omitted by Config.
// Reject removed audio controls before deserialization could discard them.
pub fn check_route_fields(graph: &Value) -> Result<()> {
    ensure!(
        !graph["routes"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|r| r.get("gain_db").is_some()),
        "invalid_request: use a Gain device in nodes"
    );
    Ok(())
}

#[derive(Clone, Serialize, Deserialize)]
struct Model {
    files: Files,
    #[serde(skip)]
    selection: Value,
    #[serde(skip)]
    live: Value,
    #[serde(skip)]
    fx: BTreeMap<String, Value>,
}
impl Default for Model {
    fn default() -> Self {
        Self {
            files: Files::new(),
            selection: json!({}),
            live: json!({}),
            fx: BTreeMap::new(),
        }
    }
}
/// Candidate settings before any file write. Re-evaluating a selected key
/// never publishes the resulting graph or changes the accepted inventory.
pub struct AdjustmentPreview(Model);
impl AdjustmentPreview {
    pub fn selected_at(&mut self, key: &str, inventory: &Value) -> Result<Value> {
        let (mode, id) = key.split_once(':').context("invalid selection key")?;
        ensure!(matches!(mode, "scene" | "preset"), "invalid selection");
        self.0.selection = json!({(mode):id});
        runtime::evaluate(&self.0, inventory, &json!({}), false)
    }
}
#[derive(Clone)]
pub struct Policy {
    root: PathBuf,
    state: PathBuf,
    model: Model,
    inventory: std::sync::Arc<Value>,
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
// Hotplug may already have suspended an unrelated part of a scene. Never
// report a successful adjustment that newly suspends wiring or loses a cable.
fn check_adjustment(before: &Value, after: &Value) -> Result<()> {
    if after["patch_suspended"] != true {
        return Ok(());
    }
    let prior = before["routes"]
        .as_array()
        .context("missing previous routes")?;
    let routes = after["routes"].as_array().context("missing routes")?;
    let retained = prior.iter().all(|old| {
        routes
            .iter()
            .any(|row| ["id", "from", "to"].iter().all(|&k| row[k] == old[k]))
    });
    let new_conflict = after["inactive"]
        .as_array()
        .context("inactive")?
        .iter()
        .any(|entry| {
            entry["reason"] == "scene_route_unavailable"
                && !before["inactive"]
                    .as_array()
                    .is_some_and(|entries| entries.contains(entry))
        });
    ensure!(
        before["patch_suspended"] == true
            && (after["reason"] == before["reason"]
                || (after["reason"] != "scene_topology_unavailable"
                    && after["reason"] != "scene_output_unconfirmed"))
            && retained
            && !new_conflict,
        "conflict: scene topology unavailable, saved wiring cannot follow this setting"
    );
    Ok(())
}
// Every parameter mutation must preserve both active and disconnected
// wiring. Selecting a scene without changing its parameters is independent.
fn check_change(
    original: &Model,
    candidate: &Model,
    inventory: &Value,
    before: &Value,
    after: &Value,
) -> Result<()> {
    check_adjustment(before, after)?;
    overlay::check_reconnection(original, candidate, inventory, before, after)
}
// Accept an external parameter edit only if the pending save already includes it.
// Wiring, missing keys and divergent values still require explicit reconciliation.
fn scene_includes_edits(base: &str, disk: &str, pending: &str) -> bool {
    let (Ok(mut base), Ok(mut disk), Ok(pending)) = (
        toml::from_str::<toml::Table>(base),
        toml::from_str::<toml::Table>(disk),
        toml::from_str::<toml::Table>(pending),
    ) else {
        return false;
    };
    let (
        Some(toml::Value::Table(old)),
        Some(toml::Value::Table(current)),
        Some(toml::Value::Table(next)),
    ) = (
        base.remove("params"),
        disk.remove("params"),
        pending.get("params"),
    )
    else {
        return false;
    };
    base == disk
        && old.len() == current.len()
        && current.iter().all(|(key, value)| {
            old.get(key)
                .is_some_and(|prior| prior == value || next.get(key) == Some(value))
        })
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
        self.fx.remove(&format!("scene:{id}"));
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
            for key in live
                .keys()
                .chain(self.fx.keys())
                .cloned()
                .collect::<std::collections::BTreeSet<_>>()
            {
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
                    ensure!(
                        !self.fx.contains_key(&key),
                        "conflict: {key} has live FX. Save them to a scene and explicitly reset FX before replacing its source"
                    );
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
            inventory: std::sync::Arc::new(json!({"all":[]})),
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
                    m.selection = json!({});
                    m.live = json!({});
                    p.model = m
                }
                Err(e) => p.load_error = Some(e.to_string()),
            }
        }
        p
    }
    /// Called only by the publication transaction. Policy reload and rollback
    /// cannot adopt unpublished edits or resurrect a removed device.
    pub fn accept_virtuals(&mut self, text: &str) -> Result<(), String> {
        self.apply_virtuals(text, true)
    }
    /// Prepare the same policy transition without advancing the live policy or
    /// writing accepted.json. The publication journal owns the durable write.
    pub fn prepare_virtuals(
        &self,
        text: &str,
        accepted: Option<&str>,
    ) -> Result<(Self, Option<String>)> {
        ensure!(self.load_error.is_none(), "accepted configuration corrupt");
        if let Some(old) = accepted {
            let disk: Model = serde_json::from_str(old)?;
            ensure!(
                serde_json::to_value(&disk)? == serde_json::to_value(&self.model)?,
                "conflict: accepted policy changed outside the daemon"
            );
        }
        let mut candidate = self.clone();
        candidate
            .apply_virtuals(text, false)
            .map_err(anyhow::Error::msg)?;
        let bytes = if accepted.is_some() {
            Some(serde_json::to_string(&candidate.model)?)
        } else {
            None
        };
        Ok((candidate, bytes))
    }
    // The HAL registry is committed by virtual.publish. Never report success
    // for a partial reload or restore an unpublished UID mapping on rollback.
    fn check_virtuals(&self, files: &Files) -> Result<()> {
        let parsed = |files: &Files| -> Result<Value> {
            let text = files.get("virtual.toml").map_or("", String::as_str);
            Ok(serde_json::to_value(toml::from_str::<
                crate::virtual_config::File,
            >(text)?)?)
        };
        ensure!(
            parsed(files)? == parsed(&self.model.files)?,
            "virtual.toml differs from published devices. Review virtual plan and use virtual publish before applying this configuration"
        );
        Ok(())
    }
    fn apply_virtuals(&mut self, text: &str, persist: bool) -> Result<(), String> {
        if let Some(previous) = self.model.files.get("virtual.toml")
            && (previous == text
                || (toml::from_str::<toml::Value>(previous)
                    .ok()
                    .zip(toml::from_str::<toml::Value>(text).ok())
                    .is_some_and(|(a, b)| a == b)))
        {
            return Ok(());
        }
        let mut m = self.model.clone();
        m.files.insert("virtual.toml".into(), text.into());
        let s = runtime::evaluate(&m, &self.inventory, &json!({}), false)
            .map_err(|e| format!("{e:#}"))?;
        if self.load_error.is_some() {
            return Err("accepted configuration corrupt".into());
        }
        // Preserve policy rollback history across device-only changes.
        if persist && self.state.join("accepted.json").exists() {
            files::atomic(
                &self.state.join("accepted.json"),
                &serde_json::to_vec(&m).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        }
        // A device-only limiter edit does not change the active form.
        let topology = |src: &str| {
            toml::from_str::<crate::virtual_config::File>(src)
                .ok()
                .map(|file| {
                    (
                        file.engine,
                        file.virtual_devices
                            .into_iter()
                            .map(|e| (e.id, e.device))
                            .collect::<Vec<_>>(),
                    )
                })
        };
        let preserve_generation = self
            .model
            .files
            .get("virtual.toml")
            .is_some_and(|old| topology(old) == topology(text));
        let generation = self.snapshot["selection_generation"].clone();
        self.accept(m, s, false).map_err(|e| format!("{e:#}"))?;
        if preserve_generation && generation.is_u64() {
            self.snapshot["selection_generation"] = generation;
        }
        Ok(())
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn static_graph(&self) -> bool {
        self.snapshot["preset"].as_str().is_some_and(|id| {
            self.model.files.contains_key(&format!("presets/{id}.toml"))
                && !self.model.files.contains_key(&format!("presets/{id}.luau"))
        })
    }
    pub fn snapshot(&self) -> &Value {
        &self.snapshot
    }
    // Applying a saved library item may admit that one immutable revision.
    // Never evaluate unrelated edits to scripts, settings or scenes on disk.
    fn include_definition(&self, m: &mut Model, args: &Value) -> Result<()> {
        if args["load_definition"] != true || args["reset"] == true || args["remove"] == true {
            return Ok(());
        }
        let id = text(args, "id")?;
        let revision = args["revision"].as_u64().context("missing revision")?;
        let path = format!("composites/{id}-{revision}.toml");
        let source = files::read(&self.root, &path)?;
        ensure!(
            files::hash(&source) == text(args, "digest")?,
            "conflict: definition changed"
        );
        if let Some(accepted) = m.files.get(&path) {
            ensure!(
                *accepted == source,
                "conflict: save a new revision instead of overwriting"
            );
            return Ok(());
        }
        let d = crate::library::parse(&source)?;
        ensure!(
            crate::library::path(&d) == path,
            "definition identity mismatch"
        );
        let used: usize = m
            .files
            .iter()
            .filter(|(k, _)| k.contains('/'))
            .map(|(_, v)| v.len())
            .sum();
        ensure!(
            m.files.len() < 256 && used + source.len() <= 4 * 1024 * 1024,
            "config too large"
        );
        m.files.insert(path, source);
        Ok(())
    }
    pub fn edit_manual_fx(&self, mut snapshot: Value, args: &Value) -> Result<Value> {
        let mut m = self.model.clone();
        self.include_definition(&mut m, args)?;
        let mut edits = Value::Null;
        overlay::edit_fx(&snapshot, args, &mut edits)?;
        overlay::apply_fx(&m, &mut snapshot, &mut 0, edits)?;
        Ok(snapshot["graph"].take())
    }
    pub fn config(&self) -> Option<Config> {
        serde_json::from_value(self.snapshot["graph"].clone()).ok()
    }
    pub fn processors(&self) -> Value {
        self.snapshot["processors"].clone()
    }
    pub fn inventory_snapshot(&self) -> std::sync::Arc<Value> {
        self.inventory.clone()
    }
    pub fn inventory(&mut self, devices: &Value) -> Result<(), String> {
        if self.inventory.as_ref() == devices && self.snapshot.get("graph").is_some() {
            // A fallback snapshot after a failed startup is not an accepted policy.
            if let Some(e) = &self.load_error {
                return Err(format!("accepted configuration corrupt: {e}"));
            }
            return Ok(());
        }
        let previous = std::mem::replace(&mut self.inventory, std::sync::Arc::new(devices.clone()));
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
        self.dispatch(op, args, None, None)
            .map_err(|e| format!("{e:#}"))
    }
    pub fn reload_checked(&mut self, args: &Value, preview: &Value) -> Result<Value, String> {
        self.dispatch("config.reload", args, Some(preview), None)
            .map_err(|e| format!("{e:#}"))
    }
    pub fn preview_adjustment(
        &mut self,
        op: &str,
        args: &Value,
    ) -> Result<(Value, AdjustmentPreview)> {
        ensure!(
            args["dry_run"] == true
                && matches!(
                    op,
                    "settings.edit"
                        | "param.set"
                        | "param.reset"
                        | "live.reset"
                        | "processor.set"
                        | "processor.reset"
                        | "scene.param_clear"
                ),
            "invalid adjustment preview"
        );
        let mut candidate = None;
        let next = self.dispatch(op, args, None, Some(&mut candidate))?;
        Ok((
            next,
            AdjustmentPreview(candidate.context("missing adjustment")?),
        ))
    }
    fn dispatch(
        &mut self,
        op: &str,
        a: &Value,
        expected: Option<&Value>,
        candidate: Option<&mut Option<Model>>,
    ) -> Result<Value> {
        if a["dry_run"] == true
            && matches!(
                op,
                "config.init"
                    | "source.put"
                    | "source.delete"
                    | "preset.create"
                    | "preset.update"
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
                self.check_virtuals(&m.files)?;
                runtime::validate_catalog(&m, &self.inventory)?;
                runtime::view(view_source(&m))?;
                m.selection = json!({});
                m.live = json!({});
                persist = true
            }
            "config.diff" | "config.check" | "config.test" | "config.plan" | "config.reload" => {
                ensure!(
                    op != "config.reload" || a.get("inventory").is_none(),
                    "mock inventory is not supported for config.reload"
                );
                let candidate = files::collect(root)?;
                if op != "config.diff" {
                    self.check_virtuals(&candidate)?;
                }
                m.adopt_files(candidate, &self.retired)?;
                if op != "config.diff" {
                    runtime::validate_catalog(&m, a.get("inventory").unwrap_or(&self.inventory))?;
                }
                let view = runtime::view(view_source(&m))?;
                if op != "config.reload" {
                    let mut result = runtime::evaluate(
                        &m,
                        a.get("inventory").unwrap_or(&self.inventory),
                        &patch,
                        true,
                    )?;
                    changes::describe(self, &m, op, a, &mut result)?;
                    result["view"] = view;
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
                files::allow_delete(root, id, &m, s)?;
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
            "settings.delete" | "preset.delete" => {
                valid(id)?;
                ensure!(
                    s["preset"] != id
                        && m.selection["preset"] != id
                        && !s["scenes"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|scene| scene["preset"] == id),
                    "preset is in use"
                );
                let path = ["luau", "toml"]
                    .into_iter()
                    .map(|ext| format!("presets/{id}.{ext}"))
                    .find(|path| m.files.contains_key(path))
                    .context("unknown preset")?;
                let mut candidate = m.files.clone();
                candidate.remove(&path);
                m.adopt_files(candidate, &Default::default())?;
                // Older preset.delete removed only the source. Allow the UI to
                // retire that stale catalog entry without adopting other edits.
                if files::exists(root, &path)? {
                    delete = Some(path);
                }
                persist = true;
            }
            "settings.form" | "settings.edit" => {
                let mode = text(a, "mode")?;
                ensure!(matches!(mode, "scene" | "preset"), "invalid preset type");
                let mut target = m.clone();
                target.selection = json!({(mode):valid(id)?});
                // A scene editor displays saved parameters, even while live
                // adjustments are masking them. Never copy those into TOML.
                if mode == "scene" {
                    target.live = json!({});
                    target.fx.clear();
                }
                let current = runtime::evaluate(&target, &self.inventory, &json!({}), false)?;
                if op == "settings.form" {
                    return Ok(form(&current));
                }
                ensure!(patch != json!({}), "missing parameter");
                for key in patch.as_object().unwrap().keys() {
                    ensure!(
                        current["form"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|f| f["id"] == key.as_str()
                                && f["visible"] != false
                                && f["enabled"] != false
                                && f["locked"] != true),
                        "disabled {key}"
                    );
                }
                let edited = runtime::evaluate(&target, &self.inventory, &patch, false)?;
                check_adjustment(&current, &edited)?;
                if mode == "scene" {
                    let path = scene_path(id)?;
                    let mut data: Value =
                        toml::from_str(m.files.get(&path).context("unknown scene")?)?;
                    for key in patch.as_object().unwrap().keys() {
                        data["params"][key] = edited["params"][key].clone();
                    }
                    let src = toml::to_string_pretty(&data)?;
                    let mut saved = target.clone();
                    saved.files.insert(path.clone(), src.clone());
                    // Validate the saved result both with and without overrides.
                    let restored = runtime::evaluate(&saved, &self.inventory, &json!({}), false)?;
                    check_change(&target, &saved, &self.inventory, &current, &restored)?;
                    let key = selected(&current)?;
                    if m.live.get(key).is_some() || m.fx.contains_key(key) {
                        target.live = m.live.clone();
                        target.fx = m.fx.clone();
                        saved.live = m.live.clone();
                        saved.fx = m.fx.clone();
                        let restored =
                            runtime::evaluate(&saved, &self.inventory, &json!({}), false)?;
                        if restored["patch_suspended"] == true {
                            let prior =
                                runtime::evaluate(&target, &self.inventory, &json!({}), false)?;
                            check_change(&target, &saved, &self.inventory, &prior, &restored)?;
                        }
                    }
                    staged = Some((path, src, true));
                    persist = true;
                } else {
                    let key = selected(&edited)?;
                    for (k, v) in patch.as_object().unwrap() {
                        m.live[key][k] = v.clone();
                    }
                }
                patch = json!({});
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
            "preset.create" | "preset.update" | "preset.duplicate" => {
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
                if matches!(op, "preset.create" | "preset.update") {
                    ensure!(
                        a.get("source").is_some() != a.get("graph").is_some(),
                        "specify exactly one of source or graph"
                    );
                    ensure!(
                        a.get("format").is_none()
                            || (a.get("source").is_some()
                                && matches!(a["format"].as_str(), Some("luau" | "toml"))),
                        "format requires source and must be luau or toml"
                    );
                }
                let validate_preset = |path: &str, src: &str| -> Result<()> {
                    let mut next = m.clone();
                    next.files.insert(path.to_owned(), src.to_owned());
                    runtime::validate_catalog(&next, &self.inventory)
                };
                if let Some(graph) = a.get("graph") {
                    ensure!(graph.is_object(), "expected graph object");
                    check_route_fields(graph)?;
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
                    let src = runtime::static_preset(&m, &cfg)?;
                    let path = format!("presets/{id}.toml");
                    if op == "preset.update"
                        && let Some(old) = m.files.get(&path)
                    {
                        runtime::retain_static_fx(old, &src)?;
                    }
                    validate_preset(&path, &src)?;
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
                    _ => {
                        ensure!(
                            a.get("format")
                                .is_none_or(|f| f.as_str() == path.rsplit('.').next()),
                            "format differs from existing preset"
                        );
                        let src = source()?;
                        validate_preset(&path, src)?;
                        files::put(root, &path, src, expected(&path)?.as_deref())?;
                    }
                }
                return Ok(json!({"pending":true}));
            }
            "selection.show" => {
                return Ok(
                    json!({"selection":m.selection,"preset":s["preset"],"scene":s["scene"],"reason":s["reason"]}),
                );
            }
            "selection.auto" => m.selection = json!({}),
            "scene.list" => return Ok(s["scenes"].clone()),
            "scene.show" => {
                return Ok(toml::from_str(
                    m.files.get(&scene_path(id)?).context("unknown scene")?,
                )?);
            }
            "scene.apply" => m.selection = json!({"scene":valid(id)?}),
            "scene.param_clear" => {
                let scene = text(a, "scene")?;
                ensure!(
                    s["scene"] == scene && a["selection_generation"].is_u64() && !id.is_empty(),
                    "stale_form"
                );
                let field = s["form"]
                    .as_array()
                    .and_then(|form| form.iter().find(|f| f["id"] == id))
                    .context("unknown parameter")?;
                ensure!(
                    field["enabled"] != false && field["locked"] != true,
                    "disabled {id}"
                );
                let path = scene_path(scene)?;
                let mut data: Value = toml::from_str(m.files.get(&path).context("unknown scene")?)?;
                ensure!(
                    data["params"]
                        .as_object_mut()
                        .and_then(|params| params.remove(id))
                        .is_some(),
                    "no saved parameter"
                );
                if let Some(obj) = m.live.get_mut(selected(s)?).and_then(Value::as_object_mut) {
                    obj.remove(id);
                }
                staged = Some((path, toml::to_string_pretty(&data)?, true));
                persist = true
            }
            "composite.apply" => {
                self.include_definition(&mut m, a)?;
                let key = selected(s)?.to_owned();
                let mut edits = overlay::current_fx(&m, s)?;
                if a["reset"] == true {
                    m.fx.remove(&key);
                    let saved = overlay::current_fx(&m, s)?;
                    let original = runtime::evaluate(&m, &self.inventory, &json!({}), false)?;
                    overlay::reset_fx(s, a, &mut edits, &original, &saved)?;
                    if edits != saved {
                        m.fx.insert(key, edits);
                    }
                } else {
                    overlay::edit_fx(s, a, &mut edits)?;
                    m.fx.insert(key, edits);
                }
            }
            "scene.save" => {
                selected(s)?;
                let mut data = json!({"preset":s["preset"],"version":4,"params":s["params"]});
                for field in s["form"].as_array().into_iter().flatten() {
                    if field["disconnected"] == "@none"
                        && field["value"] == "@none"
                        && field["disconnected_id"].is_string()
                    {
                        data["params"][text(field, "id")?] = field["disconnected_id"].clone();
                    }
                }
                ensure!(
                    s["patch_suspended"] != true || a.get("overlay").is_none(),
                    "cannot replace disconnected wiring"
                );
                let fx = overlay::current_fx(&m, s)?;
                if fx.is_object() {
                    data["fx"] = fx;
                }
                data["required_output_fx"] = runtime::output_pins(&m, s)?;
                overlay::save(&m, s, a.get("overlay"), &mut data)?;
                m.retire_scene(id);
                staged = Some((
                    scene_path(id)?,
                    toml::to_string_pretty(&data)?,
                    a["replace"] == true || a["overwrite"] == true,
                ));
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
                        m.selection["scene"] != id && s["scene"] != id,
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
                    if op == "live.reset" && a["reset_fx"] == true {
                        m.fx.remove(key);
                    }
                    m.live[key] = json!({})
                } else if let Some(obj) = m.live.get_mut(key).and_then(Value::as_object_mut) {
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
                    if let Some(obj) = m.live.get_mut(selected(s)?).and_then(Value::as_object_mut) {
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
        if let Some((path, src, replace)) = &staged {
            ensure!(
                *replace || (!m.files.contains_key(path) && !root.join(path).exists()),
                "file exists: {path}"
            );
            m.files.insert(path.clone(), src.clone());
        }
        if op == "scene.save"
            && let Some(graph) = a.get("overlay").or_else(|| {
                (s["fx"].is_object() || s["graph"]["output_fx"].is_object()).then_some(&s["graph"])
            })
        {
            // Check round-trip equivalence before writing even an inactive scene.
            let mut test = m.clone();
            test.selection = json!({"scene":id});
            let restored = runtime::evaluate(&test, &self.inventory, &json!({}), false)?;
            let mut expected: Config = serde_json::from_value(graph.clone())?;
            overlay::clear_virtual_limiters(&mut expected);
            let actual = &restored["graph"];
            ensure!(
                actual["routes"] == json!(expected.routes)
                    && actual["output_fx"] == json!(expected)["output_fx"]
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
        if persist && m.selection != json!({}) {
            let automatic = Model {
                files: m.files.clone(),
                ..Default::default()
            };
            runtime::evaluate(&automatic, &self.inventory, &json!({}), false)?;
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
            let prior = if next["patch_suspended"] == true && s["key"] != next["key"] {
                Some(runtime::evaluate(&m, &self.inventory, &json!({}), false)?)
            } else {
                None
            };
            let before = prior.as_ref().unwrap_or(s);
            let key = selected(&next)?;
            for (k, v) in patch.as_object().unwrap() {
                m.live[key][k] = v.clone()
            }
            if op == "scene.apply" && before["patch_suspended"] == true {
                let mut original = self.model.clone();
                original.selection = m.selection.clone();
                check_change(&original, &m, &self.inventory, before, &next)?;
            } else {
                check_change(&self.model, &m, &self.inventory, before, &next)?;
            }
        } else if matches!(
            op,
            "param.reset" | "live.reset" | "scene.param_clear" | "processor.reset"
        ) {
            check_change(&self.model, &m, &self.inventory, s, &next)?;
            // Clearing a saved value also changes the next session, where
            // another live parameter may no longer mask the changed route.
            if op == "scene.param_clear" {
                let key = selected(s)?;
                if self.model.live.get(key).is_some() || self.model.fx.contains_key(key) {
                    let without_overrides = |model: &Model| Model {
                        selection: json!({"scene":s["scene"]}),
                        files: model.files.clone(),
                        ..Default::default()
                    };
                    let original = without_overrides(&self.model);
                    let saved = without_overrides(&m);
                    let before = runtime::evaluate(&original, &self.inventory, &json!({}), false)?;
                    let after = runtime::evaluate(&saved, &self.inventory, &json!({}), false)?;
                    check_change(&original, &saved, &self.inventory, &before, &after)?;
                }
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
            if let Some(candidate) = candidate {
                *candidate = Some(m);
            }
            return Ok(next);
        }
        let mut verified_scene = None;
        for target in delete
            .iter()
            .chain(staged.iter().filter(|x| x.2).map(|x| &x.0))
        {
            if let Some(original) = self.model.files.get(target) {
                let disk = files::read(root, target)?;
                if disk != *original {
                    ensure!(
                        op == "scene.save"
                            && staged.as_ref().is_some_and(|(path, src, replace)| *replace
                                && path == target
                                && scene_includes_edits(original, &disk, src)),
                        "disk conflict"
                    );
                    verified_scene = Some(files::hash(&disk));
                }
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
            files::put(root, &path, &src, verified_scene.or(token).as_deref())?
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
    fn scene_overwrite_checks_external_edits() {
        let base = "version=4\n[params]\ninput='@none'\ngain=1";
        let disk = "[params]\ngain=1\ninput='usb'";
        let pending = "version=4\n[params]\ninput='usb'\ngain=2";
        assert!(!scene_includes_edits(base, disk, pending));
        let disk = format!("version=4\n{disk}");
        assert!(scene_includes_edits(base, &disk, pending));
        assert!(!scene_includes_edits(base, &disk, base));
        assert!(!scene_includes_edits(
            base,
            &disk.replace("gain=1", "gain=3"),
            pending
        ));
        assert!(!scene_includes_edits(
            base,
            &disk.replace("gain=1", ""),
            pending
        ));
        assert!(!scene_includes_edits(base, "invalid", pending));
    }

    #[test]
    fn checked_reload_rejects_changed_files_and_duplicate_route_ids() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        let mut p = Policy::new(root.clone(), dir.path().join("state"));
        p.inventory(&json!({"all":[]})).unwrap();
        p.call("config.init", &json!({})).unwrap();
        support::example(&std::path::PathBuf::from(
            p.call("config.paths", &json!({})).unwrap()["root"]
                .as_str()
                .unwrap(),
        ));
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
        let mock = json!({"inventory":{"all":[]}});
        assert!(
            p.call(
                "config.reload",
                &json!({"inventory":{"all":[]},"dry_run":true})
            )
            .unwrap_err()
            .contains("mock inventory")
        );
        assert!(
            p.reload_checked(&mock, &preview)
                .unwrap_err()
                .contains("mock inventory")
        );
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
    fn settings_delete_checks_selection_and_references_before_removing_a_definition() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = Policy::new(dir.path().join("config"), dir.path().join("state"));
        p.inventory(&json!({"all":[]})).unwrap();
        p.call("config.init", &json!({})).unwrap();
        support::example(&std::path::PathBuf::from(
            p.call("config.paths", &json!({})).unwrap()["root"]
                .as_str()
                .unwrap(),
        ));
        std::fs::write(
            dir.path().join("config/scenes/desk.toml"),
            "preset='voice'\nversion=4\n[required_output_fx]\n[params]\nformant=1.5\n",
        )
        .unwrap();
        p.call("config.reload", &json!({})).unwrap();
        let current = p.snapshot()["key"].clone();
        let record = json!({"id":"record"});
        assert!(p.call("settings.delete", &json!({"id":"voice"})).is_err());
        assert!(
            p.call(
                "settings.edit",
                &json!({"mode":"scene","id":"desk","set":{"formant":2}})
            )
            .is_err()
        );
        assert_eq!(
            p.call("scene.show", &json!({"id":"desk"})).unwrap()["params"]["formant"],
            1.5
        );
        p.call("settings.delete", &record).unwrap();
        assert!(!dir.path().join("config/presets/record.luau").exists());
        assert_eq!(p.snapshot()["key"], current);
        assert!(p.call("preset.apply", &record).is_err());
    }

    #[test]
    fn overwrite_rechecks_disk_and_keeps_divergent_edits() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = Policy::new(dir.path().join("config"), dir.path().join("state"));
        p.inventory(&json!({"all":[]})).unwrap();
        p.call("config.init", &json!({})).unwrap();
        support::example(&std::path::PathBuf::from(
            p.call("config.paths", &json!({})).unwrap()["root"]
                .as_str()
                .unwrap(),
        ));
        p.call("config.reload", &json!({})).unwrap();
        p.call(
            "preset.apply",
            &json!({"id":"record","set":{"gain_db":-24,"muted":true}}),
        )
        .unwrap();
        p.call("scene.save", &json!({"id":"record"})).unwrap();
        let path = dir.path().join("config/scenes/record.toml");
        let mut disk: toml::Table = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let save = json!({"id":"record","overwrite":true});
        p.call(
            "scene.apply",
            &json!({"id":"record","set":{"gain_db":-3,"muted":false}}),
        )
        .unwrap();
        disk["params"]["gain_db"] = toml::Value::Integer(-6);
        let conflicting = toml::to_string(&disk).unwrap();
        fs::write(&path, &conflicting).unwrap();
        assert!(
            p.call("scene.save", &save)
                .unwrap_err()
                .contains("disk conflict")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), conflicting);
        disk["params"]["muted"] = toml::Value::Boolean(false);
        disk["params"]["gain_db"] = toml::Value::Integer(-24);
        fs::write(&path, toml::to_string(&disk).unwrap()).unwrap();
        p.call("scene.save", &save).unwrap();
        let saved: Value = toml::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(saved["params"]["gain_db"], -3);
        assert_eq!(saved["params"]["muted"], false);
    }

    #[test]
    fn settings_edit_preserves_other_selection_and_scene_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = Policy::new(dir.path().join("config"), dir.path().join("state"));
        p.inventory(&json!({"all":[]})).unwrap();
        p.call("config.init", &json!({})).unwrap();
        support::example(&std::path::PathBuf::from(
            p.call("config.paths", &json!({})).unwrap()["root"]
                .as_str()
                .unwrap(),
        ));
        p.call("config.reload", &json!({})).unwrap();
        p.call(
            "preset.apply",
            &json!({"id":"record","set":{"gain_db":-24,"muted":true}}),
        )
        .unwrap();
        p.call("scene.save", &json!({"id":"record"})).unwrap();
        p.call("scene.apply", &json!({"id":"record","set":{"gain_db":-3}}))
            .unwrap();
        p.call("preset.apply", &json!({"id":"record"})).unwrap();
        let edit = json!({"mode":"scene","id":"record","set":{"gain_db":-12}});
        p.call("settings.edit", &edit).unwrap();
        assert_eq!(p.snapshot()["key"], "preset:record");
        assert_eq!(p.snapshot()["params"]["gain_db"], -24);
        let saved = p.call("settings.form", &edit).unwrap();
        assert_eq!(saved["params"]["gain_db"], -12);
        assert_eq!(saved["params"]["muted"], true);
        p.call("scene.apply", &json!({"id":"record"})).unwrap();
        assert_eq!(p.snapshot()["params"]["gain_db"], -3);
        p.call(
            "settings.edit",
            &json!({"mode":"preset","id":"record","set":{"muted":false}}),
        )
        .unwrap();
        assert_eq!(p.snapshot()["params"]["muted"], true);
        p.call("preset.apply", &json!({"id":"record"})).unwrap();
        assert_eq!(p.snapshot()["params"]["muted"], false);
    }

    #[test]
    fn reusing_an_inactive_scene_never_restores_an_old_unmute() {
        for action in ["scene.delete", "scene.rename", "overwrite"] {
            let dir = tempfile::tempdir().unwrap();
            let mut p = Policy::new(dir.path().join("config"), dir.path().join("state"));
            p.inventory(&json!({"all":[]})).unwrap();
            p.call("config.init", &json!({})).unwrap();
            support::example(&std::path::PathBuf::from(
                p.call("config.paths", &json!({})).unwrap()["root"]
                    .as_str()
                    .unwrap(),
            ));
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

#[cfg(test)]
#[path = "../../tests/support/mod.rs"]
mod support;
