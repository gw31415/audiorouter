//! Drafts can have loose cables. Only a complete root can be compiled.
#[cfg(test)]
use audiorouter::composite::Instance;
use audiorouter::composite::{Control, Definition, Edge, KOE, Node, Target};
use serde_json::{Value, json};
use std::collections::HashSet;

mod groups;
pub use groups::flatten_patch;

struct Change {
    root: Definition,
    path: Vec<String>,
}

pub struct Editor {
    patch: bool,
    original: Definition,
    root: Definition,
    path: Vec<String>,
    undo: Vec<Change>,
    redo: Vec<Change>,
}

impl Editor {
    pub fn new_patch(root: Definition) -> Self {
        Self {
            patch: true,
            ..Self::new(root)
        }
    }
    pub fn new(root: Definition) -> Self {
        Self {
            patch: false,
            original: root.clone(),
            root,
            path: vec![],
            undo: vec![],
            redo: vec![],
        }
    }
    pub fn current(&self) -> &Definition {
        let mut d = &self.root;
        for id in &self.path {
            d = d
                .nodes
                .iter()
                .find(|n| &n.id == id)
                .and_then(|n| n.composite.as_deref())
                .expect("editor path");
        }
        d
    }
    pub fn root(&self) -> &Definition {
        &self.root
    }
    pub fn path(&self) -> &[String] {
        &self.path
    }
    pub fn mark_saved(&mut self) {
        self.original = self.root.clone();
    }
    pub fn dirty(&self) -> bool {
        self.root != self.original
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    #[cfg(test)]
    pub fn validate(&self) -> Result<usize, String> {
        validate(&self.root)
    }

    pub fn action(&mut self, e: &Value) -> Result<(), String> {
        let op = e["op"].as_str().ok_or("操作を指定してください。")?;
        let id = e["id"].as_str().unwrap_or_default();
        match op {
            "undo" | "redo" => {
                let (src, dst) = if op == "undo" {
                    (&mut self.undo, &mut self.redo)
                } else {
                    (&mut self.redo, &mut self.undo)
                };
                let mut change = src.pop().ok_or("履歴がありません。")?;
                // Both directions return to the scope of the edit, even after navigation.
                self.path.clone_from(&change.path);
                std::mem::swap(&mut self.root, &mut change.root);
                dst.push(change);
                return Ok(());
            }
            "enter" => {
                if !self
                    .current()
                    .nodes
                    .iter()
                    .any(|n| n.id == id && n.composite.is_some())
                {
                    return Err("複合デバイスを選択してください。".into());
                }
                self.path.push(id.into());
                return Ok(());
            }
            "back" => {
                self.path.pop().ok_or("最上位です。")?;
                return Ok(());
            }
            _ => (),
        }
        let mut next = self.root.clone();
        let mut d = &mut next;
        for key in &self.path {
            d = d
                .nodes
                .iter_mut()
                .find(|n| &n.id == key)
                .and_then(|n| n.composite.as_deref_mut())
                .ok_or("階層が見つかりません。")?;
        }
        match op {
            "parameters" => {
                let values = e["values"]
                    .as_object()
                    .filter(|v| !v.is_empty())
                    .ok_or("変更がありません。")?;
                for (key, value) in values {
                    set(
                        d,
                        id,
                        key,
                        value.as_f64().ok_or("数値を指定してください。")? as f32,
                    )?;
                }
            }
            "group" => groups::group(d, e, self.patch)?,
            "expand" => groups::expand(d, id, false)?,
            "connect" => connect(d, &e["from"], &e["to"], self.patch && self.path.is_empty())?,
            "disconnect" => {
                let i = d
                    .edges
                    .iter()
                    .position(|edge| edge.id == id)
                    .ok_or("ルーティングがありません。")?;
                d.edges.remove(i);
            }
            "delete" => {
                let i = d
                    .nodes
                    .iter()
                    .position(|n| n.id == id)
                    .ok_or("削除するノードがありません。")?;
                d.nodes.remove(i);
                d.edges
                    .retain(|edge| edge.from[0] != id && edge.to[0] != id);
                d.controls.retain_mut(|c| {
                    c.targets.retain(|t| t.node != id);
                    !c.targets.is_empty()
                });
            }
            "device" if self.patch && self.path.is_empty() => {
                let ports = if e["side"] == "$in" {
                    &mut d.inputs
                } else {
                    &mut d.outputs
                };
                let port: audiorouter::composite::Port = serde_json::from_value(e["port"].clone())
                    .map_err(|_| "デバイスが不正です。")?;
                if ports.iter().any(|p| p.id == port.id) {
                    return Err("配置済みのデバイスです。".into());
                }
                ports.push(port);
            }
            "insert" if e["bridge"].is_object() && self.patch && self.path.is_empty() => {
                let input: audiorouter::composite::Port =
                    serde_json::from_value(e["bridge"]["input"].clone())
                        .map_err(|_| "入力端子が不正です。")?;
                let output: audiorouter::composite::Port =
                    serde_json::from_value(e["bridge"]["output"].clone())
                        .map_err(|_| "出力端子が不正です。")?;
                if d.inputs.iter().any(|v| v.id == output.id)
                    || d.outputs.iter().any(|v| v.id == input.id)
                {
                    return Err("使用中の端子です。".into());
                }
                let wire = d
                    .edges
                    .iter_mut()
                    .find(|w| w.id == e["edge"])
                    .ok_or("接続が変更されました。")?;
                let src = wire.from.clone();
                wire.from = ["$in".into(), output.id.clone()];
                wire.id = format!("bridge_{}", wire.id);
                let sink = json!(["$out", input.id]);
                d.inputs.push(output);
                d.outputs.push(input);
                connect(d, &json!(src), &sink, true)?;
            }
            "insert" => {
                let index = d
                    .edges
                    .iter()
                    .position(|edge| edge.id == e["edge"])
                    .ok_or("接続が変更されました。")?;
                let src = d.edges[index].from.clone();
                let id = if let Some(id) = e["existing"].as_str() {
                    if !d.nodes.iter().any(|n| n.id == id) {
                        return Err("デバイスがありません。".into());
                    }
                    id.to_owned()
                } else {
                    add(d, e)?;
                    d.nodes.last().unwrap().id.clone()
                };
                let endpoint = |key: &str| {
                    if e[key].is_string() {
                        json!([id, e[key]])
                    } else {
                        json!(id)
                    }
                };
                let input = port(d, &endpoint("input"), false)?;
                let output = port(d, &endpoint("output"), true)?;
                let destination = d.edges[index].to.clone();
                if src[0] == id || destination[0] == id {
                    return Err("接続元と接続先は挿入できません。".into());
                }
                // Validate both halves with the same cycle and occupancy rules as dragging.
                // Retain the downstream edge identity for gain, mute and channel bindings.
                let old = d.edges.remove(index);
                connect(
                    d,
                    &json!(output),
                    &json!(destination),
                    self.patch && self.path.is_empty(),
                )?;
                let mut downstream = d.edges.pop().unwrap();
                downstream.id = old.id;
                d.edges.insert(index, downstream);
                connect(
                    d,
                    &json!(src),
                    &json!(input),
                    self.patch && self.path.is_empty(),
                )?;
            }
            "add" => add(d, e)?,
            "set" => set(
                d,
                id,
                e["key"].as_str().unwrap_or_default(),
                e["value"].as_f64().ok_or("数値を指定してください。")? as f32,
            )?,
            _ => return Err("未対応の操作です。".into()),
        }
        // Restore an unplugged cable by both pins, independent of drag
        // order. Only a Gain's single input retains its slot when the
        // upstream pin changes. Export checks the actual source device.
        if self.patch
            && self.path.is_empty()
            && (op == "connect" || (op == "insert" && e["existing"].is_string()))
            && let Some((wire, others)) = next.edges.split_last_mut()
        {
            let mut candidates = self.original.edges.iter().filter(|old| {
                old.to == wire.to
                    && (old.from == wire.from || old.id.starts_with("device_"))
                    && !others.iter().any(|w| w.id == old.id)
            });
            if let Some(saved) = candidates.next()
                && candidates.next().is_none()
            {
                wire.id.clone_from(&saved.id);
            }
        }
        if next != self.root {
            if matches!(op, "insert" | "add" | "connect" | "group" | "expand") {
                check_size(&next, usize::from(!self.patch), &mut (256, 1024))?;
            }
            if self.undo.len() >= 64 {
                self.undo.remove(0);
            }
            self.undo.push(Change {
                root: std::mem::replace(&mut self.root, next),
                path: self.path.clone(),
            });
            self.redo.clear();
        }
        Ok(())
    }

    pub fn insertion_candidates(&self, edge: &str, catalog: &Value) -> Vec<(String, Value)> {
        use audiorouter::device::Device;
        let d = self.current();
        let Some(wire) = d.edges.iter().find(|w| w.id == edge) else {
            return vec![];
        };
        let mut choices = Vec::new();
        let mut append = |label: String, mut spec: Value, child: Option<&Definition>| {
            spec["edge"] = json!(edge);
            spec["op"] = json!("insert");
            if let Some(c) = child {
                for i in &c.inputs {
                    for o in &c.outputs {
                        if d.edges
                            .iter()
                            .any(|e| e.to[0] == spec["existing"] && e.to[1] == i.id)
                        {
                            continue;
                        }
                        spec["input"] = json!(i.id);
                        spec["output"] = json!(o.id);
                        let title = if c.inputs.len() * c.outputs.len() > 1 {
                            format!("{label}（{} → {}）", i.id, o.id)
                        } else {
                            label.clone()
                        };
                        choices.push((title, spec.clone()));
                    }
                }
            } else {
                choices.push((label, spec))
            }
        };
        for class in Device::PROCESSING
            .into_iter()
            .filter_map(Device::processing)
            .filter(|c| c.can_insert() && !c.has("Composite"))
        {
            append(class.title.into(), json!({"kind":class.kind}), None);
        }
        if let Some(map) = catalog.as_object() {
            for (label, value) in map {
                if let Ok(c) = serde_json::from_value::<Definition>(value.clone()) {
                    append(
                        format!("複合デバイス　{label}"),
                        json!({"kind":"nested","library":label}),
                        Some(&c),
                    )
                }
            }
        }
        for n in &d.nodes {
            let class = Device::node(n);
            if !class.can_insert() || n.id == wire.from[0] || n.id == wire.to[0] {
                continue;
            }
            if n.composite.is_none()
                && !class.has("Mixer")
                && d.edges.iter().any(|w| w.to[0] == n.id)
            {
                continue;
            }
            append(
                format!("既存　{}（{}）", class.title, n.id),
                json!({"existing":n.id}),
                n.composite.as_deref(),
            );
        }
        choices
    }
    pub fn settings(&self, id: &str) -> Vec<Value> {
        let d = self.current();
        let Some(node) = d.nodes.iter().find(|n| n.id == id) else {
            return vec![];
        };
        if let Some(inner) = &node.composite {
            return inner.controls.iter().map(|control|json!({
                "key":format!("control:{}",control.id),"label":control.id,"min":control.min,"max":control.max,
                "unit":if control.unit=="semitone"{"半音"}else{&control.unit},"value":control.default
            })).collect();
        }
        audiorouter::device::Device::node(node).quick_settings().iter().copied().filter_map(|key|{
            let s=setting(d,id,key)?;
            Some(json!({"key":key,"label":s.label,"min":s.min,"max":s.max,"value":s.value,"unit":if matches!(key,"gain"|"reduction") {"dB"} else {"半音"}}))
        }).collect()
    }
}

#[cfg(test)]
fn validate(d: &Definition) -> Result<usize, String> {
    Instance {
        id: d.id.clone(),
        definition: d.clone(),
        values: Default::default(),
    }
    .compile()
    .map(|p| p.latency)
    .map_err(|e| match e.to_string().as_str() {
        "missing output" => "出力に接続してください。".into(),
        "unconnected node" | "missing output or ambiguous input" => {
            "すべてのノードの入出力を接続してください。複数の入力には Mix を使います。".into()
        }
        _ => format!("構成を確認してください（{e}）。"),
    })
}

// Match the compiler's global limits even while disconnected.
fn check_size(d: &Definition, level: usize, budget: &mut (usize, usize)) -> Result<(), String> {
    if level > 8 || d.nodes.len() > budget.0 || d.edges.len() > budget.1 {
        return Err("階層数、ノード数または接続数が上限を超えます。".into());
    }
    budget.0 -= d.nodes.len();
    budget.1 -= d.edges.len();
    for child in d.nodes.iter().filter_map(|n| n.composite.as_deref()) {
        check_size(child, level + 1, budget)?;
    }
    Ok(())
}

fn port(d: &Definition, endpoint: &Value, source: bool) -> Result<[String; 2], String> {
    let (id, name) = match endpoint {
        Value::String(id) => id
            .split_once(':')
            .map_or((id.as_str(), None), |(id, p)| (id, Some(p))),
        Value::Array(pair) if pair.len() == 2 => (
            pair[0].as_str().ok_or("ノードを指定してください。")?,
            Some(pair[1].as_str().ok_or("端子を指定してください。")?),
        ),
        _ => return Err("端子を選択してください。".into()),
    };
    let ports = match (id, source) {
        ("$in", true) => &d.inputs,
        ("$out", false) => &d.outputs,
        _ => {
            let n = d
                .nodes
                .iter()
                .find(|n| n.id == id)
                .ok_or("接続できない端子です。")?;
            if let Some(child) = &n.composite {
                if source {
                    &child.outputs
                } else {
                    &child.inputs
                }
            } else {
                let key = if n.plugin.is_some() {
                    "0"
                } else if source {
                    "out"
                } else {
                    "in"
                };
                if name.is_some_and(|s| s != key) {
                    return Err("端子がありません。".into());
                }
                return Ok([id.into(), key.into()]);
            }
        }
    };
    let p = ports
        .iter()
        .find(|p| name.map_or(ports.len() == 1, |s| p.id == s))
        .ok_or("接続する端子を指定してください。")?;
    Ok([id.into(), p.id.clone()])
}

fn connect(d: &mut Definition, src: &Value, dst: &Value, patch_root: bool) -> Result<(), String> {
    let from = port(d, src, true)?;
    let to = port(d, dst, false)?;
    let src = from[0].as_str();
    let dst = to[0].as_str();
    if d.edges.iter().any(|e| e.from == from && e.to == to) {
        return Err("すでに接続されています。".into());
    }
    if !(patch_root && dst == "$out")
        && d.edges.iter().any(|e| e.to == to)
        && !d
            .nodes
            .iter()
            .any(|n| n.id == dst && n.builtin.as_deref() == Some("mix"))
    {
        return Err("既存の接続を解除するか、Mix を使ってください。".into());
    }
    let mut pending = vec![dst];
    let mut seen = HashSet::new();
    while let Some(at) = pending.pop() {
        if at == src {
            return Err("循環するルーティングはできません。".into());
        }
        if seen.insert(at) {
            pending.extend(
                d.edges
                    .iter()
                    .filter(|e| e.from[0] == at)
                    .map(|e| e.to[0].as_str()),
            );
        }
    }
    let id = (1..)
        .map(|i| format!("wire{i}"))
        .find(|id| !d.edges.iter().any(|e| &e.id == id))
        .unwrap();
    d.edges.push(Edge { id, from, to });
    Ok(())
}

fn add(d: &mut Definition, e: &Value) -> Result<(), String> {
    let kind = e["kind"].as_str().unwrap_or_default();
    let composite = match kind {
        "nested" => {
            let child: Definition = serde_json::from_value(e["graph"].clone())
                .map_err(|_| "複合定義を読み込めません。")?;
            audiorouter::library::validate_device(&child).map_err(|e| e.to_string())?;
            Some(Box::new(child))
        }
        "gain" | "koe" | "denoise" | "mix" => None,
        _ => return Err("ノードの種類を選択してください。".into()),
    };
    let id = (1..)
        .map(|i| format!("{kind}{i}"))
        .find(|id| {
            !d.nodes.iter().any(|n| &n.id == id) && !d.controls.iter().any(|c| c.id.starts_with(id))
        })
        .unwrap();
    let gain = kind == "gain";
    d.nodes.push(Node {
        id: id.clone(),
        builtin: matches!(kind, "gain" | "mix" | "denoise").then(|| kind.into()),
        plugin: (kind == "koe").then(|| KOE.into()),
        gain_db: gain.then_some(0.),
        parameters: Default::default(),
        composite,
    });
    let mut expose = |name: String, param| {
        d.controls.push(Control {
            id: name,
            unit: if gain { "dB" } else { "semitone" }.into(),
            min: if gain { -120. } else { -12. },
            max: if gain { 24. } else { 12. },
            default: 0.,
            targets: vec![Target {
                node: id.clone(),
                param,
                scale: 1.,
                offset: 0.,
            }],
        });
    };
    if gain {
        expose(id.clone(), 1);
    }
    if kind == "koe" {
        expose(format!("{id}_pitch"), 1);
        expose(format!("{id}_formant"), 2);
    }
    Ok(())
}

struct Setting {
    label: String,
    param: u32,
    min: f32,
    max: f32,
    value: f32,
    mapping: Option<(usize, f32, f32)>,
}

fn setting(d: &Definition, id: &str, key: &str) -> Option<Setting> {
    let n = d.nodes.iter().find(|n| n.id == id)?;
    let (label, param, min, max, value) = match key {
        "reduction" if n.builtin.as_deref() == Some("denoise") => (
            "低減量",
            1,
            0.,
            24.,
            n.parameters.get("1").copied().unwrap_or(9.),
        ),
        "gain" => ("Gain", 1, -120., 24., n.gain_db?),
        "pitch" | "formant" if n.plugin.as_deref() == Some(KOE) => {
            let (label, p) = if key == "pitch" {
                ("Pitch", 1)
            } else {
                ("Formant", 2)
            };
            (
                label,
                p,
                -12.,
                12.,
                n.parameters
                    .get(&p.to_string())
                    .copied()
                    .unwrap_or_default(),
            )
        }
        _ => return None,
    };
    for (i, c) in d.controls.iter().enumerate() {
        if let Some(t) = c.targets.iter().find(|t| t.node == id && t.param == param) {
            let map = |x: f32| x * t.scale + t.offset;
            let (a, b) = (map(c.min), map(c.max));
            return Some(Setting {
                label: if c.targets.len() > 1 {
                    format!("{label}（{} と連動）", c.id)
                } else {
                    label.into()
                },
                param,
                min: a.min(b),
                max: a.max(b),
                value: map(c.default),
                mapping: Some((i, t.scale, t.offset)),
            });
        }
    }
    Some(Setting {
        label: label.into(),
        param,
        min,
        max,
        value,
        mapping: None,
    })
}

fn set(d: &mut Definition, id: &str, key: &str, value: f32) -> Result<(), String> {
    if let Some(k) = key.strip_prefix("control:") {
        let control = d
            .nodes
            .iter_mut()
            .find(|n| n.id == id)
            .and_then(|n| n.composite.as_deref_mut())
            .and_then(|inner| inner.controls.iter_mut().find(|c| c.id == k))
            .ok_or("設定がありません。")?;
        if !value.is_finite() || !(control.min..=control.max).contains(&value) {
            return Err("設定範囲を確認してください。".into());
        }
        control.default = value;
        return Ok(());
    }
    let s = setting(d, id, key).ok_or("設定がありません。")?;
    if !value.is_finite() || !(s.min..=s.max).contains(&value) {
        return Err(format!(
            "{} は {} 〜 {} で指定してください。",
            s.label, s.min, s.max
        ));
    }
    if value == s.value {
        return Ok(());
    }
    if let Some((i, scale, offset)) = s.mapping {
        let c = &mut d.controls[i];
        if scale == 0. {
            return Err("固定値は変更できません。".into());
        }
        c.default = ((value - offset) / scale).clamp(c.min, c.max);
    } else {
        let n = d
            .nodes
            .iter_mut()
            .find(|n| n.id == id)
            .ok_or("ノードがありません。")?;
        if key == "gain" {
            n.gain_db = Some(value);
        } else {
            n.parameters.insert(s.param.to_string(), value);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use audiorouter::library;

    fn example() -> Definition {
        library::parse(library::EXAMPLE).unwrap()
    }
    fn wire(ed: &mut Editor, from: &str, to: &str) -> Result<(), String> {
        ed.action(&json!({"op":"connect","from":from,"to":to}))
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn editor_patch_round_trips_through_the_definition_compiler() {
        use audiorouter::composite::KOE_DELAY;
        let blank = |id: &str| {
            let mut d = example();
            d.id = id.into();
            d.outputs[0].id = "send".into();
            d.nodes.clear();
            d.edges.clear();
            d.controls.clear();
            Editor::new(d)
        };
        let mut dry = blank("monitor");
        dry.action(&json!({"op":"add","kind":"gain"})).unwrap();
        dry.action(&json!({"op":"set","id":"gain1","key":"gain","value":-9}))
            .unwrap();
        wire(&mut dry, "$in", "gain1").unwrap();
        wire(&mut dry, "gain1", "$out").unwrap();
        let mut ed = blank("parallel");
        ed.action(&json!({"op":"add","kind":"nested","graph":dry.root()}))
            .unwrap();
        for kind in ["koe", "gain", "mix"] {
            ed.action(&json!({"op":"add","kind":kind})).unwrap();
        }
        wire(&mut ed, "$in", "nested1").unwrap();
        wire(&mut ed, "koe1", "gain1").unwrap();
        wire(&mut ed, "gain1", "mix1").unwrap();
        wire(&mut ed, "nested1", "mix1").unwrap();
        let before = ed.root().clone();
        assert!(wire(&mut ed, "mix1", "koe1").is_err());
        assert!(wire(&mut ed, "gain1", "mix1").is_err());
        assert!(wire(&mut ed, "nested1", "gain1").is_err());
        assert_eq!(ed.root(), &before);
        ed.action(&json!({"op":"undo"})).unwrap();
        assert_eq!(ed.root().edges.len(), 3);
        ed.action(&json!({"op":"redo"})).unwrap();
        assert_eq!(ed.root(), &before);
        wire(&mut ed, "$in", "koe1").unwrap();
        wire(&mut ed, "mix1", "$out").unwrap();
        assert_eq!(ed.validate().unwrap(), KOE_DELAY);
        let graph = serde_json::to_vec_pretty(ed.root()).unwrap();
        let decoded: Definition = serde_json::from_slice(&graph).unwrap();
        let source = toml::to_string_pretty(&decoded).unwrap();
        let definition = library::parse(&source).unwrap();
        assert_eq!(&definition, ed.root());
        assert_eq!(definition.edges.len(), 6);
        let plan = Instance {
            id: "check".into(),
            definition,
            values: Default::default(),
        }
        .compile()
        .unwrap();
        assert_eq!(plan.latency, KOE_DELAY);
        assert_eq!(plan.delay_storage, KOE_DELAY);
        // Only this test writes fixtures. Normal test runs stay in memory.
        if let Some(path) = std::env::var_os("AR_PATCH_FIXTURE") {
            let path = std::path::PathBuf::from(path);
            std::fs::write(&path, graph).unwrap();
            std::fs::write(path.with_extension("toml"), source).unwrap();
        }
    }
    #[test]
    fn two_koe_instances_have_independent_atomic_controls() {
        let mut d = example();
        d.nodes.clear();
        d.edges.clear();
        d.controls.clear();
        let mut ed = Editor::new_patch(d);
        for _ in 0..2 {
            ed.action(&json!({"op":"add","kind":"koe"})).unwrap();
        }
        let before = ed.root().clone();
        let update = |pitch: f64| json!({"op":"parameters","id":"koe2","values":{"formant":2.5,"pitch":pitch}});
        assert!(ed.action(&update(90.)).is_err());
        assert_eq!(ed.root(), &before);
        ed.action(&update(-3.)).unwrap();
        assert_eq!(ed.settings("koe1")[0]["value"], json!(0.0));
        assert_eq!(ed.settings("koe2")[0]["value"], json!(-3.0));
        assert_eq!(ed.settings("koe2")[1]["value"], json!(2.5));
        ed.action(&json!({"op":"undo"})).unwrap();
        assert_eq!(ed.root(), &before);
    }
    #[test]
    fn rebuild_parallel_mix_and_guard_connections() {
        let mut ed = Editor::new(example());
        for id in ["trim", "voice_fx"] {
            ed.action(&json!({"op":"delete","id":id})).unwrap();
        }
        assert!(ed.root().controls.is_empty());
        assert!(ed.validate().is_err());
        for kind in ["gain", "koe", "mix"] {
            ed.action(&json!({"op":"add","kind":kind})).unwrap();
        }
        wire(&mut ed, "gain1", "mix1").unwrap();
        assert!(wire(&mut ed, "mix1", "gain1").is_err());
        assert!(wire(&mut ed, "gain1", "mix1").is_err());
        assert!(wire(&mut ed, "$out", "gain1").is_err());
        wire(&mut ed, "$in", "gain1").unwrap();
        wire(&mut ed, "$in", "koe1").unwrap();
        wire(&mut ed, "koe1", "mix1").unwrap();
        wire(&mut ed, "mix1", "$out").unwrap();
        assert!(wire(&mut ed, "$in", "$out").is_err());
        assert_eq!(ed.validate().unwrap(), audiorouter::composite::KOE_DELAY);
        let id = ed.root().edges[0].id.clone();
        ed.action(&json!({"op":"disconnect","id":id})).unwrap();
        assert!(ed.validate().is_err());
        ed.action(&json!({"op":"undo"})).unwrap();
        assert!(ed.validate().is_ok());
        ed.action(&json!({"op":"set","id":"gain1","key":"gain","value":-9}))
            .unwrap();
        assert!(!ed.can_redo());
        assert_eq!(ed.root().controls[0].default, -9.);
    }

    #[test]
    fn nested_copy_history_tracks_edit_scope() {
        let child = example();
        let mut ed = Editor::new(example());
        ed.action(&json!({"op":"add","kind":"nested","graph":child}))
            .unwrap();
        ed.action(&json!({"op":"disconnect","id":"result"}))
            .unwrap();
        wire(&mut ed, "voice_fx", "nested1").unwrap();
        wire(&mut ed, "nested1", "$out").unwrap();
        ed.action(&json!({"op":"enter","id":"nested1"})).unwrap();
        ed.action(&json!({"op":"set","id":"trim","key":"gain","value":-8}))
            .unwrap();
        ed.action(&json!({"op":"back"})).unwrap();
        ed.action(&json!({"op":"undo"})).unwrap();
        assert_eq!(ed.path(), ["nested1"]);
        assert_eq!(ed.current(), &child);
        ed.action(&json!({"op":"back"})).unwrap();
        ed.action(&json!({"op":"redo"})).unwrap();
        assert_eq!(ed.current().nodes[0].gain_db, Some(-8.));
        assert_eq!(ed.root().nodes[0].gain_db, Some(-3.));
        assert_eq!(
            ed.validate().unwrap(),
            2 * audiorouter::composite::KOE_DELAY
        );
        while ed.can_undo() {
            ed.action(&json!({"op":"undo"})).unwrap();
        }
        assert!(!ed.dirty());
        assert!(ed.path().is_empty());
    }

    #[test]
    fn inverse_mapping_preserves_shared_control_and_static_values() {
        let mut d = example();
        d.controls[0].targets[0].scale = -0.5;
        d.controls[0].targets[0].offset = 1.;
        let mut ed = Editor::new(d);
        assert_eq!(ed.settings("voice_fx")[0]["value"], json!(-1.0));
        let pitch = |value: i32| json!({"op":"set","id":"voice_fx","key":"pitch","value":value});
        assert!(ed.action(&pitch(8)).is_err());
        assert!(!ed.dirty());
        ed.action(&pitch(3)).unwrap();
        assert_eq!(ed.root().controls[0].default, -4.);
        ed.action(&json!({"op":"set","id":"voice_fx","key":"formant","value":-2}))
            .unwrap();
        assert_eq!(ed.root().nodes[1].parameters["2"], -2.);
        assert!(ed.validate().is_ok());
        let mut d = ed.root().clone();
        d.nodes[1].parameters.clear();
        d.controls[0].targets.push(Target {
            node: "voice_fx".into(),
            param: 2,
            scale: 1.,
            offset: 0.,
        });
        let mut ed = Editor::new(d);
        ed.action(&pitch(2)).unwrap();
        assert_eq!(ed.settings("voice_fx")[1]["value"], json!(-2.0));
        assert!(ed.validate().is_ok());
    }
}
