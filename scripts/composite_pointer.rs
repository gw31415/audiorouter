//! Staged by test-composite-pointer.py with GPUI test support.
use super::*;
use ::core::prelude::v1::test;

fn center(cx: &mut VisualTestContext, id: &'static str) -> Point<Pixels> {
    cx.update(|w, app| w.draw(app).clear());
    cx.debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"))
        .center()
}
fn click(cx: &mut VisualTestContext, id: &'static str) {
    let p = center(cx, id);
    cx.simulate_mouse_move(p, None, Modifiers::default());
    cx.simulate_click(p, Modifiers::default());
}
fn drag(cx: &mut VisualTestContext, start: Point<Pixels>, end: Point<Pixels>) {
    cx.simulate_mouse_move(start, None, Modifiers::default());
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
}

#[gpui::test]
fn wire_and_move_gain(cx: &mut TestAppContext) {
    let (tx, rx) = mpsc::sync_channel(24);
    let (updates, events) = async_channel::bounded(4);
    let connection = Connection {
        tx,
        updates,
        events,
        visible: Arc::new(AtomicBool::new(true)),
    };
    let (ui, cx) = cx.add_window_view(move |w, cx: &mut Context<Dashboard>| {
        let mut app = Dashboard::new(w, cx, connection, None, Default::default(), 1.);
        let mut graph = audiorouter::library::parse(audiorouter::library::EXAMPLE).unwrap();
        graph.nodes.clear();
        graph.edges.clear();
        graph.controls.clear();
        app.setup_test_graph(graph, w, cx);
        app
    });
    cx.update(|_, app| {
        ui.update(app, |d, cx| {
            d.internal_menu_choice(&json!({"target":{"path":[],"id":""},"op":"gain"}), cx)
        })
    });
    let input = center(cx, "draft-port:true:$in");
    let gain = center(cx, "draft-port:false:gain1");
    assert!(input.x < gain.x);
    drag(cx, input, gain);
    cx.update(|_, app| {
        assert_eq!(
            ui.read(app)
                .internal
                .as_ref()
                .unwrap()
                .edit
                .root()
                .edges
                .len(),
            1
        )
    });
    click(cx, "draft-port:true:gain1");
    click(cx, "draft-port:false:$out");
    cx.update(|_, app| {
        assert_eq!(
            ui.read(app).internal.as_ref().unwrap().edit.validate(),
            Ok(0)
        )
    });
    cx.update(|_, app| {
        ui.update(app, |d, cx| {
            d.internal_menu_choice(&json!({"target":{"path":[]},"op":"undo"}), cx)
        })
    });
    cx.update(|_, app| {
        assert!(
            ui.read(app)
                .internal
                .as_ref()
                .unwrap()
                .edit
                .validate()
                .is_err()
        )
    });
    cx.update(|_, app| {
        ui.update(app, |d, cx| {
            d.internal_menu_choice(&json!({"target":{"path":[]},"op":"redo"}), cx)
        })
    });
    let start = center(cx, "draft-card:gain1");
    let end = start + point(px(10.), px(35.));
    let offset = point(px(0.), px(30.));
    drag(cx, start - offset, end - offset);
    let moved = center(cx, "draft-card:gain1");
    assert!((moved.y - end.y).abs() < px(2.), "{start:?} -> {moved:?}");
    cx.update(|_, app| {
        ui.update(app, |d, cx| {
            d.internal_menu_choice(&json!({"target":{"path":[],"id":""},"op":"align"}), cx)
        })
    });
    assert_eq!(center(cx, "draft-card:gain1"), start);
    cx.update(|_, app| {
        assert_eq!(
            ui.read(app).internal.as_ref().unwrap().edit.validate(),
            Ok(0)
        )
    });
    for (op, _, _) in rx.try_iter() {
        assert_eq!(op, "refresh");
    }
}

#[gpui::test]
fn wire_patch_devices_and_move_selection(cx: &mut TestAppContext) {
    let (tx, _rx) = mpsc::sync_channel(24);
    let (updates, events) = async_channel::bounded(4);
    let connection = Connection {
        tx,
        updates,
        events,
        visible: Arc::new(AtomicBool::new(true)),
    };
    let (ui, cx) = cx.add_window_view(move |w, cx: &mut Context<Dashboard>| {
        let mut app = Dashboard::new(w, cx, connection, None, Default::default(), 1.);
        let mut graph = audiorouter::library::parse(audiorouter::library::EXAMPLE).unwrap();
        graph.nodes.clear();
        graph.edges.clear();
        graph.controls.clear();
        let port = |id: &str| audiorouter::composite::Port {
            id: id.into(),
            channels: 1,
        };
        graph.inputs = vec![port("mic"), port("app")];
        graph.outputs = vec![port("monitor"), port("send")];
        app.setup_test_graph(graph.clone(), w, cx);
        let s = app.internal.as_mut().unwrap();
        s.live = Some(internal::LivePatch::default());
        s.edit = crate::composite_edit::Editor::new_patch(graph);
        app
    });
    cx.update(|_, app| {
        ui.update(app, |d, cx| {
            d.internal_menu_choice(&json!({"target":{"path":[],"id":""},"op":"gain"}), cx)
        })
    });
    cx.update(|_, app| {
        ui.update(app, |d, cx| {
            d.internal_menu_choice(&json!({"target":{"path":[],"id":""},"op":"mix"}), cx)
        })
    });
    click(cx, "draft-port:true:$in:mic");
    click(cx, "draft-port:false:gain1");
    click(cx, "draft-port:true:$in:app");
    click(cx, "draft-port:false:mix1");
    let gain = center(cx, "draft-port:true:gain1");
    let mix = center(cx, "draft-port:false:mix1");
    drag(cx, gain, mix);
    click(cx, "draft-port:true:mix1");
    click(cx, "draft-port:false:$out:send");
    cx.update(|_, app| {
        let d = ui.read(app).internal.as_ref().unwrap().edit.root();
        assert_eq!(d.edges.len(), 4);
        assert_eq!(d.edges[0].from, ["$in", "mic"]);
        assert_eq!(d.edges[1].from, ["$in", "app"]);
        assert_eq!(d.edges[3].to, ["$out", "send"]);
    });
    let grip = center(cx, "draft-card:gain1") - point(px(0.), px(30.));
    cx.simulate_click(grip, Modifiers::default());
    let a = center(cx, "draft-card:gain1");
    let b = center(cx, "draft-card:mix1");
    cx.simulate_click(
        b,
        Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    cx.update(|_, app| {
        assert_eq!(
            ui.read(app)
                .internal
                .as_ref()
                .unwrap()
                .layout
                .draft_selection
                .len(),
            2
        )
    });
    let delta = point(px(12.), px(21.));
    drag(cx, grip, grip + delta);
    assert!((center(cx, "draft-card:gain1").y - a.y - delta.y).abs() < px(2.));
    assert!((center(cx, "draft-card:mix1").y - b.y - delta.y).abs() < px(2.));

    cx.update(|_, app| {
        ui.update(app, |d, cx| {
            d.internal_menu_choice(&json!({"target":{"path":[],"id":"gain1"},"op":"group"}), cx)
        })
    });
    let first = center(cx, "draft-port:false:nested1:in1");
    let second = center(cx, "draft-port:false:nested1:in2");
    assert!(second.y - first.y > px(26.));
    cx.update(|_, app| {
        ui.update(app, |d, cx| {
            d.internal_menu_choice(&json!({"target":{"path":[],"id":""},"op":"align"}), cx)
        })
    });
    assert!(center(cx, "draft-port:true:$in:app").x < center(cx, "draft-port:false:nested1:in2").x);
    click(cx, "draft-card:nested1");
    cx.update(|_, app| {
        ui.update(app, |d, cx| {
            d.internal_menu_choice(
                &json!({"target":{"path":[],"id":"nested1"},"op":"expand"}),
                cx,
            )
        })
    });
    cx.update(|_, app| {
        let d = ui.read(app).internal.as_ref().unwrap().edit.root();
        assert_eq!(d.nodes.len(), 2);
        assert!(d.nodes.iter().all(|node| node.composite.is_none()));
        assert_eq!(d.edges.len(), 4);
        assert!(d.edges.iter().any(|edge| edge.to == ["$out", "send"]));
    });
}

#[gpui::test]
fn ordinary_patchbay_contains_gain_without_a_mode_switch(cx: &mut TestAppContext) {
    let (tx, rx) = mpsc::sync_channel(32);
    let (updates, events) = async_channel::bounded(4);
    let connection = Connection {
        tx,
        updates,
        events,
        visible: Arc::new(AtomicBool::new(true)),
    };
    let (ui,cx)=cx.add_window_view(move|w,cx:&mut Context<Dashboard>|{
        let mut app=Dashboard::new(w,cx,connection,None,Default::default(),1.);
        let rows=json!([
            {"id":"send","from":"mic","to":"koe","mute":false,"from_channels":[1],"to_channels":[1]},
            {"id":"return","from":"koe","to":"phones","nodes":[audiorouter::composite::Node::gain("gain_return",10.5)],"mute":false,"from_channels":[1,1],"to_channels":[1,2]}
        ]);
        let graph=json!({"routes":rows,"engine":{"sample_rate":48000,"buffer_size":15}});
        app.state.status=json!({"ok":true,"revision":18,"data":{"inventory_generation":1,"running":true,"graph":graph,
            "runtime":{"state":"running"},"snapshot":{"routes":rows,"selection_generation":4,"preset":"voice","graph":graph,
            "processors":[{"id":"voice_fx","device":"koe","uid":"Koe_UID","pitch":0,"formant":1.5,"bindings":{"pitch":"pitch","formant":"formant"}}],
            "form":[{"id":"pitch","type":"number","label":"Pitch","value":0,"step":0.1},{"id":"formant","type":"number","label":"Formant","value":1.5,"step":0.1}],"view":{"options":{"compact":true},"children":[{"id":"main","children":[{"kind":"graph","id":"patchbay"}]}]}}}});
        app.state.devices=json!({"all":[
            {"id":"mic","name":"TASCAM","maxInputChannels":1},
            {"id":"phones","name":"Headphones","maxOutputChannels":2},
            {"id":"koe","name":"Koe","maxInputChannels":1,"maxOutputChannels":1}]});
        app
    });
    let gain = center(cx, "node:gain_return");
    assert!(cx.debug_bounds("draft-wires").is_none());
    assert!(cx.debug_bounds("arrow:0").is_none());
    assert!(cx.debug_bounds("arrow:1").is_none());
    let k = center(cx, "device:koe");
    let phones = center(cx, "device:phones");
    assert!(k.x < gain.x && gain.x < phones.x);
    center(cx, "quick:node:gain_return:node:gain_return:gain");
    center(cx, "quick:device:koe:pitch");
    center(cx, "quick:device:koe:formant");
    cx.update(|w,app|ui.update(app,|d,cx|{
        let s=d.internal.as_ref().unwrap();
        let segments=s.edit.root().edges.iter().filter(|e|e.from[0]=="gain_return"||e.to[0]=="gain_return").collect::<Vec<_>>();
        assert_eq!(segments.len(),2);
        let menu=d.context_menu(&ActionSpec::Focus(1),true);
        for edge in segments{
            let part=d.segment_menu(&edge.id,true);
            assert_eq!(part["items"],menu["items"]);
            assert_eq!(part["target"]["segment"],edge.id);
        }
        for _ in 0..30 {
            d.native_event(&json!({"canvasEdit":"selectAll"}),w,cx);
            assert!(d.layout.selected().contains("node:gain_return"));
            assert!(d.layout.selected().contains("device:koe"));
        }
        d.clear_nodes();
        assert!(d.node_context(&ActionSpec::Device("node:gain_return".into()),cx));
        let menu=d.internal.as_mut().unwrap().menu.take().unwrap();
        assert!(list(&menu["items"]).iter().any(|i|i["op"]=="publish:0" && i["checked"]==false));
    }));
    for card in ["node:gain_return", "device:koe"] {
        let pos = center(cx, card) - point(px(0.), px(40.));
        cx.simulate_click(
            pos,
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
    }
    cx.update(|w, app| {
        ui.update(app, |d, cx| {
            let m = d.context_menu(&ActionSpec::Panel(""), false);
            assert!(
                list(&m["items"]).iter().any(|i| i["op"] == "fold-combine"),
                "{m}"
            );
            d.context_event(&json!({"op":"fold-combine","target":m["target"]}), w, cx);
        })
    });
    center(cx, "fold:1");
    cx.update(|w,app|ui.update(app,|d,cx|{
        let m=d.context_menu(&ActionSpec::Device("fold:1".into()),false);
        assert!(list(&m["items"]).iter().any(|i|i["op"]=="fold-register"));
        assert!(list(&m["items"]).iter().any(|i|i["op"]=="boundary:0"),"{m}");
        let root=d.internal.as_ref().unwrap().edit.root();
        let digest=audiorouter::library::digest(&json!(root).to_string());
        d.register_patch(&json!({"name":"monitor_voice","selection":{"members":d.layout.members(1),"revision":18,"digest":digest}}),cx);
        d.context_event(&json!({"op":"fold-remove","target":m["target"]}),w,cx);
    }));
    let (_, args, _) = rx
        .try_iter()
        .find(|(op, _, _)| op == "local.register")
        .unwrap();
    let portable = audiorouter::library::parse_device(strval(&args["file"]["source"])).unwrap();
    assert_eq!(portable.nodes.len(), 2);
    let gain = center(cx, "node:gain_return");
    cx.update(|w,app|ui.update(app,|d,cx|{
        let uid="node:gain_return";
        d.internal_action(json!({"op":"edit","id":"gain_return"}),cx);
        let form=&d.forms_state()["device_settings"];
        assert_eq!(form["target"],uid);
        assert_eq!(d.layout.active_card(),Some(uid));
        let row=list(&form["rows"]).iter().find(|r|r["uid"]==uid).unwrap();
        let mut event=json!({"window":"device_settings","serial":form["serial"],"op":"node.rename","value":{"uid":uid,"revision":row["revision"],"_previous":row["name"],"values":{"name":"モニター"}}});
        d.forms_event(&event,w,cx);
        let catalog=d.device_inventory();
        assert!(list(&catalog["rows"]).iter().any(|r|r["uid"]==uid && r["name"]=="モニター"));
        for op in ["blur","close"]{
            event["op"]=json!(op);
            d.forms_event(&event,w,cx);
            assert!(d.layout.active_card().is_none() && d.layout.selected().is_empty());
        }
    }));
    cx.update(|_, app| {
        ui.update(app, |d, _| {
            let catalog = d.device_inventory();
            let target = list(&catalog["rows"])
                .iter()
                .find(|v| v["uid"] == "node:gain_return")
                .unwrap();
            d.request_publication(target, &json!({"published":true,"port":"out"}), 44)
                .unwrap();
        })
    });
    let (_, args, rev) = rx
        .try_iter()
        .find(|(op, _, _)| op == "local.publish")
        .unwrap();
    let mut order = vec![];
    let reply = internal::publish(&args, rev, |op, v, rev| {
        order.push(op.to_owned());
        match op {
            "virtual.create" => {
                assert_eq!(v["published"], false);
                assert_eq!(rev, 18);
                Ok(json!({"data":[{"id":v["id"],"published":false,"uid":"test"}],"revision":19}))
            }
            "status" => {
                let mut s = args["snapshot"].clone();
                s["selection_generation"] = json!(5);
                Ok(json!({"revision":19,"data":{"snapshot":s,"inventory_generation":2}}))
            }
            "graph.apply" => {
                assert_eq!(rev, 19);
                assert_eq!(v["selection_generation"], 5);
                assert_eq!(v["graph"]["routes"][2]["to"], "id:coreaudio:test");
                Err("conflict".to_owned())
            }
            "virtual.remove" => {
                assert_eq!(v["uid"], "test");
                Ok(json!({}))
            }
            _ => panic!("unexpected {op}"),
        }
    });
    assert!(reply.is_err());
    assert_eq!(
        order,
        ["virtual.create", "status", "graph.apply", "virtual.remove"]
    );
    let grip = gain - point(px(0.), px(40.));
    drag(cx, grip, grip + point(px(0.), px(34.)));
    assert!((center(cx, "node:gain_return").y - gain.y) > px(29.));
    cx.simulate_click(point(px(8.), px(8.)), Modifiers::default());
    cx.update(|_, app| {
        let dashboard = ui.read(app);
        assert!(
            dashboard
                .internal
                .as_ref()
                .unwrap()
                .layout
                .draft_selection
                .is_empty()
        );
        let catalog = dashboard.device_inventory();
        for kind in ["gain", "koe", "nested"] {
            assert!(
                list(&catalog["kinds"])
                    .iter()
                    .any(|d| d["id"] == kind && d["create"] == "processing")
            );
        }
        assert!(
            list(&catalog["rows"])
                .iter()
                .any(|d| d["uid"] == "node:gain_return" && d["hasSettings"] == true)
        );
    });
    cx.update(|_, app| {
        ui.update(app, |d, cx| {
            for _ in 0..2 {
                d.add_processing("koe", None, "", cx);
            }
            let catalog = d.device_inventory();
            let rows = list(&catalog["rows"]);
            assert!(
                rows.iter()
                    .any(|r| r["uid"] == "node:koe1" && r["name"] == "Koe 1")
            );
            assert!(
                rows.iter()
                    .any(|r| r["uid"] == "node:koe2" && r["name"] == "Koe 2")
            );
        })
    });
    let q = center(cx, "quick:node:koe2:node:koe2:pitch");
    let f = center(cx, "quick:node:koe2:node:koe2:formant");
    assert!(q.x < f.x && q.y == f.y);
    drag(cx, f, f + point(px(0.), px(15.)));
    cx.update(|_, app| {
        let s = ui.read(app).internal.as_ref().unwrap();
        assert!(s.edit.settings("koe2")[1]["value"].as_f64().unwrap() < 0.);
        assert_eq!(s.edit.settings("koe2")[0]["value"], 0.);
    });
    cx.simulate_event(MouseDownEvent {
        position: f, button: MouseButton::Left, modifiers: Modifiers::default(),
        click_count: 2, first_mouse: false,
    });
    cx.simulate_mouse_up(f, MouseButton::Left, Modifiers::default());
    cx.update(|_, app| {
        assert_eq!(ui.read(app).internal.as_ref().unwrap().edit.settings("koe2")[1]["value"], 0.);
    });
    drag(cx, q, q - point(px(0.), px(15.)));
    cx.update(|_, app| {
        ui.update(app, |d, cx| {
            let s = d.internal.as_ref().unwrap();
            assert_eq!(s.edit.settings("koe1")[0]["value"], 0.0);
            assert!(s.edit.settings("koe2")[0]["value"].as_f64().unwrap() > 0.);
            for id in ["koe2", "koe1"] {
                d.internal_action(json!({"op":"delete","id":id}), cx);
            }
        })
    });
    rx.try_iter().for_each(drop);
    cx.update(|_, app| ui.update(app, |d, cx| d.add_processing("mix", None, "", cx)));
    center(cx, "node:mix1");
    let source = center(cx, "source:device:mic");
    let dest = center(cx, "sink:node:mix1");
    drag(cx, source, dest);
    cx.update(|_, app| {
        let s = ui.read(app).internal.as_ref().unwrap();
        assert!(s.inline());
        assert!(s.edit.root().edges.iter().any(|e| e.to[0] == "mix1"));
    });
    assert!(!rx.try_iter().any(|(op, _, _)| op == "local.patch_apply"));
    let out = center(cx, "source:node:mix1");
    let sink = center(cx, "sink:device:phones");
    drag(cx, out, sink);
    let (_, args, rev) = rx
        .try_iter()
        .find(|(op, _, _)| op == "local.patch_apply")
        .expect("completed branch should apply");
    assert_eq!(rev, 18);
    assert_eq!(args["graph"]["routes"].as_array().unwrap().len(), 3);
}

#[gpui::test]
fn fixed_effect_rename_persists_without_changing_the_endpoint(cx: &mut TestAppContext) {
    let (tx, rx) = mpsc::sync_channel(32);
    let (updates, events) = async_channel::bounded(4);
    let connection = Connection { tx, updates, events, visible: Arc::new(AtomicBool::new(true)) };
    let (ui, cx) = cx.add_window_view(move |w, cx: &mut Context<Dashboard>| {
        let mut d = Dashboard::new(w,cx,connection,None,Default::default(),1.);
        d.state.status = json!({"ok":true,"revision":18,"data":{"snapshot":{"processors":[]}}});
        d.state.devices = json!({"all":[{"id":"coreaudio:Koe_UID","uid":"Koe_UID","name":"Koe"}],
            "providers":[{"id":"dev.amas.koe","name":"Koe","transport":"fixed","declarationHash":"owner",
            "kinds":[{"id":"voice","title":"Koe","uid":"Koe_UID"}],
            "devices":[{"uid":"Koe_UID","name":"Koe","revision":0,"kind":"voice","active":true}]}]});
        d
    });
    cx.update(|w,app|ui.update(app, |d,cx| {
        let key = "device:coreaudio:Koe_UID";
        d.open_device_settings(key.into(),"Koe_UID".into(),cx);
        let form = &d.forms_state()["device_settings"];
        assert_eq!(form["rows"][0]["renameOp"], "node.rename");
        let e = json!({"window":"device_settings","serial":form["serial"],"op":"node.rename",
          "value":{"uid":"Koe_UID","revision":0,"provider":"dev.amas.koe","_kind":"voice",
          "_previous":"Koe","_declaration":"owner","values":{"name":"配信用ボイス"}}});
        d.forms_event(&e,w,cx);
        assert_eq!(d.forms_state()["device_settings"]["rows"][0]["name"], "配信用ボイス");
        let (op, saved, _) = rx.try_recv().unwrap();
        assert_eq!(op,"local.save_layout");
        d.layout = patchbay::Layout::decode(&saved).0;
        assert_eq!(d.card_name(key,"Koe"),"配信用ボイス");
        assert_eq!(d.state.devices["all"][0]["name"],"Koe");
        d.forms_event(&e,w,cx);
        assert!(d.forms_state()["device_settings"]["reply"]["error"].is_string());
        assert!(rx.try_recv().is_err());
    }));
}

#[gpui::test]
fn name_each_device_from_the_add_form(cx: &mut TestAppContext) {
    let (tx, rx) = mpsc::sync_channel(32);
    let (updates, events) = async_channel::bounded(4);
    let connection = Connection {
        tx,
        updates,
        events,
        visible: Arc::new(AtomicBool::new(true)),
    };
    let (ui,cx)=cx.add_window_view(move|w,cx:&mut Context<Dashboard>|{
        let mut app=Dashboard::new(w,cx,connection,None,Default::default(),1.);
        let rows=json!([
            {"id":"send","from":"mic","to":"koe","mute":false,"from_channels":[1],"to_channels":[1]},
            {"id":"return","from":"koe","to":"test-headphones","bindings":{"nodes":{"gain_return":"monitor_db"}},"nodes":[audiorouter::composite::Node::gain("gain_return",10.5)],"mute":false,"from_channels":[1,1],"to_channels":[1,2]}
        ]);
        let graph=json!({"routes":rows,"engine":{"sample_rate":48000,"buffer_size":15}});
        app.state.status=json!({"ok":true,"revision":18,"data":{"inventory_generation":1,"running":true,"graph":graph,
            "runtime":{"state":"running"},"snapshot":{"routes":rows,"selection_generation":4,"preset":"voice","graph":graph,
            "processors":[{"id":"voice_fx","device":"koe","uid":"Koe_UID","pitch":0,"formant":1.5,"bindings":{"pitch":"pitch","formant":"formant"}}],
            "form":[{"id":"monitor_db","type":"number","visible":false,"value":10.5,"step":0.5},{"id":"pitch","type":"number","label":"Pitch","value":0,"step":0.1},{"id":"formant","type":"number","label":"Formant","value":1.5,"step":0.1}],"view":{"options":{"compact":true},"children":[{"id":"main","children":[{"kind":"graph","id":"patchbay"}]}]}}}});
        app.state.devices=json!({"all":[
            {"id":"mic","name":"TASCAM","maxInputChannels":1},
            {"id":"test-headphones","name":"Headphones","maxOutputChannels":2},
            {"id":"koe","name":"Koe","maxInputChannels":1,"maxOutputChannels":1}]});
        app
    });
    center(cx, "node:gain_return");
    center(cx, "quick:node:gain_return:monitor_db");
    cx.update(|w, app| ui.update(app, |d, cx| {
        assert!(d.forms_tool("virtuals",cx));
        let state=d.forms_state();
        let form=&state["virtuals"];
        for (kind, label) in [("gain","配信"),("gain","モニター"),("koe","話し声"),("koe","歌声"),("gain","")] {
            let k=list(&form["kinds"]).iter().find(|k|k["key"]==json!(["local",kind])).unwrap();
            assert_eq!(k["createFields"][0]["key"],"name");
            d.forms_event(&json!({"window":"virtuals","serial":form["serial"],"op":"processing",
                "value":{"kind":kind,"values":{"name":label}}}), w,cx);
            let n=d.internal.as_ref().unwrap().edit.root().nodes.last().unwrap();
            if label.is_empty() {assert!(d.node_title(n).starts_with("Gain"));}
            else {assert_eq!(d.node_title(n),label);}
        }
        let layout=rx.try_iter().filter(|r|r.0=="local.save_layout").last().unwrap().1;
        d.layout=patchbay::Layout::decode(&layout).0;
        for name in ["配信","モニター","話し声","歌声"] {
            assert!(list(&d.device_inventory()["rows"]).iter().any(|r|r["name"]==name));
        }
    }));
}
