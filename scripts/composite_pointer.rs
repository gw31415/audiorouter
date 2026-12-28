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
