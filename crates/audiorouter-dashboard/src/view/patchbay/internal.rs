//! Draft-only canvas. Keep the live patchbay's action dispatcher and persistence
//! out of this view, while sharing its camera, hit tests and cable gestures.
use super::*;
use audiorouter::composite::Definition;

// A four-column input → Gain → Koe → output chain fits at minimum window
// width (556 pt) without reducing the normal patchbay's zoom floor.
const W: f32 = 146.;
const H: f32 = 94.;

// Assign each processor a column after its last source. Unconnected nodes
// and unfinished (even cyclic) drafts must also remain visible and editable.
fn arrange_draft(d: &Definition) -> Positions {
    let mut depths = HashMap::from([("$in", 0usize)]);
    let mut sources = HashMap::<&str, Vec<&str>>::new();
    for edge in &d.edges {
        sources.entry(&edge.to[0]).or_default().push(&edge.from[0]);
    }
    loop {
        let before = depths.len();
        for n in &d.nodes {
            if depths.contains_key(n.id.as_str()) {
                continue;
            }
            let mut depth = 1;
            if sources.get(n.id.as_str()).into_iter().flatten().all(|src| {
                depths.get(src).is_some_and(|parent| {
                    depth = depth.max(parent + 1);
                    true
                })
            }) {
                depths.insert(&n.id, depth);
            }
        }
        if depths.len() == before {
            break;
        }
    }
    let mut columns = vec![vec!["$in"]];
    for n in &d.nodes {
        let i = depths.get(n.id.as_str()).copied().unwrap_or(1);
        if columns.len() <= i {
            columns.resize(i + 1, vec![]);
        }
        columns[i].push(&n.id);
    }
    columns.push(vec!["$out"]);
    let rows = columns.iter().map(Vec::len).max().unwrap();
    let mut positions = Positions::new();
    for (x, col) in columns.into_iter().enumerate() {
        let offset = (rows - col.len()) as f32 / 2.;
        for (y, name) in col.into_iter().enumerate() {
            positions.insert(
                name.to_owned(),
                point(x as f32 * (W + 48.), (offset + y as f32) * (H + 46.)),
            );
        }
    }
    positions
}

impl Layout {
    pub(crate) fn draft_delete(&self) -> Option<Value> {
        if self.busy() {
            return None;
        }
        if let Some(id) = &self.draft_edge {
            return Some(json!({"op":"disconnect","id":id}));
        }
        self.located
            .as_ref()
            .map(|id| json!({"op":"delete","id":id}))
    }

    fn finish_draft(&mut self, p: Point<Pixels>, zoom: f32) -> Option<Value> {
        let clicked = self.cable.as_ref().map(|c| c.port.clone());
        match self.release_click(p) {
            Some(ActionSpec::Connect(from, to)) => {
                self.armed = None;
                Some(json!({"op":"connect","from":from,"to":to}))
            }
            Some(ActionSpec::Item("terminal", _)) => {
                let port = clicked?;
                if let Some(first) = self.armed.take() {
                    if first.accepts(&port) {
                        let (from, to) = if first.source {
                            (first, port)
                        } else {
                            (port, first)
                        };
                        return Some(json!({"op":"connect","from":from.id,"to":to.id}));
                    }
                    if first.id == port.id && first.source == port.source {
                        return None;
                    }
                }
                self.armed = Some(port);
                None
            }
            Some(ActionSpec::Item("edit", id)) => Some(json!({"op":"edit","id":id})),
            Some(ActionSpec::Item("edge", id)) => {
                self.draft_edge = Some(id);
                None
            }
            Some(_) => None,
            None => {
                self.armed = None;
                self.update(p, zoom, true);
                None
            }
        }
    }
}

impl Dashboard {
    pub(crate) fn internal_patchbay(&mut self, cx: &mut Context<Self>) -> Div {
        let viewport = point(self.viewport.x, (self.viewport.y - 136.).max(1.));
        let editor = self.internal.as_mut().unwrap();
        let d = editor.edit.current();
        let layout = &mut editor.layout;
        let mut positions = arrange_draft(d);
        layout
            .positions
            .retain(|name, _| positions.contains_key(name));
        if layout
            .armed
            .as_ref()
            .is_some_and(|a| !positions.contains_key(&a.id))
        {
            layout.armed = None;
        }
        if layout
            .draft_edge
            .as_ref()
            .is_some_and(|id| !d.edges.iter().any(|e| &e.id == id))
        {
            layout.draft_edge = None;
        }
        // Keep an untouched automatic layout centered through resizing and
        // edits. Preserve manual zoom, panning and saved coordinates.
        if editor.zoom <= 0. {
            layout.draft_auto_fit = true;
        } else if !layout.positions.is_empty()
            || layout.pan != layout.auto_pan
            || layout.wheel_origin.is_some()
        {
            layout.draft_auto_fit = false;
        }
        let fit = layout.draft_auto_fit && !layout.busy() && layout.armed.is_none();
        let added = (!layout.visible.is_empty())
            .then(|| {
                positions
                    .iter()
                    .find(|(k, _)| !layout.visible.contains(*k))
                    .map(|(_, p)| *p)
            })
            .flatten();
        if fit {
            let (lo, hi) = layout.extents(&positions);
            let extent = hi - lo;
            editor.zoom = ((viewport.x - 40.) / (extent.x + W))
                .min((viewport.y - 40.) / (extent.y + H))
                .clamp(0.7, 1.);
        }
        let z = editor.zoom;
        let size = point(W, H) * z;
        layout.track_canvas(&positions, viewport, size, point(0., 0.), z);
        if fit {
            layout.pan = layout.centered.unwrap_or_default();
        }
        if let Some(target) = layout.wheel_origin.take() {
            layout.pan = target;
        }
        // Adding a node far outside a panned viewport must still give
        // immediate visual feedback. Move only the minimum distance.
        if let Some(p) = added {
            let at = p * z + layout.pan;
            let target = point(
                at.x.clamp(16., (viewport.x - size.x - 16.).max(16.)),
                at.y.clamp(16., (viewport.y - size.y - 16.).max(16.)),
            );
            layout.pan = layout.pan + (target - at);
        }
        let pan = layout.pan;
        for (id, p) in &mut positions {
            *p = layout.positions.get(id).copied().unwrap_or(*p) * z + pan;
        }
        let anchor =
            |p: Point<f32>, source: bool| p + point(if source { size.x } else { 0. }, size.y * 0.6);
        let mut occupied = vec![];
        let mut curves = vec![];
        let mut inks = vec![];
        let mut edges = vec![];
        for e in &d.edges {
            let (Some(&a), Some(&b)) = (positions.get(&e.from[0]), positions.get(&e.to[0])) else {
                continue;
            };
            let start = anchor(a, true);
            let end = anchor(b, false);
            let lift = if end.x - start.x > W * z || end.x <= start.x {
                -78. * z
            } else {
                0.
            };
            let (mut c1, mut c2, _) = wire(start, end, true, false, lift, 22. * z, &mut occupied);
            // The live patchbay leaves space for a gain widget. Compact
            // draft lanes need shorter tangents to avoid doubling back.
            if end.x > start.x {
                let mid = (start.x + end.x) * 0.5;
                c1.x = c1.x.min(mid);
                c2.x = c2.x.max(mid);
            }
            let selected = layout.draft_edge.as_ref() == Some(&e.id);
            let hot = selected || layout.hover == Some(curves.len());
            curves.push(([start, c1, c2, end], if hot { 0x65d7ff } else { 0x28a8e3 }));
            inks.push(flow::Ink {
                width: if hot { 3.5 } else { 2.5 },
                running: false,
                selected: hot,
            });
            edges.push(e.id.clone());
        }
        let curves = Rc::new(curves);
        let painted = curves.clone();
        let origin = layout.origin.clone();
        let preview = layout.preview();
        let motion = cx.listener(|this, e: &MouseMoveEvent, _, cx| {
            if let Some(i) = &mut this.internal
                && i.layout.busy()
                && i.layout.update(e.position, i.zoom, false)
            {
                cx.notify();
            }
        });
        let up = cx.listener(|this, e: &MouseUpEvent, _, cx| {
            let Some(i) = &mut this.internal else { return };
            if i.layout.busy() {
                if let Some(action) = i.layout.finish_draft(e.position, i.zoom) {
                    this.internal_action(action, cx);
                }
                cx.notify();
            }
        });
        let lines = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                origin.set(bounds.origin);
                flow::paint(
                    window,
                    &painted,
                    &inks,
                    bounds.origin,
                    preview,
                    false,
                    false,
                );
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                    if phase.capture() && e.pressed_button == Some(MouseButton::Left) {
                        motion(e, w, cx);
                    }
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, w, cx| {
                    if phase.capture() && e.button == MouseButton::Left {
                        up(e, w, cx);
                    }
                });
            },
        )
        .size_full();
        let mut stage = div()
            .relative()
            .w_full()
            .h(px(viewport.y))
            .flex_none()
            .overflow_hidden()
            .bg(rgb(0x0c1118))
            .on_scroll_wheel(cx.listener(move |this, e: &ScrollWheelEvent, _, cx| {
                cx.stop_propagation();
                let Some(i) = &mut this.internal else { return };
                if i.layout.busy() {
                    return;
                }
                let local = e.position - i.layout.origin.get();
                let cursor = point(f32::from(local.x), f32::from(local.y));
                if let Some(next) = i.layout.wheel_zoom(i.zoom, e.delta, cursor, pan) {
                    i.zoom = next;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .absolute()
                    .size_full()
                    .id("draft-wires")
                    .cursor(if layout.hover.is_some() {
                        CursorStyle::PointingHand
                    } else {
                        CursorStyle::ClosedHand
                    })
                    .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                        if !*inside
                            && let Some(i) = &mut this.internal
                            && i.layout.hover.take().is_some()
                        {
                            cx.notify();
                        }
                    }))
                    .on_mouse_move(cx.listener({
                        let curves = curves.clone();
                        move |this, e: &MouseMoveEvent, _, cx| {
                            let Some(i) = &mut this.internal else { return };
                            if e.pressed_button.is_some() {
                                return;
                            }
                            let p = e.position - i.layout.origin.get();
                            let hit = hit_route(&curves, point(f32::from(p.x), f32::from(p.y)));
                            if i.layout.hover != hit {
                                i.layout.hover = hit;
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener({
                            let curves = curves.clone();
                            let edges = edges.clone();
                            move |this, e: &MouseDownEvent, _, cx| {
                                let Some(i) = &mut this.internal else { return };
                                i.layout.cancel_drag();
                                i.layout.clear_card();
                                i.layout.draft_edge = None;
                                let action =
                                    match wire_target(&curves, e.position, i.layout.origin.get()) {
                                        ActionSpec::Focus(index) => {
                                            ActionSpec::Item("edge", edges[index].clone())
                                        }
                                        _ => ActionSpec::Cancel,
                                    };
                                i.layout.begin(e.position, None, i.layout.pan, action);
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            let Some(i) = &mut this.internal else { return };
                            i.layout.cancel_drag();
                            let menu = match wire_target(&curves, e.position, i.layout.origin.get())
                            {
                                ActionSpec::Focus(index) => {
                                    json!({"op":"menu","edge":edges[index]})
                                }
                                _ => json!({"op":"menu"}),
                            };
                            this.internal_action(menu, cx);
                        }),
                    )
                    .child(lines),
            );
        layout.targets.clear();
        let front = layout
            .active_card()
            .and_then(|key| positions.remove_entry(key));
        for (name, p) in positions.into_iter().chain(front) {
            let node = d.nodes.iter().find(|n| n.id == name);
            let (kind, detail) = if let Some(n) = node {
                if let Some(child) = &n.composite {
                    ("複合ノード", format!("{}  ›", child.id))
                } else if n.gain_db.is_some() || n.plugin.is_some() {
                    // Use the same resolved macro values as the settings
                    // dialog, including linked targets, scale and offset.
                    let rows = editor.edit.settings(&name);
                    let param = |key: &str| {
                        rows.iter()
                            .find(|row| row["key"] == key)
                            .and_then(|row| row["value"].as_f64())
                            .unwrap_or_default()
                    };
                    if n.gain_db.is_some() {
                        ("Gain", format!("{:+.2} dB", param("gain")))
                    } else {
                        (
                            "Koe",
                            format!("{:+.1} / {:+.1} 半音", param("pitch"), param("formant")),
                        )
                    }
                } else {
                    (
                        "Mix",
                        format!(
                            "{} 入力",
                            d.edges.iter().filter(|e| e.to[0] == name).count()
                        ),
                    )
                }
            } else if name == "$in" {
                (
                    "入力",
                    d.inputs.first().map(|p| p.id.clone()).unwrap_or_default(),
                )
            } else {
                (
                    "出力",
                    d.outputs.first().map(|p| p.id.clone()).unwrap_or_default(),
                )
            };
            let editable = node.is_some();
            let key = name.clone();
            let menu_key = name.clone();
            let loc = (p - pan) * (1. / z);
            let selected = layout.active_card() == Some(&name)
                || layout.armed.as_ref().is_some_and(|a| a.id == name);
            let mut card = col()
                .absolute()
                .left(px(p.x))
                .top(px(p.y))
                .w(px(size.x))
                .h(px(size.y))
                .gap(px(3. * z))
                .p(px(10. * z))
                .line_height(px(18. * z))
                .justify_center()
                .rounded_lg()
                .border_1()
                .border_color(rgb(if selected { 0x00beff } else { LINE }))
                .when(selected, |d| d.shadow(flow::glow(0x00beff)))
                .bg(rgb(if selected { 0x15394f } else { PANEL }))
                .cursor_move()
                .block_mouse_except_scroll()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                        let Some(i) = &mut this.internal else { return };
                        i.layout.cancel_drag();
                        i.layout.draft_edge = None;
                        i.layout.located = editable.then(|| key.clone());
                        let action = if editable && e.click_count == 2 {
                            ActionSpec::Item("edit", key.clone())
                        } else {
                            ActionSpec::Cancel
                        };
                        i.layout.begin(e.position, Some(key.clone()), loc, action);
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        let menu = if editable {
                            json!({"op":"menu","id":menu_key})
                        } else {
                            json!({"op":"menu"})
                        };
                        this.internal_action(menu, cx);
                    }),
                )
                .child(
                    div()
                        .text_size(px(12. * z))
                        .text_color(rgb(ACCENT))
                        .child(kind),
                )
                .when(editable, |c| {
                    c.child(div().truncate().text_size(px(15. * z)).child(name.clone()))
                })
                .child(
                    div()
                        .truncate()
                        .text_color(rgb(MUTED))
                        .text_size(px(12. * z))
                        .when(editable, |d| {
                            let key = name.clone();
                            d.cursor_pointer()
                                .hover(|s| s.text_color(rgb(ACCENT)))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        let Some(i) = &mut this.internal else { return };
                                        i.layout.cancel_drag();
                                        i.layout.draft_edge = None;
                                        i.layout.located = Some(key.clone());
                                        i.layout.begin(
                                            e.position,
                                            Some(key.clone()),
                                            loc,
                                            ActionSpec::Item("edit", key.clone()),
                                        );
                                        cx.notify();
                                    }),
                                )
                        })
                        .child(detail),
                );
            for source in [false, true] {
                if (source && name == "$out") || (!source && name == "$in") {
                    continue;
                }
                let port = Port {
                    id: name.clone(),
                    source,
                    right: source,
                    online: true,
                    pos: anchor(p, source),
                };
                layout.targets.push(port.clone());
                let active = layout
                    .armed
                    .as_ref()
                    .is_some_and(|a| a.id == name && a.source == source);
                let compatible = layout
                    .cable
                    .as_ref()
                    .map(|c| &c.port)
                    .or(layout.armed.as_ref())
                    .is_some_and(|a| a.accepts(&port));
                let color = if source { ACCENT } else { 0x65bdff };
                let radius = (8. * z).max(7.);
                card = card.child(
                    div()
                        .absolute()
                        .left(px(port.pos.x - p.x - radius - 1.))
                        .top(px(port.pos.y - p.y - radius - 1.))
                        .size(px(2. * radius))
                        .rounded_full()
                        .bg(rgb(color))
                        .cursor_pointer()
                        .when(active || compatible, |d| {
                            d.border_2()
                                .border_color(rgb(TEXT))
                                .shadow(flow::glow(color))
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                let Some(i) = &mut this.internal else { return };
                                let armed = i.layout.armed.take();
                                i.layout.cancel_drag();
                                i.layout.armed = armed;
                                i.layout.clear_card();
                                i.layout.draft_edge = None;
                                i.layout.press = Some((
                                    e.position,
                                    ActionSpec::Item("terminal", port.id.clone()),
                                ));
                                i.layout.cable = Some(Cable {
                                    cursor: port.pos,
                                    port: port.clone(),
                                    dragging: false,
                                });
                                cx.notify();
                            }),
                        )
                        .id(SharedString::from(format!("draft-port:{source}:{name}"))),
                );
            }
            stage = stage.child(card.id(SharedString::from(format!("draft-card:{name}"))));
        }
        stage
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn draft_click_and_drag_connect_in_signal_order() {
        let mut l = Layout::default();
        let input = Port {
            id: "$in".into(),
            source: true,
            online: true,
            right: true,
            pos: point(10., 20.),
        };
        let target = Port {
            id: "trim".into(),
            source: false,
            online: true,
            right: false,
            pos: point(110., 20.),
        };
        l.targets = vec![input.clone(), target.clone()];
        let press = |l: &mut Layout, port: &Port| {
            let p = point(px(port.pos.x), px(port.pos.y));
            l.press = Some((p, ActionSpec::Item("terminal", port.id.clone())));
            l.cable = Some(Cable {
                port: port.clone(),
                cursor: port.pos,
                dragging: false,
            });
            p
        };
        let b = press(&mut l, &target);
        assert!(l.finish_draft(b, 1.).is_none());
        l.cancel_drag();
        assert!(l.armed.is_none());
        press(&mut l, &target);
        assert!(l.finish_draft(b, 1.).is_none());
        let a = press(&mut l, &input);
        let action = json!({"op":"connect","from":"$in","to":"trim"});
        assert_eq!(l.finish_draft(a, 1.), Some(action.clone()));
        assert!(l.armed.is_none());
        press(&mut l, &input);
        assert_eq!(l.finish_draft(b, 1.), Some(action));
        assert!(!l.busy());
    }

    #[::core::prelude::v1::test]
    fn draft_positions_are_independent_of_edge_order() {
        use audiorouter::library;
        let mut d = library::parse(library::EXAMPLE).unwrap();
        let p = arrange_draft(&d);
        assert_eq!(p.len(), d.nodes.len() + 2);
        for e in &d.edges {
            assert!(p[&e.from[0]].x < p[&e.to[0]].x);
        }
        d.edges.reverse();
        assert_eq!(p, arrange_draft(&d));
        d.edges.clear();
        assert_eq!(arrange_draft(&d).len(), p.len());
    }
}
