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
            if output.definition.controls.is_empty()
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

pub fn export(graph: &Definition, b: &Bindings, s: &Value) -> Result<Routes, String> {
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
    for output in &d.outputs {
        let Some(ends) = g.incoming.get(&["$out".into(), output.id.clone()]) else {
            continue;
        };
        let to = b
            .get(&format!("$out:{}", output.id))
            .ok_or("出力機器がありません")?;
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
        branches.sort_by_key(|e| !e.id.starts_with("route_"));
        for edge in &branches {
            let origins = &g.origins[&edge.from];
            if origins.len() != 1 {
                return Err("機器間の Mix と次の Mix の間にある処理は、合流の前か最後の Mix の後に移動してください。".into());
            }
            let src = origins.first().unwrap();
            let from = b.get(&format!("$in:{src}")).ok_or("入力機器がありません")?;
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
            let old = original
                .iter()
                .enumerate()
                .filter(|(i, r)| !result.contains_key(i) && r["from"] == *from && r["to"] == *to)
                .min_by_key(|(i, _)| Some(*i) != hint)
                .or_else(|| {
                    bridge.and_then(|i| {
                        original
                            .get(i)
                            .filter(|r| !result.contains_key(&i) && r["to"] == *to)
                            .map(|r| (i, r))
                    })
                });
            let (index, mut r) = if let Some((i, r)) = old {
                (i, r.clone())
            } else {
                while !ids.insert(format!("patch_{serial}")) {
                    serial += 1
                }
                let i = serial;
                serial += 1;
                (
                    i,
                    json!({"id":format!("patch_{i}"),"from":from,"to":to,"from_channels":channels(input.channels,output.channels),"to_channels":channels(output.channels,input.channels),"mute":false,"bindings":{}}),
                )
            };
            if bridge == Some(index) && r["from"] != *from {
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
            // A branched device belongs to the shared graph before fan-out.
            let mut end = *edge;
            let mut nodes = Vec::new();
            while let Some(n) = g.nodes.get(end.from[0].as_str())
                && n.builtin.as_deref() == Some("gain")
                && !d
                    .controls
                    .iter()
                    .any(|c| c.targets.iter().any(|t| t.node == n.id))
                && d.edges.iter().filter(|e| e.from == end.from).count() == 1
            {
                nodes.push(*n);
                used.insert(n.id.clone());
                end = g.incoming[&ports(n)?.0][0];
            }
            r.as_object_mut().ok_or("経路が不正です")?.remove("nodes");
            if !nodes.is_empty() {
                nodes.reverse();
                r["nodes"] = json!(nodes);
            }
            if end.from[0] == "$in" {
                r.as_object_mut()
                    .ok_or("経路が不正です")?
                    .remove("composite");
            } else {
                let stereo = r["from_channels"]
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
                    || (denoise
                        && branches.len() == 1
                        && nodes.is_empty()
                        && !outputs.contains_key(to))
                {
                    if branches.len() != 1 || outputs.contains_key(to) || !nodes.is_empty() {
                        return Err("ステレオの FX は出力の Mix 後に接続してください".into());
                    }
                    let mut out = fx;
                    out.id = unique_fx("patchout");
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
            result.insert(index, r);
        }
    }
    if used.len() != d.nodes.len() {
        return Err("出力につながっていないノードがあります".into());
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
        let (d, b) = import(&s).unwrap();
        assert_eq!(d.nodes.len(), 2);
        let n = d
            .nodes
            .iter()
            .find(|n| n.builtin.as_deref() == Some("denoise"))
            .unwrap();
        assert_eq!(n.parameters["1"], 7.5);
        assert!(export(&d, &b, &s).is_ok());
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
        let (d, mut b) = import(&s).unwrap();
        b.insert("$out:play".into(), "id:virtualmix".into());
        b.insert("$in:read".into(), "id:virtualmix".into());
        let mut ed = crate::composite_edit::Editor::new_patch(d.clone());
        ed.action(&json!({"op":"insert","edge":"route_1","bridge":{"input":{"id":"play","channels":2},"output":{"id":"read","channels":2}}})).unwrap();
        let (rows, _) = export(ed.root(), &b, &s).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1]["from"], "id:virtualmix");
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
