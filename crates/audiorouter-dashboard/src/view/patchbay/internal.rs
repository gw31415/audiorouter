//! Draft-only canvas. Keep the live patchbay's action dispatcher and persistence
//! out of this view, while sharing its camera, hit tests and cable gestures.
use super::*;
use audiorouter::composite::Definition;

// A four-column input → Gain → Koe → output chain fits at minimum window
// width (556 pt) without reducing the normal patchbay's zoom floor.
const W: f32 = 146.;
const H: f32 = 94.;

struct DraftTip(String);
impl Render for DraftTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .bg(rgb(PANEL))
            .rounded_md()
            .border_1()
            .border_color(rgb(LINE))
            .text_color(rgb(TEXT))
            .text_size(px(12.))
            .child(self.0.clone())
    }
}

fn card_key(id: &str, port: &str, split: bool) -> String {
    if split && matches!(id, "$in" | "$out") {
        format!("{id}:{port}")
    } else {
        id.to_owned()
    }
}

// Component and terminal identifiers cannot contain ':'.
fn terminal(id: &str) -> Value {
    match id.split_once(':') {
        Some((node, port)) => json!([node, port]),
        None => json!(id),
    }
}

// A managed device consumes a route at its $out port and produces signal
// at its $in port. Only the card is shared; never rewrite an editor edge.
#[derive(Default)]
struct Managed {
    sink_for: BTreeMap<String, String>,
    card_for: BTreeMap<String, String>,
}
impl Managed {
    fn new(d: &Definition, processors: &Value, bindings: &BTreeMap<String, String>) -> Self {
        let mut result = Self::default();
        for processor in list(processors) {
            let Some(alias) = processor["device"].as_str() else {
                continue;
            };
            let key = |side: &str| {
                let ports = if side == "$in:" {
                    &d.inputs
                } else {
                    &d.outputs
                };
                bindings
                    .iter()
                    .find(|(id, name)| {
                        name.as_str() == alias
                            && id
                                .strip_prefix(side)
                                .is_some_and(|p| ports.iter().any(|port| port.id == p))
                    })
                    .map(|(id, _)| id.clone())
            };
            if let (Some(src), Some(dst)) = (key("$in:"), key("$out:")) {
                result.sink_for.insert(src.clone(), dst.clone());
                result.card_for.insert(dst, src);
            }
        }
        result
    }
    fn card<'a>(&'a self, key: &'a str) -> &'a str {
        self.card_for.get(key).map_or(key, String::as_str)
    }
}

// Assign each processor a column after its last source. Unconnected nodes
// and unfinished (even cyclic) drafts must also remain visible and editable.
fn arrange_draft(
    d: &Definition,
    split: bool,
    height: impl Fn(&str) -> f32,
    managed: &Managed,
) -> Positions {
    let mut columns = vec![
        d.inputs
            .iter()
            .map(|p| card_key("$in", &p.id, split))
            .filter(|k| !managed.sink_for.contains_key(k))
            .collect::<Vec<_>>(),
    ];
    let mut depths = columns[0]
        .iter()
        .map(|k| (k.clone(), 0usize))
        .collect::<HashMap<_, _>>();
    let mut sources = HashMap::<String, Vec<String>>::new();
    for edge in &d.edges {
        let dst = card_key(&edge.to[0], &edge.to[1], split);
        sources
            .entry(managed.card(&dst).to_owned())
            .or_default()
            .push(card_key(&edge.from[0], &edge.from[1], split));
    }
    let processors = managed.sink_for.keys().chain(d.nodes.iter().map(|n| &n.id));
    loop {
        let before = depths.len();
        for id in processors.clone() {
            if depths.contains_key(id) {
                continue;
            }
            let mut depth = 1;
            if sources.get(id).into_iter().flatten().all(|src| {
                depths.get(src).is_some_and(|parent| {
                    depth = depth.max(parent + 1);
                    true
                })
            }) {
                depths.insert(id.clone(), depth);
            }
        }
        if depths.len() == before {
            break;
        }
    }
    for id in processors {
        let i = depths.get(id).copied().unwrap_or(1);
        if columns.len() <= i {
            columns.resize(i + 1, vec![]);
        }
        columns[i].push(id.clone());
    }
    columns.push(
        d.outputs
            .iter()
            .map(|port| card_key("$out", &port.id, split))
            .filter(|k| !managed.card_for.contains_key(k))
            .collect(),
    );
    // Center connected hardware beside its processors, even when the
    // machine has dozens of other endpoints above and below the viewport.
    if split {
        let active = d
            .edges
            .iter()
            .flat_map(|e| [&e.from, &e.to])
            .filter(|pin| pin[0].starts_with('$'))
            .map(|pin| card_key(&pin[0], &pin[1], true))
            .collect::<std::collections::HashSet<_>>();
        for i in [0, columns.len() - 1] {
            let col = &mut columns[i];
            let idle = col.iter().filter(|id| !active.contains(*id)).count();
            if idle < col.len() {
                col.sort_by_key(|id| !active.contains(id));
                col.rotate_right(idle / 2);
            }
        }
    }
    let stack = |col: &Vec<String>| col.iter().map(|id| height(id) + 46.).sum::<f32>();
    let total = columns.iter().map(stack).fold(0., f32::max);
    let mut positions = Positions::new();
    for (x, col) in columns.into_iter().enumerate() {
        let mut y = (total - stack(&col)) * 0.5;
        // A lone inline stage follows the incoming lane, leaving the
        // neighboring pass-through route unobstructed.
        if !managed.sink_for.is_empty()
            && col.len() == 1
            && x > 0
            && let Some(src) = sources.get(&col[0]).and_then(|v| v.first())
            && let Some(p) = positions.get(src)
        {
            y = p.y;
        }
        for id in col {
            let h = height(&id);
            positions.insert(id, point(x as f32 * (W + 48.), y));
            y += h + 46.;
        }
    }
    positions
}

impl Layout {
    fn select_draft(&mut self, id: &str, toggle: bool, positions: &Positions) {
        if !toggle && !self.draft_selection.contains(id) {
            self.draft_selection.clear();
        }
        if toggle && self.draft_selection.remove(id) {
            self.located = self.draft_selection.last().cloned();
            return;
        }
        self.draft_selection.insert(id.to_owned());
        self.located = Some(id.to_owned());
        for key in &self.draft_selection {
            if key != id
                && let Some(p) = positions.get(key)
            {
                self.draft_offsets.insert(key.clone(), *p - positions[id]);
            }
        }
    }

    pub(crate) fn draft_delete(&self) -> Option<Value> {
        if self.busy() {
            return None;
        }
        if let Some(id) = &self.draft_edge {
            return Some(json!({"op":"disconnect","id":id}));
        }
        if self.draft_selection.len() > 1 {
            return None;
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
                Some(json!({"op":"connect","from":terminal(&from),"to":terminal(&to)}))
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
                        return Some(
                            json!({"op":"connect","from":terminal(&from.id),"to":terminal(&to.id)}),
                        );
                    }
                    if first.id == port.id && first.source == port.source {
                        return None;
                    }
                }
                self.armed = Some(port);
                None
            }
            Some(ActionSpec::Item("select", id)) => {
                self.draft_selection.clear();
                self.draft_selection.insert(id);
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
        let titles: HashMap<_, _> = self
            .internal
            .as_ref()
            .unwrap()
            .edit
            .current()
            .nodes
            .iter()
            .map(|n| (n.id.clone(), self.node_title(n)))
            .collect();
        let zoom = self.internal.as_ref().unwrap().zoom;
        let zoom = if zoom > 0. { zoom } else { 1. };
        let mut controls: HashMap<_, _> = titles
            .keys()
            .filter_map(|id| {
                let name = format!("node:{id}");
                self.quick_controls(&name, None, H * zoom, zoom, cx)
                    .map(|v| (id.clone(), v))
            })
            .collect();
        let editor = self.internal.as_mut().unwrap();
        let viewport = self.viewport;
        let d = editor.edit.current();
        let layout = &mut editor.layout;
        let live = editor
            .live
            .as_ref()
            .filter(|_| editor.edit.path().is_empty());
        let split = live.is_some() || d.inputs.len() > 1 || d.outputs.len() > 1;
        let ports_for = |id: &str, source: bool| {
            d.nodes
                .iter()
                .find(|n| n.id == id)
                .and_then(|n| n.composite.as_ref())
                .map(|child| {
                    if source {
                        &child.outputs
                    } else {
                        &child.inputs
                    }
                })
        };
        // Only the group with many terminals needs more room. Keep device
        // stacks compact and leave >26 pt between targets even at 70% zoom.
        let heights: HashMap<_, _> = d
            .nodes
            .iter()
            .filter_map(|n| {
                let c = n.composite.as_ref()?;
                let rows = c.inputs.len().max(c.outputs.len());
                Some((n.id.as_str(), H + rows.saturating_sub(2) as f32 * 40.))
            })
            .collect();
        let height = |id: &str| heights.get(id).copied().unwrap_or(H);
        let managed = live
            .map(|patch| Managed::new(d, &patch.snapshot["processors"], &patch.bindings))
            .unwrap_or_default();
        let mut positions = arrange_draft(d, split, height, &managed);
        layout
            .draft_selection
            .retain(|key| positions.contains_key(key));
        if positions.is_empty() {
            layout.clear_canvas();
            return div().size_full().child("接続できるデバイスがありません");
        }
        layout
            .positions
            .retain(|name, _| positions.contains_key(name));
        if layout.armed.as_ref().is_some_and(|a| {
            !positions.contains_key(managed.card(&a.id))
                && !positions.contains_key(a.id.split(':').next().unwrap())
        }) {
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
                    .map(|(key, p)| (*p, height(key)))
            })
            .flatten();
        // The shared camera expects a uniform card size. Account for any
        // tall card protruding below the bottom row.
        let (last, bottom) = positions
            .iter()
            .fold((0f32, 0f32), |(last, bottom), (id, p)| {
                (last.max(p.y), bottom.max(p.y + height(id)))
            });
        let tail = bottom - last;
        if fit {
            let (lo, hi) = layout.extents(&positions);
            let extent = hi - lo;
            editor.zoom = ((viewport.x - 40.) / (extent.x + W))
                .min((viewport.y - 40.) / (extent.y + tail))
                .clamp(0.7, 1.);
        }
        let z = editor.zoom;
        let size = point(W, tail) * z;
        layout.track_canvas(&positions, viewport, size, point(0., 0.), z);
        if fit {
            layout.pan = layout.centered.unwrap_or_default();
        }
        if let Some(target) = layout.wheel_origin.take() {
            layout.pan = target;
        }
        // Adding a node far outside a panned viewport must still give
        // immediate visual feedback. Move only the minimum distance.
        if let Some((p, h)) = added {
            let at = p * z + layout.pan;
            let target = point(
                at.x.clamp(16., (viewport.x - size.x - 16.).max(16.)),
                at.y.clamp(16., (viewport.y - h * z - 16.).max(16.)),
            );
            layout.pan += target - at;
        }
        let logical = Rc::new(
            positions
                .iter()
                .map(|(id, p)| (id.clone(), layout.positions.get(id).copied().unwrap_or(*p)))
                .collect::<Positions>(),
        );
        let pan = layout.pan;
        for (id, p) in &mut positions {
            *p = layout.positions.get(id).copied().unwrap_or(*p) * z + pan;
        }
        let anchor = |p: Point<f32>, id: &str, source: bool, port: &str| {
            let y = ports_for(id, source)
                .filter(|ports| ports.len() > 1)
                .and_then(|ports| {
                    ports
                        .iter()
                        .position(|v| v.id == port)
                        .map(|i| (i as f32 + 0.5) / ports.len() as f32)
                })
                .unwrap_or(0.6);
            p + point(if source { size.x } else { 0. }, height(id) * z * y)
        };
        let mut occupied = vec![];
        let mut curves = vec![];
        let mut inks = vec![];
        let mut edges = vec![];
        for e in &d.edges {
            let (Some(&a), Some(&b)) = (
                positions.get(&card_key(&e.from[0], &e.from[1], split)),
                positions.get(managed.card(&card_key(&e.to[0], &e.to[1], split))),
            ) else {
                continue;
            };
            let start = anchor(a, &e.from[0], true, &e.from[1]);
            let end = anchor(b, &e.to[0], false, &e.to[1]);
            let long = end.x - start.x > W * z;
            let bypass = long && !managed.sink_for.is_empty();
            let lift = if bypass && (end.y - start.y).abs() > H * z {
                (end.y - start.y).signum() * 62. * z
            } else if bypass
                && !positions.iter().any(|(id, p)| {
                    p.x > start.x && p.x < end.x && p.y <= start.y && start.y < p.y + height(id) * z
                })
            {
                0.
            } else if long || end.x <= start.x {
                -78. * z
            } else {
                0.
            };
            let (mut c1, mut c2, _) = wire(start, end, true, false, lift, 22. * z, &mut occupied);
            // The live patchbay leaves space for a gain widget. Compact
            // draft lanes need shorter tangents to avoid doubling back.
            if end.x > start.x {
                let mid = (start.x + end.x) * 0.5;
                if !managed.sink_for.is_empty() && !long && start.y == end.y {
                    c1.y = start.y;
                    c2.y = end.y;
                }
                if bypass && (end.y - start.y).abs() > H * z {
                    c1.y = end.y;
                    c2.y = end.y;
                }
                if bypass && lift != 0. {
                    c1.x = start.x + 12. * z;
                }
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
            if this.gesture.is_some() {
                this.drag(e.position, false, cx);
                return;
            }
            if let Some(i) = &mut this.internal
                && i.layout.busy()
                && i.layout.update(e.position, i.zoom, false)
            {
                cx.notify();
            }
        });
        let up = cx.listener(|this, e: &MouseUpEvent, _, cx| {
            if this.gesture.is_some() {
                this.drag(e.position, true, cx);
                return;
            }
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
                                i.layout.draft_selection.clear();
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
            let sink = managed.sink_for.get(&name);
            let node = d.nodes.iter().find(|n| n.id == name);
            let (kind, detail) = if let Some(n) = node {
                if let Some(child) = &n.composite {
                    ("複合ノード", format!("{}  ›", child.id))
                } else if n.builtin.as_deref() == Some("denoise") {
                    let rows = editor.edit.settings(&name);
                    (
                        "ノイズ除去",
                        format!("{:.1} dB", rows[0]["value"].as_f64().unwrap_or_default()),
                    )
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
            } else {
                let input = name.starts_with("$in");
                let label = live
                    .and_then(|patch| patch.labels.get(&name))
                    .cloned()
                    .or_else(|| name.split_once(':').map(|(_, id)| id.to_owned()))
                    .unwrap_or_else(|| {
                        (if input { &d.inputs } else { &d.outputs })
                            .first()
                            .map(|p| p.id.clone())
                            .unwrap_or_default()
                    });
                (
                    if sink.is_some() {
                        "プロセッサ"
                    } else if input {
                        "入力"
                    } else {
                        "出力"
                    },
                    label,
                )
            };
            let editable = node.is_some();
            let quick = controls.remove(&name);
            let inline = quick.is_some();
            let tip = if editable {
                format!("{name} · {detail}")
            } else {
                detail.clone()
            };
            let key = name.clone();
            let menu_key = name.clone();
            let loc = (p - pan) * (1. / z);
            let logical = logical.clone();
            let selected = layout.draft_selection.contains(&name)
                || layout.active_card() == Some(&name)
                || layout
                    .armed
                    .as_ref()
                    .is_some_and(|a| managed.card(&a.id) == name);
            let mut card = col()
                .absolute()
                .left(px(p.x))
                .top(px(p.y))
                .w(px(size.x))
                .h(px(height(&name) * z))
                .gap(px(3. * z))
                .p(px(10. * z))
                .line_height(px(18. * z))
                .when(!inline, |v| v.justify_center())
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
                        if editable {
                            let toggle = e.modifiers.shift || e.modifiers.platform;
                            i.layout.select_draft(&key, toggle, &logical);
                            if toggle {
                                cx.notify();
                                return;
                            }
                        } else {
                            i.layout.draft_selection.clear();
                            i.layout.clear_card();
                        }
                        let action = if editable && e.click_count == 2 {
                            ActionSpec::Item("edit", key.clone())
                        } else if editable {
                            ActionSpec::Item("select", key.clone())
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
                        let Some(i) = &mut this.internal else { return };
                        i.layout.cancel_drag();
                        i.layout.draft_edge = None;
                        let menu = if editable {
                            if !i.layout.draft_selection.contains(&menu_key) {
                                i.layout.draft_selection.clear();
                                i.layout.draft_selection.insert(menu_key.clone());
                            }
                            i.layout.located = Some(menu_key.clone());
                            json!({"op":"menu","id":menu_key})
                        } else {
                            json!({"op":"menu"})
                        };
                        this.internal_action(menu, cx);
                    }),
                )
                .when_some(node, |c, n| {
                    let class = audiorouter::device::Device::node(n);
                    c.child(
                        row()
                            .gap(px(4. * z))
                            .child(symbol::device_symbol(
                                &name,
                                class.symbol,
                                class.has("Effect"),
                                z,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13. * z))
                                    .child(titles[&name].clone()),
                            )
                            .child(symbol::symbol(&name, "private", z)),
                    )
                })
                .when(!editable, |c| {
                    c.child(
                        div()
                            .text_size(px(12. * z))
                            .text_color(rgb(ACCENT))
                            .child(kind),
                    )
                })
                .when(!inline, |c| {
                    c.child(
                        div()
                            .truncate()
                            .text_color(rgb(MUTED))
                            .text_size(px(12. * z))
                            .child(detail),
                    )
                })
                .children(quick);
            for source in [false, true] {
                if (source && name.starts_with("$out"))
                    || (!source && name.starts_with("$in") && sink.is_none())
                {
                    continue;
                }
                let ports = ports_for(&name, source);
                for i in 0..ports.map_or(1, Vec::len) {
                    let suffix = ports
                        .filter(|ports| ports.len() > 1)
                        .map(|ports| ports[i].id.as_str());
                    let id = if !source && let Some(dst) = sink {
                        dst.clone()
                    } else {
                        suffix.map_or_else(|| name.clone(), |s| format!("{name}:{s}"))
                    };
                    let port = Port {
                        id: id.clone(),
                        source,
                        right: source,
                        online: true,
                        pos: anchor(p, &name, source, suffix.unwrap_or("")),
                    };
                    layout.targets.push(port.clone());
                    let active = layout
                        .armed
                        .as_ref()
                        .is_some_and(|a| a.id == id && a.source == source);
                    let compatible = layout
                        .cable
                        .as_ref()
                        .map(|c| &c.port)
                        .or(layout.armed.as_ref())
                        .is_some_and(|a| a.accepts(&port));
                    let color = if source { ACCENT } else { 0x65bdff };
                    let radius = (8. * z).max(7.);
                    let name = id;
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
                                    i.layout.draft_selection.clear();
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
                            .id(SharedString::from(format!("draft-port:{source}:{name}")))
                            .when_some(suffix.map(str::to_owned), |d, label| {
                                d.tooltip(move |_, cx| cx.new(|_| DraftTip(label.clone())).into())
                            }),
                    );
                }
            }
            stage = stage.child(
                card.id(SharedString::from(format!("draft-card:{name}")))
                    .tooltip(move |_, cx| cx.new(|_| DraftTip(tip.clone())).into()),
            );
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
    fn device_cards_and_group_ports_preserve_endpoint_identity() {
        use audiorouter::library;
        let mut d = library::parse(library::EXAMPLE).unwrap();
        let mut other = d.inputs[0].clone();
        other.id = "other".into();
        d.inputs.push(other);
        let positions = arrange_draft(&d, true, |_| H, &Managed::default());
        assert_eq!(positions.len(), d.nodes.len() + 3);
        assert_ne!(
            positions[&card_key("$in", &d.inputs[0].id, true)],
            positions["$in:other"]
        );
        assert_eq!(terminal("$in:other"), json!(["$in", "other"]));
        assert_eq!(terminal("nested1:in2"), json!(["nested1", "in2"]));
        assert_eq!(terminal("gain1"), json!("gain1"));
    }

    #[::core::prelude::v1::test]
    fn managed_processor_shares_a_card_but_keeps_distinct_terminals() {
        let mut d = audiorouter::library::parse(audiorouter::library::EXAMPLE).unwrap();
        let port = |id: &str| audiorouter::composite::Port {
            id: id.into(),
            channels: 1,
        };
        d.inputs = vec![port("app"), port("mic"), port("wet")];
        d.outputs = vec![port("bus"), port("dry"), port("monitor")];
        d.nodes.truncate(1);
        d.nodes[0].id = "trim".into();
        let mut template = d.edges[0].clone();
        let mut wire = |from: &str, to: &str| {
            template.from = if from == "trim" {
                ["trim".into(), "out".into()]
            } else {
                ["$in".into(), from.into()]
            };
            template.to = if to == "trim" {
                ["trim".into(), "in".into()]
            } else {
                ["$out".into(), to.into()]
            };
            template.clone()
        };
        d.edges = vec![
            wire("app", "bus"),
            wire("mic", "dry"),
            wire("wet", "bus"),
            wire("wet", "trim"),
            wire("trim", "monitor"),
        ];
        let bindings = BTreeMap::from([
            ("$in:wet".into(), "koe".into()),
            ("$out:dry".into(), "koe".into()),
        ]);
        let processors = json!([{"device":"koe"}]);
        let m = Managed::new(&d, &processors, &bindings);
        let p = arrange_draft(&d, true, |_| H, &m);
        assert_eq!(p.len(), 6);
        assert_eq!(m.card("$out:dry"), "$in:wet");
        assert_eq!(terminal(&m.sink_for["$in:wet"]), json!(["$out", "dry"]));
        let chain = ["$in:mic", "$in:wet", "trim", "$out:monitor"];
        for pair in chain.windows(2) {
            assert!(p[pair[0]].x < p[pair[1]].x);
            assert_eq!(p[pair[0]].y, p[pair[1]].y);
        }
        assert!(p["$in:app"].y + H < p["trim"].y);
        d.inputs.pop();
        assert!(Managed::new(&d, &processors, &bindings).sink_for.is_empty());
    }

    #[::core::prelude::v1::test]
    fn unused_devices_do_not_push_active_hardware_off_screen() {
        use audiorouter::library;
        let mut d = library::parse(library::EXAMPLE).unwrap();
        let key = card_key("$in", &d.inputs[0].id, true);
        for i in 0..20 {
            let mut extra = d.inputs[0].clone();
            extra.id = format!("extra{i}");
            d.inputs.push(extra);
        }
        let positions = arrange_draft(&d, true, |_| H, &Managed::default());
        assert_eq!(
            positions[&key].y,
            positions[&card_key("$out", &d.outputs[0].id, true)].y
        );
    }

    #[::core::prelude::v1::test]
    fn shift_selection_toggles_without_deleting_only_one_member() {
        let positions = Positions::from([
            ("gain1".into(), point(0., 0.)),
            ("mix1".into(), point(140., 25.)),
        ]);
        let mut l = Layout::default();
        l.select_draft("gain1", false, &positions);
        l.select_draft("mix1", true, &positions);
        assert_eq!(l.draft_delete(), None);
        assert_eq!(l.draft_offsets["gain1"], point(-140., -25.));
        l.cancel_drag();
        l.select_draft("mix1", true, &positions);
        assert_eq!(l.draft_delete(), Some(json!({"op":"delete","id":"gain1"})));
    }

    #[::core::prelude::v1::test]
    fn draft_positions_are_independent_of_edge_order() {
        use audiorouter::library;
        let mut d = library::parse(library::EXAMPLE).unwrap();
        let p = arrange_draft(&d, false, |_| H, &Managed::default());
        assert_eq!(p.len(), d.nodes.len() + 2);
        for e in &d.edges {
            assert!(p[&e.from[0]].x < p[&e.to[0]].x);
        }
        d.edges.reverse();
        assert_eq!(p, arrange_draft(&d, false, |_| H, &Managed::default()));
        d.edges.clear();
        assert_eq!(
            arrange_draft(&d, false, |_| H, &Managed::default()).len(),
            p.len()
        );
    }
}
