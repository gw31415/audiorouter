use super::*;
use std::collections::BTreeSet;

fn routes(snapshot: &Value) -> BTreeMap<String, &Value> {
    snapshot["routes"]
        .as_array()
        .or_else(|| snapshot["graph"]["routes"].as_array())
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, r)| {
            (
                r["id"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("#{i}")),
                r,
            )
        })
        .collect()
}

fn kind<T>(old: Option<T>, new: Option<T>) -> &'static str {
    if old.is_none() {
        "added"
    } else if new.is_none() {
        "removed"
    } else {
        "modified"
    }
}

pub fn describe(p: &Policy, m: &Model, op: &str, args: &Value, out: &mut Value) -> Result<()> {
    out["valid"] = json!(true);
    out["changed"] = json!(p.model.files != m.files);
    out["paths"] = json!({"root":p.root,"accepted":p.state.join("accepted.json"),"previous":p.state.join("previous.json")});
    out["file_count"] = json!(m.files.len());
    if op == "config.check" {
        return Ok(());
    }
    if op == "config.test" {
        if let Some(expected) = args.get("expect") {
            for (k, v) in expected.as_object().context("expect must be an object")? {
                ensure!(
                    out.get(k) == Some(v),
                    "test failed for {k}: expected {v}, got {}",
                    out[k]
                );
            }
        }
        out["tested"] = json!({"mock_inventory":args.get("inventory").is_some(),"assertions":args["expect"].as_object().map_or(0,|e|e.len())});
        return Ok(());
    }
    let mut files = vec![];
    for name in p
        .model
        .files
        .keys()
        .chain(m.files.keys())
        .collect::<BTreeSet<_>>()
    {
        let before = p.model.files.get(name);
        let after = m.files.get(name);
        if before == after {
            continue;
        }
        let info = |text: &String| json!({"hash":files::hash(text),"bytes":text.len()});
        files.push(json!({"id":name,"path":p.root.join(name),"change":kind(before,after),"before":before.map(info),"after":after.map(info)}));
    }
    let mut changes = vec![];
    let old = routes(&p.snapshot);
    let new = routes(out);
    for id in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
        let before = old.get(id);
        let after = new.get(id);
        if before != after {
            changes
                .push(json!({"id":id,"change":kind(before,after),"before":before,"after":after}));
        }
    }
    let mut settings = json!({});
    for key in [
        "preset",
        "scene",
        "params",
        "processors",
        "roles",
        "reason",
        "inactive",
        "preset_virtuals",
        "app_capture",
    ] {
        if p.snapshot[key] != out[key] {
            settings[key] = json!({"before":p.snapshot[key],"after":out[key]});
        }
    }
    let engine = &out["graph"]["engine"];
    let previous = &p.snapshot["graph"]["engine"];
    if engine != previous {
        settings["engine"] = json!({"before":previous,"after":engine});
    }
    if op == "config.plan" {
        out["plan"] = json!({"operation":"config.reload","writes":[p.state.join("accepted.json")],"backup":p.state.join("accepted.json").exists().then(||p.state.join("previous.json")),"changes_graph":p.snapshot["graph"]!=out["graph"],"changes_processors":p.snapshot["processors"]!=out["processors"],"changes_view":p.model.files.get("dashboard.luau")!=m.files.get("dashboard.luau"),"simulated":args.get("inventory").is_some()||args.get("set").is_some(),"route_changes":changes.len()});
    }
    out["changed_files"] = json!(files);
    out["route_changes"] = json!(changes);
    out["settings_changes"] = settings;
    Ok(())
}
