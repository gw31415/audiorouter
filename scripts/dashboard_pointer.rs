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
            {"from":"mic","to":"koe","gain_db":0.0,"mute":false,"from_channels":[1],"to_channels":[1]},
            {"from":"koe","to":"phones","gain_db":-12.0,"mute":false,"from_channels":[1,1],"to_channels":[1,2]}
        ]});
        let devices=json!({"all":[
            {"id":"mic","name":"Headset","groupId":"mic","maxInputChannels":1},
            {"id":"phones","name":"Headset","groupId":"mic","maxOutputChannels":2},
            {"id":"koe","name":"Koe","groupId":"koe","maxInputChannels":1,"maxOutputChannels":1}
        ]});
        let status=json!({"ok":true,"revision":18,"data":{
            "graph":graph,
            "runtime":{"state":"running"},"snapshot":{
                "routes":[{"id":"send"},{"id":"return"}],"selection_generation":4,"preset":"voice","graph":graph,
                "processors":[{"id":"voice_fx","device":"koe","uid":"Koe_UID"}],
                "view":{"options":{"compact":true},"children":[{"id":"main","children":[{"kind":"graph","id":"patchbay"}]}]}
            }
        }});
        Dashboard {
            state:State{status,devices,meters:Value::Null,logs:Value::Null,draft:Value::Null},
            tx,updates:async_channel::bounded(4).0,
            message:String::new(),edit:None,tabs:HashMap::new(),focus:0,port:None,
            zoom:1.,layout:Default::default(),serial:0,panel:"",popup:"",preset_item:String::new(),tool_epoch:0,inspector_page:"",
            #[cfg(target_os="macos")]
            host:Default::default(),
            processor:String::new(),pending_processor:None,item:String::new(),
            viewport:point(960.,600.),keyboard,matrix:None,gesture:None,live:Default::default(),
        }
    });
    cx.update(|w, cx| w.draw(cx).clear());
    (view, cx, rx)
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
    cx.update(|w,app| w.draw(app).clear());
    cx.run_until_parked();
    let handle=cx.windows().into_iter().find(|h|h.downcast::<view::tools::Inspector>().is_some()).expect("independent inspector");
    let mut panel=VisualTestContext::from_window(handle,cx);
    panel.update(|w,app| w.draw(app).clear());
    panel
}
#[gpui::test]
fn click_processor(cx: &mut TestAppContext) {
    let (v, cx, _rx) = window(cx);
    click(cx, "device:koe");
    cx.update(|_, app| {
        let ui = v.read(app);
        assert_eq!(ui.panel, "processor");
        assert_eq!(ui.processor, "voice_fx");
    });
}
#[gpui::test]
fn click_device(cx: &mut TestAppContext) {
    let (v, cx, _rx) = window(cx);
    click(cx, "device:mic");
    cx.update(|_, app| assert_eq!(v.read(app).panel, "device"));
}
#[gpui::test]
fn click_settings(cx: &mut TestAppContext) {
    let (v, cx, _rx) = window(cx);
    click(cx, "•••");
    cx.update(|_, app| assert_eq!(v.read(app).popup, "more"));
}
#[gpui::test]
fn click_level_emits_one_mute(cx: &mut TestAppContext) {
    let (_, cx, rx) = window(cx);
    click(cx, "gain:1");
    let (op, args, rev) = rx.try_recv().expect("mute request");
    assert_eq!(op, "route.set");
    assert_eq!(
        args,
        json!({"id":"return","set":{"mute":true},"selection_generation":4})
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
    cx.update(|_, app| assert_eq!(v.read(app).panel, "processor"));
    v.update(cx, |ui, cx| {
        ui.state.status["data"]["snapshot"]["processors"] = json!([]);
        cx.notify();
    });
    cx.update(|w, app| w.draw(app).clear());
    cx.update(|_, app| assert_eq!(v.read(app).panel, ""));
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
    for (arrow, i) in [
        ("arrow:0", 0),
        ("arrow:1", 1),
        ("arrow:0", 0),
        ("arrow:1", 1),
    ] {
        click(cx, arrow);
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
fn click_wire_away_from_chip(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    for (port, to, i) in [
        ("source:device:mic", "sink:device:koe", 0),
        ("source:device:koe", "sink:device:mic", 1),
    ] {
        let start = center(cx, port);
        let end = center(cx, to);
        let dx = f32::from(end.x - start.x);
        let t = 0.09_f32;
        let p = start
            + point(
                px(dx * (1.2 * t - 0.6 * t * t + 0.4 * t * t * t)),
                px(-dx.signum() * 300. * t * (1. - t)),
            );
        cx.simulate_mouse_move(p, None, Modifiers::default());
        cx.simulate_click(p, Modifiers::default());
        cx.update(|w, app| {
            w.draw(app).clear();
            let ui = v.read(app);
            assert_eq!(
                ui.panel, "selected",
                "wire {i}, {start:?} to {end:?} via {p:?}"
            );
            assert_eq!(ui.focus, i);
        });
    }
    assert!(rx.try_recv().is_err());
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
        ui.message = "完了".into();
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
    assert!(rx.try_recv().is_err());
}
#[gpui::test]
fn cancel_delete_keeps_unsaved_form(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    let mut form = form_window(
        &v,
        cx,
        ask(
            "virtual.update",
            json!({"channels":2,"id":"fixed","name":"Music"}),
            "virtual.name",
            "Music",
        ),
    );
    click(&mut form, "＋");
    click(&mut form, "このデバイスを削除…");
    assert!(cx.pending_prompt().unwrap().0.contains("Music"));
    cx.simulate_prompt_answer("キャンセル");
    cx.run_until_parked();
    assert!(rx.try_recv().is_err());
    click(&mut form, "保存");
    let (op, args, _) = rx.try_recv().unwrap();
    assert_eq!(op, "virtual.update");
    assert_eq!(args["channels"], 3);
}

#[gpui::test]
fn route_prompt_uses_names_but_sends_only_id(cx: &mut TestAppContext) {
    let (_v, cx, rx) = window(cx);
    click(cx, "arrow:1");
    let mut panel=inspector(cx);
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
        ("route.remove".into(), json!({"id":"return"}), json!(18))
    );
}

#[gpui::test]
fn direct_numeric_input_validates_and_strips_ui_hints(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    for (op, key, numeric, args, valid) in [
        (
            "engine.set",
            "buffer_size",
            json!({"min":1,"max":8192,"step":1,"integer":true}),
            json!({}),
            "96",
        ),
        (
            "route.set",
            "gain_db",
            json!({"min":-60,"max":20,"step":0.5}),
            json!({"id":"return","selection_generation":4}),
            "-3.5",
        ),
    ] {
        let mut hints = args.clone();
        hints["numeric"] = numeric;
        let mut form = form_window(&v, cx, ask(op, hints.clone(), &format!("set.{key}"), ""));
        form.simulate_input("NaN");
        form.simulate_keystrokes("enter");
        assert!(rx.try_recv().is_err());
        assert_eq!(cx.windows().len(), 2);
        click(&mut form, "キャンセル");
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
    click(cx, "arrow:1");
    let mut panel=inspector(cx);
    click(&mut panel, "-12 dB");
    let form = cx
        .windows()
        .into_iter()
        .find(|h| *h != cx.window_handle() && *h != panel.window_handle())
        .expect("gain form");
    let mut gain = VisualTestContext::from_window(form, cx);
    gain.simulate_input("-2.5");
    gain.simulate_keystrokes("enter");
    assert_eq!(
        rx.try_recv().unwrap(),
        (
            "route.set".into(),
            json!({"id":"return","selection_generation":4,"set":{"gain_db":-2.5}}),
            json!(18)
        )
    );
    panel.simulate_keystrokes("cmd-w");
    cx.run_until_parked();
    click(cx, "•••");
    click(cx, "設定…");
    let h = cx
        .windows()
        .into_iter()
        .find(|h| *h != cx.window_handle())
        .expect("settings");
    let mut settings = VisualTestContext::from_window(h, cx);
    settings.update(|w, cx| w.draw(cx).clear());
    click(&mut settings, "バッファサイズ");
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

#[cfg(target_os="macos")]
#[gpui::test]
fn shortcuts_after_menu_close_and_selection(cx: &mut TestAppContext) {
    let (v, cx, _rx) = window(cx);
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
            click(cx, "arrow:1");
        }
        cx.simulate_keystrokes(shortcut);
        let mut settings = VisualTestContext::from_window(tool_handle(cx, "settings"), cx);
        settings.simulate_keystrokes("escape");
        cx.simulate_keystrokes("d");
        let mut picker = VisualTestContext::from_window(tool_handle(cx, "virtuals"), cx);
        picker.update(|w, app| w.draw(app).clear());
        assert!(picker.debug_bounds("Headset　入力 1 / 出力 2").is_some());
        picker.simulate_keystrokes("escape");
        cx.update(|_,app|assert_eq!(v.read(app).popup,""));
        assert_eq!(cx.windows().len(), if selected {2}else{1});
    }
}

#[gpui::test]
fn mute_clicks_chain_only_own_acknowledgements(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    for (second, id, expected) in [("gain:1", "return", true), ("gain:0", "send", false)] {
        v.update(cx, |ui, cx| {
            ui.state.status["revision"] = json!(18);
            ui.state.status["data"]["graph"]["routes"][0]["mute"] = json!(false);
            cx.notify();
        });
        cx.update(|w, app| w.draw(app).clear());
        click(cx, "gain:0");
        click(cx, second);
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
fn mute_ack_between_down_and_up(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    click(cx, "gain:0");
    assert_eq!(rx.try_recv().unwrap().2, 18);
    let p = center(cx, "gain:1");
    cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::default());
    v.update(cx, |ui, cx| {
        let mut next = ui.state.status.clone();
        next["revision"] = json!(19);
        next["data"]["graph"]["routes"][0]["mute"] = json!(true);
        ui.finish_mute(Ok(19), &next);
        ui.state.status = next;
        cx.notify();
    });
    cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::default());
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
    assert!(rx.try_recv().is_err());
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
    let mut panel=inspector(cx);
    click(&mut panel, "チャンネル");
    let h = cx
        .windows()
        .into_iter()
        .find(|h| *h != cx.window_handle() && *h!=panel.window_handle())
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
    let h = cx.windows().into_iter().find(|h| *h != cx.window_handle() && *h!=panel.window_handle()).unwrap();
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
    for processor in [None, Some(json!("voice_fx")), Some(json!({"action":"settings","revision":18}))] {
        tx.try_send(processor.clone()).unwrap();
        cx.run_until_parked();
        let (op, id, _) = requests.try_recv().unwrap();
        assert_eq!(op, "refresh");
        assert_eq!(id, json!(processor));
        cx.update(|w,app|w.draw(app).clear());
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        cx.update(|w, app| assert!(w.focused(app).is_some()));
    }
}

#[gpui::test]
fn gain_chips_follow_open_detail_only(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    let p = center(cx, "gain:1");
    cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::default());
    cx.update(|_, app| assert_eq!(v.read(app).panel, ""));
    cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::default());
    assert_eq!(rx.try_recv().unwrap().1["id"], "return");
    click(cx, "arrow:0");
    let p = center(cx, "gain:1");
    cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::default());
    cx.update(|_, app| {
        let m = v.read(app);
        assert_eq!(m.panel, "selected");
        assert_eq!(m.focus, 1);
    });
    cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::default());
    let p = center(cx, "gain:0");
    cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::default());
    cx.update(|_, app| assert_eq!(v.read(app).focus, 0));
    cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::default());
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
                json!({"action":"set-startup","mode":"scene","id":"main",
                    "generation":generation,"revision":revision}),
                cx,
            );
        });
        cx.run_until_parked();
        if (revision, generation) == (18, 4) {
            assert_eq!(
                requests.try_recv().unwrap(),
                ("startup.set".into(), json!({"mode":"scene","id":"main"}), json!(18))
            );
        } else {
            assert!(requests.try_recv().is_err());
        }
    }
}

#[gpui::test]
fn mute_preserves_arrow_and_gain_targets(cx: &mut TestAppContext) {
    let (v, cx, rx) = window(cx);
    let arrow = center(cx, "arrow:0");
    let gain = center(cx, "gain:0");
    assert!(arrow.x < gain.x);
    cx.simulate_click(gain, Modifiers::default());
    assert_eq!(rx.try_recv().unwrap().1["set"]["mute"], true);
    cx.update(|w, app| w.draw(app).clear());
    assert_eq!(cx.debug_bounds("arrow:0").unwrap().center(), arrow);
    assert_eq!(cx.debug_bounds("gain:0").unwrap().center(), gain);
    cx.simulate_click(arrow, Modifiers::default());
    cx.update(|_, app| {
        assert_eq!(v.read(app).panel, "selected");
        assert_eq!(v.read(app).live.mutes.value("send"), Some(true));
    });
    cx.simulate_click(gain, Modifiers::default());
    cx.update(|_, app| assert_eq!(v.read(app).live.mutes.value("send"), Some(false)));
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
        let data = &mut ui.state.status["data"];
        data["graph"]["routes"] = json!([]);
        let s = &mut data["snapshot"];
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
            activation::dispatch(handle,json!({"action":"connect","revision":18,
                "generation":4,"inventory":inventory,"from":from,"to":to}),cx);
        });
        cx.run_until_parked();
        cx.update(|_, app| assert_eq!(view.read(app).panel,expected));
        assert!(requests.try_recv().is_err());
    }
}

#[gpui::test]
fn empty_patchbay_adds_and_removes_a_device_without_a_peer(cx: &mut TestAppContext) {
    let (v,cx,rx)=window(cx);
    v.update(cx,|ui,cx| {
        let data=&mut ui.state.status["data"];
        data["graph"]["routes"]=json!([]);
        let s=&mut data["snapshot"];
        s["preset"]=json!("custom");
        s["presets"]=json!([{"id":"custom"}]);
        s["processors"]=json!([]);
        s["form"]=json!([
            {"id":"gain","type":"number","value":1},
            {"id":"a","type":"device","enabled":false},
            {"id":"b","type":"device","locked":true},
            {"id":"c","type":"device","visible":false}
        ]);
        cx.notify();
    });
    cx.update(|w,app|w.draw(app).clear());
    click(cx,"デバイスを追加…");
    let handle=cx.windows().into_iter().find(|h|h.downcast::<view::tools::Utility>().is_some()).expect("device picker");
    let mut picker=VisualTestContext::from_window(handle,cx);
    picker.update(|w,app|w.draw(app).clear());
    click(&mut picker,"Headset　入力 1 / 出力 2");
    cx.update(|w,app|w.draw(app).clear());
    cx.update(|_,app|{
        let ui=v.read(app);
        assert_eq!(ui.layout.pins.len(),1);
        assert_eq!(ui.layout.pins["device:mic"],"Headset");
        assert_eq!(ui.data()["graph"]["routes"],json!([]));
    });
    assert!(cx.debug_bounds("source:device:mic").is_some());
    assert!(cx.debug_bounds("sink:device:mic").is_some());
    click(cx,"device:mic");
    let mut panel=inspector(cx);
    cx.update(|_,app|assert_eq!(v.read(app).layout.pins.len(),1));
    click(&mut panel,"配線図から取り除く");
    cx.update(|w,app|w.draw(app).clear());
    cx.update(|_,app|assert!(v.read(app).layout.pins.is_empty()));
    // GPUI 0.2 keeps old debug_bounds entries across Frame::clear.
    // Verify the empty-state button is actually clickable again.
    click(cx,"デバイスを追加…");
    let h=cx.windows().into_iter().find(|h|h.downcast::<view::tools::Utility>().is_some()).expect("empty-state picker reopened");
    VisualTestContext::from_window(h,cx).simulate_keystrokes("escape");
    let edits=rx.try_iter().collect::<Vec<_>>();
    assert!(edits.len()>=2 && edits.iter().all(|edit|edit.0=="local.save_layout"));
    cx.simulate_keystrokes("i");
    cx.update(|_,app|assert_eq!(v.read(app).panel,"preset"));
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
    for id in ["source:device:mic", "device:mic", "arrow:0"] {
        let gain = center(cx, "gain:1");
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
    for id in ["gain:1", "device:mic", "arrow:0", "gain:0"] {
        let position = center(cx, id);
        scroll(cx, position);
        cx.update(|_, app| {
            let ui = view.read(app);
            assert!(ui.zoom > zoom, "scroll over {id}");
            assert!(ui.gesture.is_none());
            assert_eq!(ui.state.status["data"]["graph"]["routes"][1]["gain_db"], -12.);
            assert_eq!(ui.state.status["data"]["graph"]["routes"][0]["gain_db"], 0.);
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
    let gain = center(cx, "gain:1");
    let arrow = center(cx, "arrow:0");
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
                ui.state.status["data"]["graph"]["routes"][1]["gain_db"],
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
    click(cx, "gain:1");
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
