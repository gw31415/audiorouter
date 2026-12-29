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
    assert!(!policy::OPS.contains(&"processor.save"));
    assert!(p.call("processor.save", &json!({"id":"voice_fx"})).is_err());
    p.call("processor.reset", &json!({"id":"voice_fx"}))
        .unwrap();
    assert_eq!(p.processors()[0]["pitch"].as_f64(), Some(0.0));
    assert!(p.config().unwrap().routes[1].mute);
    p.call(
        "processor.set",
        &json!({"id":"voice_fx","set":{"pitch":1.2,"formant":1.5}}),
    )
    .unwrap();
    p.call("scene.save", &json!({"id":"desk","overwrite":true}))
        .unwrap();
    p.call(
        "processor.set",
        &json!({"id":"voice_fx","set":{"formant":1.6}}),
    )
    .unwrap();
    assert_eq!(p.processors()[0]["formant"], 1.6);
    let saved = p.call("scene.show", &json!({"id":"desk"})).unwrap();
    assert_eq!(saved["params"]["formant"], 1.5);
    assert_eq!(saved["params"]["return_mute"], true);
    p.call("processor.reset", &json!({"id":"voice_fx"}))
        .unwrap();
    assert_eq!(p.processors()[0]["formant"], 1.5);
    p.call("live.reset", &json!({})).unwrap();
    assert_eq!(p.processors()[0]["pitch"], 1.2);
    assert!(p.config().unwrap().routes[1].mute);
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
    assert!(p.call("preset.delete", &json!({"id":"record"})).is_err());
    p.call("config.reload", &json!({})).unwrap();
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
    assert_eq!(s["routes"][0]["bindings"]["nodes"]["gain_send"], "send_db");
    assert_eq!(
        s["routes"][1]["bindings"]["nodes"]["gain_return"],
        "monitor_db"
    );
    assert_eq!(s["params"]["send_db"].as_f64(), Some(0.));
    assert_eq!(s["params"]["monitor_db"].as_f64(), Some(-12.));
    p.call(
        "param.set",
        &json!({"set":{"send_db":19.5,"monitor_db":20}}),
    )
    .unwrap();
    let graph = p.config().unwrap();
    assert_eq!(graph.routes[0].nodes[0].gain_db.unwrap(), 19.5);
    assert_eq!(graph.routes[1].nodes[0].gain_db.unwrap(), 20.);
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
    assert_eq!(p.config().unwrap().routes[0].nodes[0].gain_db.unwrap(), 1.5);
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
        return ui.replace(ui.standard("dashboard"),"mute",ui.field("silence",ref.edge.mute))
    end"#;
    let tree = p.call("view.preview", &json!({"source":source})).unwrap();
    assert_ne!(tree["options"]["compact"], true);
    assert_eq!(
        tree["children"][1]["children"][0]["options"]["edge"]["children"][0]["id"],
        "silence"
    );
    assert!(
        p.call(
            "view.preview",
            &json!({"source":source.replace("mute","missing")})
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
fn shared_virtual_references_follow_live_and_saved_parameters() {
    let (dir, mut p) = init();
    let static_file = "[[virtual_devices]]\nid='mix'\nname='カラオケ'\nchannels=2\n";
    p.accept_virtuals(static_file).unwrap();
    put(&mut p, "virtual.toml", static_file);
    put(
        &mut p,
        "presets/voice.luau",
        r#"
        return {params={karaoke={type="boolean",default=false}},build=function(ctx,p)
            local g=ctx:graph()
            if p.karaoke then
                local pc=g:virtual("PC音声")
                local mix=g:virtual("mix")
                assert(mix==g:virtual("mix"))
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
        preview["virtual_refs"],
        json!([{"id":"PC音声","missing":true},{"id":"mix","name":"カラオケ","channels":2,"limiter":false}])
    );
    p.call("param.set", &on).unwrap();
    assert_eq!(p.config().unwrap().virtual_devices.len(), 2);
    assert_eq!(p.snapshot()["graph"], preview["graph"]);
    p.call("scene.save", &json!({"id":"sing"})).unwrap();
    p.call("startup.set", &json!({"mode":"scene","id":"sing"}))
        .unwrap();
    p.call("param.set", &json!({"set":{"karaoke":false}}))
        .unwrap();
    assert_eq!(p.snapshot()["virtual_refs"], json!([]));
    assert!(p.config().unwrap().virtual_devices.is_empty());
    let mut p = Policy::new(dir.path().join("config"), dir.path().join("state"));
    p.inventory(&json!({"all":[]})).unwrap();
    assert_eq!(p.snapshot()["virtual_refs"], preview["virtual_refs"]);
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
        "g:virtual('id:static')",
        "g:virtual('bad',2)",
        "g:virtual('')",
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
fn multiselect_preserves_unavailable_options_without_substitution() {
    let (_dir, mut p) = init();
    put(
        &mut p,
        "presets/voice.luau",
        r#"
        return {params=function(ctx)
            local options={}
            for _,d in ipairs(ctx.devices) do
                if d.id=="mic" or d.id=="out" then
                    table.insert(options,{id=d.id,label=d.name})
                end
            end
            return {ports={type="multiselect",default={},options=options}}
        end,build=function(ctx) return ctx:graph() end}"#,
    );
    p.call("config.reload", &json!({})).unwrap();
    assert_eq!(p.snapshot()["params"]["ports"], json!([]));
    for ports in [
        json!(["mic", "mic"]),
        json!(["unknown"]),
        json!("mic"),
        json!({}),
    ] {
        assert!(
            p.call("param.set", &json!({"set":{"ports":ports}}))
                .is_err()
        );
    }
    let selected = json!(["out", "mic"]);
    p.call("param.set", &json!({"set":{"ports":selected}}))
        .unwrap();
    p.call("scene.save", &json!({"id":"both"})).unwrap();
    p.call("scene.apply", &json!({"id":"both"})).unwrap();
    p.inventory(&json!({"all":[]})).unwrap();
    assert_eq!(p.snapshot()["params"]["ports"], selected);
    assert_eq!(p.snapshot()["form"][0]["options"][0]["unavailable"], true);
    p.call("param.set", &json!({"set":{"ports":["mic"]}}))
        .unwrap();
    p.call("param.set", &json!({"set":{"ports":[]}})).unwrap();
    assert_eq!(p.snapshot()["params"]["ports"], json!([]));
}

#[test]
fn stereo_input_is_routed_by_device_id_independently_of_voice() {
    let (_dir, mut p) = init();
    let uid = "dev.amas.appcapture.0123456789abcdef0123456789abcdef";
    let id = format!("coreaudio:{uid}");
    let mut inv = json!({"all":[{"id":"mic","name":"Mic","maxInputChannels":1},{"id":"fx","name":"Koe","uid":"Koe_UID"},{"id":id,"uid":uid,"name":"アプリ音声","maxInputChannels":2,"maxOutputChannels":0}]});
    p.inventory(&inv).unwrap();
    assert!(
        !p.snapshot()["form"][0]["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"] == id)
    );
    p.call("role.bind", &json!({"id":"music","value":id}))
        .unwrap();
    p.accept_virtuals("[[virtual_devices]]\nid='mix'\nname='AU WET'\nchannels=2\nlimiter=true\n")
        .unwrap();
    put(
        &mut p,
        "presets/voice.luau",
        r#"
        return {params={level={type="number",default=-6},silent={type="boolean",default=false}},
        build=function(ctx)
            local g=ctx:graph()
            local fx=g:processor("fx",{device="Koe",uid="Koe_UID"})
            local mix=g:virtual("mix")
            g:route("send","mic",fx.playback,{channels={{1,1}}})
            g:route("voice",fx.capture,mix,{channels={{1,1},{1,2}}})
            g:route("music",ctx:input("music"),mix,{channels={{1,1},{2,2}},gain_db=g:bind("level"),mute=g:bind("silent")})
            return g
        end}"#,
    );
    p.call("config.reload", &json!({})).unwrap();
    p.call("param.set", &json!({"set":{"level":-12,"silent":true}}))
        .unwrap();
    let cfg = p.config().unwrap();
    assert_eq!(cfg.routes.len(), 3);
    assert!(cfg.routes[2].mute);
    assert_eq!(cfg.routes[2].nodes[0].gain_db.unwrap(), -12.0);
    assert!(!cfg.routes[1].mute);
    assert_eq!(p.snapshot()["virtual_refs"][0]["limiter"], true);
    inv["all"][2]["id"] = json!("replacement");
    inv["all"][2]["uid"] = json!("another");
    p.inventory(&inv).unwrap();
    assert!(
        p.config()
            .unwrap()
            .devices
            .iter()
            .any(|d| d.name == "input:music" && d.device == format!("id:{id}"))
    );
}

#[test]
fn virtual_publication_survives_config_rollback_and_ignores_pending_edits() {
    let (dir, mut p) = init();
    let entry = "[[virtual_devices]]\nid='mix'\nname='AU WET'\nchannels=2\n";
    put(&mut p, "virtual.toml", entry);
    put(
        &mut p,
        "presets/voice.luau",
        r#"
        return {build=function(ctx)
            local g=ctx:graph()
            g:route("mix","mic",g:virtual("mix"),{channels={{1,1}}})
            if ctx:virtualName("mix") then
                local entry=ctx.virtualDevices[1]
                assert(#ctx.virtualDevices==1 and entry.id=="mix" and entry.name==ctx:virtualName("mix"))
                assert(entry.channels==2 and entry.uid==nil)
            else
                assert(#ctx.virtualDevices==0)
            end
            g:inactive("label",ctx:virtualName("mix") or "missing")
            return g
        end}"#,
    );
    p.call("config.reload", &json!({})).unwrap();
    assert_eq!(p.snapshot()["inactive"][0]["reason"], "missing");
    p.accept_virtuals(entry).unwrap();
    assert_eq!(p.snapshot()["inactive"][0]["reason"], "AU WET");
    let graph = p.snapshot()["graph"].clone();
    p.call("config.reload", &json!({})).unwrap();
    p.accept_virtuals(&entry.replace("AU WET", "New")).unwrap();
    assert_eq!(p.snapshot()["graph"], graph);
    p.call("config.rollback", &json!({})).unwrap();
    assert_eq!(p.snapshot()["inactive"][0]["reason"], "New");
    p.accept_virtuals("").unwrap();
    p.call("config.reload", &json!({})).unwrap();
    assert_eq!(p.snapshot()["virtual_refs"][0]["missing"], true);
    p.call("config.rollback", &json!({})).unwrap();
    assert_eq!(p.snapshot()["virtual_refs"][0]["missing"], true);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("config/virtual.toml")).unwrap(),
        entry
    );
}

#[test]
fn virtual_rename_preserves_managed_scene_wiring() {
    let (_dir, mut p) = init();
    let entry = "[[virtual_devices]]\nid='mix'\nname='Original'\nchannels=2\n";
    p.accept_virtuals(entry).unwrap();
    put(
        &mut p,
        "presets/voice.luau",
        r#"
        return {build=function(ctx)
            local g=ctx:graph()
            local fx=g:processor("fx",{device="Koe",uid="Koe_UID"})
            g:route("send","mic",fx.playback,{channels={{1,1}}})
            g:route("mix",fx.capture,g:virtual("mix"),{channels={{1,1}}})
            return g
        end}"#,
    );
    p.call("config.reload", &json!({})).unwrap();
    let mut graph = p.snapshot()["graph"].clone();
    graph["routes"][1]["nodes"] = json!([audiorouter::composite::Node::gain("mix_gain", -7.)]);
    let mut edit = graph.clone();
    edit["devices"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|d| d["name"] == "mix")
        .unwrap()["limiter"] = json!(true);
    p.call("scene.save", &json!({"id":"custom","overlay":edit}))
        .unwrap();
    p.call("scene.apply", &json!({"id":"custom"})).unwrap();
    let scene = p.call("scene.show", &json!({"id":"custom"})).unwrap();
    assert!(scene["overlay"]["limiters"].get("mix").is_none());
    assert_eq!(p.snapshot()["graph"], graph);
    let generation = p.snapshot()["selection_generation"].clone();
    p.accept_virtuals(&format!("{entry}limiter=true\n"))
        .unwrap();
    assert_eq!(p.snapshot()["selection_generation"], generation);
    assert_eq!(p.snapshot()["virtual_refs"][0]["limiter"], true);
    assert_eq!(p.snapshot()["graph"], graph);
    p.accept_virtuals(&entry.replace("Original", "Renamed"))
        .unwrap();
    assert_eq!(p.snapshot()["graph"], graph);
    assert_eq!(p.snapshot()["virtual_refs"][0]["name"], "Renamed");
}

#[test]
fn clearing_a_scene_value_preserves_other_saved_and_live_values() {
    let (_dir, mut p) = init();
    p.call("param.set", &json!({"set":{"pitch":2,"formant":3}}))
        .unwrap();
    p.call("scene.save", &json!({"id":"custom"})).unwrap();
    p.call("scene.apply", &json!({"id":"custom"})).unwrap();
    p.call("param.set", &json!({"set":{"pitch":4,"formant":5}}))
        .unwrap();
    let generation = p.snapshot()["selection_generation"].clone();
    for args in [
        json!({"id":"pitch","scene":"desk","selection_generation":generation}),
        json!({"id":"pitch","scene":"custom","selection_generation":0}),
        json!({"id":"pitch","scene":"custom"}),
    ] {
        assert!(p.call("scene.param_clear", &args).is_err());
    }
    p.call(
        "scene.param_clear",
        &json!({"id":"pitch","scene":"custom","selection_generation":generation}),
    )
    .unwrap();
    let scene = p.call("scene.show", &json!({"id":"custom"})).unwrap();
    assert!(scene["params"].get("pitch").is_none());
    assert_eq!(scene["params"]["formant"].as_f64(), Some(3.0));
    assert_eq!(p.snapshot()["params"]["pitch"].as_f64(), Some(0.0));
    assert_eq!(p.snapshot()["params"]["formant"].as_f64(), Some(5.0));
    let pitch = p.snapshot()["form"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == "pitch")
        .unwrap();
    assert_eq!(pitch["source"], "default");
    assert_eq!(pitch["saved"], false);
}

#[test]
fn role_override_persists_until_unbound_without_rewriting_devices() {
    let (dir, mut p) = init();
    let source = "[roles]\nstream='disconnected-id'\n";
    put(&mut p, "devices.toml", source);
    p.call("config.reload", &json!({})).unwrap();
    p.call("role.bind", &json!({"id":"stream","value":"out"}))
        .unwrap();
    let mut p = Policy::new(dir.path().join("config"), dir.path().join("state"));
    p.inventory(&json!({"all":[]})).unwrap();
    assert_eq!(
        p.snapshot()["configured_roles"]["stream"],
        "disconnected-id"
    );
    assert_eq!(p.snapshot()["role_overrides"]["stream"], "out");
    assert_eq!(p.snapshot()["roles"]["stream"], "out");
    p.call("role.unbind", &json!({"id":"stream"})).unwrap();
    assert_eq!(p.snapshot()["roles"]["stream"], "disconnected-id");
    assert!(p.snapshot()["role_overrides"].get("stream").is_none());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("config/devices.toml")).unwrap(),
        source
    );
}

#[test]
fn voice_owns_processor_intent_without_a_microphone() {
    let (_tmp, mut p) = init();
    p.inventory(&json!({"all":[]})).unwrap();
    let list = p.call("processor.list", &json!({})).unwrap();
    assert_eq!(list[0]["uid"], "Koe_UID");
    assert!(p.config().unwrap().routes.is_empty());
}

#[test]
fn duplicate_processor_ids_reject_reload_regardless_of_uid() {
    for uid in ["Other_UID", "Koe_UID"] {
        let (_dir, mut p) = init();
        let before = p.processors();
        put(
            &mut p,
            "presets/voice.luau",
            &r#"return {params={},build=function(ctx)
            local g=ctx:graph()
            g:processor("same",{device="Other",uid="FIRST"})
            g:processor("same",{device="Koe",uid="Koe_UID"})
            return g
        end}"#
                .replace("FIRST", uid),
        );
        let error = p.call("config.reload", &json!({})).unwrap_err();
        assert!(
            error.to_string().contains("duplicate processor id: same"),
            "{error}"
        );
        assert_eq!(p.processors(), before);
    }
}

#[test]
fn scene_edits_independent_mix_without_processor_send() {
    let (_dir, mut p) = init();
    put(
        &mut p,
        "presets/voice.luau",
        r#"return {params={},build=function(ctx)
        local g=ctx:graph()
        g:processor("fx",{device="Koe",uid="Koe_UID"})
        g:route("pc_mix","id:music","id:mix",{channels={{1,1}}})
        return g
    end}"#,
    );
    p.call("config.reload", &json!({})).unwrap();
    let mut graph = p.snapshot()["graph"].clone();
    graph["routes"][0]["to_channels"] = json!([2]);
    p.call("scene.save", &json!({"id":"independent","overlay":graph}))
        .unwrap();
    p.call("scene.apply", &json!({"id":"independent"})).unwrap();
    assert_eq!(p.snapshot()["processors"][0]["uid"], "Koe_UID");
    assert_eq!(p.snapshot()["routes"][0]["id"], "pc_mix");
    assert_eq!(
        p.snapshot()["graph"]["routes"][0]["to_channels"],
        json!([2])
    );
}

#[test]
fn processor_uids_are_unique_even_when_ids_differ() {
    let (_dir, mut p) = init();
    put(
        &mut p,
        "presets/voice.luau",
        r#"return {params={},build=function(ctx)
        local g=ctx:graph()
        g:processor("a",{device="one",uid="unit"})
        g:processor("b",{device="two",uid="unit"})
        return g
    end}"#,
    );
    let error = p.call("config.reload", &json!({})).unwrap_err();
    assert!(error.contains("duplicate processor UID"), "{error}");
}

#[test]
fn preset_delete_updates_catalog_and_restart_without_reloading_unrelated_edits() {
    for (op, missing) in [("preset.delete", false), ("settings.delete", true)] {
        let (dir, mut p) = init();
        let root = dir.path().join("config");
        let path = root.join("presets/record.luau");
        let listed = |p: &mut Policy| {
            p.call("preset.list", &json!({}))
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["id"] == "record")
        };
        let args = json!({"id":"record"});
        let graph = p.snapshot()["graph"].clone();
        assert!(listed(&mut p));
        std::fs::write(root.join("main.luau"), "invalid pending edit").unwrap();
        if missing {
            std::fs::remove_file(&path).unwrap();
        }
        p.call(op, &args).unwrap();
        assert!(!path.exists());
        assert!(!listed(&mut p));
        assert_eq!(p.snapshot()["graph"], graph);
        let mut restarted = Policy::new(root, dir.path().join("state"));
        restarted.inventory(&json!({"all":[]})).unwrap();
        assert_eq!(restarted.snapshot()["scene"], "desk");
        assert!(!listed(&mut restarted));
    }
}

#[test]
fn preset_delete_protects_pending_edits_and_referenced_presets() {
    let (dir, mut p) = init();
    let path = dir.path().join("config/presets/record.luau");
    std::fs::write(&path, "edited externally").unwrap();
    assert!(p.call("preset.delete", &json!({"id":"record"})).is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), "edited externally");
    assert!(p.call("preset.delete", &json!({"id":"voice"})).is_err());
    assert!(dir.path().join("config/presets/voice.luau").exists());
}

#[test]
fn composite_is_pinned_and_shared_without_registering_devices() {
    use sha2::{Digest, Sha256};
    let (_tmp, mut p) = init();
    let source = include_str!("../design/graph/voice.toml");
    let hash = format!("sha256:{:x}", Sha256::digest(source.as_bytes()));
    put(&mut p, "composites/voice-1.toml", source);
    put(
        &mut p,
        "presets/board.luau",
        &r#"
return {params={amount={type="number",default=3}},build=function(ctx,p)
 local g=ctx:graph({sample_rate=48000, buffer="auto"})
 local voice=g:composite("talk",{id="voice",revision=1,digest="HASH"},{pitch=g:bind("amount")})
 g:route("a","mic","phones",{channels={{1,1}},composite=voice})
 g:route("b","mic","stream",{channels={{1,1}},composite=voice})
 return g
end}
"#
        .replace("HASH", &hash),
    );
    put(
        &mut p,
        "main.luau",
        "return {select=function(ctx) return ctx:preset('board') end}",
    );
    p.call("config.reload", &json!({})).unwrap();
    p.call("preset.apply", &json!({"id":"board"})).unwrap();
    let config = p.config().unwrap();
    assert_eq!(config.routes.len(), 2);
    assert!(config.virtual_devices.is_empty());
    assert_eq!(config.routes[0].composite, config.routes[1].composite);
    assert_eq!(
        config.routes[0].composite.as_ref().unwrap().values["pitch"],
        3.
    );
    let mut edit = p.snapshot()["graph"].clone();
    edit["routes"][0]["nodes"] = json!([audiorouter::composite::Node::gain("talk_gain", -9.)]);
    p.call("scene.save", &json!({"id":"wired","overlay":edit}))
        .unwrap();
    let scene = p.call("scene.show", &json!({"id":"wired"})).unwrap();
    assert_eq!(scene["overlay"]["routes"][0]["composite_id"], "talk");
    assert!(scene["overlay"]["routes"][0].get("composite").is_none());
    p.call("scene.apply", &json!({"id":"wired"})).unwrap();
    assert_eq!(p.snapshot()["graph"], edit);
    p.call("param.set", &json!({"set":{"amount":4}})).unwrap();
    assert_eq!(
        p.snapshot()["graph"]["routes"][0]["nodes"][0]["gain_db"],
        json!(-9.0)
    );
    assert_eq!(
        p.config().unwrap().routes[0]
            .composite
            .as_ref()
            .unwrap()
            .values["pitch"],
        4.
    );
    p.call("preset.apply", &json!({"id":"board"})).unwrap();
    std::fs::write(
        _tmp.path().join("config/composites/voice-1.toml"),
        source.replace("-3.0", "-2.0"),
    )
    .unwrap();
    assert!(p.call("config.reload", &json!({})).is_err());
    assert_eq!(
        p.config().unwrap().routes[0].composite,
        config.routes[0].composite
    );
}

#[test]
fn library_fx_persist_only_on_scene_save_and_recheck_pins() {
    use sha2::{Digest, Sha256};
    let (tmp, mut p) = init();
    let source = include_str!("../design/graph/voice.toml");
    let digest = format!("sha256:{:x}", Sha256::digest(source.as_bytes()));
    put(&mut p, "composites/voice-1.toml", source);
    put(
        &mut p,
        "presets/dual.luau",
        &r#"
return {params={amount={type="number",default=2}},build=function(ctx,p)
 local g=ctx:graph({sample_rate=48000,buffer="auto"})
 local ref={id="voice",revision=1,digest="HASH"}
 g:output_fx("phones",g:composite("left",ref,{pitch=g:bind("amount")}))
 g:output_fx("stream",g:composite("right",ref,{}))
 g:route("one","mic","phones",{channels={{1,1}}})
 g:route("two","mic","stream",{channels={{1,1}}})
 return g
end}"#
            .replace("HASH", &digest),
    );
    put(
        &mut p,
        "main.luau",
        "return {select=function(ctx) return ctx:preset('dual') end}",
    );
    p.call("config.reload", &json!({})).unwrap();
    p.call("preset.apply", &json!({"id":"dual"})).unwrap();
    let edit = |pos: &str, index: usize, name: &str, pitch: i32| json!({"position":pos,"index":index,"from":"mic","to":(["phones","stream"][index]),"instance":name,"id":"voice","revision":1,"digest":digest,"values":{"pitch":pitch}});
    assert_eq!(p.config().unwrap().output_fx.len(), 2);
    let mut bad = edit("output", 1, "replace", 2);
    bad["digest"] = json!("wrong");
    assert!(p.call("composite.apply", &bad).is_err());
    p.call("composite.apply", &edit("input", 0, "shared", 1))
        .unwrap();
    p.call("composite.apply", &edit("input", 1, "shared", 1))
        .unwrap();
    p.call("composite.apply", &edit("input", 0, "shared", 4))
        .unwrap();
    assert_eq!(
        p.config().unwrap().routes[1]
            .composite
            .as_ref()
            .unwrap()
            .values["pitch"],
        4.
    );
    p.call("composite.apply", &edit("input", 0, "independent", 3))
        .unwrap();
    p.call("composite.apply", &edit("output", 1, "replace", 5))
        .unwrap();
    let mut graph = p.snapshot()["graph"].clone();
    graph["routes"][1]["mute"] = json!(true);
    p.call("scene.save", &json!({"id":"wet","overlay":graph}))
        .unwrap();
    let scene = p.call("scene.show", &json!({"id":"wet"})).unwrap();
    assert_eq!(scene["fx"]["outputs"]["stream"]["ref"]["digest"], digest);
    assert!(scene["fx"]["inputs"]["two"].get("definition").is_none());
    assert_eq!(scene["version"], 2);
    assert!(
        p.call("startup.set", &json!({"mode":"preset","id":"dual"}))
            .unwrap_err()
            .contains("live FX")
    );
    p.call("live.reset", &json!({})).unwrap();
    assert!(p.config().unwrap().routes[0].composite.is_some());
    let path = tmp.path().join("config/presets/dual.luau");
    let original = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("-- unrelated source change\n{original}")).unwrap();
    assert!(
        p.call("config.reload", &json!({}))
            .unwrap_err()
            .contains("live FX")
    );
    assert!(p.config().unwrap().routes[0].composite.is_some());
    p.call("live.reset", &json!({"reset_fx":true})).unwrap();
    assert!(p.config().unwrap().routes[0].composite.is_none());
    p.call("config.reload", &json!({})).unwrap();
    p.call("startup.set", &json!({"mode":"scene","id":"wet"}))
        .unwrap();
    drop(p);
    let mut p = Policy::new(tmp.path().join("config"), tmp.path().join("state"));
    p.inventory(&json!({"all":[]})).unwrap();
    assert_eq!(p.snapshot()["graph"], graph);
    p.call("composite.apply", &edit("output", 1, "replace", 3))
        .unwrap();
    p.call(
        "composite.apply",
        &json!({"position":"output","index":1,"from":"mic","to":"stream","reset":true}),
    )
    .unwrap();
    assert_eq!(p.snapshot()["graph"], graph);
    p.call("composite.apply", &edit("output", 0, "left", 6))
        .unwrap();
    p.call(
        "composite.apply",
        &json!({"position":"output","index":0,"from":"mic","to":"phones","reset":true}),
    )
    .unwrap();
    p.call("param.set", &json!({"set":{"amount":4}})).unwrap();
    assert_eq!(p.config().unwrap().output_fx["phones"].values["pitch"], 4.);
    p.call(
        "composite.apply",
        &json!({"position":"output","index":1,"from":"mic","to":"stream","remove":true}),
    )
    .unwrap();
    p.call("scene.save", &json!({"id":"single"})).unwrap();
    p.call("scene.apply", &json!({"id":"single"})).unwrap();
    assert_eq!(p.config().unwrap().output_fx.len(), 1);
}

#[test]
fn static_output_fx_require_a_new_loader_and_a_pinned_scene_cannot_go_dry() {
    let (tmp, mut p) = init();
    let source = include_str!("../design/graph/voice.toml");
    put(&mut p, "composites/voice-1.toml", source);
    put(
        &mut p,
        "main.luau",
        "return {select=function(ctx) return ctx:preset('record') end}",
    );
    p.call("config.reload", &json!({})).unwrap();
    let d: audiorouter_core::composite::Definition = toml::from_str(source).unwrap();
    let graph = json!({"engine":{"sample_rate":48000},"routes":[{"from":"mic","to":"phones","from_channels":[1],"to_channels":[1]}],"output_fx":{"phones":{"id":"post","definition":d,"values":{"pitch":3.0}}}});
    p.call("preset.create", &json!({"graph":graph,"id":"post"}))
        .unwrap();
    let path = tmp.path().join("config/presets/post.toml");
    let source = std::fs::read_to_string(&path).unwrap();
    let mut saved: serde_json::Value = toml::from_str(&source).unwrap();
    assert_eq!(saved["version"], 2);
    assert!(saved["graph"]["output_fx"]["phones"]["ref"]["digest"].is_string());
    p.call("config.reload", &json!({})).unwrap();
    p.call("preset.apply", &json!({"id":"post"})).unwrap();
    assert_eq!(p.config().unwrap().output_fx["phones"].id, "post");
    let mut legacy = graph.clone();
    legacy.as_object_mut().unwrap().remove("output_fx");
    assert!(
        p.call("preset.update", &json!({"id":"post","graph":legacy}))
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    p.call("scene.save", &json!({"id":"post_scene"})).unwrap();
    let scene = p.call("scene.show", &json!({"id":"post_scene"})).unwrap();
    assert_eq!(scene["version"], 2);
    assert_eq!(scene["required_output_fx"]["phones"]["id"], "post");
    p.call("scene.apply", &json!({"id":"post_scene"})).unwrap();
    saved["version"] = json!(1);
    std::fs::write(&path, toml::to_string(&saved).unwrap()).unwrap();
    assert!(p.call("config.reload", &json!({})).is_err());
    saved["graph"].as_object_mut().unwrap().remove("output_fx");
    std::fs::write(&path, toml::to_string(&saved).unwrap()).unwrap();
    assert!(p.call("config.reload", &json!({})).is_err());
    assert_eq!(p.config().unwrap().output_fx["phones"].id, "post");
}

#[test]
fn disconnected_input_keeps_scene_and_restores_saved_device() {
    let (_tmp, mut p) = init();
    put(&mut p, "main.luau", "return {}");
    put(
        &mut p,
        "presets/single.luau",
        r#"
        return {scene_only=true,params={mic={type="device",direction="input",default="mic",
          disconnected="@none",choices={{id="@none",label="None"}}}},
          build=function(ctx,p)
            local g=ctx:graph({})
            g:route("music","id:music","id:out",{channels={{1,1}}})
            if p.mic~="@none" then g:route("send","id:"..p.mic,"id:out",{channels={{1,1}}}) end
            return g
          end}
    "#,
    );
    p.call("config.reload", &json!({})).unwrap();
    p.call("preset.apply", &json!({"id":"single"})).unwrap();
    let mut graph = p.snapshot()["graph"].clone();
    graph["node_patch"] = json!(true);
    p.call("scene.save", &json!({"id":"saved","overlay":graph}))
        .unwrap();
    p.call("scene.apply", &json!({"id":"saved"})).unwrap();
    assert!(
        !p.snapshot()["presets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"] == "single")
    );
    p.inventory(&json!({"all":[]})).unwrap();
    assert_eq!(p.snapshot()["params"]["mic"], "@none");
    assert_eq!(p.snapshot()["routes"].as_array().unwrap().len(), 1);
    p.call("scene.save", &json!({"id":"saved","overwrite":true}))
        .unwrap();
    p.inventory(&json!({"all":[{"name":"Mic","id":"mic","maxInputChannels":1}]}))
        .unwrap();
    assert_eq!(p.snapshot()["params"]["mic"], "mic");
    assert_eq!(p.snapshot()["routes"].as_array().unwrap().len(), 2);
}
