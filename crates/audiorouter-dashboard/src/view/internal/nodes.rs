//! A wiring transaction on the live patchbay. Edits and layout remain local
//! until the daemon accepts the entire graph at the revision we imported.
use super::*;
use crate::patch_graph;
use audiorouter::composite::Port;
use std::collections::BTreeMap;
#[derive(Default)]
pub(crate) struct LivePatch {
    pub(crate) devices: Vec<Value>,
    pub(crate) labels: HashMap<String, String>,
    pub(crate) pending: bool,
    pub(crate) bindings: BTreeMap<String, String>,
    pub(crate) snapshot: Value,
    pub(crate) rev: Value,
    pub(crate) inventory: Value,
    pub(crate) proposed: Value,
}
fn cache_path(g: &Value) -> Option<std::path::PathBuf> {
    let k = audiorouter::library::digest(&signature(g).to_string());
    Some(
        audiorouter::state_dir()
            .ok()?
            .join("patchbay-nodes")
            .join(format!("{}.json", k.trim_start_matches("sha256:"))),
    )
}
fn signature(g: &Value) -> Value {
    let mut rows = g["routes"].clone();
    for r in rows.as_array_mut().into_iter().flatten() {
        if let Some(db) = r["gain_db"].as_f64() {
            r["gain_db"] = json!(db as f32);
        }
        if let Some(o) = r.as_object_mut() {
            o.retain(|k, _| {
                matches!(
                    k.as_str(),
                    "from" | "to" | "from_channels" | "to_channels" | "gain_db" | "composite"
                )
            });
        }
    }
    json!([rows, g["output_fx"]])
}
impl LivePatch {
    fn remember(&self, d: &Definition) {
        if let Some(path) = cache_path(&self.proposed)
            && let Some(dir) = path.parent()
            && std::fs::create_dir_all(dir).is_ok()
        {
            let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
            let bindings: BTreeMap<_, _> = self
                .bindings
                .iter()
                .filter(|(k, _)| {
                    d.inputs.iter().any(|p| **k == format!("$in:{}", p.id))
                        || d.outputs.iter().any(|p| **k == format!("$out:{}", p.id))
                })
                .collect();
            let value =
                json!({"definition":d,"bindings":bindings,"signature":signature(&self.proposed)});
            if std::fs::write(&tmp, value.to_string()).is_ok() {
                let _ = std::fs::rename(tmp, path);
            }
        }
    }
    fn compile(&self, d: &Definition) -> Result<Value, String> {
        let (mut rows, outputs) = patch_graph::export(d, &self.bindings, &self.snapshot)?;
        let mut g = self.snapshot["graph"].clone();
        for (i, row) in rows.iter_mut().enumerate() {
            if row["composite"]["ref"].is_object() {
                let pos = list(&self.snapshot["routes"])
                    .iter()
                    .position(|r| r["id"] == row["id"])
                    .unwrap_or(i);
                row["composite"] = self.snapshot["graph"]["routes"][pos]["composite"].clone();
            }
        }
        g["routes"] = json!(rows);
        if outputs.is_empty() {
            g.as_object_mut().unwrap().remove("output_fx");
        } else {
            g["output_fx"] = json!(outputs);
        }
        Ok(g)
    }
}
impl Dashboard {
    pub(crate) fn sync_nodes(&mut self) {
        if let Some(s) = &self.internal {
            if !s.inline() || s.settings.is_some() {
                return;
            }
            let p = s.live.as_ref().unwrap();
            if p.pending
                || (p.rev == self.state.status["revision"]
                    && p.inventory == self.data()["inventory_generation"])
            {
                return;
            }
        }
        if !self.snapshot()["routes"].is_array() || self.data()["has_draft"] == true {
            self.internal = None;
            return;
        }
        if self.live.busy() {
            return;
        }
        let snapshot = self.snapshot().clone();
        let Ok((mut d, mut bindings)) = patch_graph::import(&snapshot) else {
            self.internal = None;
            return;
        };
        if let Some(file) = cache_path(&snapshot["graph"]).and_then(|p| std::fs::read(p).ok())
            && let Ok(cache) = serde_json::from_slice::<Value>(&file)
            && cache["signature"] == signature(&snapshot["graph"])
            && let Ok(saved) = serde_json::from_value::<Definition>(cache["definition"].clone())
            && let Ok(map) =
                serde_json::from_value::<BTreeMap<String, String>>(cache["bindings"].clone())
            && patch_graph::export(&saved, &map, &snapshot).is_ok()
        {
            d = saved;
            bindings = map;
        }
        let mut labels = HashMap::new();
        for (key, alias) in &bindings {
            labels.insert(key.clone(), self.device_label(alias));
        }
        let mut devices = Vec::new();
        for (side, field, ports) in [
            ("$in", "maxInputChannels", &mut d.inputs),
            ("$out", "maxOutputChannels", &mut d.outputs),
        ] {
            for dev in list(&self.state.devices["all"]) {
                let channels = dev[field].as_u64().unwrap_or(0);
                if channels == 0 || dev["unavailable"] == true || !dev["id"].is_string() {
                    continue;
                }
                let alias = endpoint(dev);
                if bindings.iter().any(|(k, v)| {
                    k.starts_with(side)
                        && (v == &alias || self.device(v).is_some_and(|o| o["id"] == dev["id"]))
                }) {
                    continue;
                }
                let id = (ports.len() + devices.len()..)
                    .map(|i| format!("extra{i}"))
                    .find(|id| !bindings.contains_key(&format!("{side}:{id}")))
                    .unwrap();
                let key = format!("{side}:{id}");
                labels.insert(key.clone(), self.device_title(dev));
                bindings.insert(key, alias);
                let title = format!(
                    "{}  ·  {}",
                    if side == "$in" { "入力" } else { "出力" },
                    self.device_title(dev)
                );
                devices.push(json!({"op":"device","side":side,"port":Port{id,channels:channels.min(2) as u16},"title":title}));
            }
        }
        let live = LivePatch {
            devices,
            snapshot,
            bindings,
            labels,
            rev: self.state.status["revision"].clone(),
            inventory: self.data()["inventory_generation"].clone(),
            ..Default::default()
        };
        let catalog = self.internal.take().map(|s| s.catalog).unwrap_or_default();
        self.internal = Some(Session {
            edit: Editor::new_patch(d),
            live: Some(live),
            layout: Default::default(),
            zoom: 0.,
            layouts: Default::default(),
            catalog,
            menu: None,
            message: String::new(),
            confirm: false,
            settings: None,
        });
    }
    pub(crate) fn patch_catalog(&mut self, reply: Result<Value, String>, cx: &mut Context<Self>) {
        if let Some(s) = self.internal.as_mut().filter(|s| s.live.is_some()) {
            match reply {
                Ok(v) => {
                    s.catalog = v["catalog"].clone();
                    if list(&s.menu(&json!({"op":"picker"}))["items"]).is_empty() {
                        crate::failure::report(
                            None,
                            "ライブラリに保存した複合デバイスがありません。",
                        );
                    } else {
                        s.menu = Some(s.menu(&json!({"op":"picker"})));
                    }
                }
                Err(m) => crate::failure::report(None, &m),
            }
            cx.notify();
        }
    }
    pub(super) fn apply_nodes(&mut self) {
        let Some(s) = self.internal.as_mut() else {
            return;
        };
        let Some(p) = s.live.as_mut() else { return };
        let g = match p.compile(s.edit.root()) {
            Ok(g) => g,
            Err(m) => {
                s.message = m;
                if !s.message.contains("未接続")
                    && !s.message.contains("つながっていない")
                    && !s.message.contains("入力が必要")
                {
                    crate::failure::report(None, &s.message);
                }
                return;
            }
        };
        if p.rev != self.state.status["revision"] {
            s.message = "編集中に音声設定が変わりました。閉じてから再度開いてください。".into();
            return;
        }
        p.proposed = g;
        if signature(&p.proposed) == signature(&p.snapshot["graph"]) {
            p.remember(s.edit.root());
            s.store();
            s.edit.mark_saved();
            return;
        }
        let args = json!({"graph":p.proposed,"node_patch":true,"inventory_generation":p.inventory,"selection_generation":p.snapshot["selection_generation"]});
        if self
            .tx
            .try_send(("local.patch_apply".into(), args, p.rev.clone()))
            .is_ok()
        {
            p.pending = true;
        } else {
            s.message = "操作が混み合っています。".into();
        }
    }
    pub(crate) fn patch_applied(&mut self, reply: Result<Value, String>, cx: &mut Context<Self>) {
        if let Some(s) = self.internal.as_mut()
            && let Some(p) = s.live.as_mut()
            && p.pending
        {
            p.pending = false;
            match reply {
                Err(m) => {
                    s.message = m;
                    crate::failure::report(None, &s.message);
                    self.internal = None;
                }
                Ok(_) => {
                    p.remember(s.edit.root());
                    p.rev = Value::Null;
                    s.store();
                    s.edit.mark_saved();
                }
            }
            cx.notify();
        }
    }
}

impl Dashboard {
    pub(crate) fn node_context(&mut self, target: &ActionSpec, cx: &mut Context<Self>) -> bool {
        let Some(s) = self.internal.as_mut().filter(|s| s.inline()) else {
            return false;
        };
        let event = match target {
            ActionSpec::Device(key) | ActionSpec::Card(key) | ActionSpec::Port(key)
                if key.starts_with("node:") =>
            {
                let id = &key[5..];
                if !s.layout.draft_selection.contains(id) {
                    s.layout.draft_selection.clear();
                    s.layout.draft_selection.insert(id.to_owned());
                }
                json!({"op":"menu","id":id})
            }
            ActionSpec::Item("segment", id) => json!({"op":"menu","edge":id}),
            _ => return false,
        };
        self.internal_action(event, cx);
        true
    }
    pub(crate) fn add_processing(
        &mut self,
        kind: &str,
        index: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = self.internal.as_ref().filter(|s| s.inline()) else {
            crate::failure::report(None, "先に配線の下書きを確定してください。");
            return;
        };
        if kind == "nested" {
            if self
                .tx
                .try_send(("local.patch_catalog".into(), Value::Null, Value::Null))
                .is_err()
            {
                crate::failure::report(None, "操作が混み合っています。");
            }
            return;
        }
        let e = if let Some(i) = index {
            let edge = format!("route_{i}");
            if !s.edit.root().edges.iter().any(|e| e.id == edge) {
                return;
            }
            json!({"op":"insert","kind":kind,"edge":edge})
        } else {
            json!({"op":"add","kind":kind})
        };
        self.internal_action(e, cx);
    }
    pub(crate) fn dispatch_node_action(&mut self, a: &ActionSpec, cx: &mut Context<Self>) -> bool {
        let Some(s) = self.internal.as_mut().filter(|s| s.inline()) else {
            return false;
        };
        match a {
            ActionSpec::Item("node-edit", id) => {
                self.internal_action(json!({"op":"edit","id":id}), cx)
            }
            ActionSpec::Item("segment", _) => return self.node_context(a, cx),
            ActionSpec::Connect(from, to)
                if from.starts_with("node:") || to.starts_with("node:") || s.edit.dirty() =>
            {
                let mut pair = Vec::new();
                for (side, handle) in [("$in", from), ("$out", to)] {
                    if let Some(id) = handle.strip_prefix("node:") {
                        pair.push(id.to_owned());
                        continue;
                    }
                    let p = s.live.as_ref().unwrap();
                    let Some(key) = p
                        .bindings
                        .iter()
                        .find(|(k, v)| k.starts_with(side) && *v == handle)
                        .map(|(k, _)| k.clone())
                    else {
                        crate::failure::report(None, "機器の接続先を特定できません。");
                        return true;
                    };
                    let ports = if side == "$in" {
                        &s.edit.root().inputs
                    } else {
                        &s.edit.root().outputs
                    };
                    if !ports.iter().any(|v| key == format!("{side}:{}", v.id)) {
                        let Some(device) = p.devices.iter().find(|v| {
                            v["side"] == side
                                && key == format!("{side}:{}", strval(&v["port"]["id"]))
                        }) else {
                            return true;
                        };
                        if let Err(m) = s.edit.action(device) {
                            crate::failure::report(None, &m);
                            return true;
                        }
                    }
                    pair.push(key);
                }
                self.internal_action(json!({"op":"connect","from":pair[0],"to":pair[1]}), cx);
            }
            _ => return false,
        }
        true
    }
}
