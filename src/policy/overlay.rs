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
                r["bindings"]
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

pub(super) fn save(
    model: &Model,
    s: &Value,
    edit: Option<&Value>,
    scene: &mut Value,
) -> Result<()> {
    let previous = current(model, s)?;
    if let Some(graph) = edit {
        if previous.as_ref().is_none_or(|v| v.get("routes").is_none())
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
            s["processors"].as_array().is_some_and(|p| !p.is_empty())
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
        for route in routes.as_array_mut().unwrap() {
            if let Some(fx) = route.as_object_mut().unwrap().remove("composite") {
                route["composite_id"] = fx["id"].clone();
            }
        }
        scene["overlay"] =
            json!({"base":base,"engine":cfg.engine,"routes":routes,"limiters":limiters});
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
    // Keep only the current preset's management intent. Without a send,
    // no lease is acquired and no stale overlay route can run.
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
        edit.as_object().is_some_and(|v| v
            .keys()
            .all(|k| matches!(k.as_str(), "base" | "routes" | "engine" | "limiters")))
            && edit["engine"].is_object()
            && edit["routes"].is_array(),
        "invalid scene overlay"
    );
    // This comparison is a stale-edit check, never a source of authority.
    if text(&edit, "base")? != signature(s) {
        wait(s, "scene_topology_unavailable");
        return Ok(());
    }
    let base = s["routes"].as_array().unwrap();
    let processors = s["processors"].as_array().unwrap();
    ensure!(
        !processors.is_empty() || base.iter().any(|r| r["composite"].is_object()),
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
            for field in ["gain_db", "mute"] {
                if orig["bindings"][field].is_string() {
                    r[field] = s["graph"]["routes"][n][field].clone();
                }
            }
        } else {
            ensure!(
                stored.get("composite_id").is_none()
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
        scene["overlay"]["routes"][1]["gain_db"] = json!(-18.0);
        scene["overlay"]["routes"][0]["bindings"] = json!({"mute":"other"});
        write(&scene);
        p.call("config.reload", &json!({})).unwrap();
        assert_eq!(p.snapshot()["routes"][1]["gain_db"].as_f64(), Some(-18.));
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
