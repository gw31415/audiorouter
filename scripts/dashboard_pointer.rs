//! Staged by test-dashboard-pointer.py. Uses a real Dashboard render tree,
//! synthetic inventory, and an in-memory command recipient instead of IPC.
use super::*;
use ::core::prelude::v1::test;

fn window(
    cx: &mut TestAppContext,
) -> (
    Entity<Dashboard>,
    &mut VisualTestContext,
    mpsc::Receiver<Request>,
) {
    let (tx, rx) = mpsc::sync_channel(24);
    let (view, cx) = cx.add_window_view(move |w,cx:&mut Context<Dashboard>| {
        let keyboard=cx.focus_handle();
        keyboard.focus(w);
        let graph=json!({"routes":[
            {"from":"mic","to":"koe","mute":false,"from_channels":[1],"to_channels":[1]},
            {"from":"koe","to":"phones","nodes":[audiorouter::composite::Node::gain("gain_return",-12.)],"mute":false,"from_channels":[1,1],"to_channels":[1,2]}
        ]});
        let devices=json!({"all":[
            {"id":"mic","name":"Headset","groupId":"mic","maxInputChannels":1},
            {"id":"phones","name":"Headset","groupId":"mic","maxOutputChannels":2},
            {"id":"koe","name":"Koe","groupId":"koe","maxInputChannels":1,"maxOutputChannels":1}
        ]});
        let status=json!({"ok":true,"revision":18,"data":{
            "graph":graph,"inventory_generation":3,
            "runtime":{"state":"running"},"snapshot":{
                "routes":[{"id":"send","from":"mic","to":"koe","from_channels":[1],"to_channels":[1],"mute":false},{"id":"return","from":"koe","to":"phones","from_channels":[1,1],"to_channels":[1,2],"mute":false,"nodes":graph["routes"][1]["nodes"]}],"selection_generation":4,"preset":"voice","graph":graph,
                "processors":[{"id":"voice_fx","device":"koe","uid":"Koe_UID"}],
                "view":{"options":{"compact":true},"children":[{"id":"main","children":[{"kind":"graph","id":"patchbay"}]}]}
            }
        }});
        let (updates,events)=async_channel::bounded(4);
        let connection=Connection{tx,updates,events,visible:Arc::new(AtomicBool::new(true))};
        let mut app=Dashboard::new(w,cx,connection,None,Default::default(),1.);
        app.state=State{status,devices,meters:Value::Null,logs:Value::Null,draft:Value::Null};
        app
    });
    cx.update(|w, cx| w.draw(cx).clear());
    while let Ok(request) = rx.try_recv() {
        assert_eq!(request.0, "local.save_layout");
    }
    (view, cx, rx)
}
fn route_action(v: &Entity<Dashboard>, cx: &mut VisualTestContext, i: usize, op: &str) {
    cx.update(|w, app| {
        v.update(app, |ui, cx| {
            let menu = ui.context_menu(&ActionSpec::Focus(i), true);
            ui.context_event(&json!({"target":menu["target"],"op":op}), w, cx);
        })
    });
}
fn center(cx: &mut VisualTestContext, id: &'static str) -> Point<Pixels> {
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"));
    let p = bounds.center();
    cx.simulate_mouse_move(p, None, Modifiers::default());
    p
}
fn click(cx: &mut VisualTestContext, id: &'static str) {
    let p = center(cx, id);
    cx.simulate_click(p, Modifiers::default());
}
fn inspector(cx: &mut VisualTestContext) -> VisualTestContext {
    cx.update(|w, app| w.draw(app).clear());
    cx.run_until_parked();
    let handle = cx
        .windows()
        .into_iter()
        .find(|h| h.downcast::<view::tools::Inspector>().is_some())
        .expect("independent inspector");
    let mut panel = VisualTestContext::from_window(handle, cx);
    panel.update(|w, app| w.draw(app).clear());
    panel
}
fn attach_koe(v: &Entity<Dashboard>, cx: &mut VisualTestContext) {
    v.update(cx, |ui, cx| {
        ui.state.devices["all"][2]["uid"] = json!("Koe_UID");
        ui.state.devices["providers"] = json!([{
            "id":"koe","devices":[{"uid":"Koe_UID","kind":"voice"}],
            "kinds":[{"id":"voice","update":"voice.update","settings":[{"key":"pitch"}]}]
        }]);
        cx.notify();
    });
    cx.update(|w, app| w.draw(app).clear());
}
fn assert_settings(ui: &Dashboard, key: &str, page: &str, target: &str) -> u64 {
    assert_eq!(ui.layout.active_card(), Some(key));
    let forms = ui.forms_state();
    assert_eq!(forms["device_settings"]["page"], page);
    assert_eq!(forms["device_settings"]["target"], target);
    forms["device_settings"]["serial"].as_u64().unwrap()
}
#[gpui::test]
fn click_processor(cx: &mut TestAppContext) {
    let (v, cx, _rx) = window(cx);
    attach_koe(&v, cx);
    click(cx, "device:koe");
    cx.update(|_, app| assert_settings(v.read(app), "device:koe", "device_settings", "Koe_UID"));
}
#[gpui::test]
fn click_device(cx: &mut TestAppContext) {
    let (v, cx, _rx) = window(cx);
    v.update(cx, |ui, cx| {
        ui.state.devices["all"][1]["uid"] = json!("headphones");
        ui.state.devices["all"][1]["physical"] = json!(true);
        ui.state.status["data"]["graph"]["devices"] =
            json!([{"name":"phones","device":"id:phones","limiter":false}]);
        cx.notify();
    });
    cx.update(|w, app| w.draw(app).clear());
    click(cx, "device:mic");
    cx.update(|_, app| assert_settings(v.read(app), "device:mic", "card_settings", "device:mic"));
}
#[gpui::test]
fn click_settings(cx: &mut TestAppContext) {
    let (v, cx, _rx) = window(cx);
    click(cx, "•••");
    cx.update(|_, app| assert_eq!(v.read(app).popup, "more"));
}
#[gpui::test]
fn path_menu_emits_one_mute(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    route_action(&v, cx, 1, "mute");
    let (op, args, rev) = rx.try_recv().expect("mute request");
    assert_eq!(op, "route.set");
    assert_eq!(
        args,
        json!({"id":"return","set":{"mute":true},"selection_generation":4,"inventory_generation":3})
    );
    assert_eq!(rev, 18);
    assert!(rx.try_recv().is_err());
}
#[gpui::test]
fn drag_does_not_open_panel(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    let start = center(cx, "device:koe");
    let end = start + point(px(40.), px(25.));
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    cx.update(|_, app| assert_eq!(v.read(app).panel, ""));
    assert_eq!(rx.try_recv().expect("drag save").0, "local.save_layout");
}

#[gpui::test]
fn dynamic_meter_frame_during_click(cx: &mut TestAppContext) {
    let (v, cx, _rx) = window(cx);
    attach_koe(&v, cx);
    let p = center(cx, "device:koe");
    cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::default());
    v.update(cx, |ui, cx| {
        ui.state.meters = json!({"meters":[{"alias":"koe","channel":1,"side":"input","peak":0.8}]});
        cx.notify();
    });
    cx.update(|w, app| w.draw(app).clear());
    let near = p + point(px(1.), px(1.));
    cx.simulate_mouse_move(near, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(near, MouseButton::Left, Modifiers::default());
    let serial = cx
        .update(|_, app| assert_settings(v.read(app), "device:koe", "device_settings", "Koe_UID"));
    // A stale blur must never clear the currently open card.
    cx.update(|w, app| {
        v.update(app, |ui, cx| {
            for (seq, active) in [(serial + 1, Some("device:koe")), (serial, None)] {
                ui.forms_event(
                    &json!({"window":"device_settings","serial":seq,"op":"blur"}),
                    w,
                    cx,
                );
                assert_eq!(ui.layout.active_card(), active);
            }
        })
    });
}
#[gpui::test]
fn utility_windows_and_focus(cx: &mut TestAppContext) {
    let (_v, cx, _rx) = window(cx);
    let mut handles = std::collections::HashMap::new();
    for (name, page) in [
        ("設定…", "settings"),
        ("デバイスを追加…", "virtuals"),
        ("診断とログ…", "bottom"),
        ("設定…", "settings"),
    ] {
        click(cx, "•••");
        click(cx, name);
        let h = cx.update(|_, app| {
            app.windows()
                .into_iter()
                .find(|h| {
                    h.downcast::<view::tools::Utility>()
                        .is_some_and(|u| u.read(app).is_ok_and(|tool| tool.page == page))
                })
                .expect("tool opened")
        });
        if let Some(old) = handles.insert(page, h) {
            assert!(h == old);
        }
        assert_eq!(cx.windows().len(), 1 + handles.len());
        let mut tool = VisualTestContext::from_window(h, cx);
        tool.update(|w, app| {
            w.draw(app).clear();
            assert!(w.focused(app).is_some());
        });
    }
    for h in handles.values() {
        VisualTestContext::from_window(*h, cx).simulate_keystrokes("cmd-w");
    }
    assert_eq!(cx.windows().len(), 1);
}

#[gpui::test]
fn switch_routes_while_inspecting(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    for i in [0, 1, 0, 1] {
        route_action(&v, cx, i, "inspect");
        cx.update(|w, app| {
            w.draw(app).clear();
            let ui = v.read(app);
            assert_eq!(ui.panel, "selected");
            assert_eq!(ui.focus, i);
        });
    }
    assert!(rx.try_recv().is_err());
}

#[gpui::test]
fn click_rendered_direct_and_gain_wires(cx: &mut TestAppContext) {
    for (target, index) in [("wire:0", 0), ("wire:1", 1)] {
        let (v, cx, rx) = window(cx);
        click(cx, target);
        cx.update(|_, app| {
            let ui = v.read(app);
            if index == 0 {
                assert_eq!(ui.panel, "selected");
                assert_eq!(ui.focus, index);
            } else {
                let menu = ui.internal.as_ref().unwrap().menu.as_ref().unwrap();
                assert_eq!(menu["target"]["index"], index);
                assert!(menu["target"]["segment"].is_string());
            }
        });
        assert!(rx.try_recv().is_err());
    }
}

#[gpui::test]
fn pending_plan_cannot_replace_an_edit(cx: &mut TestAppContext) {
    let (v, cx, _rx) = window(cx);
    let owner = cx.window_handle();
    v.update(cx, |ui, cx| {
        ui.offer_plan(json!("old"), "Old".into(), json!(17), owner, cx);
        assert!(ui.edit.is_none());
        ui.edit = Some(Edit::new(
            "scene.save".into(),
            json!({}),
            "id".into(),
            "keep".into(),
            json!(18),
            owner,
            cx,
        ));
        ui.offer_plan(json!("a"), "A".into(), json!(18), owner, cx);
        assert_eq!(ui.edit.as_ref().unwrap().op, "scene.save");
    });
}

#[gpui::test]
fn preview_survives_other_replies(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    let owner = cx.window_handle();
    v.update(cx, |ui, cx| {
        ui.offer_plan(json!("a"), "A".into(), json!(18), owner, cx);
        ui.offer_plan(json!("b"), "B".into(), json!(18), owner, cx);
        ui.state.logs = json!(["完了"]);
        assert_eq!(ui.edit.as_ref().unwrap().preview.as_deref(), Some("A"));
        cx.notify();
    });
    cx.update(|w, app| w.draw(app).clear());
    assert_eq!(cx.pending_prompt().unwrap().1, "A");
    cx.simulate_prompt_answer("適用");
    cx.run_until_parked();
    let (op, args, rev) = rx.try_recv().expect("confirmed plan");
    assert_eq!(op, "plan.apply");
    assert_eq!(args["id"], "a");
    assert_eq!(rev, 18);
}

fn form_window(
    v: &Entity<Dashboard>,
    cx: &mut VisualTestContext,
    a: ActionSpec,
) -> VisualTestContext {
    cx.update(|w, app| v.update(app, |ui, cx| ui.act(a, w, cx)));
    let handle = cx
        .windows()
        .into_iter()
        .find(|h| *h != cx.window_handle())
        .expect("form");
    let mut form = VisualTestContext::from_window(handle, cx);
    form.update(|w, cx| w.draw(cx).clear());
    form
}
#[gpui::test]
fn invalid_name_then_submit(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    let mut form = form_window(
        &v,
        cx,
        ask(
            "virtual.create",
            json!({"channels":2,"low_latency":true}),
            "virtual.name",
            "",
        ),
    );
    click(&mut form, "作成");
    assert!(rx.try_recv().is_err());
    assert_eq!(cx.windows().len(), 2);
    form.simulate_input("Music");
    click(&mut form, "＋");
    click(&mut form, "作成");
    let (op, args, rev) = rx.try_recv().expect("confirmed create");
    assert_eq!(op, "virtual.create");
    assert_eq!(args["channels"], 3);
    assert_eq!(args["name"], "Music");
    assert_eq!(rev, 18);
    assert_eq!(cx.windows().len(), 1);
}
#[gpui::test]
fn modal_close_and_repeat(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    for key in ["escape", "cmd-w", "os_close"] {
        let mut form = form_window(&v, cx, ask("scene.save", json!({}), "id", "My scene"));
        if key == "os_close" {
            form.update(|w, _| w.remove_window())
        } else {
            form.simulate_keystrokes(key);
        }
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1, "key {key}");
        cx.update(|_, app| assert!(v.read(app).edit.is_none()));
    }
    while let Ok(request) = rx.try_recv() {
        assert_eq!(request.0, "refresh");
    }
}
#[gpui::test]
fn delete_is_blocked_while_editing_a_device(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    let mut form = form_window(
        &v,
        cx,
        ask(
            "virtual.create",
            json!({"channels":2,"low_latency":true,"limiter":false}),
            "virtual.name",
            "Music",
        ),
    );
    click(&mut form, "＋");
    // Deletion is a separate action and must not interrupt an open editor.
    assert!(form.debug_bounds("このデバイスを削除…").is_none());
    route_action(&v, cx, 1, "remove");
    cx.run_until_parked();
    assert!(cx.pending_prompt().is_none());
    while let Ok(request) = rx.try_recv() {
        assert_eq!(request.0, "refresh");
    }
    click(&mut form, "作成");
    let (op, args, _) = rx.try_recv().unwrap();
    assert_eq!(op, "virtual.create");
    assert_eq!(args["name"], "Music");
    assert_eq!(args["channels"], 3);
}

#[gpui::test]
fn route_prompt_uses_names_but_sends_only_id(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    route_action(&v, cx, 1, "inspect");
    let mut panel = inspector(cx);
    click(&mut panel, "接続を削除…");
    let (title, detail) = cx.pending_prompt().expect("confirm removal");
    let text = format!("{title} {detail}");
    assert!(
        text.contains("Koe（1, 1 ch） → Headset（1, 2 ch）"),
        "{text}"
    );
    assert!(!text.contains("return"));
    cx.simulate_prompt_answer("キャンセル");
    cx.run_until_parked();
    assert!(rx.try_recv().is_err());
    click(&mut panel, "接続を削除…");
    cx.simulate_prompt_answer("削除");
    cx.run_until_parked();
    assert_eq!(
        rx.try_recv().unwrap(),
        (
            "route.remove".into(),
            json!({"id":"return","inventory_generation":3,"selection_generation":4}),
            json!(18)
        )
    );
}

#[gpui::test]
fn direct_numeric_input_validates_and_strips_ui_hints(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    for (op, key, numeric, args, valid) in [(
        "engine.set",
        "buffer_size",
        json!({"min":1,"max":8192,"step":1,"integer":true}),
        json!({}),
        "96",
    )] {
        let mut hints = args.clone();
        hints["numeric"] = numeric;
        let mut form = form_window(&v, cx, ask(op, hints.clone(), &format!("set.{key}"), ""));
        form.simulate_input("NaN");
        form.simulate_keystrokes("enter");
        assert!(rx.try_recv().is_err());
        assert_eq!(cx.windows().len(), 2);
        click(&mut form, "キャンセル");
        while let Ok(request) = rx.try_recv() {
            assert_eq!(request.0, "refresh");
        }
        let mut form = form_window(&v, cx, ask(op, hints, &format!("set.{key}"), ""));
        form.simulate_input(valid);
        form.simulate_keystrokes("enter");
        let mut expected = args;
        expected["set"][key] = serde_json::from_str(valid).unwrap();
        assert_eq!(rx.try_recv().unwrap(), (op.into(), expected, json!(18)));
    }
}

#[gpui::test]
fn parent_close_cancels_form(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    let _form = form_window(&v, cx, ask("scene.save", json!({}), "id", "Task"));
    cx.update(|w, _| w.remove_window());
    cx.run_until_parked();
    assert!(cx.windows().is_empty());
    assert!(rx.try_recv().is_err());
}

#[gpui::test]
fn plan_resolves_preview_aliases(_cx: &mut TestAppContext) {
    let graph = json!({"devices":[{"name":"input:headset","device":"id:coreaudio:a"}]});
    let devices =
        json!({"all":[{"name":"Headset","id":"coreaudio:a"},{"name":"Koe","id":"coreaudio:b"}]});
    let route =
        json!({"from":"input:headset","to":"id:coreaudio:b","from_channels":[1],"to_channels":[2]});
    assert_eq!(
        view::describe_route(&graph, &route, &devices),
        "Headset（1 ch） → Koe（2 ch）"
    );
}

#[gpui::test]
fn edit_from_inspector_and_tool(cx: &mut TestAppContext) {
    let (_v, cx, rx) = window(cx);
    assert!(cx.debug_bounds("gain:1").is_none());
    assert!(cx.debug_bounds("node:gain_return").is_some());
    click(cx, "•••");
    click(cx, "設定…");
    let h = cx
        .windows()
        .into_iter()
        .find(|h| *h != cx.window_handle())
        .expect("settings");
    let mut settings = VisualTestContext::from_window(h, cx);
    settings.update(|w, cx| w.draw(cx).clear());
    click(&mut settings, "I/Oバッファサイズ");
    click(&mut settings, "その他…");
    let form = cx
        .windows()
        .into_iter()
        .find(|f| *f != h && *f != cx.window_handle())
        .expect("buffer form");
    let mut buffer = VisualTestContext::from_window(form, cx);
    buffer.simulate_input("96");
    buffer.simulate_keystrokes("enter");
    assert_eq!(
        rx.try_recv().unwrap(),
        (
            "engine.set".into(),
            json!({"set":{"buffer_size":96}}),
            json!(18)
        )
    );
    assert_eq!(cx.windows().len(), 2);
    settings.simulate_keystrokes("cmd-w");
    assert_eq!(cx.windows().len(), 1);
}

#[cfg(target_os = "macos")]
#[gpui::test]
fn shortcuts_after_menu_close_and_selection(cx: &mut TestAppContext) {
    let (v, cx, _rx) = window(cx);
    v.update(cx, |ui, cx| {
        ui.state.devices["all"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"extra","name":"Spare","maxInputChannels":1,"maxOutputChannels":2}));
        cx.notify();
    });
    click(cx, "•••");
    click(cx, "デバイスを追加…");
    let tool_handle = |cx: &mut VisualTestContext, page: &str| {
        cx.update(|_, app| {
            app.windows()
                .into_iter()
                .find(|h| {
                    h.downcast::<view::tools::Utility>()
                        .is_some_and(|u| u.read(app).is_ok_and(|tool| tool.page == page))
                })
                .unwrap_or_else(|| panic!("missing {page}"))
        })
    };
    let mut devices = VisualTestContext::from_window(tool_handle(cx, "virtuals"), cx);
    devices.update(|w, app| w.draw(app).clear());
    devices.simulate_keystrokes("escape");
    assert_eq!(cx.windows().len(), 1);
    let shortcut = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };
    for selected in [false, true] {
        cx.update(|w, app| w.draw(app).clear());
        if selected {
            route_action(&v, cx, 1, "inspect");
        }
        cx.simulate_keystrokes(shortcut);
        let mut settings = VisualTestContext::from_window(tool_handle(cx, "settings"), cx);
        settings.simulate_keystrokes("escape");
        cx.simulate_keystrokes("d");
        let mut picker = VisualTestContext::from_window(tool_handle(cx, "virtuals"), cx);
        picker.update(|w, app| w.draw(app).clear());
        assert!(picker.debug_bounds("Headset　入力 1 / 出力 2").is_none());
        assert!(picker.debug_bounds("Spare　入力 1 / 出力 2").is_some());
        picker.simulate_keystrokes("escape");
        cx.update(|_, app| assert_eq!(v.read(app).popup, ""));
        assert_eq!(cx.windows().len(), if selected { 2 } else { 1 });
    }
}

#[gpui::test]
fn mute_clicks_chain_only_own_acknowledgements(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    for (second, id, expected) in [(1, "return", true), (0, "send", false)] {
        v.update(cx, |ui, cx| {
            ui.state.status["revision"] = json!(18);
            ui.state.status["data"]["graph"]["routes"][0]["mute"] = json!(false);
            cx.notify();
        });
        cx.update(|w, app| w.draw(app).clear());
        route_action(&v, cx, 0, "mute");
        route_action(&v, cx, second, "mute");
        let (op, args, rev) = rx.try_recv().unwrap();
        assert_eq!(op, "route.set");
        assert_eq!(args["id"], "send");
        assert_eq!(args["set"]["mute"], true);
        assert_eq!(rev, 18);
        assert!(rx.try_recv().is_err());
        v.update(cx, |ui, cx| {
            assert_eq!(ui.live.mutes.value(id), Some(expected));
            ui.state.status["revision"] = json!(19);
            ui.state.status["data"]["graph"]["routes"][0]["mute"] = json!(true);
            ui.live
                .mutes
                .finish(Ok(19), &ui.state.status, &ui.tx)
                .unwrap();
            cx.notify();
        });
        let (op, args, rev) = rx.try_recv().unwrap();
        assert_eq!(op, "route.set");
        assert_eq!(args["id"], id);
        assert_eq!(args["set"]["mute"], expected);
        assert_eq!(rev, 19);
        v.update(cx, |ui, cx| {
            ui.state.status["revision"] = json!(20);
            ui.live
                .mutes
                .finish(Ok(20), &ui.state.status, &ui.tx)
                .unwrap();
            assert_eq!(ui.live.mutes.value(id), None);
            cx.notify();
        });
        assert!(rx.try_recv().is_err());
    }
}

#[gpui::test]
fn mute_after_ack_uses_new_revision(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    route_action(&v, cx, 0, "mute");
    assert_eq!(rx.try_recv().unwrap().2, 18);
    v.update(cx, |ui, cx| {
        let mut next = ui.state.status.clone();
        next["revision"] = json!(19);
        next["data"]["graph"]["routes"][0]["mute"] = json!(true);
        ui.finish_mute(Ok(19), &next);
        ui.state.status = next;
        cx.notify();
    });
    route_action(&v, cx, 1, "mute");
    let (_, args, rev) = rx.try_recv().unwrap();
    assert_eq!(args["id"], "return");
    assert_eq!(args["set"]["mute"], true);
    assert_eq!(rev, 19);
}

#[gpui::test]
fn form_tab_cancel_is_not_submit(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    let mut form = form_window(&v, cx, ask("scene.save", json!({}), "id", "Test"));
    for key in ["tab", "shift-tab", "tab", "enter"] {
        form.simulate_keystrokes(key);
        form.update(|w, app| w.draw(app).clear());
    }
    form.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    cx.run_until_parked();
    while let Ok(request) = rx.try_recv() {
        assert_eq!(request.0, "refresh");
    }
    assert_eq!(cx.windows().len(), 1);
}

#[gpui::test]
fn dynamic_channel_matrix(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    v.update(cx,|ui,cx|{
 ui.state.status["data"]["snapshot"]["form"]=json!([{"id":"map","label":"入出力","type":"matrix","input_channels":1,"output_channels":8,"value":[[1,1]]}]);
 ui.panel="preset";cx.notify();
 });
    cx.update(|w, app| w.draw(app).clear());
    let mut panel = inspector(cx);
    click(&mut panel, "チャンネル");
    let h = cx
        .windows()
        .into_iter()
        .find(|h| *h != cx.window_handle() && *h != panel.window_handle())
        .expect("matrix editor");
    let mut form = VisualTestContext::from_window(h, cx);
    form.update(|w, cx| w.draw(cx).clear());
    click(&mut form, "channel:1:1");
    click(&mut form, "適用");
    assert!(rx.try_recv().is_err());
    click(&mut form, "›");
    click(&mut form, "channel:1:8");
    click(&mut form, "適用");
    assert_eq!(
        rx.try_recv().unwrap(),
        (
            "param.set".into(),
            json!({"selection_generation":4,"set":{"map":[[1,8]]}}),
            json!(18)
        )
    );
    click(&mut panel, "チャンネル");
    let h = cx
        .windows()
        .into_iter()
        .find(|h| *h != cx.window_handle() && *h != panel.window_handle())
        .unwrap();
    let mut page = VisualTestContext::from_window(h, cx);
    page.update(|w, app| w.draw(app).clear());
    click(&mut page, "›");
    page.update(|w, app| w.draw(app).clear());
    page.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    assert!(rx.try_recv().is_err());
    click(&mut panel, "チャンネル");
    v.update(cx, |ui, cx| {
        ui.state.status["revision"] = json!(19);
        ui.state.status["data"]["snapshot"]["form"][0]["enabled"] = json!(false);
        ui.check_matrix(cx);
        cx.notify();
    });
    cx.update(|w, app| w.draw(app).clear());
    assert_eq!(cx.windows().len(), 2);
    if let Some(old) = panel.debug_bounds("チャンネル") {
        panel.simulate_click(old.center(), Modifiers::default());
        assert_eq!(cx.windows().len(), 2);
    }
    assert!(rx.try_recv().is_err());
}

#[gpui::test]
fn status_item_reactivates_one_dashboard(cx: &mut TestAppContext) {
    let (_, cx, requests) = window(cx);
    let (tx, rx) = async_channel::bounded(2);
    cx.update(|w, app| {
        activation::listen(w.window_handle().downcast::<Dashboard>().unwrap(), rx, app);
        w.blur();
    });
    for processor in [
        None,
        Some(json!("voice_fx")),
        Some(json!({"action":"settings","revision":18})),
    ] {
        tx.try_send(processor.clone()).unwrap();
        cx.run_until_parked();
        // Window activation can also enqueue an unaddressed refresh.
        let messages = requests.try_iter().collect::<Vec<_>>();
        assert!(!messages.is_empty());
        assert!(messages.iter().all(|(op, _, _)| op == "refresh"));
        let addressed = messages
            .iter()
            .filter(|(_, id, _)| !id.is_null())
            .map(|(_, id, _)| id.clone())
            .collect::<Vec<_>>();
        assert_eq!(addressed, processor.into_iter().collect::<Vec<_>>());
        cx.update(|w, app| w.draw(app).clear());
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        cx.update(|w, app| assert!(w.focused(app).is_some()));
    }
}

#[gpui::test]
fn gain_is_only_a_device(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    center(cx, "node:gain_return");
    for i in [0, 1] {
        assert!(cx.debug_bounds(["gain:0", "gain:1"][i]).is_none());
        cx.update(|_, app| {
            let m = v.read(app).context_menu(&ActionSpec::Focus(i), true);
            assert!(list(&m["items"]).iter().any(|e| e["op"] == "mute"));
            assert!(!m.to_string().contains("gain_db"));
        });
    }
    assert!(rx.try_recv().is_err());
}

#[gpui::test]
fn cable_rejects_wrong_side_and_accepts_reverse_drag(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    for (from, to, expected) in [
        ("source:device:mic", "source:device:koe", ""),
        ("sink:device:mic", "sink:device:koe", ""),
        ("sink:device:koe", "source:device:mic", "new"),
    ] {
        let end = center(cx, to);
        let start = center(cx, from);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
        cx.update(|w, app| {
            w.draw(app).clear();
            assert!(v.read(app).layout.pending_cable());
        });
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        cx.update(|_, app| {
            let m = v.read(app);
            assert!(!m.layout.pending_cable());
            assert_eq!(m.panel, expected);
        });
        assert!(rx.try_recv().is_err());
    }
}

#[gpui::test]
fn native_menu_rejects_stale_commands(cx: &mut TestAppContext) {
    let (view, cx, requests) = window(cx);
    let handle = cx.window_handle();
    for (revision, generation) in [(17, 4), (18, 3), (18, 4)] {
        view.update(cx, |_, cx| {
            activation::dispatch(
                handle,
                json!({"action":"scene","id":"main",
                    "generation":generation,"revision":revision}),
                cx,
            );
        });
        cx.run_until_parked();
        if (revision, generation) == (18, 4) {
            assert_eq!(
                requests.try_recv().unwrap(),
                ("scene.apply".into(), json!({"id":"main"}), json!(18))
            );
        } else {
            assert!(requests.try_recv().is_err());
        }
    }
}

#[gpui::test]
fn mute_preserves_gain_device(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    let gain = center(cx, "node:gain_return");
    route_action(&v, cx, 1, "mute");
    assert_eq!(rx.try_recv().unwrap().1["set"], json!({"mute":true}));
    cx.update(|w, app| w.draw(app).clear());
    assert_eq!(center(cx, "node:gain_return"), gain);
    cx.update(|_, app| assert_eq!(v.read(app).live.mutes.value("return"), Some(true)));
}

#[cfg(target_os = "macos")]
#[gpui::test]
fn native_preset_dynamic_fields_and_stale_matrix(cx: &mut TestAppContext) {
    let (view, cx, requests) = window(cx);
    cx.update(|w, app| view.update(app, |ui, cx| {
        ui.panel = "preset";
        ui.state.status["data"]["snapshot"]["form"] = json!([
            {"type":"boolean","id":"b","value":true,"locked":true},
            {"type":"boolean","id":"hidden","value":true,"visible":false},
            {"type":"device","id":"sink","value":"unplugged","options":[{"id":"auto","label":"自動"},{"id":"phones","label":"音声出力"}]},
            {"type":"matrix","id":"m","input_channels":8,"output_channels":2,"value":[[1,1]]}
        ]);
        let state = ui.preset_state();
        assert_eq!(list(&state["fields"]).len(), 3);
        assert_eq!(state["fields"][1]["options"][1]["id"], "phones");
        for id in ["b", "hidden"] {
            ui.preset_event(&json!({"id":id,"op":"boolean","target":[4,18],"value":false}),w,cx);
        }
        assert!(requests.try_recv().is_err());
        ui.state.status["data"]["snapshot"]["form"][0]["locked"] = json!(false);
        ui.preset_event(&json!({"id":"b","op":"boolean","target":[4,18],"value":0}),w,cx);
        assert!(requests.try_recv().is_err());
        for value in [false,true] {
            ui.preset_event(&json!({"id":"b","op":"boolean","target":[4,18],"value":value}),w,cx);
            let (op,args,rev) = requests.try_recv().unwrap();
            assert_eq!(op,"param.set");
            assert_eq!(args["set"]["b"],json!(value));
            assert_eq!(rev,18);
        }
        ui.preset_event(&json!({"id":"m","op":"matrix","target":[4,18]}),w,cx);
        let key = ui.parameter_matrix()["target"].clone();
        ui.preset_event(&json!({"op":"page","index":0,"start":6,"target":key}),w,cx);
        ui.preset_event(&json!({"op":"cell","index":7,"column":2,"target":key}),w,cx);
        assert_eq!(ui.parameter_matrix()["cells"],json!([[7,2]]));
        ui.state.status["revision"] = json!(19);
        assert_eq!(ui.parameter_matrix()["stale"],true);
        ui.preset_event(&json!({"op":"apply","target":key}),w,cx);
        assert!(requests.try_recv().is_err());
        ui.preset_event(&json!({"op":"close","target":key}),w,cx);
        ui.preset_event(&json!({"id":"sink","op":"option","target":[4,19],"index":1,"option":"mic"}),w,cx);
        assert!(requests.try_recv().is_err());
        ui.preset_event(&json!({"id":"sink","op":"option","target":[4,19],"index":1,"option":"phones"}),w,cx);
        let (op,args,rev)=requests.try_recv().unwrap();
        assert_eq!(op,"param.set");
        assert_eq!(args["set"]["sink"],"phones");
        assert_eq!(rev,19);
        ui.panel = "";
    }));
}

#[gpui::test]
fn empty_patchbay_can_open_a_custom_preset(cx: &mut TestAppContext) {
    let (view, cx, requests) = window(cx);
    view.update(cx, |ui, cx| {
        // Live graph changes and their snapshots share one new revision.
        ui.state.status["revision"] = json!(19);
        let data = &mut ui.state.status["data"];
        data["graph"]["routes"] = json!([]);
        let s = &mut data["snapshot"];
        s["routes"] = json!([]);
        s["graph"]["routes"] = json!([]);
        s["preset"] = json!("playback");
        s["presets"] = json!([{"id":"playback"}]);
        s["processors"] = json!([]);
        s["form"] = json!([{"id":"destination","label":"出力先","type":"device",
            "value":"@none","options":[{"id":"@none","label":"未選択"}]}]);
        cx.notify();
    });
    cx.update(|w, app| w.draw(app).clear());
    click(cx, "現在のプリセットを調整…");
    cx.update(|_, app| assert_eq!(view.read(app).panel, "preset"));
    assert!(requests.try_recv().is_err());
}

#[gpui::test]
fn new_connection_menu_uses_only_current_endpoints(cx: &mut TestAppContext) {
    let (view, cx, requests) = window(cx);
    let handle = cx.window_handle();
    for (inventory, from, to, expected) in [
        (8, "mic", "phones", ""),
        (9, "phones", "mic", ""),
        (9, "koe", "koe", ""),
        (9, "mic", "phones", "new"),
    ] {
        view.update(cx, |ui, cx| {
            ui.state.status["inventory_generation"] = json!(9);
            activation::dispatch(
                handle,
                json!({"action":"connect","revision":18,
                "generation":4,"inventory":inventory,"from":from,"to":to}),
                cx,
            );
        });
        cx.run_until_parked();
        cx.update(|_, app| assert_eq!(view.read(app).panel, expected));
        assert!(requests.try_recv().is_err());
    }
}

#[gpui::test]
fn empty_patchbay_adds_and_removes_a_device_without_a_peer(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    v.update(cx, |ui, cx| {
        // Live graph changes and their snapshots share one new revision.
        ui.state.status["revision"] = json!(19);
        let data = &mut ui.state.status["data"];
        data["graph"]["routes"] = json!([]);
        let s = &mut data["snapshot"];
        s["routes"] = json!([]);
        s["graph"]["routes"] = json!([]);
        s["preset"] = json!("custom");
        s["presets"] = json!([{"id":"custom"}]);
        s["processors"] = json!([]);
        s["form"] = json!([
            {"id":"gain","type":"number","value":1},
            {"id":"a","type":"device","enabled":false},
            {"id":"b","type":"device","locked":true},
            {"id":"c","type":"device","visible":false}
        ]);
        cx.notify();
    });
    cx.update(|w, app| w.draw(app).clear());
    click(cx, "デバイスを追加…");
    let handle = cx
        .windows()
        .into_iter()
        .find(|h| h.downcast::<view::tools::Utility>().is_some())
        .expect("device picker");
    let mut picker = VisualTestContext::from_window(handle, cx);
    picker.update(|w, app| w.draw(app).clear());
    click(&mut picker, "Headset　入力 1 / 出力 2");
    cx.update(|w, app| w.draw(app).clear());
    cx.update(|_, app| {
        let ui = v.read(app);
        assert_eq!(ui.layout.pins.len(), 1);
        assert_eq!(ui.layout.pins["device:mic"], "Headset");
        assert_eq!(ui.data()["graph"]["routes"], json!([]));
    });
    assert!(cx.debug_bounds("source:device:mic").is_some());
    assert!(cx.debug_bounds("sink:device:mic").is_some());
    cx.update(|w, app| {
        v.update(app, |ui, cx| {
            let m = ui.context_menu(&ActionSpec::Device("device:mic".into()), true);
            assert!(
                list(&m["items"])
                    .iter()
                    .any(|e| e["op"] == "unpin" && e["enabled"] == true)
            );
            ui.context_event(&json!({"target":m["target"],"op":"unpin"}), w, cx);
        })
    });
    cx.update(|w, app| w.draw(app).clear());
    cx.update(|_, app| assert!(v.read(app).layout.pins.is_empty()));
    // GPUI 0.2 keeps old debug_bounds entries across Frame::clear.
    // Verify the empty-state button is actually clickable again.
    click(cx, "デバイスを追加…");
    let h = cx
        .windows()
        .into_iter()
        .find(|h| h.downcast::<view::tools::Utility>().is_some())
        .expect("empty-state picker reopened");
    VisualTestContext::from_window(h, cx).simulate_keystrokes("escape");
    let edits = rx.try_iter().collect::<Vec<_>>();
    assert!(edits.len() >= 2 && edits.iter().all(|edit| edit.0 == "local.save_layout"));
    cx.simulate_keystrokes("i");
    cx.update(|_, app| assert_eq!(v.read(app).panel, "preset"));
    assert!(rx.try_recv().is_err());
}

#[gpui::test]
fn wheel_crosses_cards_and_arrows_but_never_adjusts_gain_during_drags(cx: &mut TestAppContext) {
    let (view, cx, rx) = window(cx);
    let scroll = |cx: &mut VisualTestContext, position| {
        cx.simulate_event(ScrollWheelEvent {
            position,
            delta: ScrollDelta::Lines(point(0., 1.)),
            ..Default::default()
        });
        cx.update(|w, app| w.draw(app).clear());
    };
    for id in ["source:device:mic", "device:mic", "device:koe"] {
        let gain = center(cx, "node:gain_return");
        let p = center(cx, id);
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(gain, MouseButton::Left, Modifiers::default());
        scroll(cx, gain);
        cx.update(|_, app| {
            let ui = view.read(app);
            assert_eq!(ui.zoom, 1.);
            assert!(ui.gesture.is_none());
        });
        cx.simulate_mouse_up(gain, MouseButton::Left, Modifiers::default());
        while let Ok(request) = rx.try_recv() {
            assert_eq!(request.0, "local.save_layout");
        }
        view.update(cx, |ui, cx| {
            ui.layout.align();
            cx.notify();
        });
        cx.update(|w, app| w.draw(app).clear());
    }
    let mut zoom = 1.;
    for id in ["node:gain_return", "device:mic", "device:koe"] {
        let position = center(cx, id);
        scroll(cx, position);
        cx.update(|_, app| {
            let ui = view.read(app);
            assert!(ui.zoom > zoom, "scroll over {id}");
            assert!(ui.gesture.is_none());
            assert_eq!(
                ui.state.status["data"]["graph"]["routes"][1]["nodes"][0]["gain_db"],
                -12.
            );
            assert!(
                ui.state.status["data"]["graph"]["routes"][0]
                    .get("gain_db")
                    .is_none()
            );
            zoom = ui.zoom;
        });
    }
    while let Ok(request) = rx.try_recv() {
        assert_eq!(request.0, "local.save_layout");
    }
}

#[gpui::test]
fn off_blocks_patchbay_until_resume_is_acknowledged(cx: &mut TestAppContext) {
    let (view, cx, requests) = window(cx);
    let card = center(cx, "device:mic");
    let gain = center(cx, "node:gain_return");
    let arrow = center(cx, "device:koe");
    view.update(cx, |ui, cx| {
        ui.state.status["data"]["paused"] = json!(true);
        cx.notify();
    });
    cx.update(|w, app| w.draw(app).clear());
    assert!(cx.debug_bounds("router-off").is_some());
    let button = cx.debug_bounds("オンにする").unwrap();
    for p in [card, gain, arrow] {
        assert!(
            !button.contains(&p),
            "fixture must hit outside the resume button"
        );
        cx.simulate_click(p, Modifiers::default());
        cx.simulate_event(ScrollWheelEvent {
            position: p,
            delta: ScrollDelta::Lines(point(0., 1.)),
            ..Default::default()
        });
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::default());
        let end = p + point(px(0.), px(-45.));
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
        cx.update(|_, app| {
            let ui = view.read(app);
            assert!(ui.gesture.is_none() && ui.port.is_none());
            assert_eq!(ui.panel, "");
            assert_eq!(ui.zoom, 1.);
            assert_eq!(
                ui.state.status["data"]["graph"]["routes"][1]["nodes"][0]["gain_db"],
                -12.
            );
        });
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    }
    assert!(requests.try_recv().is_err());
    click(cx, "オンにする");
    assert_eq!(
        requests.try_recv().unwrap(),
        ("engine.resume".into(), json!({}), json!(18))
    );
    cx.simulate_click(gain, Modifiers::default());
    assert!(requests.try_recv().is_err());
    view.update(cx, |ui, cx| {
        ui.state.status["data"]["paused"] = json!(false);
        ui.state.status["revision"] = json!(19);
        cx.notify();
    });
    cx.update(|w, app| w.draw(app).clear());
    // GPUI retains selector bounds across frames. Verify hit testing directly.
    route_action(&view, cx, 1, "mute");
    let (op, args, revision) = requests.try_recv().unwrap();
    assert_eq!(op, "route.set");
    assert_eq!(args["id"], "return");
    assert_eq!(args["set"]["mute"], true);
    assert_eq!(revision, 19);
    assert!(requests.try_recv().is_err());
}

#[gpui::test]
fn empty_patchbay_can_resume_from_off(cx: &mut TestAppContext) {
    let (view, cx, requests) = window(cx);
    view.update(cx, |ui, cx| {
        let data = &mut ui.state.status["data"];
        data["paused"] = json!(true);
        data["graph"]["routes"] = json!([]);
        data["snapshot"]["routes"] = json!([]);
        data["snapshot"]["processors"] = json!([]);
        cx.notify();
    });
    cx.update(|w, app| w.draw(app).clear());
    assert!(cx.debug_bounds("router-off").is_some());
    click(cx, "オンにする");
    assert_eq!(
        requests.try_recv().unwrap(),
        ("engine.resume".into(), json!({}), json!(18))
    );
    assert!(requests.try_recv().is_err());
}

#[gpui::test]
fn off_keyboard_resume_respects_safety_state(cx: &mut TestAppContext) {
    let (view, cx, requests) = window(cx);
    for panic in [true, false] {
        view.update(cx, |ui, cx| {
            ui.state.status["data"]["paused"] = json!(true);
            ui.state.status["data"]["panic"] = json!(panic);
            cx.notify();
        });
        cx.update(|w, app| w.draw(app).clear());
        assert_eq!(cx.debug_bounds("router-off").is_some(), !panic);
        if !panic {
            cx.simulate_keystrokes("enter");
            assert_eq!(
                requests.try_recv().unwrap(),
                ("engine.resume".into(), json!({}), json!(18))
            );
        }
        assert!(requests.try_recv().is_err());
    }
}
