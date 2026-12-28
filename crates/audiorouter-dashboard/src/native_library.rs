//! The window holds a draft, never the live graph. Only the IO worker reads
//! sources or submits edits. Pin each route edit to the displayed revision.
use super::*;
use audiorouter::{
    composite::{Control, Definition, Edge, Instance, KOE, Node, Target},
    library,
};
use std::ffi::{CString, c_char};

unsafe extern "C" {
    fn ARLibraryReply(data: *const c_char);
}

pub fn present(reply: &Value) {
    let data = CString::new(reply.to_string()).expect("JSON escapes NUL");
    // SAFETY: on the UI thread, copied synchronously by AppKit.
    unsafe {
        ARLibraryReply(data.as_ptr());
    }
}

pub fn finish_internal(graph: Option<&Value>) {
    present(&json!({"op":"finishInternal","graph":graph}));
}

impl Dashboard {
    pub(crate) fn open_library(&mut self, index: Option<usize>) {
        self.show_library(index, false);
    }
    pub(crate) fn open_composite(&mut self, index: Option<usize>) {
        self.show_library(index, true);
    }
    fn show_library(&mut self, index: Option<usize>, quick: bool) {
        self.panel = "";
        let graph = &self.data()["graph"];
        let describe = |fx: &Value| {
            json!({
                "id":fx["id"], "definition":fx["definition"]["id"],
                "revision":fx["definition"]["revision"], "values":fx["values"]
            })
        };
        let routes = list(&graph["routes"])
            .iter()
            .map(|r| {
                let output = &graph["output_fx"][strval(&r["to"])];
                json!({
                    "title":view::describe_route(graph, r, &self.state.devices),
                    "from":r["from"], "to":r["to"],
                    "input":describe(&r["composite"]), "output":describe(output)
                })
            })
            .collect::<Vec<_>>();
        present(&json!({
            "op":"open", "quick":quick, "index":index, "routes":routes,
            "virtuals":self.data()["virtual_devices"], "revision":self.state.status["revision"],
            "selection":self.snapshot()["selection_generation"], "inventory":self.data()["inventory_generation"]
        }));
    }
    pub(crate) fn library_event(&mut self, e: &Value) {
        let op = strval(&e["op"]);
        if op == "refresh" {
            self.open_library(None);
            return;
        }
        let rev = &self.state.status["revision"];
        if op == "reload" {
            self.send(
                "config.reload".into(),
                json!({"_manual_graph":self.data()["graph"]}),
                rev.clone(),
            );
            return;
        }
        let mut args = e.clone();
        let error = if matches!(
            op,
            "apply" | "remove" | "publish" | "disconnect" | "restore"
        ) && (e["revision"] != *rev
            || e["selection"] != self.snapshot()["selection_generation"]
            || e["inventory"] != self.data()["inventory_generation"]
            || !rev.is_u64())
        {
            Some("配線が変わりました。「更新」で接続先を再確認してください。")
        } else if matches!(
            op,
            "apply" | "remove" | "publish" | "disconnect" | "restore" | "save" | "delete"
        ) && self.live.busy()
        {
            Some("調整が完了してから再試行してください。")
        } else if self
            .tx
            .try_send(("local.library".into(), args.take(), rev.clone()))
            .is_err()
        {
            Some("操作が混み合っています。")
        } else {
            None
        };
        if let Some(reason) = error {
            present(&json!({"op":op,"token":e["token"],"error":reason}));
        }
    }
}

fn document(source: &str) -> Result<Value, String> {
    let d = library::parse(source).map_err(|e| format!("{e:#}"))?;
    let path = library::path(&d);
    let instance = Instance {
        id: "preview".into(),
        definition: d,
        values: Default::default(),
    };
    let plan = instance.compile().map_err(|e| format!("{e:#}"))?;
    let d = &instance.definition;
    let nodes = plan
        .steps
        .iter()
        .map(|step| {
            use audiorouter::composite::Operation;
            let name = step.name.strip_prefix("preview/").unwrap_or(&step.name);
            match &step.operation {
                Operation::Gain(gain) => format!("{name} · Gain {:+.2} dB", 20. * gain.log10()),
                Operation::Koe([pitch, formant]) => {
                    format!("{name} · Koe {pitch:+} / {formant:+} 半音")
                }
                Operation::Mix => format!("{name} · Mix"),
            }
        })
        .collect::<Vec<_>>();
    let wiring = d
        .edges
        .iter()
        .map(|edge| format!("{} → {}", edge.from[0], edge.to[0]))
        .collect::<Vec<_>>();
    let gains = d
        .nodes
        .iter()
        .filter(|node| {
            !d.controls
                .iter()
                .any(|c| c.targets.iter().any(|t| t.node == node.id))
        })
        .filter_map(|node| node.gain_db.map(|db| json!({"id":node.id,"value":db})))
        .collect::<Vec<_>>();
    Ok(
        json!({"graph":d,"gains":gains,"id":d.id,"revision":d.revision,"path":path,"source":source,"controls":d.controls,"digest":library::digest(source),
        "description":format!("{}\n処理遅延  {:.2} ms  ·  48 kHz モノラル\n\n配線図をクリックすると内部を編集できます。",d.id,plan.latency as f64 / 48.),
        "summary":format!("{}  ·  rev.{}     {} フレーム（{:.2} ms）\n{}\n{}",d.id,d.revision,plan.latency,plan.latency as f64 / 48.,nodes.join("     "),wiring.join("    "))}),
    )
}

fn template(e: &Value) -> Result<String, String> {
    let mut d: Definition = library::parse(library::EXAMPLE).map_err(|e| format!("{e:#}"))?;
    d.id = strval(&e["id"]).into();
    let gain = e["gain"].as_f64().ok_or("ゲインを指定してください")?;
    d.nodes[0].gain_db = Some(gain as f32);
    match strval(&e["kind"]) {
        "gain" => {
            d.nodes.truncate(1);
            d.edges.remove(1);
            d.edges[1].from = ["trim".into(), "out".into()];
            d.controls.clear();
        }
        "koe" | "mix" => {
            d.nodes[1].parameters.clear();
            let mut formant = d.controls[0].clone();
            formant.id = "formant".into();
            formant.default = 0.;
            formant.targets[0].param = 2;
            d.controls.push(formant);
            if e["kind"] == "mix" {
                let mut mix = d.nodes[0].clone();
                mix.id = "sum".into();
                mix.builtin = Some("mix".into());
                mix.gain_db = None;
                d.nodes.push(mix);
                let mut wet = d.edges[2].clone();
                wet.id = "wet".into();
                wet.to = ["sum".into(), "in".into()];
                let mut dry = wet.clone();
                dry.id = "dry".into();
                dry.from = ["trim".into(), "out".into()];
                d.edges[2].from = ["sum".into(), "out".into()];
                d.edges.extend([wet, dry]);
            }
        }
        _ => return Err("種類を選択してください".into()),
    }
    d.controls
        .push(control("trim", "gain", 1, gain as f32, true));
    toml::to_string_pretty(&d).map_err(|e| e.to_string())
}

fn control(node: &str, id: &str, param: u32, default: f32, gain: bool) -> Control {
    let (unit, min, max) = if gain {
        ("dB", -120., 24.)
    } else {
        ("semitone", -12., 12.)
    };
    Control {
        id: id.into(),
        unit: unit.into(),
        min,
        max,
        default,
        targets: vec![Target {
            node: node.into(),
            param,
            scale: 1.,
            offset: 0.,
        }],
    }
}

// Only splice the single wire ending at the public output. Removing a mix,
// nested node or shared macro would require an explicit rewiring decision.
fn splice(d: &mut Definition, op: &str) -> Result<(), String> {
    let end = d
        .edges
        .iter()
        .position(|e| e.to[0] == "$out")
        .ok_or("出力がありません。")?;
    let source = d.edges[end].from.clone();
    if op == "pop" {
        let id = &source[0];
        if !d
            .nodes
            .iter()
            .any(|n| &n.id == id && (n.gain_db.is_some() || n.plugin.is_some()))
            || d.edges.iter().filter(|e| &e.from[0] == id).count() != 1
            || d.controls
                .iter()
                .any(|c| c.targets.len() > 1 && c.targets.iter().any(|t| &t.node == id))
        {
            return Err("末尾にある独立した Gain または Koe のみ削除できます。".into());
        }
        let input = d
            .edges
            .iter()
            .position(|e| &e.to[0] == id)
            .ok_or("入力がありません。")?;
        d.edges[end].from = d.edges[input].from.clone();
        d.edges.remove(input);
        d.nodes.retain(|n| &n.id != id);
        d.controls
            .retain(|c| !c.targets.iter().any(|t| &t.node == id));
        return Ok(());
    }
    let gain = op == "addGain";
    let id = (1..)
        .map(|i| format!("{}{i}", if gain { "gain" } else { "koe" }))
        .find(|key| {
            !d.nodes.iter().any(|n| &n.id == key)
                && !d.edges.iter().any(|e| &e.id == key)
                && !d.controls.iter().any(|c| c.id.starts_with(key))
        })
        .unwrap();
    d.nodes.push(Node {
        id: id.clone(),
        builtin: gain.then(|| "gain".into()),
        gain_db: gain.then_some(0.),
        plugin: (!gain).then(|| KOE.into()),
        parameters: Default::default(),
        composite: None,
    });
    if gain {
        d.controls.push(control(&id, &id, 1, 0., true));
    } else {
        for (name, param) in [("pitch", 1), ("formant", 2)] {
            d.controls
                .push(control(&id, &format!("{id}_{name}"), param, 0., false));
        }
    }
    d.edges[end].from = [id.clone(), if gain { "out" } else { "0" }.into()];
    d.edges.push(Edge {
        id: id.clone(),
        from: source,
        to: [id, if gain { "in" } else { "0" }.into()],
    });
    Ok(())
}

fn apply_args(e: &Value) -> Result<Value, String> {
    let mut args =
        json!({"position":e["position"],"index":e["index"],"from":e["from"],"to":e["to"]});
    if e["op"] == "remove" {
        args["remove"] = json!(true);
    } else {
        let source = strval(&e["source"]);
        let definition = library::parse(source).map_err(|e| format!("{e:#}"))?;
        let fx = Instance {
            id: strval(&e["instance"]).into(),
            definition,
            values: serde_json::from_value(e["values"].clone()).map_err(|e| e.to_string())?,
        };
        fx.compile().map_err(|e| format!("{e:#}"))?;
        args["load_definition"] = json!(true);
        args["instance"] = json!(fx.id);
        args["values"] = json!(fx.values);
        args["id"] = json!(fx.definition.id);
        args["revision"] = json!(fx.definition.revision);
        args["digest"] = json!(library::digest(source));
    }
    Ok(args)
}

// Work on snapshots only. Nested definitions are embedded, never resolved
// from disk by the audio engine or dynamically retargeted on library edits.
pub(crate) fn patch_open(source: &str) -> Result<Value, String> {
    let graph = library::parse(source).map_err(|e| format!("{e:#}"))?;
    let result = rpc("source.list", json!({}), Value::Null)?;
    let mut catalog = serde_json::Map::new();
    let mut skipped = 0;
    for path in list(&result["data"])
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| s.starts_with("composites/") && s.ends_with(".toml"))
    {
        let item = rpc("source.read", json!({"id":path}), Value::Null)
            .ok()
            .and_then(|r| library::parse(strval(&r["data"]["source"])).ok())
            .filter(|d| library::path(d) == path);
        if let Some(d) = item {
            catalog.insert(format!("{}-{}", d.id, d.revision), json!(d));
        } else {
            skipped += 1;
        }
    }
    Ok(json!({"graph":graph,"catalog":catalog,"skipped":skipped}))
}

fn patch_submit(source: &str, e: &Value) -> Result<Value, String> {
    let before = library::parse(source).map_err(|e| format!("{e:#}"))?;
    let mut d: Definition = serde_json::from_value(e["graph"].clone())
        .map_err(|e| format!("配線を読み取れません。{e}"))?;
    if d.id != before.id || d.revision != before.revision {
        return Err("定義が変わりました。開き直してください。".into());
    }
    if d == before && e["draft"] != true {
        return Ok(json!({"unchanged":true}));
    }
    if e["published"] == true {
        let prefix = format!("composites/{}-", d.id);
        let latest = list(&e["paths"])
            .iter()
            .filter_map(Value::as_str)
            .filter_map(|p| {
                p.strip_prefix(&prefix)?
                    .strip_suffix(".toml")?
                    .parse::<u32>()
                    .ok()
            })
            .max()
            .unwrap_or_default();
        d.revision = d
            .revision
            .max(latest)
            .checked_add(1)
            .ok_or("改訂番号の上限です")?;
    }
    let text = toml::to_string_pretty(&d).map_err(|e| e.to_string())?;
    document(&text).map_err(|err| format!("配線を確認してください。{err}"))
}

fn request(e: &Value, rev: Value) -> Result<Value, String> {
    let source = strval(&e["source"]);
    let path = strval(&e["path"]);
    let op = strval(&e["op"]);
    if matches!(op, "read" | "delete")
        && !(path.starts_with("composites/")
            && path.ends_with(".toml")
            && !path[11..].contains('/'))
    {
        return Err("定義を選択してください".into());
    }
    match op {
        "patchOpen" => patch_open(source),
        "patchSubmit" => patch_submit(source, e),
        "list" => {
            let result = rpc("source.list", json!({}), Value::Null)?;
            let paths = list(&result["data"])
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| s.starts_with("composites/") && s.ends_with(".toml"))
                .collect::<Vec<_>>();
            // Preview exactly the same templates that the create button uses.
            let mut templates = Vec::new();
            for kind in ["gain", "koe", "mix"] {
                let src = template(&json!({"id":"preview","kind":kind,"gain":0}))?;
                templates.push(document(&src)?["graph"].take());
            }
            Ok(json!({"paths":paths,"templates":templates}))
        }
        "read" => {
            let r = rpc("source.read", json!({"id":path}), Value::Null)?;
            let source = strval(&r["data"]["source"]);
            let mut doc =
                document(source).unwrap_or_else(|error| json!({"source":source,"invalid":error}));
            if doc["path"] != path && doc["invalid"].is_null() {
                doc["invalid"] = json!("ファイル名と定義の ID・改訂番号が一致しません。");
            }
            doc["path"] = json!(path);
            doc["hash"] = r["data"]["hash"].clone();
            Ok(doc)
        }
        "new" => document(&template(e)?),
        "validate" => document(source),
        "pop" | "addGain" | "addKoe" => {
            let mut d = library::parse(source).map_err(|e| format!("{e:#}"))?;
            splice(&mut d, op)?;
            document(&toml::to_string_pretty(&d).map_err(|e| e.to_string())?)
        }
        "edit" => {
            let mut d = library::parse(source).map_err(|e| format!("{e:#}"))?;
            let id = strval(&e["key"]);
            let value = e["number"].as_f64().ok_or("数値を入力してください。")? as f32;
            if e["gainNode"] == true {
                let node = d
                    .nodes
                    .iter_mut()
                    .find(|n| n.id == id && n.gain_db.is_some())
                    .ok_or("ゲインを選び直してください。")?;
                node.gain_db = Some(value);
            } else {
                let control = d
                    .controls
                    .iter_mut()
                    .find(|c| c.id == id)
                    .ok_or("操作子を選び直してください。")?;
                control.default = value;
            }
            document(&toml::to_string_pretty(&d).map_err(|e| e.to_string())?)
        }
        "copy" | "revise" => {
            let mut d = library::parse(source).map_err(|e| format!("{e:#}"))?;
            if op == "copy" {
                d.id = strval(&e["id"]).into();
                d.revision = 1;
            } else {
                d.revision = d.revision.checked_add(1).ok_or("改訂番号の上限です")?;
            }
            document(&toml::to_string_pretty(&d).map_err(|e| e.to_string())?)
        }
        "save" => {
            let mut doc = document(source)?;
            let r = rpc("source.put", json!({"id":doc["path"],"source":source}), rev)?;
            doc["hash"] = r["data"]["hash"].clone();
            doc["savedRevision"] = r["revision"].clone();
            Ok(doc)
        }
        "delete" => {
            rpc("source.delete", json!({"id":path,"hash":e["hash"]}), rev)?;
            Ok(json!({}))
        }
        "apply" | "remove" | "publish" | "disconnect" | "restore" => {
            let (method, args) = match op {
                "publish" => (
                    "publication.bind",
                    json!({"id":e["id"],"uid":e["uid"],"index":e["index"],"from":e["from"],"to":e["to"]}),
                ),
                "restore" => ("instance.reset", json!({"id":e["id"]})),
                "disconnect" => ("virtual.disconnect", json!({"id":e["id"],"uid":e["uid"]})),
                _ => ("composite.apply", apply_args(e)?),
            };
            let r = rpc(method, args, rev)?;
            if let Some(error) = runtime_error(&r) {
                return Err(format!("音声を開始できません。{error}"));
            }
            Ok(json!({}))
        }
        _ => Err("不明な操作です。".into()),
    }
}

pub fn execute(e: Value, rev: Value) -> Value {
    let mut r = request(&e, rev).unwrap_or_else(|error| json!({"error":error}));
    r["op"] = e["op"].clone();
    r["token"] = e["token"].clone();
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::core::prelude::v1::test;

    #[test]
    fn patchbay_keeps_saved_versions_and_rejects_broken_cables() {
        let src = library::EXAMPLE;
        let mut e = json!({"op":"patchSubmit","source":src,"graph":document(src).unwrap()["graph"],
            "published":true,"paths":["composites/voice-2.toml"]});
        assert_eq!(request(&e, Value::Null).unwrap()["unchanged"], true);
        e["draft"] = json!(true);
        e["paths"] = json!(["composites/voice-9.toml", "composites/voice-other-22.toml"]);
        assert_eq!(
            request(&e, Value::Null).unwrap()["path"],
            "composites/voice-10.toml"
        );
        e["paths"] = json!(["composites/voice-2.toml"]);
        e["graph"]["nodes"][0]["gain_db"] = json!(-9.);
        let doc = request(&e, Value::Null).unwrap();
        assert_eq!(doc["path"], "composites/voice-3.toml");
        assert_eq!(doc["graph"]["nodes"][0]["gain_db"], -9.);
        assert!(doc.get("hash").is_none());
        e["published"] = json!(false);
        assert_eq!(
            request(&e, Value::Null).unwrap()["path"],
            "composites/voice-1.toml"
        );
        e["graph"]["edges"][0]["from"] = json!(["voice_fx", "0"]);
        assert!(request(&e, Value::Null).is_err());
    }

    #[test]
    fn patchbay_embeds_independent_snapshots_and_compensates_parallel_mix() {
        let src = template(&json!({"kind":"mix","id":"outer","gain":-6})).unwrap();
        let mut g = document(&src).unwrap()["graph"].clone();
        let child = document(library::EXAMPLE).unwrap()["graph"].clone();
        let koe = g["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["plugin"] == KOE)
            .unwrap()["id"]
            .clone();
        for node in g["nodes"].as_array_mut().unwrap() {
            if node["id"] == koe {
                *node = json!({"id":koe,"composite":child});
            }
        }
        for edge in g["edges"].as_array_mut().unwrap() {
            if edge["from"][0] == koe {
                edge["from"][1] = json!("wet");
            }
            if edge["to"][0] == koe {
                edge["to"][1] = json!("mic");
            }
        }
        g["controls"] = json!([]);
        let doc = patch_submit(&src, &json!({"graph":g})).unwrap();
        let d = library::parse(strval(&doc["source"])).unwrap();
        assert!(d.nodes.iter().any(|n| n.composite.is_some()));
        assert!(strval(&doc["summary"]).contains("88 フレーム"));
        assert_eq!(
            document(strval(&doc["source"])).unwrap()["graph"],
            doc["graph"]
        );
    }

    #[test]
    fn built_in_templates_validate_and_create_independent_revisions() {
        for (kind, latency) in [("koe", 88), ("mix", 88), ("gain", 0)] {
            let doc = request(
                &json!({"op":"new","kind":kind,"id":"sample","gain":-6}),
                Value::Null,
            )
            .unwrap();
            assert_eq!(doc["path"], "composites/sample-1.toml");
            assert!(strval(&doc["summary"]).contains(&format!("{latency} フレーム")));
            let edited=request(&json!({"op":"edit","key":"gain","gainNode":false,"number":-9,"source":doc["source"]}),Value::Null).unwrap();
            assert_eq!(list(&edited["controls"]).last().unwrap()["default"], -9.0);
            assert!(strval(&edited["summary"]).contains("Gain -9.00 dB"));
            let mut chain = library::parse(strval(&doc["source"])).unwrap();
            let before = chain.clone();
            splice(&mut chain, "addGain").unwrap();
            splice(&mut chain, "addKoe").unwrap();
            let source = toml::to_string_pretty(&chain).unwrap();
            assert!(library::parse(&source).is_ok());
            splice(&mut chain, "pop").unwrap();
            splice(&mut chain, "pop").unwrap();
            assert_eq!(chain, before);
            if kind == "mix" {
                assert!(splice(&mut chain, "pop").is_err());
            }
            let next =
                request(&json!({"op":"revise","source":doc["source"]}), Value::Null).unwrap();
            assert_eq!(next["path"], "composites/sample-2.toml");
            let copy = request(
                &json!({"op":"copy","id":"new","source":next["source"]}),
                Value::Null,
            )
            .unwrap();
            assert_eq!(copy["path"], "composites/new-1.toml");
            assert_ne!(copy["digest"], doc["digest"]);
        }
    }
    #[test]
    fn apply_pins_the_displayed_bytes_and_removal_never_sends_draft_values() {
        let mut e = json!({"op":"apply","source":library::EXAMPLE,"position":"output","index":2,"from":"mic","to":"phones","instance":"main","values":{"pitch":4}});
        let args = apply_args(&e).unwrap();
        assert_eq!(args["digest"], library::digest(library::EXAMPLE));
        assert_eq!(args["values"]["pitch"], 4.0);
        assert_eq!(args["instance"], "main");
        e["values"]["pitch"] = json!(99);
        assert!(apply_args(&e).is_err());
        e["op"] = json!("remove");
        assert_eq!(
            apply_args(&e).unwrap(),
            json!({"position":"output","index":2,"from":"mic","to":"phones","remove":true})
        );
    }
}
