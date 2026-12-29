//! Scene wiring is evaluated after Luau. Never deserialize leases, bindings,
//! endpoint aliases or authorizations from a scene.
use super::*;
use std::collections::BTreeSet;

// A logical virtual endpoint has one shared limiter. Keep physical settings
// (including system:output) intact even while they resolve to virtual hardware.
pub(super) fn clear_virtual_limiters(cfg: &mut Config) {
    for dev in &mut cfg.devices {
        if cfg.virtual_devices.iter().any(|v| v.name == dev.device) {
            dev.limiter = false;
        }
    }
}

// Store references alongside (never inside) wiring. The latter must match the
// unmodified preset before individual instances can be replaced.
pub(super) fn current_fx(model: &Model, s: &Value) -> Result<Value> {
    if let Some(fx) = s["key"].as_str().and_then(|k| model.fx.get(k)) {
        return Ok(fx.clone());
    }
    let Some(id) = s["scene"].as_str() else {
        return Ok(Value::Null);
    };
    let scene: Value = toml::from_str(model.files.get(&scene_path(id)?).context("missing scene")?)?;
    Ok(scene["fx"].clone())
}

// Reset values without removing a newly inserted instance. When an instance
// comes from Luau, drop the live override so its bindings become active again.
pub(super) fn reset_fx(
    s: &Value,
    a: &Value,
    edits: &mut Value,
    original: &Value,
    saved: &Value,
) -> Result<()> {
    let i = a["index"].as_u64().context("expected route index")? as usize;
    let route = &s["routes"][i];
    ensure!(
        route.is_object() && route["from"] == a["from"] && route["to"] == a["to"],
        "conflict: stale route"
    );
    let mut restore = |group: &str, key: &str, current: &Value, base: &Value| -> Result<()> {
        ensure!(current.is_object(), "no active FX");
        if current["id"] == base["id"] && current["definition"] == base["definition"] {
            if let Some(entry) = saved[group].get(key) {
                edits[group][key] = entry.clone();
            } else if let Some(entries) = edits.get_mut(group).and_then(Value::as_object_mut) {
                entries.remove(key);
                if entries.is_empty() {
                    edits.as_object_mut().unwrap().remove(group);
                }
            }
        } else {
            ensure!(edits[group][key].is_object(), "missing live FX");
            edits[group][key]["values"] = json!({});
        }
        Ok(())
    };
    match text(a, "position")? {
        "output" => {
            let alias = text(route, "to")?;
            restore(
                "outputs",
                alias,
                &s["graph"]["output_fx"][alias],
                &original["graph"]["output_fx"][alias],
            )?;
        }
        "input" => {
            let id = text(&s["graph"]["routes"][i]["composite"], "id")?;
            for (n, r) in s["routes"].as_array().unwrap().iter().enumerate() {
                let current = &s["graph"]["routes"][n]["composite"];
                if current["id"] == id {
                    restore(
                        "inputs",
                        text(r, "id")?,
                        current,
                        &original["graph"]["routes"][n]["composite"],
                    )?;
                }
            }
        }
        _ => bail!("expected input or output"),
    }
    if *edits == json!({}) {
        *edits = Value::Null;
    }
    Ok(())
}

pub(super) fn edit_fx(s: &Value, a: &Value, edits: &mut Value) -> Result<()> {
    let i = a["index"].as_u64().context("expected route index")? as usize;
    let route = &s["routes"][i];
    ensure!(
        route.is_object() && route["from"] == a["from"] && route["to"] == a["to"],
        "conflict: stale route"
    );
    let remove = a
        .get("remove")
        .map_or(Some(false), Value::as_bool)
        .context("expected boolean remove")?;
    let mut edit = if remove {
        json!({"remove":true})
    } else {
        let values = a.get("values").cloned().unwrap_or(json!({}));
        ensure!(values.is_object(), "expected control values");
        json!({"id":text(a,"instance")?,"ref":{"id":text(a,"id")?,"revision":a["revision"],"digest":text(a,"digest")?},"values":values})
    };
    match text(a, "position")? {
        "output" => {
            let alias = text(route, "to")?;
            ensure!(
                !remove || s["graph"]["output_fx"][alias].is_object(),
                "no output FX"
            );
            edits["outputs"][alias] = edit;
        }
        "input" => {
            let prior = &s["graph"]["routes"][i]["composite"];
            ensure!(!remove || prior.is_object(), "no route FX");
            for (n, r) in s["routes"].as_array().unwrap().iter().enumerate() {
                if i == n
                    || (!remove
                        && prior["id"] == edit["id"]
                        && s["graph"]["routes"][n]["composite"]["id"] == prior["id"])
                {
                    edit["from"] = r["from"].clone();
                    edit["to"] = r["to"].clone();
                    edits["inputs"][text(r, "id")?] = edit.clone();
                }
            }
        }
        _ => bail!("expected input or output"),
    }
    Ok(())
}

pub(super) fn restore_fx(model: &Model, s: &mut Value, expanded: &mut usize) -> Result<()> {
    let fx = current_fx(model, s)?;
    apply_fx(model, s, expanded, fx)?;
    let rows = s["routes"].as_array().context("expected routes")?;
    let mut graph = s["graph"].clone();
    let mut changed = false;
    for (i, row) in rows.iter().enumerate() {
        if let Some(origin) = row["shared_from"].as_str() {
            let j = rows
                .iter()
                .position(|r| {
                    r["id"] == origin && r["from"] == row["from"] && r.get("shared_from").is_none()
                })
                .context("missing shared FX source")?;
            let bound = graph["routes"][j]
                .get("composite")
                .context("missing shared processor")?
                .clone();
            graph["routes"][i]["composite"] = bound;
            changed = true;
        }
    }
    if changed {
        let cfg = serde_json::from_value(graph)?;
        let plan =
            audiorouter_core::validate_config(cfg).map_err(|e| anyhow!("{}", e.join("; ")))?;
        s["graph"] = json!(plan.config);
    }
    Ok(())
}
pub(super) fn apply_fx(
    model: &Model,
    s: &mut Value,
    expanded: &mut usize,
    fx: Value,
) -> Result<()> {
    if fx.is_null() {
        return Ok(());
    }
    ensure!(
        fx.as_object().is_some_and(
            |o| !o.is_empty() && o.keys().all(|k| matches!(k.as_str(), "inputs" | "outputs"))
        ),
        "invalid scene FX"
    );
    let mut graph = s["graph"].clone();
    for (group, entries) in fx.as_object().unwrap() {
        for (id, entry) in entries.as_object().context("invalid FX entries")? {
            let (obj, key) = if group == "inputs" {
                let Some(i) = s["routes"].as_array().unwrap().iter().position(|r| {
                    r["id"] == *id && r["from"] == entry["from"] && r["to"] == entry["to"]
                }) else {
                    wait(s, "scene_topology_unavailable");
                    return Ok(());
                };
                (&mut graph["routes"][i], "composite")
            } else {
                if !s["routes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["to"] == *id)
                {
                    wait(s, "scene_topology_unavailable");
                    return Ok(());
                }
                if entry["remove"] == true && graph.get("output_fx").is_none() {
                    continue;
                }
                (&mut graph["output_fx"], id.as_str())
            };
            if entry["remove"] == true {
                if let Some(obj) = obj.as_object_mut() {
                    obj.remove(key);
                }
            } else {
                let mut instance = entry.clone();
                runtime::expand(model, &mut instance, expanded)?;
                obj[key] = instance;
            }
        }
    }
    let cfg: Config = serde_json::from_value(graph)?;
    let plan = audiorouter_core::validate_config(cfg).map_err(|e| anyhow!("{}", e.join("; ")))?;
    s["graph"] = json!(plan.config);
    s["fx"] = fx;
    Ok(())
}

fn signature(s: &Value) -> String {
    fingerprint(s, false)
}
fn fingerprint(s: &Value, legacy: bool) -> String {
    let routes: Vec<_> = s["routes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            json!([
                r["id"],
                r["from"],
                r["to"],
                r["from_channels"],
                r["to_channels"],
                if legacy {
                    let mut b = r["bindings"].clone();
                    if let Some(map) = b.get("nodes").and_then(Value::as_object) {
                        if let Some(k) = map.values().next().cloned() {
                            b["gain_db"] = k;
                        }
                        b.as_object_mut().unwrap().remove("nodes");
                    }
                    b
                } else {
                    r["bindings"].clone()
                }
            ])
        })
        .collect();
    let processors: Vec<_> = s["processors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| json!([p["id"], p["uid"], p["device"], p["monitor"], p["bindings"]]))
        .collect();
    let mut structure = json!([
        s["preset"],
        // Role changes only matter through the evaluated endpoints and bindings.
        s["graph"]["devices"],
        routes,
        processors
    ]);
    if s["routes"]
        .as_array()
        .is_some_and(|rs| rs.iter().any(|r| r.get("composite").is_some()))
    {
        structure.as_array_mut().unwrap().push(json!(
            s["routes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| json!([r["composite"]["id"], r["composite"]["ref"]]))
                .collect::<Vec<_>>()
        ));
    }
    if let Some(outputs) = s.get("output_fx") {
        let mut identity = outputs.clone();
        for fx in identity.as_object_mut().unwrap().values_mut() {
            fx.as_object_mut().unwrap().remove("values");
        }
        structure.as_array_mut().unwrap().push(identity);
    }
    // Luau table iteration order can change with each VM.
    structure.sort_all_objects();
    files::hash(&structure.to_string())
}

fn current(model: &Model, s: &Value) -> Result<Option<Value>> {
    let Some(id) = s["scene"].as_str() else {
        return Ok(None);
    };
    let scene: Value = toml::from_str(model.files.get(&scene_path(id)?).context("missing scene")?)?;
    Ok(scene.get("overlay").cloned())
}

// A v3 scene describes every FX slot explicitly. Missing or truncated data must
// fail closed, even when the corresponding base cable happened to be dry.
use audiorouter_core::composite::Instance;

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "mode",
    content = "instance",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum Slot {
    Inherit(String),
    Dry,
    Embedded(Box<Instance>),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PatchInput {
    from: String,
    to: String,
    fx: Slot,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NodePatch {
    inputs: Vec<PatchInput>,
    output_fx: BTreeMap<String, Slot>,
}

impl Slot {
    fn capture(fx: Option<&Instance>, original: &Value, prior: Option<&Self>) -> Self {
        let Some(fx) = fx else { return Self::Dry };
        if prior.is_none_or(|s| matches!(s, Self::Inherit(_))) && json!(fx) == *original {
            Self::Inherit(fx.id.clone())
        } else {
            Self::Embedded(Box::new(fx.clone()))
        }
    }
    fn resolve(self, base: Option<Box<Instance>>) -> Result<Option<Box<Instance>>> {
        Ok(match self {
            Self::Inherit(id) => {
                ensure!(
                    base.as_ref().is_some_and(|fx| fx.id == id),
                    "missing inherited node patch FX"
                );
                base
            }
            Self::Dry => None,
            Self::Embedded(fx) => Some(fx),
        })
    }
}

impl NodePatch {
    fn capture(cfg: &Config, s: &Value, old: Option<&Self>) -> Self {
        let mut inputs = vec![];
        let mut output_fx = BTreeMap::new();
        for (i, r) in cfg.routes.iter().enumerate() {
            let base = &s["graph"]["routes"][i];
            let prior = old.and_then(|p| p.inputs.get(i)).map(|p| &p.fx);
            let fx = if base["from"] == r.from && base["to"] == r.to {
                Slot::capture(r.composite.as_deref(), &base["composite"], prior)
            } else {
                r.composite.clone().map_or(Slot::Dry, Slot::Embedded)
            };
            inputs.push(PatchInput {
                from: r.from.clone(),
                to: r.to.clone(),
                fx,
            });
            output_fx.entry(r.to.clone()).or_insert_with(|| {
                Slot::capture(
                    cfg.output_fx.get(&r.to).map(Box::as_ref),
                    &s["graph"]["output_fx"][&r.to],
                    old.and_then(|p| p.output_fx.get(&r.to)),
                )
            });
        }
        Self { inputs, output_fx }
    }
}

pub(super) fn restore_nodes(model: &Model, s: &mut Value, expanded: &mut usize) -> Result<()> {
    let Some(edit) = current(model, s)? else {
        return Ok(());
    };
    let Some(data) = edit.get("node_patch") else {
        return Ok(());
    };
    *expanded += serde_json::to_vec(data)?.len();
    ensure!(*expanded <= 1024 * 1024, "node patch expansion too large");
    let patch: NodePatch = serde_json::from_value(data.clone())?;
    if s["patch_suspended"] == true {
        return Ok(());
    }
    if s["reason"] == "scene_topology_unavailable" || s["reason"] == "scene_output_unconfirmed" {
        ensure!(
            s["graph"]["routes"] == json!([]),
            "unexpected active scene routes"
        );
        return Ok(());
    }
    let mut cfg: Config = serde_json::from_value(s["graph"].clone())?;
    ensure!(
        patch.inputs.len() == cfg.routes.len(),
        "node patch input count mismatch"
    );
    for (slot, r) in patch.inputs.into_iter().zip(&mut cfg.routes) {
        ensure!(
            slot.from == r.from && slot.to == r.to,
            "node patch endpoints changed"
        );
        r.composite = slot.fx.resolve(r.composite.take())?;
    }
    let outputs: BTreeSet<_> = cfg.routes.iter().map(|r| &r.to).collect();
    ensure!(
        outputs.iter().copied().eq(patch.output_fx.keys()),
        "node patch output count mismatch"
    );
    for (alias, slot) in patch.output_fx {
        if let Some(fx) = slot.resolve(cfg.output_fx.remove(&alias))? {
            cfg.output_fx.insert(alias, fx);
        }
    }
    let plan = audiorouter_core::validate_config(cfg).map_err(|e| anyhow!("{}", e.join("; ")))?;
    s["graph"] = json!(plan.config);
    s["node_patch"] = json!(true);
    Ok(())
}

pub(super) fn save(
    model: &Model,
    s: &Value,
    edit: Option<&Value>,
    scene: &mut Value,
) -> Result<()> {
    let mut previous = current(model, s)?;
    // Upgrade only after a full, verified restore. A suspended patch must
    // keep the absent input's original wiring until it can be evaluated.
    if let Some(saved) = previous.as_mut()
        && let Some(base) = s["migrated_base"].as_str()
        && let Some(routes) = saved["routes"].as_array_mut()
    {
        ensure!(
            routes.len() == s["routes"].as_array().context("missing routes")?.len(),
            "stale scene"
        );
        for (i, row) in routes.iter_mut().enumerate() {
            if row
                .as_object_mut()
                .context("invalid route")?
                .remove("gain_db")
                .is_some()
                && let Some(nodes) = s["routes"][i].get("nodes")
            {
                let nodes: Vec<audiorouter_core::composite::Node> =
                    serde_json::from_value(nodes.clone())?;
                row["nodes"] = json!(toml::Value::try_from(nodes)?);
            }
        }
        saved["base"] = json!(base);
    }
    let prior = previous.as_ref().and_then(|v| v.get("node_patch"));
    if prior.is_some() {
        scene["version"] = json!(3);
    }
    if let Some(graph) = edit {
        let nodes = graph["node_patch"] == true || prior.is_some();

        if !nodes
            && previous.as_ref().is_none_or(|v| v.get("routes").is_none())
            && (previous.is_some() || s["graph"]["engine"] != graph["engine"])
        {
            let mut expected: Config = serde_json::from_value(s["graph"].clone())?;
            let cfg: Config = serde_json::from_value(graph.clone())?;
            expected.engine = cfg.engine.clone();
            if json!(expected) == json!(cfg) {
                scene["overlay"] = json!({"engine":cfg.engine});
                return Ok(());
            }
        }
        ensure!(
            nodes
                || s["fx"].is_object()
                || s["output_fx"].is_object()
                || s["processors"].as_array().is_some_and(|p| !p.is_empty())
                || s["routes"]
                    .as_array()
                    .is_some_and(|rs| rs.iter().any(|r| r["composite"].is_object())),
            "processor required for scene wiring"
        );
        let base = previous
            .as_ref()
            .and_then(|v| v.get("base"))
            .cloned()
            .unwrap_or_else(|| json!(signature(s)));
        let cfg: Config = serde_json::from_value(graph.clone())?;
        let limiters: BTreeMap<_, _> = cfg
            .devices
            .iter()
            .filter(|dev| !cfg.virtual_devices.iter().any(|v| v.name == dev.device))
            .filter(|dev| {
                cfg.routes
                    .iter()
                    .any(|r| r.to == dev.name || r.from == dev.name)
            })
            .map(|dev| (&dev.name, dev.limiter))
            .collect();
        // Keep definitions and controls in the pinned preset. Scene wiring
        // only records which instance was on each cable.
        let mut routes = json!(cfg.routes);
        for (i, route) in routes.as_array_mut().unwrap().iter_mut().enumerate() {
            route.as_object_mut().unwrap().remove("composite");
            if !cfg.routes[i].nodes.is_empty() {
                route["nodes"] = json!(toml::Value::try_from(&cfg.routes[i].nodes)?);
            }
            let row = &graph["routes"][i];
            if let Some(shared) = row["shared_from"].as_str() {
                route["shared_from"] = json!(shared);
                route["composite_id"] = row["composite"]["id"].clone();
                continue;
            }
            let orig = if row["id"].is_string() {
                s["routes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|r| r["id"] == row["id"])
            } else {
                s["routes"].get(i)
            };
            if let Some(id) = orig.and_then(|r| r["composite"]["id"].as_str()) {
                route["composite_id"] = json!(id);
            }
        }
        scene["overlay"] =
            json!({"base":base,"engine":cfg.engine,"routes":routes,"limiters":limiters});
        if nodes {
            let prior = prior.cloned().map(serde_json::from_value).transpose()?;
            scene["version"] = json!(3);
            scene["overlay"]["node_patch"] = json!(toml::Value::try_from(NodePatch::capture(
                &cfg,
                s,
                prior.as_ref()
            ))?);
        }
    } else if let Some(mut saved) = previous {
        if let Some(limiters) = saved["limiters"].as_object_mut() {
            let cfg: Config = serde_json::from_value(s["graph"].clone())?;
            for dev in cfg.devices {
                if cfg.virtual_devices.iter().any(|v| v.name == dev.device) {
                    limiters.remove(&dev.name);
                }
            }
        }
        scene["overlay"] = saved;
    }
    Ok(())
}

fn wait(s: &mut Value, reason: &str) {
    s["reason"] = json!(reason);
    s["routes"] = json!([]);
    s["graph"]["routes"] = json!([]);
    s["graph"].as_object_mut().unwrap().remove("output_fx");
    // Keep only the current preset's management intent. Without a send,
    // no lease is acquired and no stale overlay route can run.
}

fn same_devices(old: &Value, current: &Value) -> bool {
    let nodes = |r: &Value| {
        serde_json::from_value::<Vec<audiorouter_core::composite::Node>>(
            r.get("nodes").cloned().unwrap_or_else(|| json!([])),
        )
    };
    let (Ok(a), Ok(b)) = (nodes(old), nodes(current)) else {
        return false;
    };
    if let Some(level) = old.get("gain_db") {
        return a.is_empty()
            && level.as_f64() == Some(0.)
            && (b.is_empty()
                || matches!(b.as_slice(), [node] if node.builtin.as_deref()==Some("gain") && node.gain_db==Some(0.)));
    }
    a == b
}

fn can_suspend_patch(s: &Value, edit: &Value) -> bool {
    let patch = &edit["node_patch"];
    if !patch.is_object()
        || s["processors"] != json!([])
        || !s["form"].as_array().is_some_and(|fields| {
            fields.iter().any(|f| {
                f["type"] == "device"
                    && f["direction"] == "input"
                    && f["disconnected"] == "@none"
                    && f["value"] == "@none"
            })
        })
    {
        return false;
    }
    let Some(saved) = edit["routes"].as_array() else {
        return false;
    };
    s["graph"]["routes"].as_array().is_some_and(|routes| {
        routes.iter().all(|r| {
            let mut matches = saved
                .iter()
                .enumerate()
                .filter(|(_, old)| old["from"] == r["from"] && old["to"] == r["to"]);
            let Some((i, old)) = matches.next() else {
                return false;
            };
            let slot = &patch["inputs"][i];
            matches.next().is_none()
                && same_devices(old, r)
                && slot["from"] == r["from"]
                && slot["to"] == r["to"]
                && slot["fx"]["mode"] == "dry"
                && patch["output_fx"][r["to"].as_str().unwrap_or("")]["mode"] == "dry"
                && ["from_channels", "to_channels", "mute"]
                    .iter()
                    .all(|k| old[*k] == r[*k])
                && !["from", "to"]
                    .iter()
                    .any(|k| edit["limiters"][r[*k].as_str().unwrap_or("")] == true)
        })
    })
}

pub(super) fn restore(model: &Model, inventory: &Value, s: &mut Value) -> Result<()> {
    let Some(edit) = current(model, s)? else {
        return Ok(());
    };
    if edit
        .as_object()
        .is_some_and(|o| o.len() == 1 && o.contains_key("engine"))
    {
        let mut cfg: Config = serde_json::from_value(s["graph"].clone())?;
        cfg.engine = serde_json::from_value(edit["engine"].clone())?;
        let plan =
            audiorouter_core::validate_config(cfg).map_err(|e| anyhow!("{}", e.join("; ")))?;
        s["graph"]["engine"] = json!(plan.config.engine);
        return Ok(());
    }
    ensure!(
        edit.as_object().is_some_and(|v| v.keys().all(|k| matches!(
            k.as_str(),
            "base" | "routes" | "engine" | "limiters" | "node_patch"
        ))) && edit["engine"].is_object()
            && edit["routes"].is_array(),
        "invalid scene overlay"
    );
    // This comparison is a stale-edit check, never a source of authority.
    let key = text(&edit, "base")?;
    let legacy = edit["routes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r.get("gain_db").is_some());
    if key != signature(s) && !(legacy && key == fingerprint(s, true)) {
        // A disconnected input may leave independent dry paths. Never start
        // a new route or bypass a saved effect, mute or channel assignment.
        if can_suspend_patch(s, &edit) {
            s["patch_suspended"] = json!(true);
            return Ok(());
        }
        wait(s, "scene_topology_unavailable");
        return Ok(());
    }
    if legacy {
        s["migrated_base"] = json!(signature(s));
    }
    let base = s["routes"].as_array().unwrap();
    let processors = s["processors"].as_array().unwrap();
    ensure!(
        edit["node_patch"].is_object()
            || current_fx(model, s)?.is_object()
            || s["output_fx"].is_object()
            || !processors.is_empty()
            || base.iter().any(|r| r["composite"].is_object()),
        "missing scene processor"
    );
    let mut graph = s["graph"].clone();
    graph["engine"] = edit["engine"].clone();
    graph["routes"] = edit["routes"].clone();
    let cfg: Config = serde_json::from_value(graph)?;
    let mut routes = json!(cfg.routes);
    let mut matched = BTreeSet::new();
    let mut unsafe_output = false;
    for (i, r) in routes.as_array_mut().unwrap().iter_mut().enumerate() {
        let stored = &edit["routes"][i];
        ensure!(
            stored.get("composite").is_none(),
            "scene cannot define composite"
        );
        if let Some((n, orig)) = base.iter().enumerate().find(|(n, o)| {
            !matched.contains(n)
                && o["from"] == r["from"]
                && o["to"] == r["to"]
                && o["composite"]["id"] == stored["composite_id"]
        }) {
            if let Some(fx) = s["graph"]["routes"][n].get("composite") {
                r["composite"] = fx.clone();
            }
            matched.insert(n);
            r["id"] = orig["id"].clone();
            r["bindings"] = orig["bindings"].clone();
            if stored.get("gain_db").is_some() && orig["bindings"]["nodes"].is_object() {
                r["nodes"] = orig["nodes"].clone();
            }
            if let Some(nodes) = r.get_mut("nodes").and_then(Value::as_array_mut) {
                for node in nodes {
                    if let Some(k) = orig["bindings"]["nodes"]
                        .get(node["id"].as_str().unwrap_or(""))
                        .and_then(Value::as_str)
                    {
                        node["gain_db"] = s["params"][k].clone();
                    }
                }
            }
            for field in ["mute"] {
                if orig["bindings"][field].is_string() {
                    r[field] = s["graph"]["routes"][n][field].clone();
                }
            }
        } else {
            ensure!(
                (stored.get("composite_id").is_none() || stored["shared_from"].is_string())
                    && !base.iter().enumerate().any(|(n, o)| !matched.contains(&n)
                        && o["from"] == r["from"]
                        && o["to"] == r["to"]
                        && o["composite"].is_object()),
                "scene cannot replace composite"
            );
            for side in ["from", "to"] {
                if base.iter().any(|o| o[side] == r[side]) {
                    continue;
                }
                let name = text(r, side)?;
                let id = name
                    .strip_prefix("id:")
                    .filter(|v| !v.is_empty())
                    .context("additional scene endpoints need exact device IDs")?;
                ensure!(
                    !cfg.devices
                        .iter()
                        .any(|d| d.name == name && d.device != name),
                    "scene endpoint alias conflict"
                );
                if side == "to"
                    && let Some(device) = inventory["all"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|d| d["id"] == id)
                {
                    let uid = device["uid"].as_str().unwrap_or("");
                    let loopback = audiorouter_core::devices::mix_token(uid).is_some();
                    unsafe_output |= device["safeMonitor"] != true
                        && !loopback
                        && !processors.iter().any(|p| p["uid"] == uid);
                }
            }
            let mut id = format!("edit:{i}");
            while base.iter().any(|o| o["id"] == id) {
                id.push('_');
            }
            r["id"] = json!(id);
            r["manual"] = json!(true);
            if let Some(shared) = stored["shared_from"].as_str() {
                ensure!(
                    base.iter()
                        .any(|row| row["id"] == shared && row["from"] == r["from"]),
                    "unknown shared FX source"
                );
                r["shared_from"] = json!(shared);
            }
        }
    }
    for p in processors {
        if !base.iter().any(|r| r["to"] == p["device"]) {
            continue;
        }
        ensure!(
            matched.iter().any(|n| base[*n]["to"] == p["device"]),
            "scene must retain the managed send"
        );
    }
    let mut cfg = cfg;
    cfg.routes = serde_json::from_value(routes.clone())?;
    let mut validated =
        audiorouter_core::validate_config(cfg).map_err(|e| anyhow!("{}", e.join("; ")))?;
    if let Some(values) = edit.get("limiters") {
        let limiters: BTreeMap<String, bool> = serde_json::from_value(values.clone())?;
        for (name, enabled) in limiters {
            let device = validated
                .config
                .devices
                .iter_mut()
                .find(|d| d.name == name)
                .context("unknown scene limiter device")?;
            device.limiter = enabled;
        }
    }
    clear_virtual_limiters(&mut validated.config);
    if unsafe_output {
        wait(s, "scene_output_unconfirmed");
    } else {
        s["graph"] = json!(validated.config);
        s["routes"] = routes;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_fx_cannot_silently_become_dry() {
        let fx = Instance {
            id: "voice".into(),
            definition: crate::library::parse(crate::library::EXAMPLE).unwrap(),
            values: Default::default(),
        };
        let slot = || Slot::capture(Some(&fx), &json!(fx), None);
        assert!(slot().resolve(None).is_err());
        let mut changed = fx.clone();
        changed.values.insert("pitch".into(), -1.);
        assert_eq!(
            slot()
                .resolve(Some(Box::new(changed.clone())))
                .unwrap()
                .as_deref(),
            Some(&changed)
        );
    }

    #[test]
    fn native_gain_scene_without_processors_or_fx() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        let mut p = Policy::new(root.clone(), dir.path().join("state"));
        p.inventory(&json!({"all":[]})).unwrap();
        p.call("config.init", &json!({})).unwrap();
        fs::write(
            root.join("presets/plain.toml"),
            "[[routes]]\nfrom='a'\nto='b'\nfrom_channels=[1]\nto_channels=[1]",
        )
        .unwrap();
        p.call("config.reload", &json!({})).unwrap();
        p.call("preset.apply", &json!({"id":"plain"})).unwrap();
        let mut graph = p.snapshot()["graph"].clone();
        graph["routes"][0]["gain_db"] = json!(-6.0);
        graph["node_patch"] = json!(true);
        p.call("scene.save", &json!({"id":"native","overlay":graph}))
            .unwrap();
        p.call("scene.apply", &json!({"id":"native"})).unwrap();
        assert_eq!(p.snapshot()["node_patch"], true);
        assert_eq!(
            p.snapshot()["graph"]["routes"][0]["nodes"][0]["gain_db"],
            -6.0
        );
        assert_eq!(p.snapshot()["processors"], json!([]));
    }

    #[test]
    fn node_patch_roundtrip_rejects_missing_invalid_and_untrusted_slots() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        let open = || Policy::new(root.clone(), dir.path().join("state"));
        let mut p = open();
        let inventory = |safe| {
            json!({"all":[
                {"id":"mic","uid":"mic","maxInputChannels":1},
                {"id":"phones","uid":"phones","maxOutputChannels":2,"safeMonitor":safe},
                {"id":"koe","uid":"Koe_UID","maxInputChannels":2,"maxOutputChannels":2}
            ]})
        };
        p.inventory(&inventory(true)).unwrap();
        p.call("config.init", &json!({})).unwrap();
        p.call("config.reload", &json!({})).unwrap();
        p.call("role.bind", &json!({"id":"headset_mic","value":"mic"}))
            .unwrap();
        p.call("preset.apply", &json!({"id":"voice"})).unwrap();
        let mut graph = p.snapshot()["graph"].clone();

        let instance = |id: &str| {
            json!(Instance {
                id: id.into(),
                definition: crate::library::parse(crate::library::EXAMPLE).unwrap(),
                values: Default::default()
            })
        };
        graph["node_patch"] = json!(true);
        graph["routes"].as_array_mut().unwrap().push(json!({"from":"id:mic","to":"id:phones","from_channels":[1],"to_channels":[1],"gain_db":-12.0,"mute":false,"composite":instance("input")}));
        graph["output_fx"] = json!({"id:phones":instance("output")});
        p.call("scene.save", &json!({"id":"patch","overlay":graph}))
            .unwrap();
        p.call("scene.apply", &json!({"id":"patch"})).unwrap();
        p.call("scene.save", &json!({"id":"copy"})).unwrap();
        p.call("scene.apply", &json!({"id":"copy"})).unwrap();
        p.call("startup.set", &json!({"mode":"scene","id":"copy"}))
            .unwrap();
        drop(p);
        let mut p = open();
        p.inventory(&inventory(false)).unwrap();
        assert_eq!(p.snapshot()["graph"]["routes"], json!([]));
        p.inventory(&inventory(true)).unwrap();
        assert_eq!(p.snapshot()["node_patch"], true);
        assert_eq!(p.snapshot()["graph"]["output_fx"], graph["output_fx"]);
        assert_eq!(
            p.snapshot()["graph"]["routes"][1]["composite"],
            instance("input")
        );
        p.call("param.set", &json!({"set":{"send_mute":true}}))
            .unwrap();
        assert_eq!(p.snapshot()["graph"]["routes"][0]["mute"], true);
        let path = root.join("scenes/copy.toml");
        let scene: Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(scene["version"], 3);
        for (key, bad) in [
            ("/version", json!(2)),
            ("/overlay/node_patch/inputs", json!([])),
            ("/overlay/node_patch/inputs/1/from", json!("id:other")),
            ("/overlay/node_patch/output_fx", json!({})),
            (
                "/overlay/node_patch/output_fx/id:phones/instance/definition/rate",
                json!(123),
            ),
            (
                "/overlay/node_patch/inputs/1/fx/instance/definition/nodes/1/plugin",
                json!("other"),
            ),
        ] {
            let mut changed = scene.clone();
            *changed.pointer_mut(key).unwrap() = bad;
            fs::write(&path, toml::to_string(&changed).unwrap()).unwrap();
            assert!(p.call("config.reload", &json!({})).is_err(), "{key}");
            assert_eq!(p.snapshot()["graph"]["output_fx"], graph["output_fx"]);
        }
    }

    #[test]
    fn managed_wiring_survives_restart_and_rechecks_inventory_and_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        let open = || Policy::new(root.clone(), dir.path().join("state"));
        let mut p = open();
        let inventory = |safe| {
            json!({"all":[
                {"id":"mic","uid":"mic","maxInputChannels":1},
                {"id":"phones","uid":"phones","maxOutputChannels":2,"safeMonitor":safe},
                {"id":"koe","uid":"Koe_UID","maxInputChannels":2,"maxOutputChannels":2}
            ]})
        };
        p.inventory(&inventory(true)).unwrap();
        p.call("config.init", &json!({})).unwrap();
        p.call("config.reload", &json!({})).unwrap();
        p.call("role.bind", &json!({"id":"headset_mic","value":"mic"}))
            .unwrap();
        p.call("preset.apply", &json!({"id":"voice"})).unwrap();
        let mut graph = p.snapshot()["graph"].clone();
        graph["devices"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|d| d["name"] == "koe")
            .unwrap()["limiter"] = json!(true);
        graph["routes"].as_array_mut().unwrap().push(json!({"from":"id:mic","to":"id:phones","from_channels":[1],"to_channels":[1],"gain_db":-12.0,"mute":false}));
        p.call("scene.save", &json!({"id":"first","overlay":graph}))
            .unwrap();
        p.call("scene.apply", &json!({"id":"first"})).unwrap();
        p.call("scene.save", &json!({"id":"copy"})).unwrap();
        p.call("scene.apply", &json!({"id":"copy"})).unwrap();
        p.call("param.set", &json!({"set":{"send_mute":true}}))
            .unwrap();
        p.call("scene.save", &json!({"id":"copy","overwrite":true}))
            .unwrap();
        p.call("processor.set", &json!({"id":"voice_fx","set":{"pitch":3}}))
            .unwrap();
        p.call("scene.save", &json!({"id":"copy","overwrite":true}))
            .unwrap();
        p.call("startup.set", &json!({"mode":"scene","id":"copy"}))
            .unwrap();
        drop(p);
        let mut p = open();
        p.inventory(&json!({"all":[]})).unwrap();
        assert_eq!(p.snapshot()["reason"], "scene_topology_unavailable");
        assert_eq!(p.snapshot()["processors"][0]["uid"], "Koe_UID");
        assert_eq!(p.snapshot()["routes"], json!([]));
        p.inventory(&inventory(false)).unwrap();
        assert_eq!(p.snapshot()["reason"], "scene_output_unconfirmed");
        assert_eq!(p.snapshot()["processors"][0]["uid"], "Koe_UID");
        assert_eq!(p.snapshot()["graph"]["routes"], json!([]));
        p.inventory(&inventory(true)).unwrap();
        assert_eq!(p.snapshot()["processors"][0]["pitch"].as_f64(), Some(3.));
        assert_eq!(p.snapshot()["routes"][0]["mute"], true);
        assert_eq!(p.snapshot()["routes"][1]["to"], "id:phones");
        assert!(
            p.snapshot()["graph"]["devices"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["name"] == "koe" && d["limiter"] == true)
        );
        p.call("param.set", &json!({"set":{"send_mute":false}}))
            .unwrap();
        assert_eq!(p.snapshot()["routes"][0]["mute"], false);

        let path = root.join("scenes/copy.toml");
        let mut scene: Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let write = |v: &Value| fs::write(&path, toml::to_string(v).unwrap()).unwrap();
        scene["overlay"]["routes"][1]["nodes"][0]["gain_db"] = json!(-18.0);
        scene["overlay"]["routes"][0]["bindings"] = json!({"mute":"other"});
        write(&scene);
        p.call("config.reload", &json!({})).unwrap();
        assert_eq!(
            p.snapshot()["routes"][1]["nodes"][0]["gain_db"].as_f64(),
            Some(-18.)
        );
        assert_eq!(p.snapshot()["routes"][0]["bindings"]["mute"], "send_mute");
        scene["overlay"]["limiters"]["missing"] = json!(true);
        write(&scene);
        assert!(p.call("config.reload", &json!({})).is_err());
        scene["overlay"]["limiters"]
            .as_object_mut()
            .unwrap()
            .remove("missing");
        scene["overlay"]["routes"].as_array_mut().unwrap().remove(0);
        write(&scene);
        assert!(p.call("config.reload", &json!({})).is_err());
        assert_eq!(p.snapshot()["routes"][0]["id"], "send");
    }
}
