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
    pub(crate) fn open_nodes(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.internal.is_some() {
            return;
        }
        if self.data()["has_draft"] == true || self.live.busy() {
            crate::failure::report(None, "配線の下書きや調整を先に確定してください。");
            return;
        }
        let snapshot = self.snapshot().clone();
        let (mut d, mut bindings) = match patch_graph::import(&snapshot) {
            Ok(p) => p,
            Err(m) => {
                crate::failure::report(None, &m);
                return;
            }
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
        self.begin_internal(&json!({"graph":d}), w, cx);
        if let Some(s) = self.internal.as_mut() {
            s.edit = Editor::new_patch(d);
            s.live = Some(live);
            let _ = self
                .tx
                .try_send(("local.patch_catalog".into(), Value::Null, Value::Null));
        }
    }
    pub(crate) fn patch_catalog(&mut self, reply: Result<Value, String>, cx: &mut Context<Self>) {
        if let Some(s) = self.internal.as_mut().filter(|s| s.live.is_some()) {
            match reply {
                Ok(v) => s.catalog = v["catalog"].clone(),
                Err(_) => s.message = "ライブラリを取得できませんでした。".into(),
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
            self.internal = None;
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
                Err(m) => s.message = m,
                Ok(_) => {
                    p.remember(s.edit.root());
                    s.store();
                    self.internal = None;
                }
            }
            cx.notify();
        }
    }
}
