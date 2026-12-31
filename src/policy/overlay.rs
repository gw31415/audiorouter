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
    let mut graph = None;
    for (i, row) in rows.iter().enumerate() {
        if let Some(origin) = row["shared_from"].as_str() {
            let j = rows
                .iter()
                .position(|r| {
                    r["id"] == origin && r["from"] == row["from"] && r.get("shared_from").is_none()
                })
                .context("missing shared FX source")?;
            let graph = graph.get_or_insert_with(|| s["graph"].clone());
            let bound = graph["routes"][j]
                .get("composite")
                .context("missing shared processor")?
                .clone();
            graph["routes"][i]["composite"] = bound;
        }
    }
    if let Some(graph) = graph {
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
                    // Missing branches can return later. A reused ID or changed ID
                    // on the same cable is ambiguous and must never go dry.
                    if s["routes"].as_array().unwrap().iter().any(|r| {
                        r["id"] == *id || (r["from"] == entry["from"] && r["to"] == entry["to"])
                    }) {
                        wait(s, "scene_topology_unavailable");
                        return Ok(());
                    }
                    s["patch_suspended"] = json!(true);
                    continue;
                };
                (&mut graph["routes"][i], "composite")
            } else {
                if !s["routes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["to"] == *id)
                {
                    s["patch_suspended"] = json!(true);
                    continue;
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
                r["bindings"].clone()
            ])
        })
        .collect();
    let processors: Vec<_> = s["processors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| json!([p["id"], p["uid"], p["device"], p["monitor"], p["bindings"]]))
        .collect();
    let mut structure = json!([s["preset"], s["graph"]["devices"], routes, processors]);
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

// A missing processor can hide a change to its input until it returns.
// Probe saved endpoint IDs only on an isolated inventory. The original
// preset must reproduce the entire stored signature before comparing routes.
// An evaluation failure is not a signature mismatch. Neither snapshot escapes.
pub(super) fn check_reconnection(
    original: &Model,
    candidate: &Model,
    inventory: &Value,
    before: &Value,
    after: &Value,
) -> Result<()> {
    if before["patch_suspended"] != true
        || before["scene"] != after["scene"]
        || !before["scene"].is_string()
    {
        return Ok(());
    }
    let endpoints = |s: &Value| {
        s["form"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| f["type"] == "device")
            .map(|f| {
                (
                    f["id"].clone(),
                    f["direction"].clone(),
                    f.get("disconnected_id").unwrap_or(&f["value"]).clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    let prior = endpoints(before);
    if before["params"] == after["params"] && prior == endpoints(after) {
        return Ok(());
    }
    let Some(edit) = current(original, before)? else {
        return Ok(());
    };
    let Some(routes) = edit["routes"].as_array() else {
        return Ok(());
    };
    if before["routes"]
        .as_array()
        .is_none_or(|rows| rows.len() >= routes.len())
    {
        return Ok(());
    }
    // Use the channel counts evidenced by stored routes. For aliased
    // endpoints a field ID need not match the alias. Probe all selected
    // devices together once, then require the original signature below.
    let mut missing = BTreeMap::<&str, [u64; 2]>::new();
    let mut channels_by_direction = [1, 1];
    for route in routes {
        for (side, end, map) in [(0, "from", "from_channels"), (1, "to", "to_channels")] {
            let channels = route[map]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .max()
                .unwrap_or(1);
            channels_by_direction[side] = channels_by_direction[side].max(channels);
            if let Some(name) = route[end].as_str()
                && let Some(id) = name
                    .strip_prefix("id:")
                    .or_else(|| name.starts_with("coreaudio:").then_some(name))
            {
                let count = &mut missing.entry(id).or_default()[side];
                *count = (*count).max(channels);
            }
        }
    }
    for (_, direction, value) in &prior {
        if let Some(id) = value.as_str().filter(|id| !id.starts_with('@')) {
            let counts = missing.entry(id).or_default();
            for (side, opposite) in [(0, "output"), (1, "input")] {
                if direction != opposite && counts[side] == 0 {
                    counts[side] = channels_by_direction[side];
                }
            }
        }
    }
    let mut simulated = with_system_devices(inventory);
    let devices = simulated["all"]
        .as_array_mut()
        .context("missing inventory")?;
    let present: BTreeSet<_> = devices.iter().filter_map(|d| d["id"].as_str()).collect();
    missing.retain(|id, _| !present.contains(id) && !id.starts_with("system:"));
    if missing.is_empty() {
        return Ok(());
    }
    for (id, [inputs, outputs]) in missing {
        let uid = id.strip_prefix("coreaudio:").unwrap_or(id);
        devices
            .push(json!({"id":id,"uid":uid,"maxInputChannels":inputs,"maxOutputChannels":outputs}));
    }
    // A separate manual output may still be blocked by monitor safety.
    // Require the exact base, then compare only independently restorable
    // cables. Never grant a simulated device permission to monitor.
    let (restored, true) = runtime::evaluate_reconnection(original, &simulated)
        .context("conflict: 再接続時の保存済み配線を検証できません。")?
    else {
        return Ok(());
    };
    if restored["scene"] != before["scene"] {
        return Ok(());
    }
    let edited = runtime::evaluate(candidate, &simulated, &json!({}), false)
        .context("conflict: 再接続時の変更後の配線を検証できません。")?;
    if edited["scene"] == restored["scene"] {
        let remaining: BTreeSet<_> = edited["routes"]
            .as_array()
            .context("missing edited routes")?
            .iter()
            .filter_map(|r| r["id"].as_str())
            .collect();
        // Both evaluations restore from the same saved slots. A preset
        // row must match endpoints and channels in restore(), and manual
        // slots cannot survive any base change.
        ensure!(
            restored["routes"]
                .as_array()
                .context("missing restored routes")?
                .iter()
                .all(|r| r["id"].as_str().is_some_and(|id| remaining.contains(id))),
            "conflict: 再接続後に保存済みの配線が使えなくなるため変更できません。"
        );
    }
    Ok(())
}

fn current(model: &Model, s: &Value) -> Result<Option<Value>> {
    let Some(id) = s["scene"].as_str() else {
        return Ok(None);
    };
    let scene: Value = toml::from_str(model.files.get(&scene_path(id)?).context("missing scene")?)?;
    Ok(scene.get("overlay").cloned())
}

// A node patch describes every FX slot explicitly. Missing or truncated data must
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
    fn capture(cfg: &Config, s: &Value, old: Option<&Self>, origins: &[Option<usize>]) -> Self {
        let mut inputs = vec![];
        let mut output_fx = BTreeMap::new();
        for (i, r) in cfg.routes.iter().enumerate() {
            let fx = if let Some(index) = origins[i] {
                let base = &s["graph"]["routes"][index];
                let prior = old.and_then(|p| p.inputs.get(index)).map(|p| &p.fx);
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
    let mut patch: NodePatch = serde_json::from_value(data.clone())?;
    if let Some(slots) = s.as_object_mut().unwrap().remove("retained_slots") {
        let indices: BTreeSet<usize> = serde_json::from_value(slots)?;
        ensure!(
            Some(patch.inputs.len()) == edit["routes"].as_array().map(Vec::len),
            "node patch input count mismatch"
        );
        patch.inputs = patch
            .inputs
            .into_iter()
            .enumerate()
            .filter_map(|(i, row)| indices.contains(&i).then_some(row))
            .collect();
        patch
            .output_fx
            .retain(|alias, _| patch.inputs.iter().any(|r| r.to == *alias));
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

/// Reserve known IDs before matching anonymous Config rows. A new patchbay
/// ID denotes a new cable, even if it shares endpoints with an existing one.
pub fn match_routes(s: &Value, rows: &[Value], editing_nodes: bool) -> Result<Vec<Option<usize>>> {
    let base = s["routes"].as_array().context("missing base routes")?;
    let graph = &s["graph"]["routes"];
    let mut by_id = BTreeMap::new();
    for (index, route) in base.iter().enumerate() {
        ensure!(
            by_id.insert(text(route, "id")?, index).is_none(),
            "duplicate base route ID"
        );
    }
    let compatible = |i: usize, row: &Value| {
        base[i]["from"] == row["from"]
            && base[i]["to"] == row["to"]
            && (editing_nodes || graph[i]["composite"] == row["composite"])
    };
    let mut matches = vec![None; rows.len()];
    let mut matched = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for (slot, row) in rows.iter().enumerate() {
        let Some(id) = row.get("id") else { continue };
        let id = id.as_str().context("invalid route ID")?;
        ensure!(
            !id.trim().is_empty() && seen.insert(id),
            "conflict: invalid or duplicate route ID"
        );
        if let Some(&i) = by_id.get(id) {
            ensure!(compatible(i, row), "conflict: stale route ID");
            matched.insert(i);
            matches[slot] = Some(i);
        }
    }
    for (slot, row) in rows.iter().enumerate() {
        if row.get("id").is_some() {
            continue;
        }
        let candidates = (0..base.len()).filter(|&i| !matched.contains(&i) && compatible(i, row));
        let mut best = None;
        let mut tied = false;
        for i in candidates {
            let same_channels = ["from_channels", "to_channels"]
                .iter()
                .all(|&k| graph[i][k] == row[k]);
            let same_controls = ["nodes", "mute"].iter().all(|&k| graph[i][k] == row[k]);
            let rank = (same_channels, same_channels && same_controls);
            if best.is_none_or(|(_, prev)| rank > prev) {
                best = Some((i, rank));
                tied = false;
            } else if best.is_some_and(|(_, prev)| rank == prev) {
                tied = true;
            }
        }
        ensure!(!tied, "conflict: ambiguous route, supply route ID");
        if let Some((i, _)) = best {
            matched.insert(i);
            matches[slot] = Some(i);
        }
    }
    Ok(matches)
}

// A Gain edit alone does not own the preset wiring. Keep only changed
// chains so conditional microphone branches still follow the preset.
fn gain_edits(s: &Value, graph: &Value, prior: Option<&Value>) -> Result<Option<Value>> {
    if prior.is_some_and(|edit| edit.get("gains").is_none()) {
        return Ok(None);
    }
    let mut base: Config = serde_json::from_value(s["graph"].clone())?;
    let cfg: Config = serde_json::from_value(graph.clone())?;
    if base.routes.len() != cfg.routes.len() {
        return Ok(None);
    }
    let mut gains = prior.map_or_else(|| json!({}), |v| v["gains"].clone());
    let origins = match_routes(
        s,
        graph["routes"].as_array().context("expected routes")?,
        true,
    )?;
    for (i, (old, new)) in base.routes.iter_mut().zip(&cfg.routes).enumerate() {
        if origins[i] != Some(i) {
            return Ok(None);
        }
        if old.nodes != new.nodes {
            let row = &s["routes"][i];
            let id = text(row, "id")?;
            let original = gains[id]
                .get("original")
                .cloned()
                .unwrap_or(json!(toml::Value::try_from(&old.nodes)?));
            let bindings = row["bindings"]["nodes"]
                .as_object()
                .cloned()
                .unwrap_or_default();
            gains[id] = json!({"from":old.from,"to":old.to,"original":original,"bindings":bindings,"nodes":toml::Value::try_from(&new.nodes)?});
            old.nodes.clone_from(&new.nodes);
        }
    }
    Ok((json!(base) == json!(cfg)).then(|| json!({"gains":gains})))
}

fn restore_gains(s: &mut Value, gains: &Value) -> Result<()> {
    let mut cfg: Config = serde_json::from_value(s["graph"].clone())?;
    for (id, edit) in gains.as_object().context("invalid Gain edits")? {
        let rows = s["routes"].as_array().unwrap();
        let Some(i) = rows.iter().position(|r| r["id"] == *id) else {
            ensure!(
                !rows
                    .iter()
                    .any(|r| r["from"] == edit["from"] && r["to"] == edit["to"]),
                "conflict: Gain route ID changed"
            );
            s["patch_suspended"] = json!(true);
            continue;
        };
        let row = &rows[i];
        ensure!(
            row["from"] == edit["from"] && row["to"] == edit["to"],
            "conflict: Gain route endpoints changed"
        );
        ensure!(
            edit["bindings"]
                == json!(
                    row["bindings"]["nodes"]
                        .as_object()
                        .cloned()
                        .unwrap_or_default()
                ),
            "conflict: preset Gain binding changed"
        );
        let mut original: Vec<audiorouter_core::composite::Node> =
            serde_json::from_value(edit["original"].clone())?;
        let mut nodes: Vec<audiorouter_core::composite::Node> =
            serde_json::from_value(edit["nodes"].clone())?;
        for node in original.iter_mut().chain(&mut nodes) {
            if let Some(key) = row["bindings"]["nodes"][&node.id].as_str() {
                node.gain_db = Some(serde_json::from_value(s["params"][key].clone())?);
            }
        }
        ensure!(
            cfg.routes[i].nodes == original,
            "conflict: preset Gain chain changed"
        );
        s["routes"][i]["nodes"] = json!(nodes);
        cfg.routes[i].nodes = nodes;
    }
    let validated =
        audiorouter_core::validate_config(cfg).map_err(|e| anyhow!("{}", e.join("; ")))?;
    s["graph"] = json!(validated.config);
    s["node_patch"] = json!(true);
    Ok(())
}

pub(super) fn save(
    model: &Model,
    s: &Value,
    edit: Option<&Value>,
    scene: &mut Value,
) -> Result<()> {
    let previous = current(model, s)?;
    let prior = previous.as_ref().and_then(|v| v.get("node_patch"));
    if let Some(graph) = edit {
        check_route_fields(graph)?;
        let nodes = graph["node_patch"] == true
            || prior.is_some()
            || previous.as_ref().is_some_and(|e| e.get("gains").is_some());
        if nodes
            && model
                .files
                .contains_key(&format!("presets/{}.luau", text(s, "preset")?))
            && let Some(edit) = gain_edits(s, graph, previous.as_ref())?
        {
            scene["overlay"] = edit;
            return Ok(());
        }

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
        let origins = match_routes(
            s,
            graph["routes"].as_array().context("expected routes")?,
            nodes,
        )?;
        for (i, route) in routes.as_array_mut().unwrap().iter_mut().enumerate() {
            route.as_object_mut().unwrap().remove("composite");
            if !cfg.routes[i].nodes.is_empty() {
                route["nodes"] = json!(toml::Value::try_from(&cfg.routes[i].nodes)?);
            }
            let row = &graph["routes"][i];
            if let Some(shared) = row["shared_from"].as_str() {
                route["manual"] = json!(true);
                route["shared_from"] = json!(shared);
                route["composite_id"] = row["composite"]["id"].clone();
                continue;
            }
            if let Some(index) = origins[i] {
                let original = &s["routes"][index];
                if original["manual"] != true {
                    route["route_id"] = original["id"].clone();
                }
                if let Some(id) = original["composite"]["id"].as_str() {
                    route["composite_id"] = json!(id);
                }
            }
            if route.get("route_id").is_none() {
                route["manual"] = json!(true);
            }
        }
        scene["overlay"] =
            json!({"base":base,"engine":cfg.engine,"routes":routes,"limiters":limiters});
        if nodes {
            let prior = prior.cloned().map(serde_json::from_value).transpose()?;
            scene["overlay"]["node_patch"] = json!(toml::Value::try_from(NodePatch::capture(
                &cfg,
                s,
                prior.as_ref(),
                &origins,
            ))?);
        }
    } else if let Some(mut saved) = previous {
        if let Some(limiters) = saved.get_mut("limiters").and_then(Value::as_object_mut) {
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
    s["patch_suspended"] = json!(true);
    s["reason"] = json!(reason);
    s["routes"] = json!([]);
    s["graph"]["routes"] = json!([]);
    s["graph"].as_object_mut().unwrap().remove("output_fx");
    // Keep only the current preset's management intent. Without a send,
    // no lease is acquired and no stale overlay route can run.
}

// Reuse only unambiguous, still-declared paths when a device change
// changes the preset. Keep the original slot indices so an embedded effect
// cannot move to another cable. Edits outside this subset stay on disk.
fn matches_route(rows: &[Value], stored: &Value) -> bool {
    let mut matches = rows.iter().filter(|r| {
        r["id"] == stored["route_id"] && r["from"] == stored["from"] && r["to"] == stored["to"]
    });
    matches.next().is_some_and(|r| {
        matches.next().is_none()
            && r["from_channels"] == stored["from_channels"]
            && r["to_channels"] == stored["to_channels"]
            && r["composite"]["id"] == stored["composite_id"]
            && stored.get("shared_from").is_none()
    })
}

// A manual cable's identity follows its saved slot, even when a preceding
// slot is suspended. Reserve preset IDs even while their routes are absent.
fn manual_id(index: usize, base: &[Value], saved: &[Value]) -> String {
    let mut id = format!("edit:{index}");
    while base.iter().any(|r| r["id"] == id) || saved.iter().any(|r| r["route_id"] == id) {
        id.push('_');
    }
    id
}

fn suspended_cable(id: String, row: &Value, output_blocked: bool) -> Value {
    let (reason, explanation) = if output_blocked {
        ("scene_output_unconfirmed", "出力先を確認できないため停止中")
    } else {
        ("scene_route_unavailable", "機器構成が変わったため停止中")
    };
    let message = format!(
        "{id}   ·   {} {} → {} {}（{explanation}）",
        row["from"].as_str().unwrap_or_default(),
        row["from_channels"],
        row["to"].as_str().unwrap_or_default(),
        row["to_channels"]
    );
    json!({"id":id,"reason":reason,"message":message})
}

// Return whether the saved wiring signature matched, independently of
// output authorization and FX availability.
pub(super) fn restore(model: &Model, inventory: &Value, s: &mut Value) -> Result<bool> {
    let Some(edit) = current(model, s)? else {
        return Ok(false);
    };
    if let Some(gains) = edit.get("gains") {
        ensure!(
            edit.as_object().unwrap().len() == 1,
            "ambiguous scene overlay"
        );
        restore_gains(s, gains)?;
        return Ok(false);
    }
    if edit
        .as_object()
        .is_some_and(|o| o.len() == 1 && o.contains_key("engine"))
    {
        let mut cfg: Config = serde_json::from_value(s["graph"].clone())?;
        cfg.engine = serde_json::from_value(edit["engine"].clone())?;
        let plan =
            audiorouter_core::validate_config(cfg).map_err(|e| anyhow!("{}", e.join("; ")))?;
        s["graph"]["engine"] = json!(plan.config.engine);
        return Ok(false);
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
    check_route_fields(&edit)?;
    let changed = key != signature(s);
    let base = s["routes"].as_array().unwrap();
    let processors = s["processors"].as_array().unwrap();
    let saved = edit["routes"].as_array().unwrap();
    let mut retained = Vec::new();
    let mut blocked = false;
    let mut suspended = Vec::new();
    let mut route_ids = BTreeSet::new();
    for (index, row) in saved.iter().enumerate() {
        // A truncated preset row must not turn into an unbound manual cable.
        if row["manual"] == true {
            ensure!(row.get("route_id").is_none(), "ambiguous scene route");
        } else {
            let id = text(row, "route_id")?;
            ensure!(
                !id.trim().is_empty() && route_ids.insert(id),
                "invalid or duplicate scene route ID"
            );
        }
        if changed && !matches_route(base, row) {
            if row["manual"] == true {
                suspended.push(suspended_cable(manual_id(index, base, saved), row, false));
            } else if !base.iter().any(|r| r["id"] == row["route_id"])
                && !s["inactive"]
                    .as_array()
                    .context("inactive")?
                    .iter()
                    .any(|r| r["id"] == row["route_id"])
            {
                // The preset may simply omit a disconnected branch without
                // emitting an inactive row. Preserve more specific reasons.
                suspended.push(suspended_cable(
                    text(row, "route_id")?.to_owned(),
                    row,
                    false,
                ));
            }
            continue;
        }
        if !base.iter().any(|r| r["to"] == row["to"])
            && let Some(id) = row["to"].as_str().and_then(|v| v.strip_prefix("id:"))
            && let Some(device) = inventory["all"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|d| d["id"] == id)
        {
            let uid = device["uid"].as_str().unwrap_or("");
            if device["safeMonitor"] != true
                && audiorouter_core::devices::mix_token(uid).is_none()
                && !processors.iter().any(|p| p["uid"] == uid)
            {
                blocked = true;
                if row["manual"] == true {
                    suspended.push(suspended_cable(manual_id(index, base, saved), row, true));
                } else {
                    suspended.push(json!({"id":row["to"],"reason":"scene_output_unconfirmed"}));
                }
                continue;
            }
        }
        retained.push(index);
    }
    let partial = changed || blocked;
    if partial && retained.is_empty() {
        s["inactive"]
            .as_array_mut()
            .context("inactive")?
            .extend(suspended);
        wait(
            s,
            if !blocked {
                "scene_topology_unavailable"
            } else {
                "scene_output_unconfirmed"
            },
        );
        return Ok(!changed);
    }
    let mut graph = s["graph"].clone();
    graph["engine"] = edit["engine"].clone();
    graph["routes"] = Value::Array(retained.iter().map(|&i| saved[i].clone()).collect());
    if let Some(outputs) = graph.get_mut("output_fx").and_then(Value::as_object_mut) {
        outputs.retain(|k, _| retained.iter().any(|&i| saved[i]["to"] == *k));
    }
    let cfg: Config = serde_json::from_value(graph)?;
    let mut routes = json!(cfg.routes);
    let mut matched = BTreeSet::new();

    for (i, r) in routes.as_array_mut().unwrap().iter_mut().enumerate() {
        let stored = &saved[retained[i]];
        ensure!(
            stored.get("composite").is_none(),
            "scene cannot define composite"
        );
        if let Some((n, orig)) = base.iter().enumerate().find(|(n, o)| {
            !matched.contains(n)
                && o["id"] == stored["route_id"]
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
            if orig["bindings"]["mute"].is_string() {
                r["mute"] = s["graph"]["routes"][n]["mute"].clone();
            }
        } else {
            ensure!(
                stored.get("route_id").is_none()
                    && (stored.get("composite_id").is_none() || stored["shared_from"].is_string())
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
                name.strip_prefix("id:")
                    .filter(|v| !v.is_empty())
                    .context("additional scene endpoints need exact device IDs")?;
                ensure!(
                    !cfg.devices
                        .iter()
                        .any(|d| d.name == name && d.device != name),
                    "scene endpoint alias conflict"
                );
            }
            let id = manual_id(retained[i], base, saved);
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
    let mut cfg = cfg;
    cfg.routes = serde_json::from_value(routes.clone())?;
    let mut validated =
        audiorouter_core::validate_config(cfg).map_err(|e| anyhow!("{}", e.join("; ")))?;
    if let Some(values) = edit.get("limiters") {
        let limiters: BTreeMap<String, bool> = serde_json::from_value(values.clone())?;
        for (name, enabled) in limiters {
            if partial
                && !validated
                    .config
                    .routes
                    .iter()
                    .any(|r| r.from == name || r.to == name)
            {
                continue;
            }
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
    if partial {
        // An input selected after an unplug may create a new preset route
        // which cannot be restored. Keep it distinct from an absent input.
        let omitted: Vec<_> = base
            .iter()
            .enumerate()
            .filter(|(i, _)| !matched.contains(i))
            .map(|(_, r)| json!({"id":r["id"],"reason":"scene_route_unavailable"}))
            .collect();
        s["inactive"]
            .as_array_mut()
            .context("inactive")?
            .extend(omitted.into_iter().chain(suspended));
        s["patch_suspended"] = json!(true);
        if edit.get("node_patch").is_some() {
            s["retained_slots"] = json!(retained);
        }
    }
    s["graph"] = json!(validated.config);
    s["routes"] = routes;
    Ok(!changed)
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
        support::example(&std::path::PathBuf::from(
            p.call("config.paths", &json!({})).unwrap()["root"]
                .as_str()
                .unwrap(),
        ));
        fs::write(
            root.join("presets/plain.toml"),
            "[[routes]]\nfrom='a'\nto='b'\nfrom_channels=[1]\nto_channels=[1]",
        )
        .unwrap();
        p.call("config.reload", &json!({})).unwrap();
        p.call("preset.apply", &json!({"id":"plain"})).unwrap();
        let mut graph = p.snapshot()["graph"].clone();
        graph["routes"][0]["nodes"] = json!([{"id":"trim","builtin":"gain","gain_db":-6.0}]);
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
    fn disconnected_fx_leave_unrelated_routes_and_keep_the_saved_effects() {
        let route = json!({"id":"app","from":"music","to":"mix","from_channels":[1,2],"to_channels":[1,2],"mute":false});
        let mut s = json!({"routes":[route],"graph":{"routes":[route]}});
        let fx = json!({"inputs":{"send":{"from":"mic","to":"koe","remove":true}},"outputs":{"phones":{"remove":true}}});
        apply_fx(&Model::default(), &mut s, &mut 0, fx.clone()).unwrap();
        assert_eq!(s["graph"]["routes"][0]["to"], "mix");
        assert_eq!(s["fx"], fx);
        assert_eq!(s["patch_suspended"], true);
        s["routes"][0]["id"] = json!("send");
        apply_fx(&Model::default(), &mut s, &mut 0, fx).unwrap();
        assert_eq!(s["graph"]["routes"], json!([]));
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
        support::example(&std::path::PathBuf::from(
            p.call("config.paths", &json!({})).unwrap()["root"]
                .as_str()
                .unwrap(),
        ));
        p.call("config.reload", &json!({})).unwrap();
        p.call(
            "preset.apply",
            &json!({"id":"voice","set":{"input_device":"mic"}}),
        )
        .unwrap();
        let mut graph = p.snapshot()["graph"].clone();

        let instance = |id: &str| {
            json!(Instance {
                id: id.into(),
                definition: crate::library::parse(crate::library::EXAMPLE).unwrap(),
                values: Default::default()
            })
        };
        graph["node_patch"] = json!(true);
        graph["routes"].as_array_mut().unwrap().push(json!({"from":"id:mic","to":"id:phones","from_channels":[1],"to_channels":[1],"nodes":[{"id":"trim","builtin":"gain","gain_db":-12.0}],"mute":false,"composite":instance("input")}));
        graph["output_fx"] = json!({"id:phones":instance("output")});
        p.call("scene.save", &json!({"id":"patch","overlay":graph}))
            .unwrap();
        p.call("scene.apply", &json!({"id":"patch"})).unwrap();
        p.call("scene.save", &json!({"id":"copy"})).unwrap();
        p.call("scene.apply", &json!({"id":"copy"})).unwrap();
        {
            let root = std::path::PathBuf::from(
                p.call("config.paths", &json!({})).unwrap()["root"]
                    .as_str()
                    .unwrap(),
            );
            std::fs::write(
                root.join("main.luau"),
                r#"return {select=function(ctx) return ctx:scene("copy") end}"#,
            )
            .unwrap();
            p.call("config.reload", &json!({})).unwrap();
        }
        drop(p);
        let mut p = open();
        p.inventory(&inventory(false)).unwrap();
        assert_eq!(p.snapshot()["graph"]["routes"].as_array().unwrap().len(), 1);
        assert_eq!(
            p.snapshot()["graph"]["routes"][0]["to"],
            graph["routes"][0]["to"]
        );
        assert_eq!(p.snapshot()["patch_suspended"], true);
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
        assert_eq!(scene["version"], 4);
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
        support::example(&std::path::PathBuf::from(
            p.call("config.paths", &json!({})).unwrap()["root"]
                .as_str()
                .unwrap(),
        ));
        p.call("config.reload", &json!({})).unwrap();
        p.call(
            "preset.apply",
            &json!({"id":"voice","set":{"input_device":"mic"}}),
        )
        .unwrap();
        let mut graph = p.snapshot()["graph"].clone();
        graph["devices"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|d| d["name"] == "koe")
            .unwrap()["limiter"] = json!(true);
        graph["routes"].as_array_mut().unwrap().push(json!({"from":"id:mic","to":"id:phones","from_channels":[1],"to_channels":[1],"nodes":[{"id":"trim","builtin":"gain","gain_db":-12.0}],"mute":false}));
        let mut parallel = graph.clone();
        let mut duplicate = parallel["routes"][1].clone();
        duplicate["nodes"][0]["id"] = json!("other_trim");
        parallel["routes"].as_array_mut().unwrap().push(duplicate);
        p.call("scene.save", &json!({"id":"parallel","overlay":parallel}))
            .unwrap();
        p.call("scene.apply", &json!({"id":"parallel"})).unwrap();
        let rows = p.snapshot()["routes"].clone();
        assert_eq!(rows[1]["id"], "edit:1");
        assert_eq!(rows[2]["id"], "edit:2");
        for inv in [inventory(false), json!({"all":[]})] {
            p.inventory(&inv).unwrap();
            let inactive = p.snapshot()["inactive"].as_array().unwrap();
            for row in &rows.as_array().unwrap()[1..] {
                let mut matching = inactive.iter().filter(|e| e["id"] == row["id"]);
                let message = matching.next().unwrap()["message"].as_str().unwrap();
                assert!(message.contains("id:mic [1] → id:phones [1]"));
                assert!(message.contains(row["id"].as_str().unwrap()));
                assert!(matching.next().is_none());
            }
            assert!(!inactive.iter().any(|e| e["id"] == "id:phones"));
            p.inventory(&inventory(true)).unwrap();
            assert_eq!(p.snapshot()["routes"], rows);
        }
        p.call(
            "preset.apply",
            &json!({"id":"voice","set":{"input_device":"mic"}}),
        )
        .unwrap();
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
        {
            let root = std::path::PathBuf::from(
                p.call("config.paths", &json!({})).unwrap()["root"]
                    .as_str()
                    .unwrap(),
            );
            std::fs::write(
                root.join("main.luau"),
                r#"return {select=function(ctx) return ctx:scene("copy") end}"#,
            )
            .unwrap();
            p.call("config.reload", &json!({})).unwrap();
        }
        drop(p);
        let mut p = open();
        p.inventory(&json!({"all":[]})).unwrap();
        assert_eq!(p.snapshot()["reason"], "scene_topology_unavailable");
        assert_eq!(p.snapshot()["processors"][0]["uid"], "Koe_UID");
        assert_eq!(p.snapshot()["routes"], json!([]));
        let offline = p.snapshot()["graph"].clone();
        assert!(
            p.call(
                "scene.save",
                &json!({"id":"copy","overwrite":true,"overlay":offline}),
            )
            .is_err(),
            "offline snapshot must not erase the saved cables"
        );
        p.inventory(&inventory(false)).unwrap();
        assert_eq!(p.snapshot()["patch_suspended"], true);
        assert_eq!(p.snapshot()["processors"][0]["uid"], "Koe_UID");
        assert_eq!(p.snapshot()["graph"]["routes"].as_array().unwrap().len(), 1);
        assert_eq!(p.snapshot()["graph"]["routes"][0]["mute"], true);
        p.inventory(&inventory(true)).unwrap();
        assert_eq!(p.snapshot()["processors"][0]["pitch"].as_f64(), Some(3.));
        assert_eq!(p.snapshot()["routes"][0]["mute"], true);
        assert_eq!(p.snapshot()["routes"][1]["to"], "id:phones");
        let mut cleared = p.snapshot()["graph"].clone();
        cleared["devices"] = json!([]);
        cleared["routes"] = json!([]);
        p.call("scene.save", &json!({"id":"empty","overlay":cleared}))
            .unwrap();
        p.call("scene.apply", &json!({"id":"empty"})).unwrap();
        assert_eq!(p.snapshot()["routes"], json!([]));
        assert_ne!(p.snapshot()["patch_suspended"], true);
        p.call("scene.apply", &json!({"id":"copy"})).unwrap();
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
        p.call("config.reload", &json!({})).unwrap();
        assert_eq!(p.snapshot()["routes"].as_array().unwrap().len(), 1);
        assert_eq!(p.snapshot()["routes"][0]["to"], "id:phones");
    }
}
