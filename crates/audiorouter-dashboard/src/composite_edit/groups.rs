use super::*;
use audiorouter::composite::Port;
use std::collections::HashMap;

type Pin = [String; 2];

fn unique(name: &str, used: &mut HashSet<String>) -> String {
    if used.insert(name.into()) {
        return name.into();
    }
    (2..)
        .map(|i| format!("{}_{}", name.chars().take(48).collect::<String>(), i))
        .find(|s| used.insert(s.clone()))
        .unwrap()
}

fn terminal(ports: &mut Vec<Port>, prefix: &str) -> String {
    let id = format!("{prefix}{}", ports.len() + 1);
    ports.push(Port {
        id: id.clone(),
        channels: 1,
    });
    id
}

pub(super) fn group(d: &mut Definition, e: &Value, patch: bool) -> Result<(), String> {
    let ids: HashSet<String> =
        serde_json::from_value(e["ids"].clone()).map_err(|_| "ノードを選択してください。")?;
    if ids.is_empty() || ids.len() != d.nodes.iter().filter(|n| ids.contains(&n.id)).count() {
        return Err("複合デバイスにまとめる処理ノードを選択してください。".into());
    }
    let id = (1..)
        .map(|i| format!("nested{i}"))
        .find(|s| !d.nodes.iter().any(|n| n.id == *s))
        .unwrap();
    let name = e["name"].as_str().unwrap_or(&id);
    if !(1..=64).contains(&name.len())
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err("名前は英数字、ハイフン、下線の64文字以内です。".into());
    }
    let mut child = Definition {
        schema: 1,
        id: name.into(),
        revision: 1,
        rate: d.rate,
        inputs: vec![],
        outputs: vec![],
        nodes: vec![],
        edges: vec![],
        controls: vec![],
    };
    (child.nodes, d.nodes) = std::mem::take(&mut d.nodes)
        .into_iter()
        .partition(|n| ids.contains(&n.id));
    for c in std::mem::take(&mut d.controls) {
        let count = c.targets.iter().filter(|t| ids.contains(&t.node)).count();
        if count == 0 {
            d.controls.push(c);
        } else if count == c.targets.len() {
            child.controls.push(c);
        } else {
            return Err(format!(
                "{} で連動するノードは一緒に選択してください。",
                c.id
            ));
        }
    }
    // One boundary port per signal, including when it fans out on either side.
    let mut inputs = HashMap::<Pin, String>::new();
    let mut outputs = HashMap::<Pin, String>::new();
    for mut edge in std::mem::take(&mut d.edges) {
        match (ids.contains(&edge.from[0]), ids.contains(&edge.to[0])) {
            (false, false) => d.edges.push(edge),
            (true, true) => child.edges.push(edge),
            (false, true) => {
                let p = inputs.entry(edge.from.clone()).or_insert_with(|| {
                    let p = terminal(&mut child.inputs, "in");
                    d.edges.push(Edge {
                        id: edge.id.clone(),
                        from: edge.from.clone(),
                        to: [id.clone(), p.clone()],
                    });
                    p
                });
                edge.from = ["$in".into(), p.clone()];
                child.edges.push(edge);
            }
            (true, false) => {
                let p = outputs.entry(edge.from.clone()).or_insert_with(|| {
                    let p = terminal(&mut child.outputs, "out");
                    child.edges.push(Edge {
                        id: edge.id.clone(),
                        from: edge.from.clone(),
                        to: ["$out".into(), p.clone()],
                    });
                    p
                });
                edge.from = [id.clone(), p.clone()];
                d.edges.push(edge);
            }
        }
    }
    // Expose free ends of unfinished chains so the new group can be wired immediately.
    let mut used: HashSet<_> = child.edges.iter().map(|e| e.id.clone()).collect();
    for n in &child.nodes {
        for source in [false, true] {
            let pins = if let Some(inner) = &n.composite {
                (if source {
                    &inner.outputs
                } else {
                    &inner.inputs
                })
                .iter()
                .map(|p| [n.id.clone(), p.id.clone()])
                .collect()
            } else {
                vec![port(&child, &json!(n.id), source)?]
            };
            for pin in pins {
                if child.edges.iter().any(|edge| {
                    if source {
                        edge.from == pin
                    } else {
                        edge.to == pin
                    }
                }) {
                    continue;
                }
                let (from, to) = if source {
                    (pin, ["$out".into(), terminal(&mut child.outputs, "out")])
                } else {
                    (["$in".into(), terminal(&mut child.inputs, "in")], pin)
                };
                child.edges.push(Edge {
                    id: unique("boundary", &mut used),
                    from,
                    to,
                });
            }
        }
    }
    if !patch && (child.inputs.len() != 1 || child.outputs.len() != 1) {
        return Err("複合定義内では入力と出力が各1つの範囲を選択してください。".into());
    }
    // Contracting a non-contiguous selection can introduce feedback at group level.
    let mut todo = vec![id.as_str()];
    let mut seen = HashSet::new();
    while let Some(at) = todo.pop() {
        if !seen.insert(at) {
            continue;
        }
        for edge in d.edges.iter().filter(|e| e.from[0] == at) {
            if edge.to[0] == id {
                return Err("途中の処理ノードも一緒に選択してください。".into());
            }
            todo.push(&edge.to[0]);
        }
    }
    d.nodes.push(Node {
        id,
        builtin: None,
        plugin: None,
        gain_db: None,
        parameters: Default::default(),
        composite: Some(Box::new(child)),
    });
    Ok(())
}

pub(super) fn expand(d: &mut Definition, id: &str, strict: bool) -> Result<(), String> {
    let i = d
        .nodes
        .iter()
        .position(|n| n.id == id && n.composite.is_some())
        .ok_or("展開する複合デバイスを選択してください。")?;
    let mut child = *d.nodes.remove(i).composite.unwrap();
    let mut used: HashSet<_> = d.nodes.iter().map(|n| n.id.clone()).collect();
    let mut names = HashMap::new();
    for n in &mut child.nodes {
        let new = unique(&n.id, &mut used);
        if names
            .insert(std::mem::replace(&mut n.id, new.clone()), new)
            .is_some()
        {
            return Err("ノード名が重複しています。".into());
        }
    }
    let rename = |s: &mut String| -> Result<(), String> {
        *s = names.get(s).ok_or("展開先のノードがありません。")?.clone();
        Ok(())
    };
    d.nodes.extend(child.nodes);
    let mut controls = d.controls.iter().map(|c| c.id.clone()).collect();
    for mut c in child.controls {
        c.id = unique(&c.id, &mut controls);
        for t in &mut c.targets {
            rename(&mut t.node)?;
        }
        d.controls.push(c);
    }
    let mut inputs = HashMap::new();
    let mut outgoing = vec![];
    for edge in std::mem::take(&mut d.edges) {
        if edge.to[0] == id {
            if inputs.insert(edge.to[1].clone(), edge.from).is_some() {
                return Err("複数の入力には Mix を使ってください。".into());
            }
        } else if edge.from[0] == id {
            outgoing.push(edge);
        } else {
            d.edges.push(edge);
        }
    }
    let mut outputs = HashMap::new();
    let mut used_inputs = HashSet::new();
    let mut wires = d.edges.iter().map(|e| e.id.clone()).collect();
    for mut edge in child.edges {
        if edge.from[0] == "$in" {
            used_inputs.insert(edge.from[1].clone());
            let Some(pin) = inputs.get(&edge.from[1]) else {
                continue;
            };
            edge.from = pin.clone();
        } else {
            rename(&mut edge.from[0])?;
        }
        if edge.to[0] == "$out" {
            if outputs.insert(edge.to[1].clone(), edge.from).is_some() {
                return Err("複数の出力には Mix を使ってください。".into());
            }
        } else {
            rename(&mut edge.to[0])?;
            edge.id = unique(&edge.id, &mut wires);
            d.edges.push(edge);
        }
    }
    if strict && inputs.keys().any(|key| !used_inputs.contains(key)) {
        return Err("複合デバイスの内部入力を接続してください。".into());
    }
    for mut edge in outgoing {
        if let Some(pin) = outputs.get(&edge.from[1]) {
            edge.from = pin.clone();
            edge.id = unique(&edge.id, &mut wires);
            d.edges.push(edge);
        } else if strict {
            return Err("複合デバイスの内部出力を接続してください。".into());
        }
    }
    Ok(())
}

#[cfg(test)]
pub fn flatten(root: &Definition) -> Result<Definition, String> {
    flatten_impl(root, false)
}

fn has_multi_io(d: &Definition) -> bool {
    d.inputs.len() != 1
        || d.outputs.len() != 1
        || d.nodes
            .iter()
            .filter_map(|n| n.composite.as_deref())
            .any(has_multi_io)
}

pub fn flatten_patch(root: &Definition) -> Result<Definition, String> {
    flatten_impl(root, true)
}

fn flatten_impl(root: &Definition, preserve_imports: bool) -> Result<Definition, String> {
    check_size(root, 0, &mut (256, 1024))?;
    let mut d = root.clone();
    while let Some(n) = d.nodes.iter().find(|n| {
        n.composite.as_deref().is_some_and(|child| {
            !preserve_imports
                || !(n.id.starts_with("inputfx_") || n.id.starts_with("outputfx_"))
                || has_multi_io(child)
        })
    }) {
        let id = n.id.clone();
        expand(&mut d, &id, true)?;
    }
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use audiorouter::library;

    fn patch() -> Editor {
        let mut d = library::parse(library::EXAMPLE).unwrap();
        d.nodes.clear();
        d.edges.clear();
        d.controls.clear();
        d.inputs.push(Port {
            id: "aux".into(),
            channels: 2,
        });
        d.outputs.push(Port {
            id: "dry".into(),
            channels: 2,
        });
        Editor::new_patch(d)
    }
    fn add_nodes(ed: &mut Editor, kinds: &[&str]) {
        for k in kinds {
            ed.action(&json!({"op":"add","kind":k})).unwrap();
        }
    }
    fn wire(ed: &mut Editor, from: &str, to: &str) {
        ed.action(&json!({"op":"connect","from":from,"to":to}))
            .unwrap();
    }
    fn connections(d: &Definition) -> Vec<(Pin, Pin)> {
        let mut pins: Vec<_> = d
            .edges
            .iter()
            .map(|e| (e.from.clone(), e.to.clone()))
            .collect();
        pins.sort();
        pins
    }

    #[test]
    fn multi_device_branch_roundtrip() {
        let mut ed = patch();
        add_nodes(&mut ed, &["gain", "gain", "koe", "mix"]);
        for bad in [
            json!("$in"),
            json!("$in:missing"),
            json!(["$in"]),
            json!(["$out", "wet"]),
        ] {
            assert!(
                ed.action(&json!({"op":"connect","from":bad,"to":"gain1"}))
                    .is_err()
            );
        }
        ed.action(&json!({"op":"connect","from":["$in","mic"],"to":["gain1","in"]}))
            .unwrap();
        wire(&mut ed, "$in:mic", "gain2");
        wire(&mut ed, "$in:aux", "koe1");
        wire(&mut ed, "gain1", "mix1");
        wire(&mut ed, "koe1", "mix1");
        wire(&mut ed, "mix1", "$out:wet");
        wire(&mut ed, "mix1", "$out:dry");
        wire(&mut ed, "gain2", "$out:dry");
        let before = ed.root().clone();
        ed.action(&json!({"op":"group","ids":["gain1","gain2","koe1","mix1"]}))
            .unwrap();
        let grouped = ed.root().clone();
        let child = grouped.nodes[0].composite.as_ref().unwrap();
        assert_eq!((child.inputs.len(), child.outputs.len()), (2, 2));
        let source = toml::to_string_pretty(child).unwrap();
        let registered = audiorouter::library::parse_device(&source).unwrap();
        assert_eq!(&registered, child.as_ref());
        assert!(audiorouter::library::parse(&source).is_err());
        let mut reused = patch();
        reused
            .action(&json!({"op":"add","kind":"nested","graph":registered}))
            .unwrap();
        assert_eq!(grouped.edges.len(), 5);
        assert_eq!(
            connections(&flatten(&grouped).unwrap()),
            connections(&before)
        );
        ed.action(&json!({"op":"expand","id":"nested1"})).unwrap();
        assert_eq!(connections(ed.root()), connections(&before));
        assert_eq!(ed.root().controls, before.controls);
        ed.action(&json!({"op":"undo"})).unwrap();
        assert_eq!(ed.root(), &grouped);
        ed.action(&json!({"op":"undo"})).unwrap();
        assert_eq!(ed.root(), &before);
    }

    #[test]
    fn isolated_group_resolves_collisions_and_keeps_controls() {
        let mut ed = patch();
        add_nodes(&mut ed, &["gain", "gain"]);
        ed.action(&json!({"op":"group","ids":["gain1","gain2"]}))
            .unwrap();
        add_nodes(&mut ed, &["gain"]);
        assert!(
            ed.action(&json!({"op":"connect","from":"$in:mic","to":"nested1"}))
                .is_err()
        );
        wire(&mut ed, "$in:mic", "nested1:in2");
        wire(&mut ed, "nested1:out2", "$out:dry");
        ed.action(&json!({"op":"enter","id":"nested1"})).unwrap();
        ed.action(&json!({"op":"set","id":"gain1","key":"gain","value":-12}))
            .unwrap();
        ed.action(&json!({"op":"back"})).unwrap();
        ed.action(&json!({"op":"expand","id":"nested1"})).unwrap();
        assert_eq!(ed.settings("gain1")[0]["value"], 0.0);
        assert_eq!(ed.settings("gain1_2")[0]["value"], -12.0);
        assert_eq!(ed.root().edges.len(), 2);
        assert_eq!(ed.root().edges[0].to[0], "gain2");
        assert_eq!(ed.root().edges[1].from[0], "gain2");
    }

    #[test]
    fn reject_feedback_and_split_controls_atomically() {
        let mut ed = patch();
        add_nodes(&mut ed, &["gain", "gain", "gain"]);
        wire(&mut ed, "gain1", "gain2");
        wire(&mut ed, "gain2", "gain3");
        let original = ed.root().clone();
        assert!(
            ed.action(&json!({"op":"group","ids":["gain1","gain3"]}))
                .is_err()
        );
        assert_eq!(ed.root(), &original);
        let mut d = original;
        let mut second = d.controls.remove(1);
        d.controls[0].targets.append(&mut second.targets);
        let mut ed = Editor::new_patch(d);
        assert!(ed.action(&json!({"op":"group","ids":["gain1"]})).is_err());
        assert!(!ed.dirty());
        ed.action(&json!({"op":"group","ids":["gain1","gain2"]}))
            .unwrap();
        assert_eq!(flatten(ed.root()).unwrap().controls[1].targets.len(), 2);
    }

    #[test]
    fn pass_through_group_reconnects_all_sinks() {
        let mut ed = patch();
        let mut graph = library::parse(library::EXAMPLE).unwrap();
        graph.nodes.clear();
        graph.controls.clear();
        graph.edges = vec![Edge {
            id: "bypass".into(),
            from: ["$in".into(), "mic".into()],
            to: ["$out".into(), "wet".into()],
        }];
        ed.action(&json!({"op":"add","kind":"nested","graph":graph}))
            .unwrap();
        wire(&mut ed, "$in:mic", "nested1");
        wire(&mut ed, "nested1", "$out:dry");
        wire(&mut ed, "nested1", "$out:wet");
        let flat = flatten(ed.root()).unwrap();
        assert!(flat.nodes.is_empty());
        assert_eq!(flat.edges.len(), 2);
        assert!(flat.edges.iter().all(|e| e.from == ["$in", "mic"]));
    }
}
