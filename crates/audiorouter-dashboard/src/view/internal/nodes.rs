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
                            crate::failure::report(None, "配線が変更されました。");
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
                    for i in 0..ports.len().max(1) {
                        let title = if ports.len() > 1 {
                            format!("他のアプリに公開（{}）", strval(&ports[i]))
                        } else {
                            "他のアプリに公開".into()
                        };
                        items.insert((1+i).min(items.len()),json!({"title":title,"op":format!("publish:{i}"),"enabled":true,"checked":on}));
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
                return true;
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
            crate::failure::report(None, "先に配線の下書きを確定してください。");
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
            .ok_or("配線図を開いてください。")?;
        let t = &e["selection"];
        let root = s.edit.root();
        let digest = audiorouter::library::digest(&json!(root).to_string());
        if t["revision"] != self.state.status["revision"] || t["digest"] != digest {
            return Err("配線が変更されました。再選択してください。".into());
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
            return Err("配線のあるデバイスを選択してください。".into());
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
            .ok_or("通常の配線図で設定してください。")?;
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
            let mut copy = Editor::new_patch(s.edit.root().clone());
            let outlet = (1..)
                .map(|i| format!("public{i}"))
                .find(|id| !p.bindings.contains_key(&format!("$out:{id}")))
                .unwrap();
            copy.action(&json!({"op":"device","side":"$out","port":{"id":outlet,"channels":1}}))?;
            copy.action(&json!({"op":"connect","from":[row["node"],port],"to":["$out",outlet]}))?;
            let mut bindings = p.bindings.clone();
            bindings.insert(format!("$out:{outlet}"), "id:pending".into());
            patch_graph::export(copy.root(), &bindings, &p.snapshot)
                .map_err(|e| format!("入力と出力の配線を確認してください。{e}"))?;
            let digest = audiorouter::library::digest(&json!([row["revision"], p.rev]).to_string());
            let id = format!("arfx_{}", &digest.trim_start_matches("sha256:")[..20]);
            let name = format!("AudioRouter · {}", strval(&row["name"]));
            args["create"] = json!({"id":id,"name":name,"channels":1,"input_only":true,"published":false,"low_latency":true});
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
            return Err("配線が変更されました。再度お試しください。".into());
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
        .map_err(|e| format!("配線は完了しましたが端子は非公開です。{e}"))
}
