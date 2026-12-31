//! A wiring transaction on the live patchbay. Edits and layout remain local
//! until the daemon accepts the entire graph at the revision we imported.
use super::*;
use crate::patch_graph;
use audiorouter::composite::Port;
use std::collections::BTreeMap;
#[derive(Default)]
pub(crate) struct LivePatch {
    pub(crate) devices: Vec<Value>,
    pub(super) bridges: Vec<Value>,
    pub(crate) labels: HashMap<String, String>,
    pub(crate) pending: bool,
    pub(crate) bindings: BTreeMap<String, String>,
    pub(crate) snapshot: Value,
    pub(crate) rev: Value,
    pub(crate) inventory: Value,
    pub(crate) proposed: Value,
    pub(crate) outlets: BTreeMap<String, Value>,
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
        if let Some(nodes) = r.get_mut("nodes").and_then(Value::as_array_mut) {
            for n in nodes {
                if let Some(db) = n["gain_db"].as_f64() {
                    n["gain_db"] = json!(db as f32);
                }
            }
        }
        if let Some(o) = r.as_object_mut() {
            o.retain(|k, _| {
                matches!(
                    k.as_str(),
                    "from" | "to" | "from_channels" | "to_channels" | "nodes" | "composite"
                )
            });
        }
    }
    json!([rows, g["output_fx"]])
}
impl LivePatch {
    fn cache_value(&self, d: &Definition) -> Value {
        let bindings: BTreeMap<_, _> = self
            .bindings
            .iter()
            .filter(|(k, _)| {
                d.inputs.iter().any(|p| **k == format!("$in:{}", p.id))
                    || d.outputs.iter().any(|p| **k == format!("$out:{}", p.id))
            })
            .collect();
        // Imported route_N, device_N_M and FX identifiers refer to the
        // snapshot at import, not the compacted array after a deletion.
        let old = list(&self.snapshot["routes"]);
        let applied = list(&self.proposed["routes"]);
        let compacted = patch_graph::compact_routes(d, old, applied);
        let imported = if compacted.is_some() { applied } else { old };
        let ids: Vec<_> = imported.iter().map(|r| &r["id"]).collect();
        let applied_ids: Vec<_> = applied.iter().map(|r| &r["id"]).collect();
        let mut cache = json!({"definition":compacted.as_ref().unwrap_or(d),"bindings":bindings,"signature":signature(&self.proposed),"import_ids":ids,"applied_ids":applied_ids});
        if compacted.is_none() {
            patch_graph::rebase_gain_slots(&mut cache["definition"], old, applied);
        }
        cache
    }
    fn restore(cache: &Value, snapshot: &Value) -> Option<(Definition, BTreeMap<String, String>)> {
        let expected = signature(&snapshot["graph"]);
        if cache["signature"] != expected {
            return None;
        }
        let mut saved: Definition = serde_json::from_value(cache["definition"].clone()).ok()?;
        let bindings = serde_json::from_value(cache["bindings"].clone()).ok()?;
        // Equal Gain values and identical endpoints can hide a stale mute
        // target. Check identities independently of the rendered graph.
        if let Some(ids) = cache.get("applied_ids") {
            let ids = ids.as_array()?;
            if ids.len() != list(&snapshot["routes"]).len()
                || ids
                    .iter()
                    .enumerate()
                    .any(|(i, id)| !id.is_string() || *id != snapshot["routes"][i]["id"])
            {
                return None;
            }
        }
        if let Some(ids) = cache.get("import_ids") {
            for (i, id) in ids.as_array()?.iter().enumerate() {
                if !id.is_string() || *id != snapshot["routes"][i]["id"] {
                    return None;
                }
            }
        }
        if cache.get("import_ids").is_none() || cache.get("applied_ids").is_none() {
            // Older caches have no identities for newly generated edges. Only an unambiguous pair
            // can be restored without knowing the original route order.
            let mut pairs = std::collections::BTreeSet::new();
            for row in list(&snapshot["routes"]) {
                if !pairs.insert((row["from"].as_str()?, row["to"].as_str()?)) {
                    return None;
                }
            }
        }
        let mut assignments = BTreeMap::new();
        let compiled =
            Self::compile_graph(&saved, &bindings, snapshot, Some(&mut assignments)).ok()?;
        if signature(&compiled) != expected {
            return None;
        }
        // Keep the layout and shared Gain nodes, but give each generated
        // cable the same stable identity it would get on a fresh import.
        // Editor::insert preserves this downstream ID across later edits.
        if !assignments.is_empty() {
            let mut ids = std::collections::BTreeSet::new();
            for edge in &mut saved.edges {
                if let Some(index) = assignments.remove(&edge.id) {
                    edge.id = format!("route_{index}");
                }
                if !ids.insert(&edge.id) {
                    return None;
                }
            }
            if !assignments.is_empty()
                || signature(&Self::compile_graph(&saved, &bindings, snapshot, None).ok()?)
                    != expected
            {
                return None;
            }
        }
        Some((saved, bindings))
    }
    fn remember(&self, d: &Definition) {
        if let Some(path) = cache_path(&self.proposed)
            && let Some(dir) = path.parent()
            && std::fs::create_dir_all(dir).is_ok()
        {
            let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
            let value = self.cache_value(d);
            if std::fs::write(&tmp, value.to_string()).is_ok() {
                let _ = std::fs::rename(tmp, path);
            }
        }
    }
    fn compile(&self, d: &Definition) -> Result<Value, String> {
        Self::compile_graph(d, &self.bindings, &self.snapshot, None)
    }
    fn compile_graph(
        d: &Definition,
        bindings: &BTreeMap<String, String>,
        snapshot: &Value,
        restoring: Option<&mut BTreeMap<String, usize>>,
    ) -> Result<Value, String> {
        let (mut rows, outputs) = patch_graph::export_checked(d, bindings, snapshot, restoring)?;
        let mut g = snapshot["graph"].clone();
        for (i, row) in rows.iter_mut().enumerate() {
            if row["composite"]["ref"].is_object() {
                let pos = list(&snapshot["routes"])
                    .iter()
                    .position(|r| r["id"] == row["id"])
                    .unwrap_or(i);
                row["composite"] = snapshot["graph"]["routes"][pos]["composite"].clone();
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
            if !s.inline() {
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
            && let Some((saved, map)) = LivePatch::restore(&cache, &snapshot)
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
                if side == "$in"
                    && list(&self.state.devices["virtual"])
                        .iter()
                        .any(|v| v["uid"] == dev["uid"] && v["input_only"] == true)
                {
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
        let outlets = bindings
            .iter()
            .filter(|(k, _)| k.starts_with("$out:"))
            .filter_map(|(k, alias)| {
                let uid = alias
                    .strip_prefix("id:coreaudio:")
                    .or_else(|| self.device(alias).and_then(|d| d["uid"].as_str()));
                let v = list(&self.state.devices["virtual"]).iter().find(|v| {
                    strval(&v["id"])
                        .strip_prefix("arfx_")
                        .is_some_and(|s| s.len() == 20 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                        && v["input_only"] == true
                        && (v["id"] == self.data()["virtual_outputs"][alias]
                            || (uid.is_some() && v["uid"].as_str() == uid))
                })?;
                Some((k.clone(), v.clone()))
            })
            .collect();
        // HAL bridges need a playback endpoint and a capture endpoint on
        // the same device. Never infer loopback from duplex hardware alone.
        let mut bridges = Vec::new();
        for dev in list(&self.state.devices["all"]) {
            let Some(uid) = dev["uid"].as_str() else {
                continue;
            };
            let mixer = list(&self.state.devices["virtual"])
                .iter()
                .any(|v| v["uid"] == uid && v["input_only"] != true);
            let processor = list(&snapshot["processors"])
                .iter()
                .any(|v| v["uid"] == uid);
            if !mixer && !processor {
                continue;
            }
            let alias = endpoint(dev);
            let pick = |side: &str| {
                devices.iter().find(|v| {
                    v["side"] == side
                        && bindings.get(&format!("{side}:{}", strval(&v["port"]["id"])))
                            == Some(&alias)
                })
            };
            if let (Some(input), Some(output)) = (pick("$out"), pick("$in")) {
                bridges.push(json!({"uid":uid,"title":self.device_title(dev),"input":input["port"],"output":output["port"]}));
            }
        }
        let live = LivePatch {
            bridges,
            outlets,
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
        });
    }
    pub(crate) fn patch_catalog(&mut self, reply: Result<Value, String>, cx: &mut Context<Self>) {
        if let Some(s) = self.internal.as_mut().filter(|s| s.live.is_some()) {
            match reply {
                Ok(v) => {
                    s.catalog = v["catalog"].clone();
                    if v["request"]["op"] == "insert-picker" {
                        if v["request"]["digest"]
                            == audiorouter::library::digest(&json!(s.edit.current()).to_string())
                        {
                            s.menu = Some(s.menu(&v["request"]));
                        } else {
                            crate::failure::report(None, "ルーティングが変更されました。");
                        }
                    } else if list(&s.menu(&json!({"op":"picker"}))["items"]).is_empty() {
                        crate::failure::report(None, "登録済みの複合デバイスがありません。");
                    } else {
                        s.menu = Some(s.menu(
                            &json!({"op":"picker","display_name":v["request"]["display_name"]}),
                        ));
                    }
                }
                Err(m) => crate::failure::report(None, &m),
            }
            cx.notify();
        }
    }
    pub(crate) fn apply_nodes(&mut self) {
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
    // A displayed cable may be only part of a route. Walk both ways to
    // actual ports, never infer the route from a transient edge index.
    pub(in crate::view) fn segment_menu(&self, id: &str, show_mute: bool) -> Value {
        let Some(s) = self.internal.as_ref().filter(|s| s.inline()) else {
            return Value::Null;
        };
        let d = s.edit.current();
        let Some(e) = d.edges.iter().find(|e| e.id == id) else {
            return Value::Null;
        };
        let Some(p) = s.live.as_ref().filter(|p| !p.pending) else {
            return Value::Null;
        };
        let trace = |pin: &[String; 2], forward: bool| {
            let mut cursor = pin;
            for _ in 0..=d.nodes.len() {
                if cursor[0].starts_with('$') {
                    return p
                        .bindings
                        .get(&format!("{}:{}", cursor[0], cursor[1]))
                        .cloned();
                }
                let mut links = d.edges.iter().filter(|edge| {
                    if forward {
                        edge.from[0] == cursor[0]
                    } else {
                        edge.to[0] == cursor[0]
                    }
                });
                let next = links.next()?;
                if links.next().is_some() {
                    return None;
                }
                cursor = if forward { &next.to } else { &next.from };
            }
            None
        };
        if !s.edit.dirty()
            && p.rev == self.state.status["revision"]
            && let (Some(from), Some(to)) = (trace(&e.from, false), trace(&e.to, true))
        {
            let mut candidates = list(&self.snapshot()["routes"])
                .iter()
                .enumerate()
                .filter(|(_, r)| r["from"] == from && r["to"] == to);
            if let Some((i, _)) = candidates.next()
                && candidates.next().is_none()
            {
                let mut menu = self.context_menu(&ActionSpec::Focus(i), show_mute);
                if menu["target"]["index"] == i {
                    menu["target"]["segment"] = json!(id);
                    menu["target"]["digest"] =
                        json!(audiorouter::library::digest(&json!(d).to_string()));
                    return menu;
                }
            }
        }
        s.menu(&json!({"op":"menu","edge":id}))
    }
    pub(crate) fn node_context(&mut self, target: &ActionSpec, cx: &mut Context<Self>) -> bool {
        let Some(s) = self.internal.as_mut().filter(|s| s.inline()) else {
            return false;
        };
        if let ActionSpec::Item("segment", id) = target {
            let menu = self.segment_menu(id, true);
            if !menu.is_null() {
                self.internal.as_mut().unwrap().menu = Some(menu);
                cx.notify();
            }
            return true;
        }
        match target {
            ActionSpec::Device(key) | ActionSpec::Card(key) | ActionSpec::Port(key)
                if key.starts_with("node:") =>
            {
                let id = &key[5..];
                let mut menu = s.menu(&json!({"op":"menu","id":id}));
                let items = menu["items"].as_array_mut().unwrap();
                if let Some(n) = s.edit.root().nodes.iter().find(|n| n.id == id) {
                    let state = s.publication(n);
                    let ports = list(&state["ports"]);
                    let on = state["published"] == true;
                    if state["uid"].is_string() {
                        items.insert(1.min(items.len()),json!({"title":"他のアプリに公開","op":"publish:0:0","enabled":true,"checked":on}));
                    } else {
                        let mut pos = 1.min(items.len());
                        for (i, port) in ports.iter().enumerate() {
                            let suffix = if ports.len() > 1 {
                                format!("（{}）", strval(port))
                            } else {
                                String::new()
                            };
                            for (channels, kind) in [(1, "モノラル"), (2, "ステレオ")] {
                                let title = format!("{kind}の仮想入力を作成して公開{suffix}");
                                items.insert(pos,json!({"title":title,"op":format!("publish:{i}:{channels}"),"enabled":true}));
                                pos += 1;
                            }
                        }
                    }
                    menu["target"]["publication"] = state;
                    menu["target"]["revision"] = self.state.status["revision"].clone();
                }
                let items = menu["items"].as_array_mut().unwrap();
                if let Some(selected) = self.layout.selectable(key) {
                    items.insert(1,json!({"title":if selected{"選択から外す"}else{"複数選択"},"enabled":true,"op":"toggle-selection"}));
                }
                if self.layout.selected().len() >= 2 {
                    items.insert(
                        1,
                        json!({"title":"複合デバイスにまとめる","enabled":true,"op":"group"}),
                    );
                }
                if !self.layout.selected().is_empty() {
                    items.push(json!({"title":"選択解除","enabled":true,"op":"deselect"}));
                }
                s.menu = Some(menu);
                cx.notify();
                true
            }
            _ => false,
        }
    }
    pub(crate) fn add_processing(
        &mut self,
        kind: &str,
        index: Option<usize>,
        display_name: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = self.internal.as_ref().filter(|s| s.inline()) else {
            crate::failure::report(None, "先にルーティングの下書きを確定してください。");
            return;
        };
        if kind == "nested" {
            if self
                .tx
                .try_send((
                    "local.patch_catalog".into(),
                    json!({"op":"picker","display_name":display_name}),
                    Value::Null,
                ))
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
            json!({"op":"add","kind":kind,"display_name":display_name})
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
                        crate::failure::report(None, "デバイスの接続先を特定できません。");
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

impl Dashboard {
    pub(crate) fn register_patch(&mut self, e: &Value, _cx: &mut Context<Self>) {
        if let Err(m) = self.submit_registration(e) {
            crate::failure::report(None, &m);
        }
    }
    fn submit_registration(&self, e: &Value) -> Result<(), String> {
        let s = self
            .internal
            .as_ref()
            .filter(|s| s.inline())
            .ok_or("パッチベイを開いてください。")?;
        let t = &e["selection"];
        let root = s.edit.root();
        let digest = audiorouter::library::digest(&json!(root).to_string());
        if t["revision"] != self.state.status["revision"] || t["digest"] != digest {
            return Err("ルーティングが変更されました。再選択してください。".into());
        }
        let name = strval(&e["name"]).trim();
        if !(1..=64).contains(&name.len())
            || !name
                .bytes()
                .all(|v| v.is_ascii_alphanumeric() || matches!(v, b'_' | b'-'))
        {
            return Err("名前は半角英数字、ハイフン、下線の64文字以内です。".into());
        }
        let mut d = if t["members"].is_array() {
            let members =
                serde_json::from_value(t["members"].clone()).map_err(|_| "選択が変わりました。")?;
            let (cards, links) = group::displayed_cards(self.data(), &self.state.devices);
            portable_device(root, s.live.as_ref().unwrap(), &cards, &links, &members)?
        } else {
            root.nodes
                .iter()
                .find(|n| n.id == t["id"])
                .and_then(|n| n.composite.as_deref())
                .ok_or("複合デバイスを選択してください。")?
                .clone()
        };
        d.id = name.into();
        d.revision = 1;
        let source = toml::to_string_pretty(&d).map_err(|e| e.to_string())?;
        audiorouter::library::parse_device(&source).map_err(|e| format!("{e:#}"))?;
        let file = json!({"id":audiorouter::library::path(&d),"source":source});
        self.tx
            .try_send((
                "local.register".into(),
                json!({"file":file,"action":Value::Null}),
                t["revision"].clone(),
            ))
            .map_err(|_| "操作が混み合っています。".into())
    }
}

// Device endpoints stay in the live patch. Only the portable signal path is
// serialized. A physical or HAL boundary becomes a replaceable mono terminal.
fn portable_device(
    root: &Definition,
    p: &LivePatch,
    cards: &BTreeMap<String, group::Card>,
    links: &group::Links,
    members: &std::collections::BTreeSet<String>,
) -> Result<Definition, String> {
    let mut copy = Editor::new_patch(root.clone());
    let mut ids = Vec::new();
    let mut bridges = BTreeMap::new();
    for key in members {
        if let Some(id) = key.strip_prefix("node:") {
            ids.push(id.to_owned());
            continue;
        }
        let card = cards
            .get(key)
            .ok_or("接続中のデバイスを選択してください。")?;
        let processor = card.processor.as_ref().and_then(|id| {
            list(&p.snapshot["processors"])
                .iter()
                .find(|r| r["id"] == *id)
        });
        let mut pins = Vec::new();
        for (i, ends) in links.iter().enumerate() {
            for (j, side, field) in [(0, "$in", "from"), (1, "$out", "to")] {
                if &ends[j] != key {
                    continue;
                }
                let alias = &p.snapshot["routes"][i][field];
                for (pin, bound) in &p.bindings {
                    if pin.starts_with(side) && alias == bound && !pins.contains(pin) {
                        pins.push(pin.clone())
                    }
                }
            }
        }
        if pins.is_empty() {
            return Err("接続済みのデバイスを選択してください。".into());
        }
        // Koe is a single processor even though its legacy HAL card has two sides.
        let mut effect = None;
        for pin in pins {
            let id = if let Some(id) = &effect {
                String::clone(id)
            } else {
                let kind = if processor.is_some() {
                    "koe"
                } else if pin.starts_with("$out") {
                    "mix"
                } else {
                    "gain"
                };
                copy.action(&json!({"op":"add","kind":kind}))?;
                let id = copy.root().nodes.last().unwrap().id.clone();
                if let Some(fx) = processor {
                    copy.action(&json!({"op":"parameters","id":id,"values":{"pitch":fx["pitch"],"formant":fx["formant"]}}))?;
                    effect = Some(id.clone());
                }
                ids.push(id.clone());
                id
            };
            let port = if processor.is_some() {
                "0"
            } else if pin.starts_with("$out") {
                "in"
            } else {
                "out"
            };
            bridges.insert(pin, [id, port.to_owned()]);
        }
    }
    let mut graph = copy.root().clone();
    for e in &mut graph.edges {
        for pin in [&mut e.from, &mut e.to] {
            if let Some(mapped) = bridges.get(&format!("{}:{}", pin[0], pin[1])) {
                pin.clone_from(mapped);
            }
        }
    }
    // Unity adapters have no user-facing parameter of their own.
    graph.controls.retain(|c| {
        !c.targets
            .iter()
            .any(|t| bridges.values().any(|a| a[0] == t.node && a[1] == "out"))
    });
    let mut editor = Editor::new_patch(graph);
    editor.action(&json!({"op":"group","ids":ids}))?;
    editor
        .root()
        .nodes
        .last()
        .and_then(|n| n.composite.as_deref())
        .cloned()
        .ok_or_else(|| "複合デバイスにまとめられません。".into())
}

impl Session {
    pub(crate) fn publication(&self, n: &audiorouter::composite::Node) -> Value {
        if !self.inline() {
            return Value::Null;
        }
        let p = self.live.as_ref().unwrap();
        let d = self.edit.root();
        for edge in d
            .edges
            .iter()
            .filter(|e| e.from[0] == n.id && e.to[0] == "$out")
        {
            if let Some(v) = p.outlets.get(&format!("$out:{}", edge.to[1])) {
                return json!({"id":v["id"],"uid":v["uid"],"published":v["published"]!=false,"port":edge.from[1]});
            }
        }
        let ports: Vec<_> = if let Some(c) = &n.composite {
            c.outputs.iter().map(|v| v.id.as_str()).collect()
        } else if n.plugin.is_some() {
            vec!["0"]
        } else {
            vec!["out"]
        };
        json!({"published":false,"ports":ports})
    }
}
impl Dashboard {
    // A composite containing real endpoints exposes the signal crossing
    // its boundary. Never toggle a member's own HAL device as a side effect.
    pub(crate) fn boundary_publications(&self, id: u32) -> Vec<Value> {
        let Some(s) = self.internal.as_ref().filter(|s| s.inline()) else {
            return vec![];
        };
        let Some(members) = self.layout.members(id) else {
            return vec![];
        };
        let p = s.live.as_ref().unwrap();
        let key = |pin: &[String; 2]| {
            if !pin[0].starts_with('$') {
                return Some(format!("node:{}", pin[0]));
            }
            let alias = p.bindings.get(&format!("{}:{}", pin[0], pin[1]))?;
            self.device(alias)
                .map(|d| format!("device:{}", group::key(d)))
        };
        let mut exits = BTreeMap::new();
        let mut fallback = BTreeMap::new();
        let scope = self.node_scope(&format!("fold:{id}"));
        let label = self
            .layout
            .names
            .get(&scope)
            .cloned()
            .unwrap_or_else(|| format!("複合デバイス {id}"));
        for e in &s.edit.root().edges {
            let Some(src) = key(&e.from).filter(|k| members.contains(k)) else {
                continue;
            };
            let dst = key(&e.to);
            let outlet = if e.to[0] == "$out" {
                p.outlets.get(&format!("$out:{}", e.to[1]))
            } else {
                None
            };
            let mut publication = json!({"ports":[e.from[1]],"published":false});
            if let Some(v) = outlet {
                publication = json!({"uid":v["uid"],"id":v["id"],"published":v["published"]!=false,"port":e.from[1]});
            }
            let source = if src.starts_with("node:") {
                s.edit
                    .root()
                    .nodes
                    .iter()
                    .find(|n| n.id == e.from[0])
                    .map(|n| self.node_title(n))
                    .unwrap_or(src)
            } else {
                p.labels
                    .get(&format!("$in:{}", e.from[1]))
                    .cloned()
                    .unwrap_or(src)
            };
            let row = json!({"node":e.from[0],"name":label,"revision":[scope,members,e.from],"port":e.from[1],"label":format!("{source} · {}",e.from[1]),"publication":publication});
            let map = if outlet.is_some() || !dst.as_ref().is_some_and(|k| members.contains(k)) {
                &mut exits
            } else {
                &mut fallback
            };
            if outlet.is_some() || !map.contains_key(&e.from) {
                map.insert(e.from.clone(), row);
            }
        }
        if exits.is_empty() {
            exits = fallback
        }
        exits.into_values().collect()
    }
    pub(crate) fn request_publication(
        &mut self,
        row: &Value,
        v: &Value,
        serial: u64,
    ) -> Result<(), String> {
        let s = self
            .internal
            .as_ref()
            .filter(|s| s.inline())
            .ok_or("通常のパッチベイで設定してください。")?;
        let p = s.live.as_ref().unwrap();
        if p.pending || p.rev != self.state.status["revision"] || self.live.busy() {
            return Err("変更の適用後にお試しください。".into());
        }
        let publication = &row["publication"];
        let on = v["published"].as_bool().ok_or("公開状態が不正です。")?;
        let mut args = json!({"publication":publication,"serial":serial,"on":on});
        if publication["uid"].is_null() {
            let port = list(&publication["ports"])
                .iter()
                .find(|k| **k == v["port"])
                .ok_or("出力を指定してください。")?;
            if !on {
                return Err("公開先がありません。".into());
            }
            let channels = v["channels"]
                .as_u64()
                .filter(|n| matches!(n, 1 | 2))
                .ok_or("チャンネル数を選んでください。")?;
            let mut copy = Editor::new_patch(s.edit.root().clone());
            let outlet = (1..)
                .map(|i| format!("public{i}"))
                .find(|id| !p.bindings.contains_key(&format!("$out:{id}")))
                .unwrap();
            copy.action(
                &json!({"op":"device","side":"$out","port":{"id":outlet,"channels":channels}}),
            )?;
            copy.action(&json!({"op":"connect","from":[row["node"],port],"to":["$out",outlet]}))?;
            let mut bindings = p.bindings.clone();
            bindings.insert(format!("$out:{outlet}"), "id:pending".into());
            patch_graph::export(copy.root(), &bindings, &p.snapshot)
                .map_err(|e| format!("入力と出力のルーティングを確認してください。{e}"))?;
            let digest = audiorouter::library::digest(&json!([row["revision"], p.rev]).to_string());
            let id = format!("arfx_{}", &digest.trim_start_matches("sha256:")[..20]);
            let name = format!("AudioRouter · {}", strval(&row["name"]));
            args["create"] = json!({"id":id,"name":name,"channels":channels,"input_only":true,"published":false});
            args["graph"] = json!(copy.root());
            args["bindings"] = json!(bindings);
            args["outlet"] = json!(format!("$out:{outlet}"));
            args["snapshot"] = p.snapshot.clone();
        }
        self.tx
            .try_send(("local.publish".into(), args, p.rev.clone()))
            .map_err(|_| "操作が混み合っています。".to_owned())
    }
}

// Stage a private mic. Only make it visible once the complete branch has
// been accepted. No HAL work, sleeps or registry writes on the UI/audio thread.
pub(crate) fn publish(
    a: &Value,
    rev: Value,
    mut call: impl FnMut(&str, Value, Value) -> Result<Value, String>,
) -> Result<Value, String> {
    let set = |v: &Value| json!({"id":v["id"],"uid":v["uid"],"published":a["on"]});
    if a["publication"]["uid"].is_string() {
        return call("virtual.update", set(&a["publication"]), rev);
    }
    let d: Definition = serde_json::from_value(a["graph"].clone()).map_err(|e| e.to_string())?;
    let mut p = LivePatch {
        snapshot: a["snapshot"].clone(),
        bindings: serde_json::from_value(a["bindings"].clone()).map_err(|e| e.to_string())?,
        ..Default::default()
    };
    let created = call("virtual.create", a["create"].clone(), rev)?;
    let v = list(&created["data"])
        .iter()
        .find(|r| r["id"] == a["create"]["id"] && r["published"] == false && r["uid"].is_string())
        .ok_or("非公開端子の作成を確認できません。")?;
    let rev = created["revision"].clone();
    p.bindings.insert(
        strval(&a["outlet"]).into(),
        format!("id:coreaudio:{}", strval(&v["uid"])),
    );
    let result = (|| {
        p.proposed = p.compile(&d)?;
        let now = call("status", json!({}), Value::Null)?;
        if now["revision"] != rev
            || ["preset", "scene", "routes", "processors", "selection"]
                .iter()
                .any(|k| now["data"]["snapshot"][*k] != p.snapshot[*k])
        {
            return Err("ルーティングが変更されました。再度お試しください。".into());
        }
        call(
            "graph.apply",
            json!({"graph":p.proposed,"node_patch":true,"selection_generation":now["data"]["snapshot"]["selection_generation"],"inventory_generation":now["data"]["inventory_generation"]}),
            rev.clone(),
        )
    })();
    let applied = match result {
        Ok(r) => r,
        Err(e) => {
            if call("virtual.remove", json!({"id":v["id"],"uid":v["uid"]}), rev).is_err() {
                return Err(format!("{e} 非公開端子が残っている可能性があります。"));
            }
            return Err(e);
        }
    };
    p.remember(&d);
    call("virtual.update", set(v), applied["revision"].clone())
        .map_err(|e| format!("接続は完了しましたが端子は非公開です。{e}"))
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use audiorouter::composite::Node;

    fn parallel_gains() -> (Editor, LivePatch) {
        let rows = json!([
            {"id":"a","from":"src","to":"dst","from_channels":[1,1],"to_channels":[1,2],
             "mute":true,"nodes":[Node::gain("trim",-3.)],"bindings":{"nodes":{"trim":"a_db"}}},
            {"id":"b","from":"src","to":"dst","from_channels":[2,2],"to_channels":[1,2],
             "mute":false,"nodes":[Node::gain("trim",-4.)],"bindings":{"nodes":{"trim":"b_db"}}},
            {"id":"c","from":"oth","to":"tap","from_channels":[1,1],"to_channels":[1,2],"mute":false}
        ]);
        let snapshot = json!({"routes":rows,"graph":{"routes":rows}});
        let (d, bindings) = patch_graph::import(&snapshot).unwrap();
        (
            Editor::new_patch(d),
            LivePatch {
                snapshot,
                bindings,
                ..Default::default()
            },
        )
    }

    fn applied(p: &mut LivePatch, e: &Editor) -> Editor {
        p.proposed = p.compile(e.root()).unwrap();
        let next = json!({"routes":p.proposed["routes"],"graph":p.proposed});
        let (saved, bindings) = LivePatch::restore(&p.cache_value(e.root()), &next).unwrap();
        p.bindings = bindings;
        p.snapshot = next;
        assert_eq!(p.compile(&saved).unwrap(), p.proposed);
        Editor::new_patch(saved)
    }

    #[::core::prelude::v1::test]
    fn gain_inserted_into_a_pending_tap_inherits_the_selected_channels() {
        for edge in ["device_1_0", "route_1"] {
            for tap_first in [false, true] {
                for depth in [1, 3] {
                    let (mut e, mut p) = parallel_gains();
                    e.action(&json!({"op":"add","kind":"gain"})).unwrap();
                    let connect = json!({"op":"connect","from":"gain1","to":["$out","p2"]});
                    let insert = json!({"op":"insert","existing":"gain1","edge":edge});
                    if tap_first {
                        e.action(&connect).unwrap();
                        assert!(p.compile(e.root()).is_err());
                        assert!(
                            e.insertion_candidates(edge, &Value::Null)
                                .iter()
                                .any(|(_, spec)| spec["existing"] == "gain1")
                        );
                        e.action(&insert).unwrap();
                    } else {
                        e.action(&insert).unwrap();
                        e.action(&connect).unwrap();
                    }
                    for _ in 1..depth {
                        let wire = e
                            .root()
                            .edges
                            .iter()
                            .find(|w| w.to[0] == "gain1")
                            .unwrap()
                            .id
                            .clone();
                        e.action(&json!({"op":"insert","kind":"gain","edge":wire}))
                            .unwrap();
                    }
                    let mut draft = e.root().clone();
                    draft.outputs.reverse();
                    draft.edges.reverse();
                    let reversed = p.compile(&draft).unwrap();
                    let saved = applied(&mut p, &e);
                    assert_eq!(p.proposed, reversed);
                    assert_eq!(saved.root().nodes.len(), 2 + depth);
                    assert_eq!(p.proposed["routes"][3]["from_channels"], json!([2, 2]));
                    assert_eq!(p.proposed["routes"][0]["mute"], true);
                    assert_eq!(p.proposed["routes"][1]["bindings"]["nodes"]["trim"], "b_db");
                }
            }
        }
    }

    #[::core::prelude::v1::test]
    fn new_gain_uses_the_input_width_only_when_no_route_constrains_it() {
        let (mut e, p) = parallel_gains();
        let tap = json!({"op":"connect","from":"gain1","to":["$out","p2"]});
        e.action(&json!({"op":"add","kind":"gain"})).unwrap();
        e.action(&tap).unwrap();
        e.action(&json!({"op":"connect","from":["$in","p1"],"to":"gain1"}))
            .unwrap();
        assert_eq!(
            p.compile(e.root()).unwrap()["routes"][3]["from_channels"],
            json!([1, 2])
        );

        let (mut e, p) = parallel_gains();
        e.action(&json!({"op":"insert","kind":"gain","edge":"device_0_0"}))
            .unwrap();
        e.action(&json!({"op":"disconnect","id":"device_1_0"}))
            .unwrap();
        e.action(&json!({"op":"connect","from":"gain1","to":"device_1_0"}))
            .unwrap();
        e.action(&tap).unwrap();
        assert!(p.compile(e.root()).unwrap_err().contains("入力チャンネル"));
    }

    #[::core::prelude::v1::test]
    fn reconnecting_a_gain_preserves_its_native_binding_after_repeated_insertions() {
        for channels in [[1, 1], [2, 2], [2, 1], [1, 2]] {
            let (_, mut p) = parallel_gains();
            p.snapshot["routes"][1]["from_channels"] = json!(channels);
            p.snapshot["graph"]["routes"] = p.snapshot["routes"].clone();
            let (d, bindings) = patch_graph::import(&p.snapshot).unwrap();
            p.bindings = bindings;
            let mut e = Editor::new_patch(d);
            for stage in 0..=3 {
                let wire = e
                    .root()
                    .edges
                    .iter()
                    .find(|w| w.to[0] == "device_1_0")
                    .unwrap()
                    .clone();
                e.action(&json!({"op":"disconnect","id":wire.id})).unwrap();
                assert!(p.compile(e.root()).is_err());
                e.action(&json!({"op":"connect","from":wire.from,"to":wire.to}))
                    .unwrap();
                assert_eq!(p.compile(e.root()).unwrap(), p.snapshot["graph"]);
                if stage == 0 {
                    e.action(&json!({"op":"connect","from":"device_1_0","to":["$out","p2"]}))
                        .unwrap();
                }
                e.action(&json!({"op":"insert","edge":wire.id,"kind":"gain"}))
                    .unwrap();
                e = applied(&mut p, &e);
                assert_eq!(p.proposed["routes"][0]["mute"], true);
                assert_eq!(p.proposed["routes"][1]["bindings"]["nodes"]["trim"], "b_db");
                for i in [1, 3] {
                    assert_eq!(
                        p.proposed["routes"][i]["nodes"][stage + 1],
                        json!(Node::gain("trim", -4.))
                    );
                    assert_eq!(p.proposed["routes"][i]["from_channels"], json!(channels));
                }
            }
        }
    }

    #[::core::prelude::v1::test]
    fn reconnect_parallel_gain_pins_in_any_order() {
        let (_, mut p) = parallel_gains();
        let mut third = p.snapshot["routes"][0].clone();
        third["id"] = json!("c");
        third["nodes"] = json!([Node::gain("trim", -5.)]);
        third["bindings"]["nodes"]["trim"] = json!("c_db");
        third["from_channels"] = json!([2, 1]);
        p.snapshot["routes"][2] = third;
        p.snapshot["graph"]["routes"] = p.snapshot["routes"].clone();
        let (d, bindings) = patch_graph::import(&p.snapshot).unwrap();
        p.bindings = bindings;
        let orders = [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ];
        for sides in [1, 2, 3] {
            for unplug in orders {
                for plug in orders {
                    let mut e = Editor::new_patch(d.clone());
                    // Keep one input disconnected across both-side edits so
                    // the live editor cannot apply an intermediate deletion.
                    if sides == 3 {
                        e.action(&json!({"op":"add","kind":"gain"})).unwrap();
                        e.action(&json!({"op":"connect","from":"gain1","to":["$out","p1"]}))
                            .unwrap();
                    }
                    let wires = |i| {
                        d.edges.iter().filter(move |w| {
                            (sides & 1 != 0 && w.id == format!("device_{i}_0"))
                                || (sides & 2 != 0 && w.id == format!("route_{i}"))
                        })
                    };
                    for wire in unplug.into_iter().flat_map(wires) {
                        e.action(&json!({"op":"disconnect","id":wire.id})).unwrap();
                    }
                    for wire in plug.into_iter().flat_map(wires) {
                        e.action(&json!({"op":"connect","from":wire.from,"to":wire.to}))
                            .unwrap();
                    }
                    if sides == 3 {
                        assert!(p.compile(e.root()).is_err());
                        e.action(&json!({"op":"delete","id":"gain1"})).unwrap();
                    }
                    assert_eq!(p.compile(e.root()).unwrap(), p.snapshot["graph"]);
                    let mut saved = applied(&mut p, &e);
                    saved
                        .action(&json!({"op":"insert","edge":"route_1","kind":"gain"}))
                        .unwrap();
                    let result = p.compile(saved.root()).unwrap();
                    for i in [0, 2] {
                        assert_eq!(result["routes"][i], p.snapshot["routes"][i]);
                    }
                    assert_eq!(result["routes"][1]["nodes"][1]["id"], "gain1");
                }
            }
        }
    }

    #[::core::prelude::v1::test]
    fn ambiguous_parallel_replacements_do_not_take_the_first_binding() {
        let (mut e, p) = parallel_gains();
        for i in [0, 1] {
            e.action(&json!({"op":"disconnect","id":format!("route_{i}")}))
                .unwrap();
        }
        for src in ["device_1_0", "trim"] {
            e.action(&json!({"op":"add","kind":"gain"})).unwrap();
            let id = e.root().nodes.last().unwrap().id.clone();
            e.action(&json!({"op":"connect","from":src,"to":id}))
                .unwrap();
            e.action(&json!({"op":"connect","from":id,"to":["$out","p1"]}))
                .unwrap();
        }
        assert!(p.compile(e.root()).unwrap_err().contains("平行"));
    }

    #[::core::prelude::v1::test]
    fn moving_a_gain_to_another_output_preserves_only_its_channels() {
        let (mut e, p) = parallel_gains();
        e.action(&json!({"op":"disconnect","id":"route_1"}))
            .unwrap();
        e.action(&json!({"op":"connect","from":"device_1_0","to":["$out","p2"]}))
            .unwrap();
        let result = p.compile(e.root()).unwrap();
        assert_eq!(result["routes"][0], p.snapshot["routes"][0]);
        assert_eq!(result["routes"][1], p.snapshot["routes"][2]);
        let moved = &result["routes"][2];
        assert_eq!(moved["from_channels"], json!([2, 2]));
        assert_eq!(moved["to"], "tap");
        assert_eq!(moved["nodes"], p.snapshot["routes"][1]["nodes"]);
        assert_ne!(moved["id"], "b");
        assert_eq!(moved["bindings"], json!({}));
    }

    #[::core::prelude::v1::test]
    fn changing_a_gain_source_does_not_steal_an_existing_route() {
        let (_, mut p) = parallel_gains();
        let mut other = p.snapshot["routes"][0].clone();
        other["id"] = json!("other");
        other["from"] = json!("oth");
        p.snapshot["routes"]
            .as_array_mut()
            .unwrap()
            .push(other.clone());
        p.snapshot["graph"]["routes"] = p.snapshot["routes"].clone();
        let (d, bindings) = patch_graph::import(&p.snapshot).unwrap();
        p.bindings = bindings;
        let mut e = Editor::new_patch(d);
        e.action(&json!({"op":"disconnect","id":"device_1_0"}))
            .unwrap();
        e.action(&json!({"op":"connect","from":["$in","p2"],"to":"device_1_0"}))
            .unwrap();
        let out = p.compile(e.root()).unwrap();
        assert_eq!(out["routes"][2], other);
        let new = &out["routes"][3];
        assert_eq!(new["from"], "oth");
        assert_eq!(new["bindings"], json!({}));
        assert_eq!(new["mute"], false);
        assert_eq!(new["nodes"][0]["id"], "device_1_0");
    }

    #[::core::prelude::v1::test]
    fn inserting_an_aliased_gain_into_its_namesake_is_ambiguous() {
        let (mut e, p) = parallel_gains();
        for id in ["route_1", "device_1_0"] {
            e.action(&json!({"op":"disconnect","id":id})).unwrap();
        }
        e.action(&json!({"op":"insert","edge":"route_0","existing":"device_1_0"}))
            .unwrap();
        assert!(p.compile(e.root()).unwrap_err().contains("重複"));
    }

    #[::core::prelude::v1::test]
    fn inserting_before_a_shared_aliased_gain_keeps_one_editable_chain() {
        let (mut e, mut p) = parallel_gains();
        e.action(&json!({"op":"connect","from":"device_1_0","to":["$out","p2"]}))
            .unwrap();
        e = applied(&mut p, &e);
        for stage in 1..=3 {
            let wire = e
                .root()
                .edges
                .iter()
                .find(|w| w.to[0] == "device_1_0")
                .unwrap()
                .id
                .clone();
            e.action(&json!({"op":"insert","edge":wire,"kind":"gain"}))
                .unwrap();
            e = applied(&mut p, &e);
            assert_eq!(e.root().nodes.len(), 2 + stage);
            for i in [1, 3] {
                assert_eq!(p.proposed["routes"][i]["nodes"][stage]["id"], "trim");
                assert_eq!(p.proposed["routes"][i]["from_channels"], json!([2, 2]));
            }
        }
    }

    #[::core::prelude::v1::test]
    fn cached_gain_layout_survives_repeated_publication() {
        let rows = json!([{"id":"mic","from":"mic","to":"bus","mute":false,"from_channels":[2,2],"to_channels":[1,2]}]);
        let snapshot = json!({"routes":rows,"graph":{"routes":rows}});
        let (d, bindings) = patch_graph::import(&snapshot).unwrap();
        let mut editor = Editor::new_patch(d);
        editor
            .action(&json!({"op":"insert","edge":"route_0","kind":"gain"}))
            .unwrap();
        let mut d = editor.root().clone();
        let mut p = LivePatch {
            snapshot,
            bindings,
            ..Default::default()
        };
        for i in 0..=3 {
            if i > 0 {
                let id = format!("tap{i}");
                d.outputs.push(Port {
                    id: id.clone(),
                    channels: 2,
                });
                p.bindings.insert(format!("$out:{id}"), id.clone());
                d.edges.push(audiorouter::composite::Edge {
                    id: id.clone(),
                    from: d
                        .edges
                        .iter()
                        .find(|e| e.id == "route_0")
                        .unwrap()
                        .from
                        .clone(),
                    to: ["$out".into(), id],
                });
            }
            p.proposed = p.compile(&d).unwrap();
            let next = json!({"routes":p.proposed["routes"],"graph":p.proposed});
            assert!(
                list(&next["routes"])
                    .iter()
                    .all(|r| r["from_channels"] == json!([2, 2]))
            );
            let mut cache = p.cache_value(&d);
            if i == 0 {
                cache.as_object_mut().unwrap().remove("import_ids");
            }
            let (saved, bindings) = LivePatch::restore(&cache, &next).unwrap();
            if i > 0 {
                d.edges.last_mut().unwrap().id = format!("route_{i}");
            }
            assert_eq!(saved, d);
            assert_eq!(
                p.proposed,
                LivePatch::compile_graph(&saved, &bindings, &next, None).unwrap()
            );
            p.snapshot = next;
            p.bindings = bindings;
            d = saved;
        }
    }

    #[::core::prelude::v1::test]
    fn deleting_routes_preserves_shared_gain_ownership_and_later_taps() {
        for gain in ["trim", "device_1_0"] {
            for removed in [0, 1, 2, 3, 4] {
                for depth in [0, 4] {
                    let (mut e, mut p) = parallel_gains();
                    let first = if gain == "trim" { "other_trim" } else { "trim" };
                    if first != "trim" {
                        p.snapshot["routes"][0]["nodes"][0]["id"] = json!(first);
                        p.snapshot["routes"][0]["bindings"]["nodes"] = json!({(first):"a_db"});
                        p.snapshot["graph"]["routes"] = p.snapshot["routes"].clone();
                        e = Editor::new_patch(patch_graph::import(&p.snapshot).unwrap().0);
                    }
                    // Keep two taps so even removing the original owner leaves
                    // one shared chain. The third output starts unconnected.
                    let mut d = e.root().clone();
                    d.outputs.push(Port {
                        id: "p3".into(),
                        channels: 2,
                    });
                    p.bindings.insert("$out:p3".into(), "tap2".into());
                    e = Editor::new_patch(d);
                    for output in ["p2", "p3"] {
                        e.action(&json!({"op":"connect","from":gain,"to":["$out",output]}))
                            .unwrap();
                        e = applied(&mut p, &e);
                    }
                    for _ in 0..depth {
                        let wire = e
                            .root()
                            .edges
                            .iter()
                            .find(|w| w.to[0] == gain)
                            .unwrap()
                            .id
                            .clone();
                        e.action(&json!({"op":"insert","kind":"gain","edge":wire}))
                            .unwrap();
                        e = applied(&mut p, &e);
                    }
                    let mut expected = p.snapshot["routes"].clone();
                    expected.as_array_mut().unwrap().remove(removed);
                    if removed == 0 {
                        e.action(&json!({"op":"delete","id":first})).unwrap();
                    } else {
                        e.action(&json!({"op":"disconnect","id":format!("route_{removed}")}))
                            .unwrap();
                    }
                    e = applied(&mut p, &e);
                    assert_eq!(p.proposed["routes"], expected);
                    assert_eq!(e.root().nodes.len(), depth + 2 - usize::from(removed == 0));
                    e.action(&json!({"op":"set","id":gain,"key":"gain","value":-15}))
                        .unwrap();
                    for row in expected.as_array_mut().unwrap() {
                        if row["from_channels"] == json!([2, 2]) {
                            row["nodes"][depth]["gain_db"] = json!(-15.);
                        }
                    }
                    e = applied(&mut p, &e);
                    assert_eq!(p.proposed["routes"], expected);
                    let mut d = e.root().clone();
                    d.outputs.push(Port {
                        id: "p4".into(),
                        channels: 2,
                    });
                    p.bindings.insert("$out:p4".into(), "tap3".into());
                    e = Editor::new_patch(d);
                    e.action(&json!({"op":"connect","from":gain,"to":["$out","p4"]}))
                        .unwrap();
                    let _ = applied(&mut p, &e);
                    let tap = &p.proposed["routes"][4];
                    assert_eq!(tap["from_channels"], json!([2, 2]));
                    assert_eq!(tap["nodes"][depth]["id"], "trim");
                    assert_eq!(tap["nodes"][depth]["gain_db"], -15.);
                }
            }
        }
    }

    #[::core::prelude::v1::test]
    fn cached_parallel_edges_do_not_follow_compacted_indices() {
        for equal in [false, true] {
            let rows: Vec<_> = ["a", "b", "c"].iter().enumerate().map(|(i,id)| {
                let node = if equal { Node::gain("trim",-10.) } else { Node::gain(id,-10.*i as f32) };
                json!({"id":id,"from":"mic","to":"bus","mute":i==2,"from_channels":[1],"to_channels":[1],"nodes":[node]})
            }).collect();
            let snapshot = json!({"routes":rows,"graph":{"routes":rows}});
            let (mut d, bindings) = patch_graph::import(&snapshot).unwrap();
            let mut p = LivePatch {
                snapshot,
                bindings,
                ..Default::default()
            };
            d.edges
                .retain(|e| e.id != "route_0" && e.id != "device_0_0");
            d.nodes.remove(0);
            p.proposed = p.compile(&d).unwrap();
            let next = json!({"routes":p.proposed["routes"],"graph":p.proposed});
            assert_eq!(next["routes"], json!(&rows[1..]));
            let mut invalid = p.cache_value(&d);
            let (saved, bindings) = LivePatch::restore(&invalid, &next).unwrap();
            assert_eq!(
                LivePatch::compile_graph(&saved, &bindings, &next, None).unwrap(),
                p.proposed
            );
            invalid["import_ids"] = json!(["a", "b", "c"]);
            assert!(LivePatch::restore(&invalid, &next).is_none());
            invalid.as_object_mut().unwrap().remove("import_ids");
            assert!(LivePatch::restore(&invalid, &next).is_none());
            let (fresh, bindings) = patch_graph::import(&next).unwrap();
            let p = LivePatch {
                snapshot: next.clone(),
                bindings,
                proposed: next["graph"].clone(),
                ..Default::default()
            };
            let cache = p.cache_value(&fresh);
            let (saved, _) = LivePatch::restore(&cache, &next).unwrap();
            assert_eq!(saved, fresh);
            assert_eq!(p.compile(&saved).unwrap(), p.proposed);
            let mut stale = cache;
            stale["definition"]["nodes"][0]["gain_db"] = json!(-42.);
            assert!(LivePatch::restore(&stale, &next).is_none());
        }
    }
    #[::core::prelude::v1::test]
    fn generated_parallel_taps_keep_identity_after_reorder_insert_and_delete() {
        for equal in [false, true] {
            for removed in 0..3 {
                let rows: Vec<_> = ["a", "b", "c", "bus"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, id)| {
                        let channels = match (equal, i) {
                            (false, 1) => [2, 2],
                            (false, 2) => [2, 1],
                            _ => [1, 1],
                        };
                        let gain = if equal {
                            Node::gain("trim", -6.)
                        } else {
                            Node::gain(id, -3. * i as f32)
                        };
                        json!({
                            "id":id, "from":if i==3 {"other"} else {"mic"}, "to":id,
                            "mute":false, "from_channels":channels, "to_channels":[1,2], "nodes":[gain]
                        })
                    })
                    .collect();
                let snapshot = json!({"routes":rows,"graph":{"routes":rows}});
                let (mut d, bindings) = patch_graph::import(&snapshot).unwrap();
                let mut p = LivePatch {
                    snapshot,
                    bindings,
                    ..Default::default()
                };
                let sources = if equal {
                    ["trim", "device_1_0", "device_2_0"]
                } else {
                    ["a", "b", "c"]
                };
                for (i, src) in sources.iter().enumerate() {
                    let mut edit = Editor::new_patch(d);
                    edit.action(&json!({"op":"connect","from":src,"to":["$out","p4"]}))
                        .unwrap();
                    d = edit.root().clone();
                    p.proposed = p.compile(&d).unwrap();
                    let mut next = json!({"routes":p.proposed["routes"],"graph":p.proposed});
                    assert_eq!(
                        next["routes"][i + 4]["from_channels"],
                        rows[i]["from_channels"]
                    );
                    // A mute change is independent of the saved canvas.
                    next["routes"][i + 4]["mute"] = json!(i == 1);
                    next["graph"]["routes"] = next["routes"].clone();
                    let cache = p.cache_value(&d);
                    (d, p.bindings) = LivePatch::restore(&cache, &next).unwrap();
                    assert_eq!(d.nodes.len(), 4);
                    if i == 2 {
                        let mut legacy = cache.clone();
                        legacy.as_object_mut().unwrap().remove("applied_ids");
                        assert!(LivePatch::restore(&legacy, &next).is_none());
                        let mut stale = cache;
                        stale["applied_ids"].as_array_mut().unwrap().swap(4, 6);
                        assert!(LivePatch::restore(&stale, &next).is_none());
                    }
                    p.snapshot = next;
                    d.edges.reverse();
                    assert_eq!(p.compile(&d).unwrap(), p.snapshot["graph"]);
                }
                let keep = 4 + (removed + 1) % 3;
                let mut edit = Editor::new_patch(d);
                edit.action(&json!({"op":"insert","kind":"gain","edge":format!("route_{keep}")}))
                    .unwrap();
                edit.action(&json!({"op":"set","id":"gain1","key":"gain","value":-15}))
                    .unwrap();
                p.proposed = p.compile(edit.root()).unwrap();
                let mut expected = p.snapshot["routes"].clone();
                expected[keep]["nodes"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!(Node::gain("gain1", -15.)));
                assert_eq!(p.proposed["routes"], expected);
                let next = json!({"routes":expected,"graph":p.proposed});
                let (saved, bindings) =
                    LivePatch::restore(&p.cache_value(edit.root()), &next).unwrap();
                p.snapshot = next;
                p.bindings = bindings;
                let mut edit = Editor::new_patch(saved);
                edit.action(&json!({"op":"disconnect","id":format!("route_{}",removed+4)}))
                    .unwrap();
                p.proposed = p.compile(edit.root()).unwrap();
                expected.as_array_mut().unwrap().remove(removed + 4);
                assert_eq!(p.proposed["routes"], expected);
                let next = json!({"routes":expected,"graph":p.proposed});
                let (restored, bindings) =
                    LivePatch::restore(&p.cache_value(edit.root()), &next).unwrap();
                assert_eq!(restored.nodes.len(), edit.root().nodes.len());
                assert_eq!(
                    LivePatch::compile_graph(&restored, &bindings, &next, None).unwrap(),
                    p.proposed
                );
                let (fresh, bindings) = patch_graph::import(&next).unwrap();
                assert_eq!(
                    LivePatch::compile_graph(&fresh, &bindings, &next, None).unwrap(),
                    p.proposed
                );
            }
        }
    }
}
