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
        app.begin_internal(&json!({"graph":graph}), w, cx);
        app
    });
    click(cx, "＋ Gain");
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
    click(cx, "取り消す");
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
    click(cx, "やり直す");
    let start = center(cx, "draft-card:gain1");
    let end = start + point(px(10.), px(35.));
    drag(cx, start, end);
    let moved = center(cx, "draft-card:gain1");
    assert!((moved.y - end.y).abs() < px(2.), "{start:?} -> {moved:?}");
    click(cx, "整列");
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
        app.begin_internal(&json!({"graph":graph}), w, cx);
        let s = app.internal.as_mut().unwrap();
        s.live = Some(internal::LivePatch::default());
        s.edit = crate::composite_edit::Editor::new_patch(graph);
        app
    });
    click(cx, "＋ Gain");
    click(cx, "＋ Mix");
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
    click(cx, "draft-card:gain1");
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
    drag(cx, a, a + delta);
    assert!((center(cx, "draft-card:gain1").y - a.y - delta.y).abs() < px(2.));
    assert!((center(cx, "draft-card:mix1").y - b.y - delta.y).abs() < px(2.));

    click(cx, "まとめる");
    let first = center(cx, "draft-port:false:nested1:in1");
    let second = center(cx, "draft-port:false:nested1:in2");
    assert!(second.y - first.y > px(26.));
    click(cx, "整列");
    assert!(center(cx, "draft-port:true:$in:app").x < center(cx, "draft-port:false:nested1:in2").x);
    click(cx, "draft-card:nested1");
    click(cx, "展開");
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
            {"id":"send","from":"mic","to":"koe","gain_db":0,"mute":false,"from_channels":[1],"to_channels":[1]},
            {"id":"return","from":"koe","to":"phones","gain_db":10.5,"mute":false,"from_channels":[1,1],"to_channels":[1,2]}
        ]);
        let graph=json!({"routes":rows,"engine":{"sample_rate":48000,"buffer_size":15}});
        app.state.status=json!({"ok":true,"revision":18,"data":{"inventory_generation":1,"running":true,"graph":graph,
            "runtime":{"state":"running"},"snapshot":{"routes":rows,"selection_generation":4,"preset":"voice","graph":graph,
            "processors":[{"id":"voice_fx","device":"koe","uid":"Koe_UID"}],
            "view":{"options":{"compact":true},"children":[{"id":"main","children":[{"kind":"graph","id":"patchbay"}]}]}}}});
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
    let grip = gain - point(px(0.), px(40.));
    drag(cx, grip, grip + point(px(0.), px(34.)));
    assert!((center(cx, "node:gain_return").y - gain.y) > px(29.));
    cx.update(|_, app| ui.update(app, |d, cx| d.add_processing("mix", None, cx)));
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
