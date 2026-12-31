//! Translate the patchbay to native routes and per-clock mono processors.
//! Endpoint IDs belong to the editor. Bindings keep opaque device names out
//! of composite identifiers and distinguish the two sides of a duplex device.
use audiorouter::composite::{Definition, Edge, Instance, Node, Port, RATE};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Bindings = BTreeMap<String, String>;
type Routes = (Vec<Value>, BTreeMap<String, Instance>);
type Pin = [String; 2];

fn root(id: &str) -> Definition {
    Definition {
        schema: 1,
        id: id.into(),
        revision: 1,
        rate: RATE,
        inputs: vec![],
        outputs: vec![],
        nodes: vec![],
        edges: vec![],
        controls: vec![],
    }
}

fn endpoint(d: &mut Definition, b: &mut Bindings, side: &str, name: &str, channels: &Value) -> Pin {
    let ports = if side == "$in" {
        &mut d.inputs
    } else {
        &mut d.outputs
    };
    let width = channels
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .max()
        .unwrap_or(1)
        .clamp(1, 2) as u16;
    let p = if let Some(p) = ports
        .iter_mut()
        .find(|p| b[&format!("{side}:{}", p.id)] == name)
    {
        p.channels = p.channels.max(width);
        p.id.clone()
    } else {
        let id = format!("p{}", ports.len() + 1);
        b.insert(format!("{side}:{id}"), name.to_owned());
        ports.push(Port {
            id: id.clone(),
            channels: width,
        });
        id
    };
    [side.into(), p]
}

fn wire(d: &mut Definition, from: Pin, to: Pin, id: String) {
    d.edges.push(Edge { id, from, to })
}
fn ports(n: &Node) -> Result<(Pin, Pin), String> {
    let (a, b) = if let Some(c) = &n.composite {
        if c.inputs.len() != 1 || c.outputs.len() != 1 {
            return Err("入出力数が不正です".into());
        }
        (c.inputs[0].id.as_str(), c.outputs[0].id.as_str())
    } else if n.plugin.is_some() {
        ("0", "0")
    } else {
        ("in", "out")
    };
    Ok(([n.id.clone(), a.into()], [n.id.clone(), b.into()]))
}
fn append(
    d: &mut Definition,
    id: String,
    fx: Option<Definition>,
    gain: Option<f32>,
) -> Result<(Pin, Pin), String> {
    let n = Node {
        id,
        builtin: fx.is_none().then(|| {
            if gain.is_some() {
                "gain".into()
            } else {
                "mix".into()
            }
        }),
        plugin: None,
        gain_db: gain,
        parameters: BTreeMap::new(),
        composite: fx.map(Box::new),
    };
    let pair = ports(&n)?;
    d.nodes.push(n);
    Ok(pair)
}
fn instance(v: &Value) -> Result<Instance, String> {
    serde_json::from_value(v.clone()).map_err(|e| format!("FX: {e}"))
}
// Nested instances use control defaults. Display their effective values while
// retaining the original definition + overrides for an unchanged instance.
fn effective(fx: &Instance) -> Definition {
    let mut d = fx.definition.clone();
    for c in &mut d.controls {
        if let Some(v) = fx.values.get(&c.id) {
            c.default = *v
        }
    }
    d
}
fn routes(s: &Value) -> Result<&Vec<Value>, String> {
    s["routes"]
        .as_array()
        .ok_or_else(|| "経路一覧がありません".into())
}
fn name<'a>(r: &'a Value, k: &str) -> Result<&'a str, String> {
    r[k].as_str()
        .ok_or_else(|| format!("経路の {k} がありません"))
}
pub fn import(s: &Value) -> Result<(Definition, Bindings), String> {
    let mut d = root("patchbay");
    let mut b = Bindings::new();
    let mut inputs = BTreeMap::new();
    let mut outputs = BTreeMap::new();
    for (i, r) in routes(s)?.iter().enumerate() {
        let from = name(r, "from")?;
        let to = name(r, "to")?;
        let mut src = endpoint(&mut d, &mut b, "$in", from, &r["from_channels"]);
        let mut dst = endpoint(&mut d, &mut b, "$out", to, &r["to_channels"]);
        let input = &s["graph"]["routes"][i]["composite"];
        if !input.is_null() || !r["composite"].is_null() {
            let fx = instance(if input.is_null() {
                &r["composite"]
            } else {
                input
            })?;
            if let Some(p) = inputs.get(&fx.id) {
                src = Pin::clone(p)
            } else {
                let (a, z) = append(&mut d, format!("inputfx_{i}"), Some(effective(&fx)), None)?;
                wire(&mut d, src, a, format!("input_{i}"));
                inputs.insert(fx.id, z.clone());
                src = z;
            }
        }
        for (j, raw) in r["nodes"].as_array().into_iter().flatten().enumerate() {
            let mut node: Node = serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
            if d.nodes.iter().any(|n| n.id == node.id) {
                node.id = format!("device_{i}_{j}");
                while d.nodes.iter().any(|n| n.id == node.id) {
                    node.id.push('_');
                }
            }
            let (a, z) = ports(&node)?;
            d.nodes.push(node);
            wire(&mut d, src, a, format!("device_{i}_{j}"));
            src = z;
        }
        if let Some(p) = outputs.get(to) {
            dst = Pin::clone(p)
        } else if let Some(v) = s["graph"]["output_fx"].get(to) {
            let output = instance(v)?;
            // A single built-in on one incoming cable has no user-created
            // mixer or container. Keep its controls on the card itself.
            // With upstream processing, retain the output boundary so that
            // exporting cannot absorb route Gains or input FX into Denoise.
            if src[0] == "$in"
                && output.definition.controls.is_empty()
                && let [node] = output.definition.nodes.as_slice()
                && node.builtin.as_deref() == Some("denoise")
                && routes(s)?.iter().filter(|row| row["to"] == to).count() == 1
            {
                let mut node = node.clone();
                node.id = format!("outputfx_{i}");
                let (a, z) = ports(&node)?;
                d.nodes.push(node);
                wire(&mut d, z, dst, format!("output_{i}"));
                outputs.insert(to, a.clone());
                wire(&mut d, src, a, format!("route_{i}"));
                continue;
            }
            let (a, z) = append(
                &mut d,
                format!("outputfx_{i}"),
                Some(effective(&output)),
                None,
            )?;
            wire(&mut d, z, dst, format!("output_{i}"));
            let (m, sum) = append(&mut d, format!("sum_{i}"), None, None)?;
            wire(&mut d, sum, a, format!("sum_{i}"));
            outputs.insert(to, m.clone());
            dst = m;
        }
        wire(&mut d, src, dst, format!("route_{i}"));
    }
    if let Some(map) = s["graph"]["output_fx"].as_object()
        && map.len() != outputs.len()
    {
        return Err("出力 FX の接続先がありません".into());
    }
    Ok((d, b))
}

struct Index<'a> {
    d: &'a Definition,
    nodes: BTreeMap<&'a str, &'a Node>,
    incoming: BTreeMap<Pin, Vec<&'a Edge>>,
    origins: BTreeMap<Pin, BTreeSet<String>>,
}
impl<'a> Index<'a> {
    fn build(d: &'a Definition) -> Result<Self, String> {
        let mut g = Self {
            d,
            nodes: BTreeMap::new(),
            incoming: BTreeMap::new(),
            origins: BTreeMap::new(),
        };
        let mut sinks = BTreeSet::new();
        for p in &d.inputs {
            g.origins
                .insert(["$in".into(), p.id.clone()], BTreeSet::from([p.id.clone()]));
        }
        for p in &d.outputs {
            sinks.insert(["$out".into(), p.id.clone()]);
        }
        let mut pending = Vec::new();
        for n in &d.nodes {
            let (a, z) = ports(n)?;
            if !sinks.insert(a.clone()) || g.nodes.insert(&n.id, n).is_some() {
                return Err("ノード ID が重複しています".into());
            }
            pending.push((n, a, z))
        }
        for e in &d.edges {
            if !sinks.contains(&e.to) {
                return Err(format!("{}: 接続先が不明です", e.id));
            }
            g.incoming.entry(e.to.clone()).or_default().push(e);
        }
        // Resolve each DAG node once even for repeated split/rejoin paths.
        while !pending.is_empty() {
            let before = pending.len();
            let mut next = vec![];
            for (n, a, z) in pending {
                let edges = g
                    .incoming
                    .get(&a)
                    .ok_or_else(|| format!("{}: 入力がありません", n.id))?;
                if edges.len() > 1 && n.builtin.as_deref() != Some("mix") {
                    return Err("複数入力には Mix が必要です".into());
                }
                if edges.iter().any(|e| !g.origins.contains_key(&e.from)) {
                    next.push((n, a, z));
                    continue;
                }
                g.origins.insert(
                    z,
                    edges
                        .iter()
                        .flat_map(|e| g.origins[&e.from].iter().cloned())
                        .collect(),
                );
            }
            if before == next.len() {
                return Err("循環または未接続の入力があります".into());
            }
            pending = next;
        }
        for e in &d.edges {
            if !g.origins.contains_key(&e.from) {
                return Err(format!("{}: 接続元が不明です", e.id));
            }
        }
        Ok(g)
    }
    // Split only where separate device clocks meet. A split and rejoin of
    // one mono source stays inside one plan for sample delay compensation.
    fn split(&self, edge: &'a Edge) -> Result<Option<(&'a Node, &'a Edge)>, String> {
        let mut current = edge;
        while let Some(n) = self.nodes.get(current.from[0].as_str()) {
            let ins = &self.incoming[&ports(n)?.0];
            if n.builtin.as_deref() == Some("mix")
                && (self.origins[&current.from].len() > 1 || n.id.starts_with("sum_"))
            {
                return Ok(Some((n, current)));
            }
            if ins.len() != 1 {
                break;
            }
            current = ins[0];
        }
        Ok(None)
    }
    fn slice(
        &self,
        end: &Edge,
        start: &Pin,
        used: &mut BTreeSet<String>,
    ) -> Result<Definition, String> {
        let mut d = root("patch");
        d.inputs.push(Port {
            id: "in".into(),
            channels: 1,
        });
        d.outputs.push(Port {
            id: "out".into(),
            channels: 1,
        });
        let mut pending = vec![end];
        let mut found = BTreeSet::new();
        while let Some(e) = pending.pop() {
            let mut wire = e.clone();
            if e.id == end.id {
                wire.to = ["$out".into(), "out".into()]
            }
            if e.from == *start {
                wire.from = ["$in".into(), "in".into()];
            } else if found.insert(e.from[0].clone()) {
                let n = self
                    .nodes
                    .get(e.from[0].as_str())
                    .ok_or("異なる入力は Mix でまとめてください")?;
                pending.extend(&self.incoming[&ports(n)?.0]);
            }
            d.edges.push(wire);
        }
        d.nodes = self
            .d
            .nodes
            .iter()
            .filter(|n| found.contains(&n.id))
            .cloned()
            .collect();
        used.extend(found.iter().cloned());
        for c in &self.d.controls {
            let mut local = c.clone();
            local.targets.retain(|t| found.contains(&t.node));
            if !local.targets.is_empty() {
                d.controls.push(local)
            }
        }
        Ok(d)
    }
}
fn imported<'a>(s: &'a Value, n: &Node) -> &'a Value {
    if let Some(i) =
        n.id.strip_prefix("inputfx_")
            .and_then(|x| x.parse::<usize>().ok())
    {
        &s["graph"]["routes"][i]["composite"]
    } else if let Some(i) =
        n.id.strip_prefix("outputfx_")
            .and_then(|x| x.parse::<usize>().ok())
    {
        &s["graph"]["output_fx"][s["routes"][i]["to"].as_str().unwrap_or("")]
    } else {
        &Value::Null
    }
}
fn processor(d: Definition, id: String, s: &Value) -> Result<Instance, String> {
    let mut fx = Instance {
        id,
        definition: d,
        values: BTreeMap::new(),
    };
    if fx.definition.nodes.len() == 1 && fx.definition.controls.is_empty() {
        let n = &fx.definition.nodes[0];
        if let Some(child) = n.composite.as_deref() {
            let orig = imported(s, n);
            fx.definition = child.clone();
            if !orig.is_null() {
                let old = instance(orig)?;
                if effective(&old) == fx.definition {
                    fx = old
                }
            }
        }
    }
    fx.compile().map_err(|e| e.to_string())?;
    Ok(fx)
}
fn channels(width: u16, other: u16) -> Value {
    if width > 1 {
        json!([1, 2])
    } else if other > 1 {
        json!([1, 1])
    } else {
        json!([1])
    }
}

// The editor exposes a newly added Gain through an identity control so it
// can later be grouped. Keep that control in the editor; render the effective
// dB value as a route device. Shared and transformed macros stay in the FX.
fn route_gain(d: &Definition, n: &Node) -> Option<f32> {
    if n.builtin.as_deref() != Some("gain") {
        return None;
    }
    let mut controls = d
        .controls
        .iter()
        .filter(|c| c.targets.iter().any(|t| t.node == n.id));
    let Some(c) = controls.next() else {
        return n.gain_db;
    };
    let [target] = c.targets.as_slice() else {
        return None;
    };
    (controls.next().is_none()
        && c.id == n.id
        && target.param == 1
        && target.scale == 1.
        && target.offset == 0.)
        .then_some(c.default)
}

// Editor aliases for duplicate Gain IDs must survive insertions before
// the aliased stage. Keep the alias and rebase its native slot on save.
fn device_slot(wire: &str) -> Option<(&str, usize, usize)> {
    let (base, shifted) = wire
        .split_once("_at_")
        .map_or((wire, None), |(base, j)| (base, Some(j)));
    let (base, owner) = base
        .split_once("_on_")
        .map_or((base, None), |(base, i)| (base, Some(i)));
    let (i, j) = base.strip_prefix("device_")?.split_once('_')?;
    Some((
        base,
        owner.unwrap_or(i).parse().ok()?,
        shifted.unwrap_or(j).parse().ok()?,
    ))
}

// The canvas alias is stable even when its original route disappears.
// Follow each surviving native cable back through its serial Gains so a
// shared input can move to a surviving owner without guessing by Gain ID.
pub fn compact_routes(d: &Definition, old: &[Value], applied: &[Value]) -> Option<Definition> {
    if applied.len() >= old.len() {
        return None;
    }
    let indices: BTreeMap<_, _> = old
        .iter()
        .enumerate()
        .map(|(i, r)| Some((r["id"].as_str()?, i)))
        .collect::<Option<_>>()?;
    if indices.len() != old.len() {
        return None;
    }
    let mut wires = BTreeMap::new();
    let mut inputs = BTreeMap::new();
    for (k, e) in d.edges.iter().enumerate() {
        if wires.insert(e.id.as_str(), k).is_some() {
            return None;
        }
        // A serial Gain has exactly one input. Never infer a branch at a Mix.
        inputs
            .entry(e.to[0].as_str())
            .and_modify(|slot| *slot = None)
            .or_insert(Some(k));
    }
    let mut saved = d.clone();
    let mut routes = BTreeSet::new();
    let mut gains = BTreeSet::new();
    for (i, row) in applied.iter().enumerate() {
        let prev = *indices.get(row["id"].as_str()?)?;
        let name = format!("route_{prev}");
        let k = *wires.get(name.as_str())?;
        let edge = &d.edges[k];
        if !routes.insert(k) || old[prev]["from"] != row["from"] || old[prev]["to"] != row["to"] {
            return None;
        }
        saved.edges[k].id = format!("route_{i}");
        let mut pin = &edge.from;
        for (slot, node) in row["nodes"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .enumerate()
            .rev()
        {
            let k = (*inputs.get(pin[0].as_str())?)?;
            let input = &d.edges[k];
            if let Some((base, owner, j)) = device_slot(&input.id)
                && gains.insert(k)
            {
                if old.get(owner)?["nodes"][j]["id"] != node["id"]
                    || old[owner]["from"] != row["from"]
                {
                    return None;
                }
                saved.edges[k].id = format!("{base}_on_{i}_at_{slot}");
            }
            pin = &input.from;
        }
    }
    for (k, e) in d.edges.iter().enumerate() {
        if (e.id.starts_with("route_") && !routes.contains(&k))
            || (device_slot(&e.id).is_some() && !gains.contains(&k))
        {
            return None;
        }
    }
    // Imported FX wrappers also use a route index. Preserve references
    // through simultaneous renames, including when a shared owner vanished.
    let mut names = BTreeMap::new();
    for n in &mut saved.nodes {
        let Some((prefix, suffix)) = n.id.split_once('_') else {
            continue;
        };
        if !matches!(prefix, "inputfx" | "outputfx") {
            continue;
        }
        let before = old.get(suffix.parse::<usize>().ok()?)?;
        let index = applied.iter().position(|r| {
            if prefix == "outputfx" {
                r["to"] == before["to"]
            } else {
                r["from"] == before["from"]
                    && r["composite"] == before["composite"]
                    && !r["composite"].is_null()
            }
        })?;
        let name = format!("{prefix}_{index}");
        names.insert(n.id.clone(), name.clone());
        n.id = name;
    }
    let rename = |name: &mut String| {
        if let Some(new) = names.get(name) {
            name.clone_from(new);
        }
    };
    for edge in &mut saved.edges {
        rename(&mut edge.from[0]);
        rename(&mut edge.to[0]);
    }
    for control in &mut saved.controls {
        for target in &mut control.targets {
            rename(&mut target.node);
        }
    }
    Some(saved)
}

pub fn rebase_gain_slots(saved: &mut Value, old: &[Value], applied: &[Value]) {
    for edge in saved["edges"].as_array_mut().into_iter().flatten() {
        if let Some((base, i, j)) = edge["id"].as_str().and_then(device_slot)
            && let (Some(before), Some(after)) = (old.get(i), applied.get(i))
            && before["id"] == after["id"]
            && let Some(id) = before["nodes"][j]["id"].as_str()
            && edge["to"][0]
                .as_str()
                .is_some_and(|node| node == id || node.trim_end_matches('_') == base)
            && let Some(slot) = after["nodes"]
                .as_array()
                .and_then(|nodes| nodes.iter().position(|n| n["id"] == id))
            && slot != j
        {
            edge["id"] = json!(format!("{base}_on_{i}_at_{slot}"));
        }
    }
}

fn gain_origin<'a>(
    wire: &Edge,
    node: &Node,
    routes: &'a [Value],
    from: &str,
) -> Option<(&'a Value, &'a str)> {
    let (base, i, j) = device_slot(&wire.id)?;
    let route = routes.get(i)?;
    let id = route["nodes"][j]["id"].as_str()?;
    (route["from"] == from && (node.id == id || node.id.trim_end_matches('_') == base))
        .then_some((route, id))
}

fn merge_selection(selected: &mut Option<Vec<Value>>, source: &Value) -> Result<(), String> {
    let channels = selected_channels(source)?;
    if selected.as_ref().is_some_and(|old| *old != channels) {
        return Err("分岐元の入力チャンネルを特定できません。".into());
    }
    *selected = Some(channels);
    Ok(())
}

// Endpoint width includes unrelated inputs used by other routes. A tap after
// a Gain carries only the selected channels, in their original order.
fn selected_channels(source: &Value) -> Result<Vec<Value>, String> {
    let mut selected = Vec::new();
    for ch in source["from_channels"]
        .as_array()
        .ok_or("入力チャンネルがありません")?
    {
        if !selected.contains(ch) {
            selected.push(ch.clone());
        }
    }
    if !(1..=2).contains(&selected.len()) {
        return Err("分岐元の入力チャンネルを特定できません。".into());
    }
    Ok(selected)
}

fn map_tap(row: &mut Value, mut selected: Vec<Value>, width: u16) {
    row["to_channels"] = channels(width, selected.len() as u16);
    if selected.len() == 1 && width > 1 {
        selected.push(selected[0].clone());
    }
    row["from_channels"] = Value::Array(selected);
}

pub fn export(graph: &Definition, b: &Bindings, s: &Value) -> Result<Routes, String> {
    export_checked(graph, b, s, None)
}

pub fn export_checked(
    graph: &Definition,
    b: &Bindings,
    s: &Value,
    mut restoring: Option<&mut BTreeMap<String, usize>>,
) -> Result<Routes, String> {
    // Loose nodes are local palette items. A partially wired node still
    // reports a validation error so a missing connection cannot mute a path.
    let mut wired = graph.clone();
    wired.nodes.retain(|n| {
        graph
            .edges
            .iter()
            .any(|e| e.to[0] == n.id || e.from[0] == n.id)
    });
    let d = &crate::composite_edit::flatten_patch(&wired)?;
    let g = Index::build(d)?;
    let original = routes(s)?;
    // Match all applied routes before resolving taps. A new Gain can already
    // feed another output before it is inserted into an existing path.
    let mut sources = BTreeMap::<&str, Vec<&Value>>::new();
    let mut taps = Vec::new();
    let mut used = BTreeSet::new();
    let mut result = BTreeMap::new();
    let mut outputs = BTreeMap::new();
    let mut serial = original.len();
    let mut cache = BTreeMap::new();
    // Only reserve IDs of imported wrappers still in this draft. A local
    // cached draft can be compiled again against the applied snapshot.
    let mut fx_ids: BTreeSet<String> = d
        .nodes
        .iter()
        .map(|n| imported(s, n))
        .filter_map(|v| v["id"].as_str().map(String::from))
        .collect();
    let mut unique_fx = |prefix: &str| {
        (0..)
            .map(|i| format!("{prefix}_{i}"))
            .find(|id| fx_ids.insert(id.clone()))
            .unwrap()
    };
    let mut ids: BTreeSet<_> = original
        .iter()
        .filter_map(|v| v["id"].as_str().map(String::from))
        .collect();
    let mut next_patch = || {
        while !ids.insert(format!("patch_{serial}")) {
            serial += 1;
        }
        let index = serial;
        serial += 1;
        index
    };
    for output in &d.outputs {
        let Some(ends) = g.incoming.get(&["$out".into(), output.id.clone()]) else {
            continue;
        };
        let to = b
            .get(&format!("$out:{}", output.id))
            .ok_or("出力デバイスがありません")?;
        let mut branches = vec![];
        for end in ends {
            if let Some((mix, cut)) = g.split(end)? {
                used.insert(mix.id.clone());
                if cut.id != end.id {
                    if ends.len() != 1 {
                        return Err("出力 FX の前にすべての信号を Mix してください".into());
                    }
                    let chain = g.slice(end, &cut.from, &mut used)?;
                    let mut fx = processor(chain, unique_fx("patchout"), s)?;
                    // Output FX instances belong to one destination even when
                    // a shared post-mix signal fans out to multiple devices.
                    if outputs.values().any(|other: &Instance| other.id == fx.id) {
                        fx.id = unique_fx("patchout");
                    }
                    outputs.insert(to.clone(), fx);
                }
                // Adjacent sums of independent clocks can be accumulated in
                // the destination callback. Keep same-source parallel paths
                // together for delay compensation, and never move an effect
                // across a summing junction.
                let mut pending = g.incoming[&ports(mix)?.0].clone();
                let mut expanded = 0;
                while let Some(edge) = pending.pop() {
                    expanded += 1;
                    if expanded > 1024 {
                        return Err("Mix の分岐が多すぎます。".into());
                    }
                    if g.origins[&edge.from].len() > 1
                        && let Some(upstream) = g.nodes.get(edge.from[0].as_str())
                        && upstream.builtin.as_deref() == Some("mix")
                    {
                        used.insert(upstream.id.clone());
                        pending.extend(&g.incoming[&ports(upstream)?.0]);
                    } else {
                        branches.push(edge);
                    }
                }
            } else {
                branches.push(*end)
            }
        }
        // Reserve exact matches before matching replacement cables by pair.
        // Otherwise a new parallel cable can steal another route's mute/bindings.
        branches.sort_by_key(|e| {
            if e.id.starts_with("route_") {
                0
            } else if e.id.starts_with("bridge_route_") {
                1
            } else {
                2
            }
        });
        let mut replacements = BTreeSet::new();
        for edge in &branches {
            let origins = &g.origins[&edge.from];
            if origins.len() != 1 {
                return Err("デバイス間の Mix と次の Mix の間にある処理は、合流の前か最後の Mix の後に移動してください。".into());
            }
            let src = origins.first().unwrap();
            let from = b
                .get(&format!("$in:{src}"))
                .ok_or("入力デバイスがありません")?;
            let input = d
                .inputs
                .iter()
                .find(|p| p.id == *src)
                .ok_or("入力がありません")?;
            let hint = edge
                .id
                .strip_prefix("route_")
                .and_then(|x| x.parse::<usize>().ok());
            // Split a route through an existing HAL device. Keep controls
            // on the destination half while the new send uses unity trim.
            let bridge = edge
                .id
                .strip_prefix("bridge_route_")
                .and_then(|x| x.parse::<usize>().ok());
            // A route whose source changed cannot borrow an unrelated
            // parallel path's controls, even if that path is visited later.
            let matches = |i: usize, r: &Value| {
                !result.contains_key(&i) && r["from"] == *from && r["to"] == *to
            };
            let old = if let Some(i) = hint {
                original.get(i).filter(|r| matches(i, r)).map(|r| (i, r))
            } else if let Some(i) = bridge {
                original
                    .get(i)
                    .filter(|r| !result.contains_key(&i) && r["to"] == *to)
                    .map(|r| (i, r))
            } else {
                let mut candidates = original.iter().enumerate().filter(|(i, r)| matches(*i, r));
                let first = candidates.next();
                // Restoring replays the saved order and verifies the complete
                // signature. During editing, neither of two replacement wires
                // may claim a parallel route just because it was drawn first.
                if restoring.is_none()
                    && (replacements.contains(from)
                        || (first.is_some() && candidates.next().is_some()))
                {
                    return Err("平行な接続を特定できません。1 本ずつ変更してください。".into());
                }
                if first.is_some() {
                    replacements.insert(from);
                }
                first
            };
            let (index, mut r) = if let Some((i, r)) = old {
                (i, r.clone())
            } else {
                let i = next_patch();
                (
                    i,
                    json!({"id":format!("patch_{i}"),"from":from,"to":to,"from_channels":channels(input.channels,output.channels),"to_channels":channels(output.channels,input.channels),"mute":false,"bindings":{}}),
                )
            };
            if restoring.is_some() && hint.is_some_and(|i| i != index || i >= original.len()) {
                return Err("保存済みの接続順が変わりました。".into());
            }
            if bridge == Some(index) && r["from"] != *from {
                // A changed endpoint is a new route. Keep its mute and map,
                // but do not claim the original preset's identity or bindings.
                r["id"] = json!(format!("patch_{}", next_patch()));
                r["bindings"] = json!({});
                r["from"] = json!(from);
                if r["from_channels"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_u64)
                    .max()
                    .unwrap_or(1)
                    > u64::from(input.channels)
                {
                    return Err("中継先のチャンネル数が足りません。".into());
                }
            }
            // Preserve every serial device, including unity, in signal order.
            // A stereo Gain scales each channel independently. Keep it in
            // the route nodes on both branches instead of converting a
            // stereo source to a mono input FX when adding a virtual tap.
            let mut end = *edge;
            let mut tapped = vec![];
            let mut nodes = Vec::new();
            let mut gain_ids = BTreeSet::new();
            while let Some(n) = g.nodes.get(end.from[0].as_str())
                && let Some(db) = route_gain(d, n)
            {
                used.insert(n.id.clone());
                end = g.incoming[&ports(n)?.0][0];
                let mut gain = json!(n);
                gain["gain_db"] = json!(db);
                let origin = gain_origin(end, n, original, from);
                if let Some((_, id)) = origin {
                    gain["id"] = json!(id);
                }
                if !gain_ids.insert(origin.map_or(n.id.as_str(), |(_, id)| id)) {
                    return Err("同じ経路で Gain の ID が重複しています。".into());
                }
                if let Some(source) = original.get(index) {
                    sources.entry(&n.id).or_default().push(source);
                } else {
                    tapped.push((n.id.as_str(), origin.map(|(source, _)| source)));
                }
                nodes.push(gain);
            }
            if !tapped.is_empty() {
                taps.push((index, output.channels, tapped));
            }
            r.as_object_mut().ok_or("経路が不正です")?.remove("nodes");
            let has_gain = !nodes.is_empty();
            if has_gain {
                nodes.reverse();
                r["nodes"] = Value::Array(nodes);
            }
            if end.from[0] == "$in" {
                r.as_object_mut()
                    .ok_or("経路が不正です")?
                    .remove("composite");
            } else {
                let stereo = !(index >= original.len() && has_gain)
                    && r["from_channels"]
                        .as_array()
                        .ok_or("チャンネル設定がありません")?
                        .iter()
                        .any(|v| v != 1);
                let fx = if let Some(fx) = cache.get(&end.from) {
                    Instance::clone(fx)
                } else {
                    let chain = g.slice(end, &["$in".into(), src.clone()], &mut used)?;
                    let fx = processor(chain, unique_fx("patchin"), s)?;
                    cache.insert(end.from.clone(), fx.clone());
                    fx
                };
                let denoise = matches!(fx.definition.nodes.as_slice(), [n] if n.builtin.as_deref()==Some("denoise"));
                if stereo
                    || (denoise && branches.len() == 1 && !has_gain && !outputs.contains_key(to))
                {
                    if branches.len() != 1 || outputs.contains_key(to) || has_gain {
                        return Err("ステレオの FX は出力の Mix 後に接続してください".into());
                    }
                    let mut out = fx;
                    // A bare Denoise card hides its wrapper and renames its node.
                    // Restore the original wiring and IDs on the same output,
                    // retaining any parameter edits made on the card.
                    if let [card] = out.definition.nodes.as_slice()
                        && denoise
                        && card.id.starts_with("outputfx_")
                        && let Some(saved) = s["graph"]["output_fx"].get(to)
                        && imported(s, card) == saved
                        && let Ok(mut old) = instance(saved)
                        && old.definition.controls.is_empty()
                        && let [node] = old.definition.nodes.as_mut_slice()
                        && node.builtin == card.builtin
                        && !outputs.values().any(|other| other.id == old.id)
                    {
                        node.parameters.clone_from(&card.parameters);
                        old.compile().map_err(|e| e.to_string())?;
                        out = old;
                    } else {
                        out.id = unique_fx("patchout");
                    }
                    outputs.insert(to.clone(), out);
                    r.as_object_mut()
                        .ok_or("経路が不正です")?
                        .remove("composite");
                } else if instance(&s["graph"]["routes"][index]["composite"]).as_ref() != Ok(&fx)
                    || r["composite"].is_null()
                {
                    r["composite"] = json!(fx)
                }
            }
            // A generated cable has no imported route_N identity yet. Record
            // the exact branch chosen here, including cables entering a Mix.
            // One shared edge cannot name several independent native routes.
            if let Some(assignments) = restoring.as_deref_mut()
                && hint.is_none()
                && (end.from[0] == "$in"
                    || original.iter().enumerate().any(|(i, other)| {
                        i != index && other["from"] == *from && other["to"] == *to
                    }))
                && assignments.insert(edge.id.clone(), index).is_some()
            {
                return Err("保存済みの分岐を特定できません。".into());
            }
            result.insert(index, r);
        }
    }
    if used.len() != d.nodes.len() {
        return Err("出力につながっていないノードがあります".into());
    }
    for (index, width, gains) in taps {
        let row = result.get_mut(&index).unwrap();
        let mut selected = None;
        for (gain, origin) in gains {
            if let Some(shared) = sources.get(gain) {
                for source in shared {
                    if source["from"] == row["from"] {
                        merge_selection(&mut selected, source)?;
                    }
                }
            } else if let Some(source) = origin {
                merge_selection(&mut selected, source)?;
            } else {
                // An applied Gain can be detached from its last destination
                // while the user reconnects it to another output.
                for source in original.iter().filter(|r| {
                    r["from"] == row["from"]
                        && r["nodes"]
                            .as_array()
                            .is_some_and(|ns| ns.iter().any(|n| n["id"] == gain))
                }) {
                    merge_selection(&mut selected, source)?;
                }
            }
        }
        if let Some(selected) = selected {
            map_tap(row, selected, width);
        }
        if !row["composite"].is_null()
            && row["from_channels"]
                .as_array()
                .is_some_and(|c| c.iter().any(|v| v != 1))
        {
            return Err("ステレオの FX は出力の Mix 後に接続してください".into());
        }
    }
    Ok((result.into_values().collect(), outputs))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn snapshot() -> Value {
        json!({"routes":[{"id":"return","from":"coreaudio:Koe_UID","to":"system:output",
            "mute":true,"bindings":{"nodes":{"gain_return":"monitor_db"},"mute":"return_mute"},
            "nodes":[Node::gain("gain_return",10.5)],"from_channels":[1,1],"to_channels":[1,2]},
            {"id":"send","from":"input:mic","to":"system:output",
            "from_channels":[1,1],"to_channels":[1,2],"mute":false}]})
    }
    fn koe(d: &mut Definition) -> (Pin, Pin) {
        let node = Node {
            id: "koe1".into(),
            builtin: None,
            plugin: Some(audiorouter::composite::KOE.into()),
            gain_db: None,
            parameters: BTreeMap::from([("1".into(), 3.)]),
            composite: None,
        };
        let pair = ports(&node).unwrap();
        d.nodes.push(node);
        pair
    }
    #[test]
    fn deleting_a_route_before_imported_fx_keeps_the_processor() {
        for kind in ["denoise", "koe"] {
            let mut s = snapshot();
            s["routes"][1]["to"] = json!("other");
            let (d, b) = import(&s).unwrap();
            let mut ed = crate::composite_edit::Editor::new_patch(d);
            ed.action(&json!({"op":"insert","edge":"route_1","kind":kind}))
                .unwrap();
            let (rows, fx) = export(ed.root(), &b, &s).unwrap();
            let old = json!({"routes":rows,"graph":{"routes":rows,"output_fx":fx}});
            let (d, b) = import(&old).unwrap();
            let mut ed = crate::composite_edit::Editor::new_patch(d);
            ed.action(&json!({"op":"delete","id":"gain_return"}))
                .unwrap();
            let (next, outputs) = export(ed.root(), &b, &old).unwrap();
            let saved = compact_routes(ed.root(), &rows, &next).unwrap();
            let snapshot = json!({"routes":next,"graph":{"routes":next,"output_fx":outputs}});
            assert_eq!(export(&saved, &b, &snapshot).unwrap(), (next, outputs));
        }
    }

    #[test]
    fn denoise_after_stereo_sum_roundtrips_as_one_card() {
        let mut s = snapshot();
        s["routes"][1]["to"] = json!("coreaudio:Koe_UID");
        s["routes"][1]["from_channels"] = json!([1, 2]);
        s["routes"][1]["to_channels"] = json!([1, 1]);
        let (d, b) = import(&s).unwrap();
        let mut ed = crate::composite_edit::Editor::new_patch(d);
        ed.action(&json!({"op":"insert","edge":"route_1","kind":"denoise"}))
            .unwrap();
        ed.action(&json!({"op":"set","id":"denoise1","key":"reduction","value":7.5}))
            .unwrap();
        let (routes, outputs) = export(ed.root(), &b, &s).unwrap();
        assert_eq!(json!(routes), s["routes"]);
        assert_eq!(outputs["coreaudio:Koe_UID"].compile().unwrap().latency, 128);
        s["graph"] = json!({"routes":routes,"output_fx":outputs});
        let (d, _) = import(&s).unwrap();
        assert_eq!(d.nodes.len(), 2);
        let n = d
            .nodes
            .iter()
            .find(|n| n.builtin.as_deref() == Some("denoise"))
            .unwrap();
        assert_eq!(n.parameters["1"], 7.5);
        for _ in 0..3 {
            let (d, b) = import(&s).unwrap();
            assert_eq!(d.nodes.len(), 2);
            let (routes, outputs) = export(&d, &b, &s).unwrap();
            assert_eq!(json!(routes), s["routes"]);
            assert_eq!(json!(outputs), s["graph"]["output_fx"]);
            s["routes"] = json!(routes);
            s["graph"] = json!({"routes":routes,"output_fx":outputs});
        }

        let (mut d, b) = import(&s).unwrap();
        let card = d.nodes.iter_mut().find(|n| n.id == "outputfx_1").unwrap();
        card.parameters.insert("1".into(), 6.);
        let (_, edited) = export(&d, &b, &s).unwrap();
        let fx = &edited["coreaudio:Koe_UID"];
        assert_eq!(fx.definition.nodes[0].parameters["1"], 6.);
        assert_eq!(fx.id, outputs["coreaudio:Koe_UID"].id);

        // A route Gain must remain independently controllable before the output FX.
        s["routes"][1]["nodes"] = json!([Node::gain("trim", -3.)]);
        s["routes"][1]["bindings"] = json!({"nodes":{"trim":"trim_db"}});
        s["graph"]["routes"] = s["routes"].clone();
        for _ in 0..3 {
            let (d, b) = import(&s).unwrap();
            assert_eq!(d.nodes.len(), 4);
            let (routes, outputs) = export(&d, &b, &s).unwrap();
            assert_eq!(json!(routes), s["routes"]);
            assert_eq!(json!(outputs), s["graph"]["output_fx"]);
            s["routes"] = json!(routes);
            s["graph"] = json!({"routes":routes,"output_fx":outputs});
        }
    }
    #[test]
    fn declared_unity_stage_survives_reimport_without_adding_other_controls() {
        let mut s = snapshot();
        s["form"] = json!([{"id":"monitor_db","widget":"gain"},{"id":"send_db"}]);
        s["routes"][1]["bindings"] = json!({});
        for db in [10.5, 0.0, -6.5, 0.0] {
            s["routes"][0]["nodes"][0]["gain_db"] = json!(db);
            let (d, b) = import(&s).unwrap();
            assert_eq!(d.nodes.len(), 1);
            assert_eq!(d.nodes[0].id, "gain_return");
            assert_eq!(d.nodes[0].gain_db, Some(db as f32));
            assert_eq!(json!(export(&d, &b, &s).unwrap().0), s["routes"]);
        }
    }
    #[test]
    fn serial_gain_devices_keep_identity_and_order() {
        let mut s = snapshot();
        s["routes"][1]["nodes"] = json!([Node::gain("trim_z", 0.), Node::gain("trim_a", -4.)]);
        let (d, b) = import(&s).unwrap();
        assert_eq!(d.nodes.len(), 3);
        assert_eq!(json!(export(&d, &b, &s).unwrap().0), s["routes"]);
    }
    #[test]
    fn monitor_gain_round_trips_without_a_processor() {
        let mut s = snapshot();
        let (mut d, b) = import(&s).unwrap();
        assert_eq!(d.nodes.len(), 1);
        assert_eq!(d.nodes[0].gain_db, Some(10.5));
        d.nodes[0].gain_db = Some(6.5);
        let (r, out) = export(&d, &b, &s).unwrap();
        s["routes"][0]["nodes"][0]["gain_db"] = json!(6.5);
        assert_eq!(json!(r), s["routes"]);
        assert!(out.is_empty());
        d.edges.retain(|e| e.id != "device_0_0");
        assert!(export(&d, &b, &s).is_err());
    }
    #[test]
    fn insert_through_devices_is_atomic_and_keeps_route_bindings() {
        use crate::composite_edit::Editor;
        let s = snapshot();
        let (d, b) = import(&s).unwrap();
        let child = audiorouter::library::parse(audiorouter::library::EXAMPLE).unwrap();
        let catalog = json!({"monitor":child});
        let mut ed = Editor::new_patch(d.clone());
        let choices = ed.insertion_candidates("route_1", &catalog);
        for k in ["mix", "gain", "koe", "nested"] {
            let mut request = choices
                .iter()
                .find(|(_, e)| e["kind"] == k)
                .unwrap()
                .1
                .clone();
            if k == "nested" {
                request["graph"] = json!(child)
            }
            ed.action(&request).unwrap();
            let (rows, _) = export(ed.root(), &b, &s).unwrap();
            for (i, r) in rows.iter().enumerate() {
                for key in [
                    "from",
                    "to",
                    "from_channels",
                    "to_channels",
                    "mute",
                    "bindings",
                    "gain_db",
                ] {
                    assert_eq!(r[key], s["routes"][i][key], "{k} {key}");
                }
            }
            ed.action(&json!({"op":"undo"})).unwrap();
            assert_eq!(ed.root(), &d);
        }
        ed.action(&json!({"op":"add","kind":"mix"})).unwrap();
        let request = ed
            .insertion_candidates("route_1", &catalog)
            .into_iter()
            .find(|(_, e)| e["existing"] == "mix1")
            .unwrap()
            .1;
        ed.action(&request).unwrap();
        let before = ed.root().clone();
        assert!(ed.action(&request).is_err());
        assert_eq!(ed.root(), &before);
    }

    #[test]
    fn existing_bridge_keeps_the_downstream_channel_map() {
        let mut s = snapshot();
        s["routes"][1]["mute"] = json!(true);
        s["routes"][1]["bindings"] = json!({"mute":"send_mute"});
        let (d, mut b) = import(&s).unwrap();
        b.insert("$out:play".into(), "id:virtualmix".into());
        b.insert("$in:read".into(), "id:virtualmix".into());
        let mut ed = crate::composite_edit::Editor::new_patch(d.clone());
        ed.action(&json!({"op":"insert","edge":"route_1","bridge":{"input":{"id":"play","channels":2},"output":{"id":"read","channels":2}}})).unwrap();
        let (rows, _) = export(ed.root(), &b, &s).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1]["from"], "id:virtualmix");
        assert_ne!(rows[1]["id"], s["routes"][1]["id"]);
        assert_ne!(rows[1]["id"], rows[2]["id"]);
        assert_eq!(rows[1]["bindings"], json!({}));
        assert_eq!(rows[1]["mute"], true);
        assert_eq!(rows[1]["to_channels"], s["routes"][1]["to_channels"]);
        assert_eq!(rows[2]["to"], "id:virtualmix");
        ed.action(&json!({"op":"undo"})).unwrap();
        assert_eq!(ed.root(), &d);
    }
    #[test]
    fn consecutive_sums_preserve_native_cables() {
        let s = snapshot();
        let (mut d, mut b) = import(&s).unwrap();
        let dst = d.edges[1].to.clone();
        let (a, z) = append(&mut d, "mix1".into(), None, None).unwrap();
        for e in &mut d.edges {
            if e.to == dst {
                e.to = a.clone();
            }
        }
        let (c, end) = append(&mut d, "mix2".into(), None, None).unwrap();
        let third = endpoint(&mut d, &mut b, "$in", "id:third", &json!([1]));
        wire(&mut d, z, c.clone(), "join".into());
        wire(&mut d, third, c, "additional".into());
        wire(&mut d, end, dst, "final".into());
        let (rows, out) = export(&d, &b, &s).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2]["from"], "id:third");
        assert!(out.is_empty());
    }
    #[test]
    fn mix_sums_routes_then_processes_once() {
        let s = snapshot();
        let (mut d, b) = import(&s).unwrap();
        let dst = d.edges[1].to.clone();
        let (a, z) = append(&mut d, "mix1".into(), None, None).unwrap();
        for e in &mut d.edges {
            if e.to == dst {
                e.to = a.clone()
            }
        }
        let (k, v) = koe(&mut d);
        wire(&mut d, z, k, "sum".into());
        wire(&mut d, v, dst, "wet".into());
        let (r, out) = export(&d, &b, &s).unwrap();
        assert_eq!(json!(r), s["routes"]);
        assert_eq!(out["system:output"].compile().unwrap().steps.len(), 1);
        let saved = json!({"routes":r,"graph":{"output_fx":out}});
        let (d, b) = import(&saved).unwrap();
        assert_eq!(export(&d, &b, &saved).unwrap(), (r, out));
    }
    #[test]
    fn same_gain_id_on_parallel_routes_keeps_the_second_binding_and_channel() {
        let mut s = snapshot();
        s["routes"][1] = s["routes"][0].clone();
        s["routes"][1]["id"] = json!("second");
        s["routes"][1]["bindings"]["nodes"]["gain_return"] = json!("other_db");
        s["routes"][1]["from_channels"] = json!([2, 2]);
        let (mut d, mut b) = import(&s).unwrap();
        let src = d
            .edges
            .iter()
            .find(|e| e.id == "route_1")
            .unwrap()
            .from
            .clone();
        let dst = endpoint(&mut d, &mut b, "$out", "tap", &json!([2]));
        wire(&mut d, src, dst, "tap".into());
        let (routes, _) = export(&d, &b, &s).unwrap();
        assert_eq!(routes[0], s["routes"][0]);
        assert_eq!(routes[1], s["routes"][1]);
        assert_eq!(routes[2]["from_channels"], json!([2, 2]));
        d.edges
            .retain(|e| e.id != "route_0" && e.id != "device_0_0");
        let (remaining, _) = export(&d, &b, &s).unwrap();
        assert_eq!(remaining[0], s["routes"][1]);
    }

    #[test]
    fn tap_from_a_cached_gain_insertion_uses_the_applied_channels() {
        let mut s = snapshot();
        s["routes"][1]["from_channels"] = json!([2, 2]);
        let (d, mut b) = import(&s).unwrap();
        let mut editor = crate::composite_edit::Editor::new_patch(d);
        editor
            .action(&json!({"op":"insert","edge":"route_1","kind":"gain"}))
            .unwrap();
        editor
            .action(&json!({"op":"set","id":"gain1","key":"gain","value":-9}))
            .unwrap();
        let mut d = editor.root().clone();
        s["routes"] = json!(export(&d, &b, &s).unwrap().0);
        assert_eq!(s["routes"][1]["nodes"][0]["gain_db"], -9.);
        assert!(s["routes"][1]["composite"].is_null());
        let src = d
            .edges
            .iter()
            .find(|e| e.id == "route_1")
            .unwrap()
            .from
            .clone();
        for (name, width) in [("tap", 2), ("mono", 1), ("stereo", 2)] {
            let dst = endpoint(&mut d, &mut b, "$out", name, &json!([width]));
            wire(&mut d, src.clone(), dst, name.into());
            let (routes, _) = export(&d, &b, &s).unwrap();
            assert_eq!(
                routes.last().unwrap()["from_channels"],
                json!(vec![2; width])
            );
            s["routes"] = json!(routes);
        }
        s["routes"][2]["from_channels"] = json!([1, 1]);
        assert!(export(&d, &b, &s).is_ok());
        let dst = endpoint(&mut d, &mut b, "$out", "ambiguous", &json!([2]));
        wire(&mut d, src, dst, "another".into());
        assert!(export(&d, &b, &s).unwrap_err().contains("入力チャンネル"));
    }

    #[test]
    fn gain_taps_keep_the_selected_source_channels_and_bindings() {
        for (source, width, expected, dest) in [
            (json!([2, 2]), 2, json!([2, 2]), json!([1, 2])),
            (json!([2, 2]), 1, json!([2]), json!([1])),
            (json!([2, 1]), 1, json!([2, 1]), json!([1, 1])),
            (json!([1, 1]), 2, json!([1, 1]), json!([1, 2])),
        ] {
            let mut s = snapshot();
            s["routes"][0]["from_channels"] = source;
            let (mut d, mut b) = import(&s).unwrap();
            let src = d
                .edges
                .iter()
                .find(|e| e.id == "route_0")
                .unwrap()
                .from
                .clone();
            let dst = endpoint(&mut d, &mut b, "$out", "tap", &json!([width]));
            wire(&mut d, src, dst, "tap".into());
            let (routes, _) = export(&d, &b, &s).unwrap();
            assert_eq!(routes[2]["from_channels"], expected);
            assert_eq!(routes[2]["to_channels"], dest);
            assert_eq!(routes[0], s["routes"][0]);
        }
    }

    #[test]
    fn publication_from_a_stereo_gain_preserves_both_channels() {
        let mut s = snapshot();
        s["routes"][0]["from_channels"] = json!([1, 2]);
        s["routes"][0]["mute"] = json!(false);
        let (mut d, mut b) = import(&s).unwrap();
        let src = d
            .edges
            .iter()
            .find(|e| e.id == "route_0")
            .unwrap()
            .from
            .clone();
        let dst = endpoint(&mut d, &mut b, "$out", "public", &json!([1, 2]));
        wire(&mut d, src, dst, "publish".into());
        let (routes, _) = export(&d, &b, &s).unwrap();
        let published = routes.iter().find(|r| r["to"] == "public").unwrap();
        assert_eq!(published["from_channels"], json!([1, 2]));
        assert_eq!(published["to_channels"], json!([1, 2]));
        assert_eq!(published["nodes"], s["routes"][0]["nodes"]);
        assert_eq!(routes[0], s["routes"][0]);
    }

    #[test]
    fn input_fanout_shares_one_instance_and_keeps_existing_references() {
        let s = snapshot();
        let (mut d, mut b) = import(&s).unwrap();
        let (a, z) = koe(&mut d);
        let branch = d.edges.iter_mut().find(|e| e.id == "route_1").unwrap();
        let src = std::mem::replace(&mut branch.from, z.clone());
        wire(&mut d, src, a, "mic".into());
        let dst = endpoint(&mut d, &mut b, "$out", "extra", &json!([1]));
        wire(&mut d, z, dst, "copy".into());
        let (r, out) = export(&d, &b, &s).unwrap();
        assert!(out.is_empty());
        assert_eq!(r[1]["composite"], r[2]["composite"]);
        instance(&r[1]["composite"]).unwrap().compile().unwrap();
        let mut saved = json!({"routes":r,"graph":{"routes":r}});
        for i in [1, 2] {
            saved["routes"][i]["composite"] = json!({"id":"patchin_0","ref":{"id":"mic"}})
        }
        assert_eq!(json!(export(&d, &b, &saved).unwrap().0), saved["routes"]);
        let (d, b) = import(&saved).unwrap();
        assert_eq!(d.nodes.len(), 2);
        assert_eq!(json!(export(&d, &b, &saved).unwrap().0), saved["routes"]);
    }

    #[test]
    fn groups_parallel_routes_and_staged_nodes_preserve_native_mappings() {
        let mut s = snapshot();
        s["routes"][1]["from"] = s["routes"][0]["from"].clone();
        s["routes"][1]["nodes"] = json!([Node::gain("gain_send", -8.)]);
        s["routes"][1]["to_channels"] = json!([2, 1]);
        let (mut d, b) = import(&s).unwrap();
        d.edges.reverse();
        let mut ed = crate::composite_edit::Editor::new_patch(d);
        ed.action(&json!({"op":"group","ids":["gain_return"]}))
            .unwrap();
        ed.action(&json!({"op":"add","kind":"koe"})).unwrap();
        let (rows, out) = export(ed.root(), &b, &s).unwrap();
        assert_eq!(json!(rows), s["routes"]);
        assert!(out.is_empty());
    }
    #[test]
    fn extra_devices_have_distinct_directional_bindings() {
        let s = snapshot();
        let (mut d, mut b) = import(&s).unwrap();
        let src = endpoint(&mut d, &mut b, "$in", "duplex", &json!([1]));
        let dst = endpoint(&mut d, &mut b, "$out", "speaker", &json!([1, 2]));
        wire(&mut d, src, dst, "new".into());
        let (r, _) = export(&d, &b, &s).unwrap();
        assert_eq!(r[2]["from"], "duplex");
        assert_eq!(r[2]["to"], "speaker");
        assert_eq!(r[2]["from_channels"], json!([1, 1]));
        assert_eq!(r[2]["to_channels"], json!([1, 2]));
    }
}
