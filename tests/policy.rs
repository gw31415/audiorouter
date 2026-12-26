use audiorouter::policy::{self, Policy};
use serde_json::json;
use tempfile::tempdir;
fn put(p: &mut Policy, id: &str, src: &str) {
    let mut args = json!({"id":id,"source":src});
    if let Ok(old) = p.call("source.read", &args) {
        args["hash"] = old["hash"].clone();
    }
    p.call("source.put", &args).unwrap();
}
fn init() -> (tempfile::TempDir, Policy) {
    let tmp = tempdir().unwrap();
    let mut p = Policy::new(tmp.path().join("config"), tmp.path().join("state"));
    p.inventory(&json!({"all":[{"name":"Mic","id":"mic","maxInputChannels":1},{"name":"Out","id":"out","maxOutputChannels":2,"safeMonitor":true},{"name":"Koe","uid":"Koe_UID","id":"fx"}]})).unwrap();
    p.call("config.init", &json!({})).unwrap();
    p.call("config.reload", &json!({})).unwrap();
    for (k, v) in [("headset_mic", "mic"), ("headset_out", "out")] {
        p.call("role.bind", &json!({"id":k,"value":v})).unwrap();
    }
    (tmp, p)
}
#[test]
fn voice() {
    let (_tmp, mut p) = init();
    assert_eq!(p.snapshot()["scene"], "desk");
    assert_eq!(p.snapshot()["routes"][0]["to"], "fx");
    assert_eq!(p.snapshot()["view"]["kind"], "column");
    assert_eq!(p.config().unwrap().routes.len(), 2);
    let preview = p
        .call(
            "preset.form",
            &json!({"id":"voice","set":{"return_mute":true}}),
        )
        .unwrap();
    let shown: Vec<_> = preview["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["visible"] != false)
        .map(|f| f["id"].as_str().unwrap())
        .collect();
    assert_eq!(shown, vec!["input_device", "output_device"]);
    assert_eq!(preview["params"]["return_mute"], true);
    assert_eq!(p.config().unwrap().routes.len(), 2);
    p.call("param.set", &json!({"set":{"return_mute":true}}))
        .unwrap();
    assert!(p.config().unwrap().routes[1].mute);
    p.call(
        "processor.set",
        &json!({"id":"voice_fx","set":{"pitch":1.2}}),
    )
    .unwrap();
    assert_eq!(p.processors()[0]["pitch"], 1.2);
    p.call("processor.save", &json!({"id":"voice_fx"})).unwrap();
    p.call("live.reset", &json!({})).unwrap();
    assert_eq!(p.processors()[0]["pitch"], 1.2);
    assert_eq!(p.config().unwrap().routes.len(), 2);
}
#[test]
fn isolation() {
    let (_tmp, mut p) = init();
    for src in [
        "while true do end",
        "return require('./private')",
        "return {select=function() local x={} x.x=x return {reason=x} end}",
    ] {
        put(&mut p, "main.luau", src);
        assert!(p.call("config.reload", &json!({})).is_err());
        assert_eq!(p.snapshot()["scene"], "desk");
    }
    assert!(
        p.call("source.put", &json!({"id":"../x","source":""}))
            .is_err()
    );
}
#[test]
fn custom_view() {
    let (_tmp, mut p) = init();
    let standard = p.call("view.get", &json!({})).unwrap();
    let tree = p.snapshot()["view"].clone();
    p.call("view.set", &standard).unwrap();
    assert_eq!(tree, p.snapshot()["view"]);
    p.call("view.set",&json!({"source":"return function(ui,ref) return ui.form('simple',ref.selection.form) end"})).unwrap();
    assert_eq!(p.snapshot()["view"]["kind"], "form");
}
#[test]
fn stale_change_and_hotplug() {
    let (_, mut p) = init();
    let generation = p.snapshot()["selection_generation"].clone();
    p.inventory(&json!({"all":[{"name":"Mic","id":"mic","maxInputChannels":1},{"id":"out","maxOutputChannels":0}]})).unwrap();
    assert_eq!(p.config().unwrap().routes.len(), 1);
    assert!(
        p.call(
            "param.set",
            &json!({"selection_generation":generation,"set":{"pitch":1}})
        )
        .is_err()
    );
    assert!(
        p.call("param.set", &json!({"set":{"monitor_db":-11}}))
            .is_err()
    );
    assert!(
        p.call(
            "preset.form",
            &json!({"id":"voice","set":{"monitor_db":-11}})
        )
        .is_ok()
    );
    p.inventory(&json!({"all":[]})).unwrap();
    assert_eq!(p.config().unwrap().routes.len(), 0);
}
#[test]
fn dry_run_and_restart() {
    let (dir, mut p) = init();
    let rev = p.revision();
    let record = p
        .call("preset.apply", &json!({"id":"record","dry_run":true}))
        .unwrap();
    assert_eq!(record["routes"][0]["id"], "record");
    assert_eq!(p.revision(), rev);
    p.call("scene.save", &json!({"id":"test","dry_run":true}))
        .unwrap();
    assert!(!dir.path().join("config/scenes/test.toml").exists());
    p.call("scene.save", &json!({"id":"test"})).unwrap();
    assert!(
        p.call("scene.rename", &json!({"id":"test","value":"desk"}))
            .is_err()
    );
    p.call("startup.set", &json!({"mode":"scene","id":"test"}))
        .unwrap();
    p.call("param.set", &json!({"set":{"pitch":2}})).unwrap();
    put(&mut p, "main.luau", "error('unaccepted')");
    let mut p = Policy::new(dir.path().join("config"), dir.path().join("state"));
    p.inventory(&json!({"all":[]})).unwrap();
    assert_eq!(p.snapshot()["scene"], "test");
    assert_eq!(p.snapshot()["params"]["pitch"], 0);
}
#[test]
fn static_graph() {
    let (_dir, mut p) = init();
    p.call("preset.apply", &json!({"id":"record"})).unwrap();
    let graph = p.snapshot()["graph"].clone();
    p.call("preset.create", &json!({"id":"copy","graph":graph}))
        .unwrap();
    p.call("config.reload", &json!({})).unwrap();
    p.call("preset.apply", &json!({"id":"copy"})).unwrap();
    assert_eq!(p.snapshot()["graph"], graph);
}
#[test]
fn malformed_sources_are_rejected_without_shutdown() {
    let (_dir, mut p) = init();
    let before = p.snapshot().clone();
    for (name, src) in [
        ("devices.toml", "roles = 0"),
        ("scenes/desk.toml", "preset='voice'\nparams=4"),
        (
            "presets/voice.luau",
            "return {build=function() return 0 end}",
        ),
        (
            "presets/voice.luau",
            "return {build=function() local a={} for i=1,100 do a={a,a} end return a end}",
        ),
    ] {
        put(&mut p, name, src);
        assert!(p.call("config.reload", &json!({})).is_err());
        assert_eq!(p.snapshot(), &before);
        let r = p.call("source.read", &json!({"id":name})).unwrap();
        p.call("source.delete", &json!({"id":name,"hash":r["hash"]}))
            .unwrap();
        p.call("config.init", &json!({})).unwrap();
    }
}
#[test]
fn session_generation_and_duplex_aliases() {
    let (dir, mut p) = init();
    let d = json!({"all":[{"id":"mic","name":"Headset","maxInputChannels":1,"maxOutputChannels":2,"safeMonitor":true}]});
    p.inventory(&d).unwrap();
    p.call("role.bind", &json!({"id":"headset_out","value":"mic"}))
        .unwrap();
    p.call("preset.apply", &json!({"id":"record"})).unwrap();
    let g = p.config().unwrap();
    assert_eq!(g.routes[0].to_channels, vec![1, 2]);
    assert_ne!(g.routes[0].from, g.routes[0].to);
    assert!(g.devices.iter().all(|a| a.device == "id:mic"));
    let generation = p.snapshot()["selection_generation"].clone();
    assert!(generation.as_u64().unwrap() < (1 << 53));
    let mut next = Policy::new(dir.path().join("config"), dir.path().join("state"));
    next.inventory(&d).unwrap();
    assert!(
        next.call(
            "processor.set",
            &json!({"id":"voice_fx","set":{"pitch":1},"selection_generation":generation})
        )
        .unwrap_err()
        .contains("stale_form")
    );
    next.inventory(&json!({"all":[{"id":"other","name":"mic","maxInputChannels":1}]}))
        .unwrap();
    assert!(next.config().unwrap().routes.is_empty());
}
#[test]
fn duplicate_ids_and_startup_conflicts() {
    let (_dir, mut p) = init();
    let g = p.snapshot()["graph"].clone();
    assert!(
        p.call("preset.create", &json!({"id":"voice","graph":g}))
            .is_err()
    );
    assert!(p.call("preset.apply", &json!({})).is_err());
    p.call("startup.set", &json!({"mode":"preset","id":"record"}))
        .unwrap();
    p.call("preset.delete", &json!({"id":"record"})).unwrap();
    assert!(p.call("config.reload", &json!({})).is_err());
    assert_eq!(p.snapshot()["scene"], "desk");
}
#[test]
fn automatic_monitor_only_on_confirmed_headphones() {
    let (_dir, mut p) = init();
    let mut inv = json!({"all":[{"id":"mic","maxInputChannels":1,"maxOutputChannels":2,"safeMonitor":true},{"id":"out","maxOutputChannels":2,"safeMonitor":false,"monitorReason":"speaker"}]});
    p.inventory(&inv).unwrap();
    assert_eq!(p.config().unwrap().routes.len(), 1);
    assert_eq!(p.snapshot()["inactive"][0]["reason"], "speaker");
    inv["all"].as_array_mut().unwrap().pop();
    p.inventory(&inv).unwrap();
    assert_eq!(p.config().unwrap().routes.len(), 1);
    p.call("role.unbind", &json!({"id":"headset_out"})).unwrap();
    assert_eq!(p.config().unwrap().routes.len(), 2);
    assert_eq!(p.processors()[0]["monitor"], "auto");
    inv["all"][0]["safeMonitor"] = json!(false);
    p.inventory(&inv).unwrap();
    assert_eq!(p.config().unwrap().routes.len(), 1);
    assert_eq!(p.processors()[0]["monitor"], "off");
}
#[test]
fn paired_usb_output_is_ephemeral_and_never_falls_back_to_speakers() {
    let (_dir, mut p) = init();
    let mut inv = json!({"all":[{"id":"mic","monitorOutputId":"usb-out","maxInputChannels":1},{"id":"usb-out","safeMonitor":true,"maxOutputChannels":2},{"id":"out","safeMonitor":false,"maxOutputChannels":2,"isDefaultOutput":true}]});
    p.inventory(&inv).unwrap();
    assert_eq!(p.config().unwrap().routes.len(), 1);
    p.call("role.unbind", &json!({"id":"headset_out"})).unwrap();
    let c = p.config().unwrap();
    assert_eq!(c.routes.len(), 2);
    assert!(
        c.devices
            .iter()
            .any(|d| d.name == c.routes[1].to && d.device == "id:usb-out")
    );
    assert!(p.snapshot()["roles"].get("headset_out").is_none());
    inv["all"][1]["safeMonitor"] = json!(false);
    p.inventory(&inv).unwrap();
    assert_eq!(p.config().unwrap().routes.len(), 1);
    inv["all"].as_array_mut().unwrap().remove(1);
    p.inventory(&inv).unwrap();
    assert_eq!(p.config().unwrap().routes.len(), 1);
    assert_eq!(p.snapshot()["inactive"][0]["reason"], "headphones_missing");
}

#[test]
fn independent_voice_gains_and_record_gain_accept_half_db_boost() {
    let (_tmp, mut p) = init();
    let s = p.snapshot();
    assert_eq!(s["routes"][0]["bindings"]["gain_db"], "send_db");
    assert_eq!(s["routes"][1]["bindings"]["gain_db"], "monitor_db");
    assert_eq!(s["params"]["send_db"].as_f64(), Some(0.));
    assert_eq!(s["params"]["monitor_db"].as_f64(), Some(-12.));
    p.call(
        "param.set",
        &json!({"set":{"send_db":19.5,"monitor_db":20}}),
    )
    .unwrap();
    let graph = p.config().unwrap();
    assert_eq!(graph.routes[0].gain_db, 19.5);
    assert_eq!(graph.routes[1].gain_db, 20.);
    assert!(
        p.call("param.set", &json!({"set":{"send_db":20.5}}))
            .is_err()
    );
    assert!(
        p.call("param.set", &json!({"set":{"monitor_db":0.25}}))
            .is_err()
    );
    p.call("preset.apply", &json!({"id":"record"})).unwrap();
    p.call("param.set", &json!({"set":{"gain_db":1.5}}))
        .unwrap();
    assert_eq!(p.config().unwrap().routes[0].gain_db, 1.5);
    assert!(
        p.call("param.set", &json!({"set":{"gain_db":-60.5}}))
            .is_err()
    );
}

#[test]
fn disk_edits_and_destructive_updates() {
    let (tmp, mut p) = init();
    let path = tmp.path().join("config/main.luau");
    let old = p.call("source.read", &json!({"id":"main.luau"})).unwrap();
    let src = "return {select=function(ctx) return ctx:idle('manual') end}";
    std::fs::write(&path, src).unwrap();
    for op in ["source.put", "source.delete"] {
        for hash in [None, Some(&old["hash"])] {
            let mut args = json!({"id":"main.luau","source":"return {}","overwrite":true});
            if let Some(token) = hash {
                args["hash"] = token.clone();
            }
            assert!(p.call(op, &args).unwrap_err().contains("conflict"));
        }
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), src);
    for op in ["config.diff", "config.plan"] {
        let d = p.call(op, &json!({})).unwrap();
        assert_eq!(d["changed_files"][0]["path"], json!(path));
        assert_eq!(d["route_changes"].as_array().unwrap().len(), 2);
        assert_eq!(d["route_changes"][0]["change"], "removed");
        if op == "config.plan" {
            assert_eq!(d["plan"]["changes_graph"], true);
        }
    }
    assert!(
        p.call("config.test", &json!({"expect":{"scene":"desk"}}))
            .is_err()
    );
    assert_eq!(p.snapshot()["scene"], "desk");
}
#[test]
fn checked_device_and_channel_matrix() {
    let (_tmp, mut p) = init();
    put(
        &mut p,
        "presets/typed.luau",
        r#"return {params={
        input={type="device",direction="input",default="mic"},
        map={type="matrix",input_channels=1,output_channels=2,default={{1,1},{1,2}}}
    },build=function(ctx,p) return ctx:graph() end}"#,
    );
    p.call("config.reload", &json!({})).unwrap();
    p.call("preset.apply", &json!({"id":"typed"})).unwrap();
    for set in [
        json!({"input":"out"}),
        json!({"input":"missing"}),
        json!({"map":[[1,1],[1,1]]}),
        json!({"map":[[1,0]]}),
        json!({"map":[[2,1]]}),
        json!({"map":[[1,1,2]]}),
        json!({"map":[]}),
        json!({"map":[[1.5,1]]}),
    ] {
        assert!(p.call("param.set", &json!({"set":set})).is_err(), "{set}");
    }
    p.call("param.set", &json!({"set":{"map":[[1,2]],"input":"mic"}}))
        .unwrap();
    p.inventory(&json!({"all":[]})).unwrap();
    assert_eq!(p.snapshot()["form"][0]["unavailable"], true);
}

#[test]
fn edge_template_replacement_is_visible() {
    let (_dir, mut p) = init();
    let source = r#"return function(ui,ref)
        return ui.replace(ui.standard("dashboard"),"level",ui.field("gain",ref.edge.gain_db))
    end"#;
    let tree = p.call("view.preview", &json!({"source":source})).unwrap();
    assert_ne!(tree["options"]["compact"], true);
    assert_eq!(
        tree["children"][1]["children"][0]["options"]["edge"]["children"][0]["id"],
        "gain"
    );
    assert!(
        p.call(
            "view.preview",
            &json!({"source":source.replace("level","missing")})
        )
        .is_err()
    );
}

#[test]
fn managed_graph_requires_scene() {
    let (dir, mut p) = init();
    p.call("param.set", &json!({"set":{"pitch":2,"send_db":6}}))
        .unwrap();
    let graph = p.snapshot()["graph"].clone();
    let processors = p.snapshot()["processors"].clone();
    let error = p
        .call("preset.create", &json!({"id":"copy","graph":graph}))
        .unwrap_err();
    assert!(error.contains("scene.save"));
    assert!(!dir.path().join("config/presets/copy.toml").exists());
    let mut aliased = graph.clone();
    aliased["devices"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"alias","device":"id:fx"}));
    aliased["routes"][0]["to"] = json!("alias");
    assert!(
        p.call("preset.create", &json!({"id":"copy","graph":aliased}))
            .unwrap_err()
            .contains("scene.save")
    );
    p.call("scene.save", &json!({"id":"copy"})).unwrap();
    p.call("preset.apply", &json!({"id":"record"})).unwrap();
    p.call("scene.apply", &json!({"id":"copy"})).unwrap();
    assert_eq!(p.snapshot()["processors"], processors);
    assert_eq!(p.snapshot()["graph"], graph);
}

#[test]
fn live_parameters_do_not_depend_on_disk() {
    let (dir, mut p) = init();
    for name in ["config", "state"] {
        std::fs::rename(
            dir.path().join(name),
            dir.path().join(format!("hidden-{name}")),
        )
        .unwrap();
    }
    let graph = p.snapshot()["graph"].clone();
    let started = std::time::Instant::now();
    for i in 0..64 {
        p.call("param.set", &json!({"set":{"pitch":i%3}})).unwrap();
        assert_eq!(p.snapshot()["graph"], graph);
    }
    eprintln!(
        "in-memory param.set with voice preset: {:?}/call",
        started.elapsed() / 64
    );
    assert!(!dir.path().join("state").exists());
    assert!(!dir.path().join("config").exists());
}
#[test]
fn devices_follow_scene_and_never_substitute_a_disconnected_selection() {
    let dir = tempdir().unwrap();
    let mut p = Policy::new(dir.path().join("config"), dir.path().join("state"));
    p.inventory(&json!({"all":[]})).unwrap();
    p.call("config.init", &json!({})).unwrap();
    p.call("config.reload", &json!({})).unwrap();
    assert_eq!(p.snapshot()["form"][0]["options"][0]["label"], "未選択");
    assert_eq!(p.snapshot()["form"][1]["options"][0]["label"], "自動");
    assert!(p.config().unwrap().routes.is_empty());
    let mut inv = json!({"all":[
        {"id":"mic","name":"USB","safeMonitor":true,"maxInputChannels":1,"maxOutputChannels":2},
        {"id":"speaker","maxOutputChannels":2},
        {"id":"phones","maxOutputChannels":1,"safeMonitor":true}
    ]});
    p.inventory(&inv).unwrap();
    assert!(p.config().unwrap().routes.is_empty());
    for preset in ["record", "voice"] {
        p.call(
            "preset.apply",
            &json!({"id":preset,"set":{"input_device":"mic","output_device":"@auto"}}),
        )
        .unwrap();
        assert_eq!(p.snapshot()["form"][1]["options"][0]["label"], "自動 · USB");
        assert!(
            p.call("param.set", &json!({"set":{"output_device":"speaker"}}))
                .is_err()
        );
        assert!(
            p.call("param.set", &json!({"set":{"input_device":"phones"}}))
                .is_err()
        );
        p.call("param.set", &json!({"set":{"output_device":"phones"}}))
            .unwrap();
        p.call("scene.save", &json!({"id":preset})).unwrap();
        p.call("param.set", &json!({"set":{"input_device":"@none"}}))
            .unwrap();
        assert!(p.config().unwrap().routes.is_empty());
        p.call("scene.apply", &json!({"id":preset})).unwrap();
        let cfg = p.config().unwrap();
        assert_eq!(cfg.routes.last().unwrap().to_channels, vec![1]);
        assert!(
            cfg.devices
                .iter()
                .any(|d| d.name == "output:headset_out" && d.device == "id:phones")
        );
        let removed = inv["all"].as_array_mut().unwrap().pop().unwrap();
        p.inventory(&inv).unwrap();
        assert_eq!(p.snapshot()["form"][1]["unavailable"], true);
        assert_eq!(
            p.config().unwrap().routes.len(),
            usize::from(preset == "voice")
        );
        inv["all"].as_array_mut().unwrap().push(removed);
        p.inventory(&inv).unwrap();
        assert_eq!(p.config().unwrap().routes.len(), cfg.routes.len());
    }
}

#[test]
fn arbitrary_device_and_locked_fields() {
    let (_dir, mut p) = init();
    put(
        &mut p,
        "presets/custom.luau",
        r#"return {
 params={
     headphones={type="device",direction="output",channels=2,default="out"},
     owner={type="string",label="担当",default="A"},
     n={type="number",default=2,locked=true},
 },
 form=function(ctx,p) return {owner={locked=true}} end,
 build=function(ctx,p) local g=ctx:graph() g:route("x","a",ctx:output("custom",p.headphones),{channels={{1,1}}}) return g end
 }"#,
    );
    p.call("config.reload", &json!({})).unwrap();
    p.call("preset.apply", &json!({"id":"custom"})).unwrap();
    assert!(
        p.config()
            .unwrap()
            .devices
            .iter()
            .any(|d| d.name == "output:custom" && d.device == "id:out")
    );
    for set in [
        json!({"n":3}),
        json!({"owner":"B"}),
        json!({"headphones":"mic"}),
    ] {
        assert!(p.call("param.set", &json!({"set":set})).is_err());
    }
}

#[test]
fn preset_virtuals_follow_live_and_saved_parameters() {
    let (dir, mut p) = init();
    let static_file = "[[virtual_devices]]\nid='test'\nname='テスト'\nchannels=2\n";
    put(&mut p, "virtual.toml", static_file);
    put(
        &mut p,
        "presets/voice.luau",
        r#"
        return {params={karaoke={type="boolean",default=false}},build=function(ctx,p)
            local g=ctx:graph()
            if p.karaoke then
                local pc=g:virtual("PC音声",2)
                local mix=g:virtual("カラオケ",2)
                g:route("music",pc,mix,{channels={{1,1},{2,2}}})
            end
            return g
        end}"#,
    );
    p.call("config.reload", &json!({})).unwrap();
    let off = p.snapshot().clone();
    let on = json!({"set":{"karaoke":true}});
    let preview = p.call("config.plan", &on).unwrap();
    assert_eq!(p.snapshot(), &off);
    assert_eq!(
        preview["preset_virtuals"],
        json!([{"name":"PC音声","channels":2},{"name":"カラオケ","channels":2}])
    );
    p.call("param.set", &on).unwrap();
    assert_eq!(p.config().unwrap().virtual_devices.len(), 3);
    assert_eq!(p.snapshot()["graph"], preview["graph"]);
    p.call("scene.save", &json!({"id":"sing"})).unwrap();
    p.call("startup.set", &json!({"mode":"scene","id":"sing"}))
        .unwrap();
    p.call("param.set", &json!({"set":{"karaoke":false}}))
        .unwrap();
    assert_eq!(p.snapshot()["preset_virtuals"], json!([]));
    assert_eq!(p.config().unwrap().virtual_devices.len(), 1);
    assert_eq!(p.config().unwrap().virtual_devices[0].name, "テスト");
    let mut p = Policy::new(dir.path().join("config"), dir.path().join("state"));
    p.inventory(&json!({"all":[]})).unwrap();
    assert_eq!(p.snapshot()["preset_virtuals"], preview["preset_virtuals"]);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("config/virtual.toml")).unwrap(),
        static_file
    );
}

#[test]
fn invalid_preset_virtuals_leave_policy_unchanged() {
    let (_dir, mut p) = init();
    put(
        &mut p,
        "virtual.toml",
        "[[virtual_devices]]\nname='static'\nchannels=2\n",
    );
    let before = p.snapshot().clone();
    for body in [
        "g:virtual('static',2)",
        "g:virtual('bad',17)",
        "g:virtual('bad',1.5)",
    ] {
        put(
            &mut p,
            "presets/voice.luau",
            &format!("return {{build=function(ctx) local g=ctx:graph() {body} return g end}}"),
        );
        assert!(p.call("config.reload", &json!({})).is_err(), "{body}");
        assert_eq!(p.snapshot(), &before);
    }
}

#[test]
fn system_devices_follow_defaults_without_substitution() {
    let (_dir, mut p) = init();
    let mut inv = json!({"all":[
        {"id":"duplex","name":"USB","maxInputChannels":1,"maxOutputChannels":2,"safeMonitor":true,"isDefaultInput":true,"isDefaultOutput":true},
        {"id":"speaker","name":"Speaker","maxOutputChannels":1}
    ]});
    let enriched = policy::with_system_devices(&inv);
    assert_eq!(policy::with_system_devices(&enriched), enriched);
    assert_eq!(enriched["inputs"][0]["maxOutputChannels"], 0);
    assert_eq!(enriched["outputs"][0]["maxInputChannels"], 0);
    assert_eq!(enriched["outputs"][0]["resolvedId"], "duplex");
    assert_eq!(enriched["outputs"][0]["safeMonitor"], true);
    let set = json!({"input_device":"system:input","output_device":"system:output"});
    let test = p
        .call("config.test", &json!({"inventory":inv,"set":set}))
        .unwrap();
    assert_eq!(test["routes"][0]["from"], "system:input");
    assert_eq!(test["routes"][1]["to"], "system:output");
    assert_eq!(
        test["form"][1]["options"][1]["label"],
        "システム出力（USB）"
    );
    p.inventory(&json!({"all":[]})).unwrap();
    p.call("param.set", &json!({"set":set})).unwrap();
    assert!(p.config().unwrap().routes.is_empty());
    p.inventory(&enriched).unwrap();
    assert_eq!(p.config().unwrap().routes.len(), 2);
    inv["all"][0]["isDefaultOutput"] = json!(false);
    inv["all"][1]["isDefaultOutput"] = json!(true);
    p.inventory(&inv).unwrap();
    assert_eq!(p.config().unwrap().routes.len(), 1);
    assert_eq!(p.snapshot()["params"]["output_device"], "system:output");
    inv["all"][0]["uid"] = json!("Koe_UID");
    p.inventory(&inv).unwrap();
    assert!(p.config().unwrap().routes.is_empty());
}

#[test]
fn selected_applications_survive_exit_without_substitution() {
    let (_dir, mut p) = init();
    put(
        &mut p,
        "presets/voice.luau",
        r#"
        return {params=function(ctx)
            return {apps={type="multiselect",default={},options=ctx.applications}}
        end,build=function(ctx,p)
            local g=ctx:graph()
            if #p.apps>0 then
                local source=g:application(g:bind("apps"))
                g:route("music",source,g:virtual("Mix",2),{channels={{1,1},{2,2}}})
            end
            return g
        end}"#,
    );
    p.call("config.reload", &json!({})).unwrap();
    assert_eq!(p.snapshot()["params"]["apps"], json!([]));
    assert_eq!(p.snapshot()["form"][0]["options"], json!([]));
    assert_eq!(p.snapshot()["form"][0]["value"], json!([]));
    let inventory = json!({"all":[],"applications":[{"id":"org.a","label":"A"},{"id":"org.b","label":"B"},{"id":"bad:name","label":"C"}]});
    p.inventory(&inventory).unwrap();
    for apps in [
        json!(["org.a", "org.a"]),
        json!(["unknown"]),
        json!(["bad:name"]),
        json!("org.a"),
        json!({}),
    ] {
        assert!(p.call("param.set", &json!({"set":{"apps":apps}})).is_err());
    }
    let set = json!({"set":{"apps":["org.b","org.a"]}});
    p.call("param.set", &set).unwrap();
    let capture = json!({"alias":"app:selected","bundle_ids":["org.b","org.a"],"binding":"apps"});
    assert_eq!(p.snapshot()["app_capture"], capture);
    p.inventory(&json!({"all":[],"applications":[]})).unwrap();
    assert_eq!(p.snapshot()["app_capture"], capture);
    assert_eq!(p.snapshot()["form"][0]["options"][0]["unavailable"], true);
    p.call("param.set", &json!({"set":{"apps":["org.b"]}}))
        .unwrap();
    p.inventory(&inventory).unwrap();
    assert_eq!(p.snapshot()["form"][0]["options"][1]["label"], "B");
    p.call("param.set", &json!({"set":{"apps":[]}})).unwrap();
    assert!(p.snapshot()["app_capture"].is_null());
    assert_eq!(p.snapshot()["routes"], json!([]));
}

#[test]
fn rejects_undeclared_application_sources() {
    let (_dir, mut p) = init();
    for body in [
        "g:route('bad','app:selected','speakers',{channels={{1,1}}})",
        "g:virtual('app:selected',2)",
        "g:application('org.a')",
        "g:application(g:bind('pitch'))",
    ] {
        put(
            &mut p,
            "presets/voice.luau",
            &format!(
                "return {{params={{pitch={{type='string',default='org.a'}}}},build=function(ctx) local g=ctx:graph() {body} return g end}}"
            ),
        );
        assert!(p.call("config.reload", &json!({})).is_err(), "{body}");
    }
}

#[test]
fn application_audio_requires_explicit_selection_and_one_owned_input() {
    let (_dir, mut p) = init();
    let source = |defaults: &str, routes: &str| {
        format!(
            r#"
        return {{params={{apps={{type="multiselect",default={defaults},options={{"org.a"}}}}}},build=function(ctx,p)
            local g=ctx:graph()
            if #p.apps>0 then
                local app=g:application(g:bind("apps"))
                local mix=g:virtual("Mix",2)
                local stereo={{channels={{{{1,1}},{{2,2}}}}}}
                {routes}
            end
            return g
        end}}"#
        )
    };
    put(
        &mut p,
        "presets/voice.luau",
        &source("{'org.a'}", "g:route('music',app,mix,stereo)"),
    );
    assert!(p.call("config.reload", &json!({})).is_err());
    for routes in [
        "",
        "g:route('music',app,mix,stereo) g:route('also',app,mix,stereo)",
        "g:route('music',app,'speakers',stereo)",
    ] {
        put(&mut p, "presets/voice.luau", &source("{}", routes));
        p.call("config.reload", &json!({})).unwrap();
        assert!(
            p.call("param.set", &json!({"set":{"apps":["org.a"]}}))
                .is_err(),
            "{routes}"
        );
    }
    put(
        &mut p,
        "presets/voice.luau",
        &source("{}", "g:route('music',app,mix,stereo)"),
    );
    p.call("config.reload", &json!({})).unwrap();
    p.call("param.set", &json!({"set":{"apps":["org.a"]}}))
        .unwrap();
    p.call("scene.save", &json!({"id":"selected"})).unwrap();
    p.call("live.reset", &json!({})).unwrap();
    p.call("scene.apply", &json!({"id":"selected"})).unwrap();
    assert_eq!(p.snapshot()["form"][0]["source"], "scene");
    assert_eq!(p.snapshot()["app_capture"]["bundle_ids"], json!(["org.a"]));
}
