use super::*;
mod cable;
mod flow;
mod folds;
#[cfg(native_forms)]
mod internal;
mod processing;
#[cfg(native_forms)]
mod quick;
mod symbol;
pub(super) fn reduced_motion() -> bool {
    flow::reduced_motion()
}
use cable::{Cable, Port};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};

// Keep the same anchor for the meter, hit target and both ends of every cable.
fn control_port_y(height: f32, index: usize, count: usize) -> f32 {
    height * (0.27 + 0.67 * (index as f32 + 0.5) / count.max(1) as f32)
}
fn port_offset(card: &group::Card, first: bool, height: f32) -> f32 {
    if card.processor.is_some() || card.symbol == "fx" {
        return control_port_y(height, 0, 1);
    }
    let detail = card.subtitle.is_some();
    let single = card.input.handle.is_some() != card.output.handle.is_some();
    height
        * match (detail, single, first) {
            (true, true, _) => 0.68,
            (true, false, true) => 0.50,
            (_, _, true) => 0.42,
            (_, _, false) => 0.79,
        }
}

// Resolve at mouse-down using the same geometry as primary clicks. Never
// select or start a drag just to display a menu.
pub(super) trait PatchMenu: InteractiveElement + Sized {
    fn patch_menu(
        self,
        revision: &Value,
        cx: &Context<Dashboard>,
        show_mute: bool,
        hit: impl Fn(Point<Pixels>) -> ActionSpec + 'static,
    ) -> Self {
        #[cfg(target_os = "macos")]
        {
            let revision = revision.clone();
            self.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    if this.state.status["revision"] == revision {
                        this.open_context_menu(hit(e.position), show_mute, w, cx);
                    }
                }),
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (revision, cx, show_mute, hit);
            self
        }
    }
}
impl<T: InteractiveElement> PatchMenu for T {}

#[derive(Default)]
pub(crate) struct Layout {
    folds: folds::Folds,
    origin: Rc<Cell<Point<Pixels>>>,
    fit_pending: bool,
    wheel_origin: Option<Point<f32>>,
    wheel_save: Option<gpui::Task<()>>,
    targets: Vec<Port>,
    cable: Option<Cable>,
    #[cfg(native_forms)]
    armed: Option<Port>,
    #[cfg(native_forms)]
    draft_edge: Option<String>,
    #[cfg(native_forms)]
    draft_auto_fit: bool,
    #[cfg(native_forms)]
    pub(crate) draft_selection: std::collections::BTreeSet<String>,
    #[cfg(native_forms)]
    draft_offsets: Positions,
    hover: Option<usize>,
    pub(super) context_open: bool,
    pub(crate) flowing: bool,
    pub(crate) names: BTreeMap<String, String>,
    pub(crate) pins: BTreeMap<String, String>,
    reveal: Option<String>,
    located: Option<String>,
    editing: Option<String>,
    positions: HashMap<String, Point<f32>>,
    pan: Point<f32>,
    visible: std::collections::BTreeSet<String>,
    centered: Option<Point<f32>>,
    auto_pan: Point<f32>,
    pub(crate) layout_epoch: u64,
    projection: f32,
    press_cancelled: bool,
    press: Option<(Point<Pixels>, ActionSpec)>,
    drag: Option<(Option<String>, Point<Pixels>, Point<f32>)>,
    pub(super) scaling: Option<(Pixels, f32)>,
    pub(crate) locked: bool,
}
impl Layout {
    pub(crate) fn locate(&mut self, key: String) {
        self.clear_card();
        if let Some(id) = self.folds.owner(&key) {
            self.folds.open = Some(id);
        }
        self.reveal = Some(key.clone());
        self.located = Some(key);
    }
    pub(crate) fn clear_card(&mut self) {
        self.reveal = None;
        self.located = None;
        self.editing = None;
    }
    #[cfg(native_forms)]
    pub(crate) fn edit_card(&mut self, key: String) {
        self.clear_card();
        self.editing = Some(key);
    }
    #[cfg(native_forms)]
    pub(crate) fn close_card(&mut self) {
        self.editing = None;
    }
    pub(in crate::view) fn active_card(&self) -> Option<&str> {
        self.drag
            .as_ref()
            .and_then(|(key, _, _)| key.as_deref())
            .or(self.editing.as_deref())
            .or(self.located.as_deref())
    }

    pub(super) fn busy(&self) -> bool {
        self.press_cancelled
            || self.press.is_some()
            || self.drag.is_some()
            || self.pending_cable()
            || self.scaling.is_some()
    }
    fn wheel_zoom(
        &mut self,
        zoom: f32,
        delta: ScrollDelta,
        cursor: Point<f32>,
        pan: Point<f32>,
    ) -> Option<f32> {
        // React Flow uses exponential wheel scaling. GPUI reports up as positive.
        let exponent = match delta {
            ScrollDelta::Pixels(p) => f32::from(p.y) * 0.002,
            ScrollDelta::Lines(p) => p.y * 0.05,
        };
        let next = (zoom * exponent.exp2()).clamp(0.7, 1.6);
        if !next.is_finite() || next == zoom {
            return None;
        }
        // Multiple wheel events can arrive between renders.
        let from = self.wheel_origin.unwrap_or(pan);
        self.wheel_origin = Some(cursor - (cursor - from) * (next / zoom));
        Some(next)
    }
    // Resolve a named placeholder once. A later device with the same name
    // must not take the position or identity of the original.
    pub(crate) fn bind_pins(&mut self, devices: &Value) -> bool {
        let changes: Vec<_> = self
            .pins
            .keys()
            .filter(|k| k.starts_with("missing:"))
            .filter_map(|k| {
                let id = group::pinned_key(devices, k);
                (id != *k).then(|| (k.clone(), id))
            })
            .collect();
        for (old, new) in &changes {
            self.folds.bind_pin(old, new);
            if let Some(title) = self.pins.remove(old) {
                self.pins.entry(new.clone()).or_insert(title);
            }
            if let Some(location) = self.positions.remove(old) {
                self.positions.entry(new.clone()).or_insert(location);
            }
            for key in [&mut self.reveal, &mut self.located, &mut self.editing] {
                if key.as_ref() == Some(old) {
                    *key = Some(new.clone());
                }
            }
        }
        !changes.is_empty()
    }
    pub(crate) fn load() -> (Self, f32) {
        let value = audiorouter::state_dir()
            .ok()
            .and_then(|dir| std::fs::read(dir.join("dashboard-layout.json")).ok())
            .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
            .unwrap_or_default();
        Self::decode(&value)
    }
    pub(crate) fn decode(v: &Value) -> (Self, f32) {
        let coordinate = |v: &Value| v.as_f64().unwrap_or_default().clamp(-1e5, 1e5) as f32;
        let pair = |v: &Value| point(coordinate(&v[0]), coordinate(&v[1]));
        let mut layout = Self {
            names: serde_json::from_value(v["names"].clone()).unwrap_or_default(),
            pins: serde_json::from_value(v["pins"].clone()).unwrap_or_default(),
            folds: folds::Folds::decode(&v["folds"]),
            pan: pair(&v["pan"]),
            locked: v["locked"] == true,
            ..Self::default()
        };
        if let Some(nodes) = v["nodes"].as_object() {
            for (k, xy) in nodes.iter().filter(|(_, xy)| xy.is_array()) {
                layout.positions.insert(k.clone(), pair(xy));
            }
        }
        (
            layout,
            v["zoom"].as_f64().unwrap_or(1.).clamp(0.7, 1.6) as f32,
        )
    }
    pub(crate) fn encode(&self, zoom: f32) -> Value {
        let mut nodes = serde_json::Map::new();
        for (key, p) in &self.positions {
            nodes.insert(key.clone(), json!([p.x, p.y]));
        }
        json!({"folds":{"groups":self.folds.groups,"open":self.folds.open},"names":self.names,"pins":self.pins,"pan":[self.pan.x,self.pan.y],"nodes":nodes,"zoom":zoom,"locked":self.locked})
    }
    pub(crate) fn store(v: Value) -> std::io::Result<()> {
        let dir = audiorouter::state_dir()?;
        let tmp = dir.join(format!("dashboard-layout-{}.tmp", std::process::id()));
        std::fs::write(&tmp, v.to_string())?;
        std::fs::rename(tmp, dir.join("dashboard-layout.json"))
    }

    fn changed(&mut self) {
        self.layout_epoch = self.layout_epoch.wrapping_add(1);
    }
    pub(super) fn clear_canvas(&mut self) {
        if !self.visible.is_empty() {
            self.visible.clear();
            self.centered = None;
            self.changed();
        }
    }
    // Both targets use the same viewport origin as the rendered card positions.
    // Camera offsets are pixels, manual coordinates are unscaled canvas units.
    fn track_canvas(
        &mut self,
        nodes: &Positions,
        viewport: Point<f32>,
        card: Point<f32>,
        origin: Point<f32>,
        zoom: f32,
    ) {
        if !self.visible.iter().eq(nodes.keys()) {
            if self
                .active_card()
                .is_some_and(|key| !nodes.contains_key(key))
            {
                self.clear_card();
            }
            self.visible = nodes.keys().cloned().collect();
            self.changed();
        }
        let center = (viewport - card) * 0.5 - origin;
        let (lo, hi) = self.extents(nodes);
        let manual = center - (lo + hi) * (0.5 * zoom);
        let extent = nodes
            .values()
            .fold(point(0f32, 0f32), |p, n| point(p.x.max(n.x), p.y.max(n.y)));
        let automatic = center - extent * (0.5 * zoom);
        if self.centered != Some(manual) || self.auto_pan != automatic {
            self.centered = Some(manual);
            self.auto_pan = automatic;
            self.changed();
        }
    }
    pub(crate) fn can_align(&self) -> bool {
        !self.locked && self.visible.iter().any(|k| self.positions.contains_key(k))
    }
    pub(crate) fn can_center(&self) -> bool {
        self.centered
            .is_some_and(|p| (p.x - self.pan.x).abs() > 0.01 || (p.y - self.pan.y).abs() > 0.01)
    }
    pub(crate) fn align(&mut self) {
        if !self.can_align() {
            return;
        }
        self.positions.retain(|key, _| !self.visible.contains(key));
        self.move_camera(self.auto_pan);
    }
    pub(crate) fn center(&mut self) {
        if let Some(target) = self.centered {
            self.move_camera(target);
        }
    }
    fn move_camera(&mut self, pan: Point<f32>) {
        self.pan = pan;
        self.wheel_origin = None;
        self.reveal = None;
        self.cancel_drag();
        self.changed();
    }
    pub(super) fn cancel_drag(&mut self) {
        #[cfg(native_forms)]
        {
            self.armed = None;
            self.draft_offsets.clear();
        }
        self.press_cancelled = false;
        self.press = None;
        self.cable = None;
        self.scaling = None;
        self.drag = None;
    }
    fn begin(
        &mut self,
        point: Point<Pixels>,
        key: Option<String>,
        origin: Point<f32>,
        action: ActionSpec,
    ) {
        self.press = Some((point, action));
        self.drag = (key.is_none() || !self.locked).then_some((key, point, origin));
    }
    fn clicking(&self, p: Point<Pixels>) -> bool {
        self.press.as_ref().is_some_and(|(start, _)| {
            let d = p - *start;
            f32::from(d.x).hypot(f32::from(d.y)) <= 4.
        })
    }
    pub(crate) fn pending_cable(&self) -> bool {
        self.cable.is_some()
    }
    pub(super) fn release_click(&mut self, p: Point<Pixels>) -> Option<ActionSpec> {
        self.press_cancelled = false;
        if let Some(action) = self.cable_end(p) {
            return Some(action);
        }
        let click = self.clicking(p);
        let (_, action) = self.press.take()?;
        if click {
            self.drag = None;
            (!matches!(action, ActionSpec::Port(_))).then_some(action)
        } else {
            None
        }
    }
    pub(crate) fn update(&mut self, p: Point<Pixels>, zoom: f32, done: bool) -> bool {
        // Small hand tremors are clicks, not persistent layout changes. Once
        // dragging starts, returning to the press point cannot fire a click.
        if self.cable_move(p) {
            return true;
        }
        if self.clicking(p) {
            return false;
        }
        // Locked cards and arrow buttons have no drag object. Remember
        // their cancelled click until mouse-up so scrolling cannot edit gain.
        self.press_cancelled |= self.press.take().is_some() && !done;
        let Some((key, origin, start)) = &self.drag else {
            return false;
        };
        let d = p - *origin;
        let scale = if key.is_some() { zoom } else { 1. };
        let horizontal = if key.is_some() && self.projection > 0. {
            self.projection
        } else {
            1.
        };
        let pos = point(
            start.x + f32::from(d.x) / (scale * horizontal),
            start.y + f32::from(d.y) / scale,
        );
        if let Some(key) = key {
            self.positions.insert(key.clone(), pos);
            #[cfg(native_forms)]
            for (id, delta) in &self.draft_offsets {
                self.positions.insert(id.clone(), pos + *delta);
            }
        } else {
            self.pan = pos;
        }
        self.changed();
        if done {
            self.drag = None;
        }
        true
    }
}
// Reserve the full gain chip and both ports at default scale. Manual device
// positions remain in the undocked coordinate system, even after dragging.
fn lane_size(width: f32, zoom: f32) -> (f32, f32) {
    let card = ((width - 242.) * 0.5).clamp(140., 216.) * zoom;
    let gap = ((width - 32.) * zoom - 2. * card).clamp(210. * zoom, 385. * zoom);
    (card, gap)
}
// A two-stage signal path can share a column with an independent app
// feeding the final mix. Assign levels from the sinks so every cable spans
// one gap. Keep cycles, shortcuts and larger graphs on the general layout.
fn signal_columns(links: &[[String; 2]], count: usize) -> Option<BTreeMap<String, Point<f32>>> {
    if !(4..=6).contains(&count) {
        return None;
    }
    let mut columns: [Vec<&str>; 3] = Default::default();
    for name in links.iter().flatten() {
        if columns.iter().any(|col| col.contains(&name.as_str())) {
            continue;
        }
        let mut targets = links.iter().filter(|[from, _]| from == name);
        let col = if targets.clone().next().is_none() {
            2
        } else if targets.any(|[_, to]| links.iter().any(|[from, _]| from == to)) {
            0
        } else {
            1
        };
        columns[col].push(name);
    }
    if columns.iter().any(|c| c.is_empty() || c.len() > 2)
        || columns.iter().map(Vec::len).sum::<usize>() != count
    {
        return None;
    }
    // Keep the monitor above the mix when app capture is toggled.
    columns[2].sort_by_key(|name| *name != "device:system:output");
    // Put the shared sink beside the secondary source, independent of route order.
    if columns[1].len() == 2 {
        columns[1].sort_by_key(|name| !links.iter().any(|[_, to]| to == *name));
        let secondary = columns[1][1];
        columns[2].sort_by_key(|name| {
            links
                .iter()
                .any(|[from, to]| from == secondary && to == *name)
        });
    }
    let mut nodes = BTreeMap::new();
    for (col, names) in columns.iter().enumerate() {
        for (row, name) in names.iter().enumerate() {
            let centered = names.len() == 1 && !(col == 0 && columns[1].len() == 2);
            nodes.insert(
                (*name).to_owned(),
                point(col as f32, if centered { 124. } else { row as f32 * 248. }),
            );
        }
    }
    links
        .iter()
        .all(|[from, to]| nodes[to].x == nodes[from].x + 1.)
        .then_some(nodes)
}

fn arrange(routes: &[[String; 2]]) -> BTreeMap<String, Point<f32>> {
    let mut nodes = BTreeMap::new();
    let mut columns = [0usize; 2];
    for route in routes {
        let mut side = 0;
        for alias in route {
            let pos = nodes.entry(alias.to_owned()).or_insert_with(|| {
                let y = columns[side] as f32 * 248.;
                columns[side] += 1;
                point([0., 580.][side], y)
            });
            side = usize::from(pos.x < 300.);
        }
    }
    // Center the shorter column, so a shared processor sits between the
    // two endpoints rather than level with either endpoint.
    let longest = columns[0].max(columns[1]);
    for p in nodes.values_mut() {
        let side = usize::from(p.x > 0.);
        p.y += (longest - columns[side]) as f32 * 124.;
    }
    nodes
}

type Positions = BTreeMap<String, Point<f32>>;

fn place(
    links: &[[String; 2]],
    cards: &BTreeMap<String, group::Card>,
    compact: bool,
    width: f32,
) -> (Positions, bool) {
    let stages = (compact && width >= 828.)
        .then(|| signal_columns(links, cards.len()))
        .flatten();
    let triple = stages.is_some();
    let mut positions = stages.unwrap_or_else(|| arrange(links));
    for name in cards.keys() {
        if positions.contains_key(name) {
            continue;
        }
        let mut slots = [0.0f32; 2];
        for pos in positions.values() {
            let side = usize::from(pos.x > 0.);
            slots[side] = slots[side].max(pos.y + 248.);
        }
        let side = usize::from(slots[0] > slots[1]);
        positions.insert(name.clone(), point([0., 580.][side], slots[side]));
    }

    (positions, triple)
}

fn rows(nodes: &Positions) -> f32 {
    nodes.values().map(|p| p.y / 248.).fold(0., f32::max)
}

// Compute the layout at 100%, then scale. A zoom gesture must never
// change column count or redistribute the rows under the pointer.
fn dimensions(
    nodes: &mut Positions,
    triple: bool,
    multi: bool,
    width: f32,
    height: f32,
    z: f32,
) -> (f32, f32) {
    let (w, gap) = if triple {
        let margins = (width - 796.).clamp(32., 92.);
        let card = ((width - margins - 360.) / 3.).clamp(148., 216.);
        (card * z, ((width - margins - 3. * card) / 2.).min(300.) * z)
    } else {
        lane_size(width, z)
    };
    let pitch = if multi {
        ((height - 246.) / rows(nodes).max(1.)).clamp(170., 248.)
    } else {
        248.
    };
    for p in nodes.values_mut() {
        if p.x > 0. {
            p.x = (if triple { p.x } else { 1. }) * (w + gap) / z;
        }
        p.y *= pitch / 248.;
    }
    (w, gap)
}

impl Layout {
    pub(crate) fn opening_size(
        &mut self,
        first: Option<&Update>,
        available: Point<f32>,
    ) -> Point<f32> {
        // Even a late first graph (startup timeout, empty preset) gets fitted.
        self.fit_pending = true;
        let cap = |w: f32, h: f32| point(w.min(available.x), h.min(available.y));
        let extra = if cfg!(target_os = "macos") {
            point(0., 0.)
        } else {
            point(24., 92.)
        };
        let fallback = cap(960. + extra.x, 412. + extra.y);
        let Some(Update::Sync(state, _)) = first else {
            return fallback;
        };
        let data = &state.status["data"];
        let snapshot = &data["snapshot"];
        if !super::compact::active(snapshot) {
            return fallback;
        }
        let graph = &data["graph"];
        let mut devices = state.devices.clone();
        group::attach_registry(&mut devices, data);
        let (mut cards, links) = group::cards(
            list(&graph["routes"]),
            graph,
            &snapshot["processors"],
            &devices,
        );
        group::include_pins(&mut cards, &devices, &self.pins);
        if cards.is_empty() {
            return cap(640., 380. + extra.y);
        }
        let view = self.folds.project(&mut cards, links);
        let links = view.links;
        let (nodes, triple) = place(&links, &cards, true, available.x - extra.x);
        let width = if triple {
            980.
        } else if cards.len() == 1 {
            556.
        } else {
            776.
        };
        let n = rows(&nodes);
        let footer = if !state.draft.is_null() && state.draft != *graph {
            46.
        } else {
            0.
        };
        cap(
            width + extra.x,
            (246. + n * 188.).clamp(380., 624.) + extra.y + footer,
        )
    }

    fn fit_once(
        &mut self,
        nodes: &Positions,
        card: f32,
        canvas: Point<f32>,
        loopback: bool,
        zoom: &mut f32,
    ) {
        if nodes.is_empty() || !std::mem::take(&mut self.fit_pending) {
            return;
        }
        let (lo, hi) = self.extents(nodes);
        let span = hi - lo + point(card + if loopback { 280. } else { 0. }, 150.);
        *zoom = ((canvas.x - 32.) / span.x)
            .min((canvas.y - 64.) / span.y)
            .clamp(0.7, 1.);
        // Translate only the camera. Preserve every saved node coordinate.
        self.pan = lo * -*zoom;
        if !self.positions.is_empty() {
            let mut base_extent = point(0f32, 0f32);
            for p in nodes.values() {
                base_extent.x = base_extent.x.max(p.x);
                base_extent.y = base_extent.y.max(p.y);
            }
            self.pan = self.pan + (base_extent - (hi - lo)) * (0.5 * *zoom);
        }
    }

    fn extents(&self, nodes: &Positions) -> (Point<f32>, Point<f32>) {
        let mut lo = point(f32::INFINITY, f32::INFINITY);
        let mut hi = point(f32::NEG_INFINITY, f32::NEG_INFINITY);
        for (key, p) in nodes {
            let p = self.positions.get(key).unwrap_or(p);
            lo.x = lo.x.min(p.x);
            lo.y = lo.y.min(p.y);
            hi.x = hi.x.max(p.x);
            hi.y = hi.y.max(p.y);
        }
        (lo, hi)
    }
}

fn bezier(a: f32, b: f32, c: f32, d: f32, t: f32) -> f32 {
    let u = 1. - t;
    u * u * u * a + 3. * u * u * t * b + 3. * u * t * t * c + t * t * t * d
}

// Keep the control on its own wire. When wires meet, bend the actual
// curve through a free lane instead of shifting just the label off it.
fn wire(
    start: Point<f32>,
    end: Point<f32>,
    source_right: bool,
    sink_right: bool,
    lift: f32,
    spacing: f32,
    occupied: &mut Vec<Point<f32>>,
) -> (Point<f32>, Point<f32>, Point<f32>) {
    let bend = ((end.x - start.x).abs() * 0.4).max(65.);
    let mut c1 = point(start.x + if source_right { bend } else { -bend }, start.y);
    let mut c2 = point(end.x + if sink_right { bend } else { -bend }, end.y);
    if source_right == sink_right && (start.x - end.x).abs() < 1. {
        // A local loop must clear the device card on the outside.
        let outward = if source_right { 220. } else { -220. };
        c1.x = start.x + outward;
        c2.x = end.x + outward;
    }
    // Center controls continuously as the inspector narrows the canvas.
    let span = end.x - start.x;
    let offset = ((span.abs() - 220.) / 100.).clamp(0., 1.) * 0.1;
    let t = 0.5 - span.signum() * offset;
    let x = bezier(start.x, c1.x, c2.x, end.x, t);
    let base = bezier(start.y, c1.y, c2.y, end.y, t);
    let mut y = base + lift;
    // Sorting the blocked intervals avoids repeated scans for parallel links.
    let mut blocked = occupied
        .iter()
        .filter(|p| (x - p.x).abs() < 244.)
        .map(|p| p.y)
        .collect::<Vec<_>>();
    blocked.sort_by(f32::total_cmp);
    for other in blocked {
        if (y - other).abs() < spacing {
            y = other + spacing + 2.;
        }
    }
    let shift = (y - base) / (3. * t * (1. - t));
    c1.y += shift;
    c2.y += shift;
    let anchor = point(x, y);
    occupied.push(anchor);
    (c1, c2, anchor)
}

type Curve = [Point<f32>; 4];

fn segment_distance_sq(p: Point<f32>, a: Point<f32>, b: Point<f32>) -> f32 {
    let d = b - a;
    let q = p - a;
    let t = ((d.x * q.x + d.y * q.y) / (d.x * d.x + d.y * d.y).max(f32::EPSILON)).clamp(0., 1.);
    (q.x - t * d.x).powi(2) + (q.y - t * d.y).powi(2)
}

// Subdivide only on a press, in the same logical points used to paint.
// A control polygon within 1/8 pt of the chord is flat enough for hit tests.
fn distance_sq(p: Point<f32>, [a, b, c, d]: Curve, depth: u8) -> f32 {
    if depth == 0 || segment_distance_sq(b, a, d).max(segment_distance_sq(c, a, d)) <= 0.015625 {
        return segment_distance_sq(p, a, d);
    }
    let mid = |a: Point<f32>, b: Point<f32>| point((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
    let ab = mid(a, b);
    let bc = mid(b, c);
    let cd = mid(c, d);
    let left = mid(ab, bc);
    let right = mid(bc, cd);
    let center = mid(left, right);
    distance_sq(p, [a, ab, left, center], depth - 1).min(distance_sq(
        p,
        [center, right, cd, d],
        depth - 1,
    ))
}

fn hit_route(curves: &[(Curve, u32)], p: Point<f32>) -> Option<usize> {
    // React Flow's old interactionWidth was 30. Ties go to the topmost path.
    curves
        .iter()
        .enumerate()
        .rev()
        .map(|(i, (curve, _))| (i, distance_sq(p, *curve, 10)))
        .filter(|(_, d)| *d <= 15. * 15.)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

fn remap(a: ActionSpec, lanes: &[usize]) -> ActionSpec {
    match a {
        ActionSpec::Focus(i) => ActionSpec::Focus(lanes[i]),
        _ => a,
    }
}
fn wire_target(
    curves: &[(Curve, u32)],
    position: Point<Pixels>,
    origin: Point<Pixels>,
) -> ActionSpec {
    let p = position - origin;
    hit_route(curves, point(f32::from(p.x), f32::from(p.y)))
        .map(ActionSpec::Focus)
        .unwrap_or(ActionSpec::Panel(""))
}

// A port with a single cable identifies the route unambiguously. A shared
// port opens the device's connection list, never an arbitrary first route.
fn port_routes(links: &[[String; 2]]) -> HashMap<(&str, usize), Option<usize>> {
    let mut map = HashMap::new();
    for (i, pair) in links.iter().enumerate() {
        for (side, device) in pair.iter().enumerate() {
            map.entry((device.as_str(), side))
                .and_modify(|v| *v = None)
                .or_insert(Some(i));
        }
    }
    map
}

// 0.5 route, dimmed route, ring and dimmed ring converted from OKLCH to sRGB.
fn route_color(panel: &str, focus: usize, index: usize, dim: bool) -> u32 {
    let selected = matches!(panel, "selected" | "channels") && focus == index;
    match (selected, dim) {
        (false, false) => 0x28acdf,
        (false, true) => 0x317098,
        (true, false) => 0x00beff,
        (true, true) => 0x89a9c1,
    }
}
// IDs, endpoints and route bindings come from one status snapshot. A route.list
// from a second control request could already refer to another graph.
fn same_route(old: &Value, i: usize, new: &Value, j: usize) -> bool {
    let a = &old["graph"]["routes"][i];
    let b = &new["graph"]["routes"][j];
    if !a.is_object() || !b.is_object() || a["composite"] != b["composite"] {
        return false;
    }
    for k in ["from", "to"] {
        if a[k] != b[k] {
            return false;
        }
        let endpoint = |state: &Value| {
            list(&state["graph"]["devices"])
                .iter()
                .find(|d| d["name"] == a[k])
                .map(|d| d["device"].clone())
        };
        if endpoint(old) != endpoint(new) {
            return false;
        }
    }
    // Manual routes may have an index assigned as the transport ID. Match
    // their channel mapping rather than following a recycled index.
    let id = |state: &Value, n: usize| {
        let r = &state["snapshot"]["routes"][n];
        if r["manual"] == true {
            state["graph"]["routes"][n]["id"].clone()
        } else {
            r["id"].clone()
        }
    };
    let (left, right) = (id(old, i), id(new, j));
    left == right
        && (left.is_string()
            || (a["from_channels"] == b["from_channels"] && a["to_channels"] == b["to_channels"]))
}

fn relocated(old: &Value, index: usize, new: &Value) -> Option<usize> {
    let mut candidates =
        (0..list(&new["graph"]["routes"]).len()).filter(|j| same_route(old, index, new, *j));
    let found = candidates.next()?;
    candidates.next().is_none().then_some(found)
}

pub(crate) fn active(d: &Value) -> bool {
    d["runtime"]["state"] == "running"
        && d["paused"] != true
        && d["panic"] != true
        && d["muted"] != true
        && d["error"].is_null()
}
impl Dashboard {
    fn set_wire_hover(&mut self, next: Option<usize>, cx: &mut Context<Self>) {
        if self.layout.hover != next {
            self.layout.hover = next;
            cx.notify();
        }
    }
    pub(crate) fn reconcile_selection(&mut self, next: &Value) {
        let old = self.data();
        let n = list(&old["graph"]["routes"]).len();
        if n == list(&next["graph"]["routes"]).len() && (0..n).all(|i| same_route(old, i, next, i))
        {
            return;
        }
        let focus = relocated(old, self.focus, next);
        self.layout.hover = None;
        self.cancel_drag();
        self.matrix = None;
        self.focus = focus.unwrap_or_default();
        if focus.is_none() && matches!(self.panel, "selected" | "channels") {
            self.panel = "";
        }
    }

    pub(crate) fn pin_device(&mut self, id: String, title: String) {
        let key = group::pinned_key(&self.state.devices, &id);
        let (cards, _) = group::displayed_cards(self.data(), &self.state.devices);
        if !cards.contains_key(&key)
            && !self
                .layout
                .pins
                .keys()
                .any(|k| group::pinned_key(&self.state.devices, k) == key)
        {
            // A typed name that already identifies one connected device
            // should stay attached to its ID, just like a picker choice.
            self.layout.pins.insert(key.clone(), title);
        }
        self.layout.locate(key);
        self.panel = "";
        self.save_layout();
    }
    pub(crate) fn unpin_device(&mut self, id: &str) {
        if self.panel == "device" && self.item == id {
            self.remove_pin(id);
        }
    }
    pub(crate) fn forget_device(&mut self, id: &str) {
        self.remove_pin(id);
    }
    pub(super) fn remove_pin(&mut self, id: &str) {
        let (connected, _) = group::displayed_cards(self.data(), &self.state.devices);
        if connected.contains_key(id) {
            return;
        }
        self.layout
            .pins
            .retain(|k, _| group::pinned_key(&self.state.devices, k) != id);
        self.layout.positions.remove(id);
        if self.panel == "device" && self.item == id {
            self.panel = "";
        }
        self.save_layout();
    }
    pub(super) fn card_name(&self, key: &str, fallback: &str) -> String {
        if let Some(name) = key
            .strip_prefix("device:coreaudio:")
            .and_then(|uid| self.endpoint_name(uid))
        {
            return name.clone();
        }
        key.strip_prefix("device:")
            .and_then(|id| {
                list(&self.state.devices["all"])
                    .iter()
                    .find(|d| d["id"] == id)
            })
            .map(|d| self.device_title(d))
            .unwrap_or_else(|| fallback.to_owned())
    }
    pub(super) fn device_details(&mut self, cx: &Context<Self>) -> Div {
        let (mut cards, links) = group::displayed_cards(self.data(), &self.state.devices);
        group::include_pins(&mut cards, &self.state.devices, &self.layout.pins);
        let Some(card) = cards.get(&self.item) else {
            return label("機器が見つかりません。");
        };
        let mut body = col().child(self.card_name(&self.item, &card.title));
        if !links.iter().flatten().any(|key| key == &self.item) {
            return body.child(label("接続はありません。")).child(self.btn(
                "配線図から取り除く",
                PANEL,
                ActionSpec::Unpin(self.item.clone()),
                cx,
            ));
        }
        for (i, [from, to]) in links.iter().enumerate() {
            if from != &self.item && to != &self.item {
                continue;
            }
            let (arrow, peer) = if from == to {
                ("↻", to)
            } else if from == &self.item {
                ("→", to)
            } else {
                ("←", from)
            };
            let title = format!("{arrow}  {}", self.card_name(peer, &cards[peer].title));
            let status = self.route_label(i);
            body = body.child(
                div()
                    .id(SharedString::from(format!("route:{i}:{from}:{to}")))
                    .child(self.entry(title, status, ActionSpec::Focus(i), cx)),
            );
        }
        body
    }
    pub(crate) fn clear_nodes(&mut self) {
        self.layout.folds.selection.clear();
        #[cfg(native_forms)]
        if let Some(s) = self.internal.as_mut().filter(|s| s.inline()) {
            s.layout.draft_selection.clear();
        }
    }
    fn inline_canvas(&self) -> bool {
        #[cfg(native_forms)]
        {
            self.internal.as_ref().is_some_and(|s| s.inline())
        }
        #[cfg(not(native_forms))]
        {
            false
        }
    }
    pub(super) fn patchbay(&mut self, routes: &[Value], edge: &Value, cx: &Context<Self>) -> Div {
        let mut refs = Vec::new();
        edge_refs(edge, &mut refs);
        let show_mute = edge.is_null() || refs.contains(&"edge.mute");
        let compact = super::compact::active(self.snapshot());
        let native_canvas = compact && cfg!(all(target_os = "macos", not(test)));
        let height = if native_canvas {
            let draft = !self.state.draft.is_null() && self.state.draft != self.data()["graph"];
            (self.viewport.y - if draft { 46. } else { 0. }).max(218.)
        } else if compact {
            (self.viewport.y - 92.).max(218.)
        } else {
            331.
        };
        let width = if native_canvas {
            self.viewport.x
        } else if compact {
            self.viewport.x - 24.
        } else {
            (self.viewport.x - 390.).max(620.)
        };

        let projection = 1.;
        self.layout.projection = projection;
        let (mut cards, links) = group::cards(
            routes,
            &self.data()["graph"],
            &self.snapshot()["processors"],
            &self.state.devices,
        );
        group::include_pins(&mut cards, &self.state.devices, &self.layout.pins);
        let wiring = processing::Wiring::project(self, &mut cards, links);
        self.layout
            .folds
            .selection
            .retain(|k| cards.contains_key(k));
        let mut view = self.layout.folds.project(&mut cards, wiring.links.clone());
        #[cfg(native_forms)]
        for summary in view.summaries.values_mut() {
            summary.public = self
                .boundary_publications(summary.id)
                .iter()
                .any(|r| r["publication"]["published"] == true);
        }
        let has_nodes = cards.keys().any(|k| k.starts_with("node:"));
        let wiring = Rc::new(wiring);
        let view = Rc::new(view);
        let links = &view.links;
        let (mut positions, triple) = place(links, &cards, compact, width);
        let multi = (native_canvas || triple) && positions.values().any(|p| p.y > 0.);
        let (card, lane) = if has_nodes {
            let (pos, w) = processing::arrange_nodes(links, &cards, width, height);
            positions = pos;
            (w, 0.)
        } else {
            dimensions(&mut positions, triple, multi, width, height, 1.)
        };
        self.layout.fit_once(
            &positions,
            card,
            point(width, height),
            cards.len() == 1 && !links.is_empty(),
            &mut self.zoom,
        );
        let z = self.zoom;
        let (w, h, gap) = (card * z, 150. * z, lane * z);
        let content_h = positions.values().map(|p| p.y * z + h).fold(0., f32::max);
        // Only pan and scale the contents. Growing this element would
        // push draft actions out of the viewport.
        let content_w = if has_nodes {
            positions.values().map(|p| p.x * z + w).fold(0., f32::max)
        } else if cards.len() == 1 {
            w + if links.is_empty() { 0. } else { 280. * z }
        } else if triple {
            3. * w + 2. * gap
        } else {
            2. * w + gap
        };
        let origin_offset = point(
            ((width - content_w) / 2.).max(16.),
            ((height - content_h) / 2.).max(16.),
        );
        self.layout.track_canvas(
            &positions,
            point(width, height),
            point(w, h),
            origin_offset,
            z,
        );
        let mut pan = self.layout.pan + origin_offset;
        // Account for automatic centering changing with the new scale.
        if let Some(target) = self.layout.wheel_origin.take() {
            self.layout.pan = self.layout.pan + (target - pan);
            self.layout.changed();
            pan = target;
        }
        if let Some(key) = self.layout.reveal.take()
            && let Some(base) = self
                .layout
                .positions
                .get(&key)
                .or_else(|| positions.get(&key))
        {
            let x = base.x * z * projection + pan.x;
            let y = base.y * z + pan.y;
            let delta = point(
                x.clamp(16., (width - w - 16.).max(16.)) - x,
                y.clamp(16., (height - h - 16.).max(16.)) - y,
            );
            self.layout.pan = self.layout.pan + delta;
            self.layout.changed();
            pan = pan + delta;
            self.save_layout();
        }
        for (k, p) in &mut positions {
            let base = self.layout.positions.get(k).copied().unwrap_or(*p);
            *p = point(base.x * z * projection + pan.x, base.y * z + pan.y);
        }
        // Pick one side per port, shared by all fan-in/fan-out links.
        let ports = port_routes(links);
        let mut source_side = HashMap::new();
        let mut sink_side = HashMap::new();
        for [from, to] in links {
            let right = positions[from].x <= positions[to].x;
            source_side.entry(from.as_str()).or_insert(right);
            sink_side
                .entry(to.as_str())
                .or_insert(if from == to { right } else { !right });
        }
        // Dials and processing nodes have no per-side meter rows. Keep
        // opposite directions on opposite sides even when cables double back.
        for (name, card) in &cards {
            if card.processor.is_some() || card.symbol == "fx" || name.starts_with("node:") {
                if let Some((key, right)) = source_side.get_key_value(name.as_str()) {
                    sink_side.insert(*key, !*right);
                } else if let Some((key, right)) = sink_side.get_key_value(name.as_str()) {
                    source_side.insert(*key, !*right);
                }
            }
        }
        let port_y = |name: &str, card: &group::Card, source: bool| {
            let input_first = source_side
                .get(name)
                .or_else(|| sink_side.get(name))
                .copied()
                .unwrap_or(true);
            port_offset(card, source == input_first, h)
        };
        self.layout.targets.clear();
        let mut curves = vec![];
        let mut inks = vec![];
        let running = active(self.data());
        let mut endpoints = HashMap::new();
        let mut chips = vec![];
        let mut lanes = Vec::new();
        let mut occupied = Vec::new();
        // Only admitted routes reach the audio engine, in graph order.
        for (lane, &i) in view.routes.iter().enumerate() {
            let segment = i;
            let route = if wiring.edges.is_empty() {
                Some(i)
            } else {
                wiring.routes[i]
            };
            let i = route.unwrap_or(routes.len() + segment);
            let r = routes.get(i).unwrap_or(&Value::Null);
            let [from, to] = &links[lane];
            let a = positions[from];
            let b = positions[to];
            let reverse = b.x < a.x;
            let source_right = source_side[from.as_str()];
            let sink_right = sink_side[to.as_str()];
            let start = point(
                a.x + if source_right { w } else { 0. },
                a.y + wiring
                    .wire_y(segment, from, true, h)
                    .unwrap_or_else(|| port_y(from, &cards[from], true)),
            );
            let end = point(
                b.x + if sink_right { w } else { 0. },
                b.y + wiring
                    .wire_y(segment, to, false, h)
                    .unwrap_or_else(|| port_y(to, &cards[to], false)),
            );
            let reciprocal = from != to && links.iter().any(|[u, v]| u == to && v == from);
            let lift = if reciprocal {
                let arc = if multi { 56. } else { 72. };
                if reverse { arc * z } else { -arc * z }
            } else {
                0.
            };
            if self.inline_canvas() {
                occupied.clear();
            }
            let (mut c1, mut c2, mid) = wire(
                start,
                end,
                source_right,
                sink_right,
                lift,
                if multi { 44. } else { 66. },
                &mut occupied,
            );
            let reason = &self.data()["route_reasons"][i]["code"];
            let disabled = reason.is_string();
            let dim = (route.is_some() && self.route_muted(i, r))
                || disabled
                || !running
                || wiring.pending;
            let route_id = self.route_id(i, r);
            let adjusting = self
                .gesture
                .as_ref()
                .is_some_and(|g| g.route.as_ref() == Some(&route_id));
            let selected = matches!(self.panel, "selected" | "channels") && self.focus == i;
            let hovered = self.layout.hover == Some(segment) && self.layout.cable.is_none();
            let bright = selected || adjusting;
            let color = if hovered && !bright {
                if dim { 0x6699b6 } else { 0x65d7ff }
            } else {
                route_color(self.panel, self.focus, i, dim)
            };
            let width = if bright {
                4.5
            } else if hovered {
                3.25
            } else {
                2.
            };
            if hovered || bright {
                for key in [(from.as_str(), true), (to.as_str(), false)] {
                    if bright || !endpoints.contains_key(&key) {
                        endpoints.insert(key, (color, bright));
                    }
                }
            }
            if self.inline_canvas() && source_right && !sink_right && end.x > start.x {
                let bend = (end.x - start.x) * 0.42;
                c1.x = start.x + bend;
                c2.x = end.x - bend;
                if let Some(path) = processing::bypass(start, end, a, b, w, h) {
                    for segment in path {
                        lanes.push(lane);
                        curves.push((segment, color));
                        inks.push(flow::Ink {
                            width,
                            running: !dim,
                            selected: bright,
                        });
                    }
                    continue;
                }
            }
            lanes.push(lane);
            inks.push(flow::Ink {
                width,
                running: !dim,
                selected: bright,
            });
            curves.push(([start, c1, c2, end], color));
            if cfg!(native_forms) && self.inline_canvas() {
                continue;
            }
            let above = mid.y >= 74. && (mid.y <= height * 0.5 || mid.y + 60. > height);
            let controls = self.controls(i, r, edge, Some(above), cx);
            if let Some(badge) = route_fx::badge(&self.data()["graph"], r) {
                chips.push(
                    row()
                        .absolute()
                        .left(px(mid.x - 72.))
                        .top(px(mid.y - 39.))
                        .w(px(144.))
                        .justify_center()
                        .child(
                            div()
                                .id(SharedString::from(format!("fx:{i}")))
                                .truncate()
                                .max_w(px(144.))
                                .px_2()
                                .rounded_md()
                                .text_size(px(11.))
                                .bg(rgb(ACTIVE))
                                .text_color(rgb(ACCENT))
                                .cursor_pointer()
                                .block_mouse_except_scroll()
                                .patch_menu(
                                    &self.state.status["revision"],
                                    cx,
                                    show_mute,
                                    move |_| ActionSpec::Focus(i),
                                )
                                .on_click({
                                    let revision = self.state.status["revision"].clone();
                                    cx.listener(move |this, e: &ClickEvent, w, cx| {
                                        cx.stop_propagation();
                                        if !e.standard_click()
                                            || e.click_count() > 1
                                            || this.state.status["revision"] != revision
                                        {
                                            return;
                                        }
                                        this.act(ActionSpec::Focus(i), w, cx);
                                    })
                                })
                                .child(badge),
                        ),
                );
            }
            let arrow = if reverse { "←" } else { "→" };
            let link = div()
                .debug_selector(|| format!("arrow:{i}"))
                .w(px(34.))
                .h(px(28.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(16.))
                .text_color(rgb(if bright { 0xbcefff } else { color }))
                .child(arrow);
            chips.push(
                row()
                    .absolute()
                    .left(px(mid.x - 94.))
                    .top(px(mid.y - 16.))
                    .w(px(188.))
                    .h(px(32.))
                    .justify_center()
                    .gap_0()
                    .child(
                        row()
                            .id(SharedString::from(format!("wire:{i}:{from}:{to}")))
                            .block_mouse_except_scroll()
                            .gap_0()
                            .rounded_full()
                            .bg(rgb(PANEL))
                            .border(px(if adjusting {
                                3.
                            } else if selected || hovered {
                                2.
                            } else {
                                1.
                            }))
                            .border_color(rgb(color))
                            .when(bright, |d| d.shadow(flow::glow(color)))
                            .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                                if *on {
                                    this.set_wire_hover(Some(i), cx)
                                } else if this.layout.hover == Some(i) {
                                    this.set_wire_hover(None, cx)
                                }
                            }))
                            .cursor_pointer()
                            .patch_menu(&self.state.status["revision"], cx, show_mute, move |_| {
                                ActionSpec::Focus(i)
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.layout.press = Some((e.position, ActionSpec::Focus(i)));
                                }),
                            )
                            .child(link)
                            .child(div().w(px(1.)).h(px(19.)).flex_none().bg(rgb(0x526477)))
                            .child(controls),
                    ),
            );
        }
        let curves = Rc::new(curves);
        let painted = curves.clone();
        let origin = self.layout.origin.clone();
        let painted_origin = origin.clone();
        let preview = self.layout.preview();
        let motion = running && inks.iter().any(|ink| ink.running) && !flow::reduced_motion();
        self.layout.flowing = motion;
        let lines = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                painted_origin.set(bounds.origin);
                flow::paint(
                    window,
                    &painted,
                    &inks,
                    bounds.origin,
                    preview,
                    motion,
                    native_canvas,
                );
            },
        )
        .size_full();
        let lanes = Rc::new(lanes);
        let menu_lanes = lanes.clone();
        let hover_lanes = lanes.clone();
        let menu_view = view.clone();
        let menu_nodes = wiring.clone();
        let press_nodes = wiring.clone();
        let hover_view = view.clone();
        let press_view = view.clone();
        let menu_curves = curves.clone();
        let menu_origin = origin.clone();
        let hover_curves = curves.clone();
        let hover_origin = origin.clone();
        let mut stage = div()
            .relative()
            .w_full()
            .h(px(height))
            .when(native_canvas, |d| d.flex_none().min_w(px(width)))
            .when(!native_canvas, |d| d.rounded_lg())
            .when(!native_canvas, |d| d.bg(rgb(0x0c1118)))
            .overflow_hidden()
            .on_scroll_wheel(cx.listener(move |this, e: &ScrollWheelEvent, _, cx| {
                // All patchbay elements share this zoom handler. Never scroll the
                // surrounding workspace, even at the zoom limits.
                cx.stop_propagation();
                if this.edit.is_some() || this.gesture.is_some() || this.layout.busy() {
                    return;
                }
                let p = e.position - this.layout.origin.get();
                let cursor = point(f32::from(p.x), f32::from(p.y));
                if let Some(next) = this.layout.wheel_zoom(this.zoom, e.delta, cursor, pan) {
                    this.zoom = next;
                    this.layout.wheel_save = Some(cx.spawn(async move |weak, cx| {
                        Timer::after(Duration::from_millis(150)).await;
                        let _ = weak.update(cx, |this, _| {
                            this.layout.wheel_save.take();
                            this.save_layout()
                        });
                    }));
                    cx.notify();
                }
            }))
            .child(
                div()
                    .absolute()
                    .size_full()
                    .id("wire-plane")
                    .on_mouse_down_out(cx.listener(|this, e: &MouseDownEvent, _, cx| {
                        if e.button == MouseButton::Left
                            && !e.modifiers.shift
                            && !e.modifiers.platform
                        {
                            this.clear_nodes();
                            this.layout.clear_card();
                            cx.notify();
                        }
                    }))
                    .cursor(if self.layout.hover.is_some() {
                        CursorStyle::PointingHand
                    } else {
                        CursorStyle::ClosedHand
                    })
                    .on_hover(cx.listener(|this, on: &bool, _, cx| {
                        if !*on {
                            this.set_wire_hover(None, cx)
                        }
                    }))
                    .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                        if e.pressed_button.is_none() {
                            let p = e.position - hover_origin.get();
                            this.set_wire_hover(
                                hit_route(&hover_curves, point(f32::from(p.x), f32::from(p.y)))
                                    .map(|lane| hover_view.routes[hover_lanes[lane]]),
                                cx,
                            );
                        }
                    }))
                    .patch_menu(
                        &self.state.status["revision"],
                        cx,
                        show_mute,
                        move |position| match menu_view.action(remap(
                            wire_target(&menu_curves, position, menu_origin.get()),
                            &menu_lanes,
                        )) {
                            ActionSpec::Focus(i) => menu_nodes.action(i),
                            a => a,
                        },
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            this.clear_nodes();
                            this.layout.clear_card();
                            cx.notify();
                            let action = press_view.action(remap(
                                wire_target(&curves, e.position, origin.get()),
                                &lanes,
                            ));
                            let action = match action {
                                ActionSpec::Focus(i) => press_nodes.action(i),
                                a => a,
                            };
                            this.layout.begin(e.position, None, this.layout.pan, action);
                        }),
                    )
                    .child(lines),
            );
        let active = if self.panel == "device" {
            Some(self.item.clone())
        } else {
            self.layout.active_card().map(str::to_owned)
        };
        // Draw the active card last so overlapping devices cannot obscure it.
        let front = active.as_ref().and_then(|key| positions.remove_entry(key));
        for (name, p) in positions.into_iter().chain(front) {
            let key = name.clone();
            let info = cards.remove(&name).expect("layout keys are card keys");
            let loc = point((p.x - pan.x) / (z * projection), (p.y - pan.y) / z);
            if let Some(summary) = view.summaries.get(&name) {
                let mut folded = col()
                    .debug_selector(|| name.clone())
                    .id(SharedString::from(name.clone()))
                    .absolute()
                    .left(px(p.x))
                    .top(px(p.y))
                    .w(px(w))
                    .h(px(h))
                    .rounded_lg()
                    .bg(rgb(PANEL))
                    .border_2()
                    .border_color(rgb(ACCENT))
                    .p(px(10. * z))
                    .cursor_move()
                    .block_mouse_except_scroll()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &MouseDownEvent, _, _| {
                            this.layout.begin(
                                e.position,
                                Some(key.clone()),
                                loc,
                                ActionSpec::Port(String::new()),
                            );
                        }),
                    )
                    .patch_menu(&self.state.status["revision"], cx, false, {
                        let id = summary.id;
                        move |_| ActionSpec::Device(format!("fold:{id}"))
                    })
                    .child(folds::card(
                        summary,
                        {
                            #[cfg(target_os = "macos")]
                            let title = self
                                .internal
                                .as_ref()
                                .and_then(|_| self.layout.names.get(&self.node_scope(&name)))
                                .cloned()
                                .unwrap_or_else(|| info.title.clone());
                            #[cfg(not(target_os = "macos"))]
                            let title = info.title.clone();
                            title
                        },
                        z,
                    ));
                // These are read-only anchors. Dragging a cable to the folded
                // view must never guess a real device or channel mapping.
                for (source, side) in [
                    (true, source_side.get(name.as_str())),
                    (false, sink_side.get(name.as_str())),
                ] {
                    if let Some(&right) = side {
                        let color = endpoints
                            .get(&(name.as_str(), source))
                            .map(|(color, _)| *color)
                            .unwrap_or(if source { ACCENT } else { 0x8daaf5 });
                        folded = folded.child(
                            div()
                                .absolute()
                                .left(px(if right { w } else { 0. } - 8.))
                                .top(px(port_y(&name, &info, source) - 8.))
                                .size(px(12.))
                                .rounded_full()
                                .bg(rgb(PANEL))
                                .border_2()
                                .border_color(rgb(color)),
                        );
                    }
                }
                stage = stage.child(folded);
                continue;
            }
            let action = info
                .processor
                .clone()
                .map(ActionSpec::Processor)
                .unwrap_or_else(|| ActionSpec::Device(key.clone()));
            let source_y = port_y(&name, &info, true);
            let sink_y = port_y(&name, &info, false);
            let local_name = info.processor.as_ref().and_then(|id| {
                let p = list(&self.snapshot()["processors"])
                    .iter()
                    .find(|p| p["id"] == *id)?;
                self.endpoint_name(strval(&p["uid"]))
            });
            let title = if let Some(name) = local_name {
                name.clone()
            } else if info.subtitle.is_none()
                && (self.snapshot()["static_graph"] == true
                    || self.snapshot()["selection"]["manual"] == true)
                && let Some(alias) = info.alias()
                && alias != info.title
                && list(&self.data()["graph"]["devices"])
                    .iter()
                    .any(|d| d["name"] == alias && d["device"] != alias)
            {
                format!("{alias} · {}", self.card_name(&name, &info.title))
            } else if info.subtitle.is_some() {
                info.title
            } else {
                self.card_name(&name, &info.title)
            };
            let kind = if info.processor.is_some() {
                "fx"
            } else {
                info.symbol
            };
            let head = row()
                .gap(px(4. * z))
                .child(symbol::device_symbol(&name, kind, info.effect, z))
                .when(
                    native_canvas && !info.online && info.subtitle.is_some(),
                    |r| r.text_color(rgb(MUTED)),
                )
                .justify_between()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(if title.chars().count() >= 15 {
                            12. * z
                        } else {
                            14. * z
                        }))
                        .truncate()
                        .child(title),
                )
                .when(!info.online && info.subtitle.is_none(), |r| {
                    r.child(label("未接続"))
                })
                .when(info.limiter, |r| r.child(symbol::symbol(&name, "lim", z)))
                .when_some(info.public, |r, p| {
                    r.child(symbol::symbol(
                        &name,
                        if p { "public" } else { "private" },
                        z,
                    ))
                });
            let sink_right = sink_side.get(name.as_str()).copied().unwrap_or(false);
            let source_right = source_side.get(name.as_str()).copied().unwrap_or(true);
            let source = info.input.handle.clone();
            let target = info.output.handle.clone();
            #[cfg(native_forms)]
            let quick = self.quick_controls(&name, info.processor.as_deref(), h, z, cx);
            #[cfg(not(native_forms))]
            let quick: Option<Div> = None;
            let has_quick = quick.is_some();
            let line = |side: &group::Side, input: bool, y: f32| {
                let (caption, id) = if input {
                    ("入力", "input")
                } else {
                    ("出力", "output")
                };
                col()
                    .absolute()
                    .left(px(14. * z))
                    .right(px(14. * z))
                    .top(px(y - 15. * z))
                    .gap_1()
                    .child(
                        row()
                            .justify_between()
                            .text_size(px(12. * z))
                            .text_color(rgb(MUTED))
                            .child(caption)
                            .child(side.count()),
                    )
                    .child(
                        Self::meter_bar(if running {
                            side.peak(&self.state.meters, id)
                        } else {
                            0.
                        })
                        .when(!running, |bar| bar.opacity(0.48)),
                    )
            };
            let node = name.starts_with("node:");
            let selected = active.as_ref() == Some(&key) || self.layout.selected().contains(&key);
            let mut port_view = |id: String, input: bool, right: bool, y: f32, channels: u64| {
                let side = if input { 0 } else { 1 };
                let kind = if input { "source" } else { "sink" };
                let port_key = if node {
                    format!("{kind}:{id}")
                } else {
                    format!("{kind}:{name}")
                };
                let port = Port {
                    id,
                    source: input,
                    online: info.online && channels > 0,
                    right,
                    pos: point(p.x + if right { w } else { 0. }, p.y + y),
                };
                self.layout.targets.push(port.clone());
                let dragging = self.layout.cable.as_ref().filter(|c| c.dragging);
                let allowed = dragging.is_some_and(|c| port.accepts(&c.port));
                let over = dragging.is_some_and(|c| port.near(c.cursor));
                let invalid = dragging.is_some() && !allowed;
                let highlight = endpoints.get(&(name.as_str(), input)).copied();
                let color = if input { ACCENT } else { 0x8daaf5 };
                let diameter = if over && allowed {
                    23.
                } else if allowed || highlight.is_some() {
                    19.
                } else {
                    16.
                };
                let action = match ports.get(&(name.as_str(), side)) {
                    Some(Some(i)) => wiring.action(view.routes[*i]),
                    Some(None) => ActionSpec::Device(name.clone()),
                    None => ActionSpec::Port(String::new()),
                };
                div()
                    .id(SharedString::from(port_key))
                    .debug_selector(|| format!("{kind}:{name}"))
                    .absolute()
                    .top(px(y - diameter * 0.5 - 1.))
                    .left(px(if right { w } else { 0. } - diameter * 0.5 - 1.))
                    .size(px(diameter))
                    .when(info.effect, |d| d.rounded(px(3. * z)))
                    .when(!info.effect, |d| d.rounded_full())
                    .bg(rgb(color))
                    .when(invalid, |d| d.opacity(0.36))
                    .when(allowed || highlight.is_some(), |d| {
                        d.border_2()
                            .border_color(rgb(if over || allowed {
                                0xf1fbff
                            } else {
                                highlight.unwrap().0
                            }))
                            .shadow(flow::glow(color))
                    })
                    .cursor(if invalid {
                        CursorStyle::OperationNotAllowed
                    } else {
                        CursorStyle::PointingHand
                    })
                    .patch_menu(&self.state.status["revision"], cx, show_mute, {
                        let target = match &action {
                            ActionSpec::Device(key) => ActionSpec::Port(key.clone()),
                            _ => action.clone(),
                        };
                        move |_| target.clone()
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.layout.press = Some((e.position, action.clone()));
                            this.layout.cable = Some(Cable {
                                cursor: port.pos,
                                port: port.clone(),
                                dragging: false,
                            });
                        }),
                    )
            };
            let contour = if info.symbol == "group" {
                0x698bb9
            } else if info.effect {
                0x8675ae
            } else if info.virtual_device {
                0x486a79
            } else {
                LINE
            };
            let radius = if info.virtual_device { 15. } else { 4. } * z;
            if info.symbol == "group" {
                for offset in [8., 4.] {
                    stage = stage.child(
                        div()
                            .absolute()
                            .left(px(p.x + offset * z))
                            .top(px(p.y - offset * z))
                            .w(px(w))
                            .h(px(h))
                            .rounded(px(radius))
                            .border_1()
                            .border_color(rgb(contour))
                            .bg(rgb(PANEL)),
                    );
                }
            }
            let card = col()
                .debug_selector(|| name.clone())
                .gap(px(4. * z))
                .absolute()
                .left(px(p.x))
                .top(px(p.y))
                .w(px(w))
                .h(px(h))
                .p(px(10. * z))
                .rounded(px(radius))
                .border_1()
                .border_color(rgb(if selected { 0x00beff } else { contour }))
                .when(selected, |d| d.border_2().shadow(flow::glow(0x00beff)))
                .when(!selected, |d| d.hover(|x| x.border_color(rgb(0x6699b6))))
                .bg(rgb(if selected { 0x15394f } else { PANEL }))
                .cursor_move()
                .block_mouse_except_scroll()
                .patch_menu(&self.state.status["revision"], cx, show_mute, {
                    let target = action.clone();
                    move |_| target.clone()
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                        if e.modifiers.shift || e.modifiers.platform {
                            this.layout.toggle_selection(key.clone());
                            cx.stop_propagation();
                            cx.notify();
                            return;
                        }
                        this.clear_nodes();
                        let action = match key.strip_prefix("node:") {
                            Some(id) => ActionSpec::Item("node-edit", id.into()),
                            None => ActionSpec::Card(key.clone()),
                        };
                        this.layout
                            .begin(e.position, Some(key.clone()), loc, action);
                    }),
                )
                .when(
                    !native_canvas && !info.online && info.subtitle.is_some(),
                    |card| card.opacity(0.6),
                )
                .child(head)
                .children(quick)
                .when_some(info.subtitle.filter(|_| !has_quick), |card, actual| {
                    card.child(
                        div()
                            .text_size(px(12. * z))
                            .line_height(px(16. * z))
                            .text_color(rgb(MUTED))
                            .truncate()
                            .child(actual),
                    )
                })
                .when(node, |mut card| {
                    for source in [false, true] {
                        if let Some(pins) = wiring.ports.get(&(name.clone(), source)) {
                            for (idx, pin) in pins.iter().enumerate() {
                                let y = wiring.y(&name, source, idx, h).unwrap();
                                let right = if source { source_right } else { sink_right };
                                card = card.child(port_view(
                                    format!("{name}:{pin}"),
                                    source,
                                    right,
                                    y,
                                    1,
                                ));
                                if pins.len() > 1 {
                                    card = card.child(
                                        label(pin.clone())
                                            .absolute()
                                            .top(px(y - 9.))
                                            .when(right, |d| d.right(px(13.)))
                                            .when(!right, |d| d.left(px(13.))),
                                    );
                                }
                            }
                        }
                    }
                    card
                })
                .when(source.is_some() && !node && kind != "fx", |card| {
                    card.child(line(&info.input, true, source_y))
                })
                .when(target.is_some() && !node && kind != "fx", |card| {
                    card.child(line(&info.output, false, sink_y))
                })
                .when_some(target.filter(|_| !node), |card, to| {
                    card.child(port_view(to, false, sink_right, sink_y, info.output.total))
                })
                .when_some(source.filter(|_| !node), |card, from| {
                    card.child(port_view(
                        from,
                        true,
                        source_right,
                        source_y,
                        info.input.total,
                    ))
                })
                .id(SharedString::from(format!("card:{name}")));
            stage = stage.child(card);
        }
        stage.children(chips)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn reveal_persists_after_pan_until_dismissed() {
        let mut layout = Layout::default();
        layout.locate("A".into());
        assert_eq!(layout.reveal.take().as_deref(), Some("A"));
        assert_eq!(layout.active_card(), Some("A"));
        layout.locate("B".into());
        assert_eq!(layout.active_card(), Some("B"));
        layout.clear_card();
        assert_eq!(layout.active_card(), None);
        assert!(layout.reveal.is_none());
    }
    #[cfg(native_forms)]
    #[::core::prelude::v1::test]
    fn closing_settings_does_not_clear_a_newer_reveal() {
        let mut layout = Layout::default();
        layout.edit_card("A".into());
        layout.edit_card("B".into());
        assert_eq!(layout.active_card(), Some("B"));
        layout.close_card();
        assert_eq!(layout.active_card(), None);
        layout.edit_card("B".into());
        layout.locate("A".into());
        layout.close_card();
        assert_eq!(layout.active_card(), Some("A"));
    }
    #[::core::prelude::v1::test]
    fn detail_has_space_above_meter_at_all_zoom_levels() {
        let voice = group::Card {
            processor: Some("voice".into()),
            ..Default::default()
        };
        for first in [true, false] {
            assert_eq!(port_offset(&voice, first, 150.), control_port_y(150., 0, 1));
        }
        let mut card = group::Card::default();
        card.input.handle = Some("in".into());
        assert!((port_offset(&card, true, 150.) - 63.).abs() < 0.001);
        for z in [0.7, 1., 1.6] {
            let h = 150. * z;
            card.subtitle = Some("長いアプリ名".repeat(30));
            for first in [true, false] {
                assert_eq!(port_offset(&card, first, h), h * 0.68);
            }
            card.output.handle = Some("out".into());
            let header = (10. + 22. + 4. + 16.) * z;
            assert!(port_offset(&card, true, h) - 15. * z >= header + 6. * z);
            assert_eq!(port_offset(&card, false, h), h * 0.79);
            card.output.handle = None;
        }
    }

    fn sync(routes: &[(&str, &str)]) -> Update {
        let routes = routes
            .iter()
            .map(|(a, b)| route(a, b)["route"].clone())
            .collect::<Vec<_>>();
        Update::Sync(
            Box::new(State {
                status: json!({"data":{"graph":{"routes":routes},"snapshot":{"view":{"options":{"compact":true}}}}}),
                devices: Value::Null,
                meters: Value::Null,
                logs: Value::Null,
                draft: Value::Null,
            }),
            None,
        )
    }
    #[::core::prelude::v1::test]
    fn initial_fit_accounts_for_screen_and_graph_once() {
        let update = sync(&[("mic", "fx"), ("fx", "mix"), ("fx", "out"), ("app", "mix")]);
        let (mut layout, mut zoom) = Layout::decode(&json!({"pan":[24.25,-9.43],"zoom":1.6}));
        let large = point(1920., 1080.);
        let fit = layout.opening_size(Some(&update), large);
        assert!((960.0..=1010.0).contains(&fit.x));
        assert!((410.0..=530.0).contains(&fit.y));
        let nodes = Positions::from([
            ("mic".into(), point(0., 0.)),
            ("out".into(), point(708., 188.)),
        ]);
        layout.fit_once(&nodes, 176., fit, false, &mut zoom);
        assert_eq!(layout.pan, point(0., 0.));
        assert_eq!(zoom, 1.);
        layout.pan = point(15., 20.);
        zoom = 1.4;
        layout.fit_once(&nodes, 176., fit, false, &mut zoom);
        assert_eq!(layout.pan, point(15., 20.));
        assert_eq!(zoom, 1.4);
        let small = point(760., 470.);
        let fit = layout.opening_size(Some(&update), small);
        assert!(fit.x <= small.x && fit.y <= small.y);
        layout.fit_once(&nodes, 176., fit, false, &mut zoom);
        assert!((0.7..=1.).contains(&zoom));
        layout.opening_size(None, large);
        layout.pan = point(4e4, 1e4);
        layout.fit_once(&nodes, 176., fit, false, &mut zoom);
        assert_eq!(layout.pan, point(0., 0.));
        let single = layout.opening_size(Some(&sync(&[("duplex", "duplex")])), large);
        assert!(single.x <= 600.);
        let three = layout.opening_size(Some(&sync(&[("a", "b"), ("a", "c"), ("a", "d")])), large);
        assert!(three.y >= 600. && three.y <= 720.);
    }
    #[::core::prelude::v1::test]
    fn three_columns_fit_small_width_and_keep_coordinates_on_zoom() {
        let links = vec![
            ["mic".into(), "fx".into()],
            ["fx".into(), "mix".into()],
            ["fx".into(), "out".into()],
        ];
        for width in [828., 875., 960., 980.] {
            let original = signal_columns(&links, 4).unwrap();
            let mut nodes = original.clone();
            let (card, gap) = dimensions(&mut nodes, true, true, width, 412., 1.);
            assert!(card * 3. + gap * 2. + 32. <= width + 0.001);
            assert!(gap >= 150.);
            let mut enlarged = original;
            let (w, g) = dimensions(&mut enlarged, true, true, width, 412., 1.5);
            assert!((w - card * 1.5).abs() < 0.01 && (g - gap * 1.5).abs() < 0.01);
            assert!((nodes["out"].x - enlarged["out"].x).abs() < 0.01);
            assert_eq!(nodes["out"].y, enlarged["out"].y);
        }
    }
    #[::core::prelude::v1::test]
    fn locked_layout_can_pan_without_moving_cards() {
        let mut layout = Layout {
            locked: true,
            ..Default::default()
        };
        let p = point(px(0.), px(0.));
        let q = point(px(30.), px(20.));
        layout.begin(p, Some("mic".into()), layout.pan, ActionSpec::Panel(""));
        assert!(!layout.update(q, 1., true));
        layout.begin(p, None, layout.pan, ActionSpec::Panel(""));
        assert!(layout.update(q, 1., true));
        assert!(layout.positions.is_empty());
        assert_eq!(layout.pan, point(30., 20.));
    }
    #[::core::prelude::v1::test]
    fn wheel_preserves_pointer_across_batched_events() {
        let mut layout = Layout::default();
        let cursor = point(200., 110.);
        let pan = point(-30., 10.);
        let z = layout
            .wheel_zoom(1., ScrollDelta::Pixels(point(px(0.), px(50.))), cursor, pan)
            .unwrap();
        assert!(z > 1.);
        let z = layout
            .wheel_zoom(z, ScrollDelta::Lines(point(0., -2.)), cursor, pan)
            .unwrap();
        assert!((z - 1.).abs() < 1e-5);
        let diff = layout.wheel_origin.unwrap() - pan;
        assert!(diff.x.hypot(diff.y) < 0.001);
    }
    #[::core::prelude::v1::test]
    fn horizontal_scroll_and_zoom_limits_leave_pan_untouched() {
        let mut layout = Layout::default();
        for (zoom, dy) in [(1., 0.), (0.7, -1.), (1.6, 1.)] {
            assert_eq!(
                layout.wheel_zoom(
                    zoom,
                    ScrollDelta::Lines(point(3., dy)),
                    point(50., 90.),
                    point(0., 0.)
                ),
                None
            );
        }
        assert!(layout.wheel_origin.is_none());
    }
    #[::core::prelude::v1::test]
    fn two_stage_layout_separates_the_mix_and_monitor() {
        let mut links = vec![
            ["mic".into(), "fx".into()],
            ["fx".into(), "mix".into()],
            ["fx".into(), "device:system:output".into()],
        ];
        let nodes = signal_columns(&links, 4).unwrap();
        assert_eq!(nodes["mic"], point(0., 124.));
        assert_eq!(nodes["fx"], point(1., 124.));
        assert_eq!(nodes["mix"], point(2., 248.));
        assert_eq!(nodes["device:system:output"], point(2., 0.));
        assert!(signal_columns(&links, 5).is_none()); // extra pin
        links.push(["app".into(), "mix".into()]);
        let nodes = signal_columns(&links, 5).unwrap();
        assert_eq!(nodes["mic"].y, nodes["fx"].y);
        assert_eq!(nodes["app"], point(1., 248.));
        assert_eq!(nodes["mix"], point(2., 248.));
        assert_eq!(nodes["device:system:output"], point(2., 0.));
        links.push(["fx".into(), "mic".into()]);
        assert!(signal_columns(&links, 5).is_none());
    }
    #[::core::prelude::v1::test]
    fn supported_inspector_sizes_keep_ports_clear() {
        for width in [532., 556., 582., 811., 1120.] {
            let (card, gap) = lane_size(width, 1.);
            assert!(card * 2. + gap + 32. <= width);
            assert!(gap >= 210.);
        }
    }
    #[::core::prelude::v1::test]
    fn typed_pin_keeps_resolved_identity_and_position() {
        let (mut layout, _) =
            Layout::decode(&json!({"pins":{"missing:Mix":"Mix"},"nodes":{"missing:Mix":[2,5]}}));
        layout.locate("missing:Mix".into());
        assert!(layout.bind_pins(&json!({"all":[{"name":"Mix","id":"coreaudio:X"}]})));
        assert!(!layout.bind_pins(&json!({"all":[{"name":"Mix","id":"coreaudio:Y"}]})));
        assert_eq!(layout.active_card(), Some("device:coreaudio:X"));
        assert_eq!(layout.positions["device:coreaudio:X"], point(2., 5.));
        assert!(layout.pins.contains_key("device:coreaudio:X"));
        let p = point(px(2.), px(5.));
        layout.press = Some((p, ActionSpec::Port(String::new())));
        assert!(layout.release_click(p).is_none());
    }
    #[::core::prelude::v1::test]
    fn port_click_is_directional_and_shared_ports_do_not_guess() {
        let links = [
            ["a".into(), "b".into()],
            ["b".into(), "a".into()],
            ["a".into(), "c".into()],
        ];
        let p = port_routes(&links);
        assert_eq!(p[&("b", 0)], Some(1));
        assert_eq!(p[&("b", 1)], Some(0));
        assert_eq!(p[&("a", 0)], None);
        assert_eq!(p[&("a", 1)], Some(1));
    }
    #[::core::prelude::v1::test]
    fn context_wire_target_uses_canvas_origin_and_topmost_crossing() {
        let origin = point(px(140.), px(80.));
        let curves = [
            (
                [
                    point(0., 0.),
                    point(30., 30.),
                    point(70., 70.),
                    point(100., 100.),
                ],
                0,
            ),
            (
                [
                    point(0., 100.),
                    point(30., 70.),
                    point(70., 30.),
                    point(100., 0.),
                ],
                0,
            ),
        ];
        let hit = |x, y| wire_target(&curves, origin + point(px(x), px(y)), origin);
        assert!(matches!(hit(50., 50.), ActionSpec::Focus(1)));
        assert!(matches!(hit(10., 10.), ActionSpec::Focus(0)));
        assert!(matches!(hit(50., 0.), ActionSpec::Panel("")));
    }
    #[::core::prelude::v1::test]
    fn hit_uses_whole_visible_cubic_and_nearest_lane() {
        let horizontal = |y| {
            (
                [
                    point(260., y),
                    point(420., y),
                    point(510., y),
                    point(640., y),
                ],
                0,
            )
        };
        assert_eq!(hit_route(&[horizontal(74.)], point(360., 89.)), Some(0));
        assert_eq!(hit_route(&[horizontal(74.)], point(360., 89.5)), None);
        assert_eq!(
            hit_route(&[horizontal(74.), horizontal(87.)], point(360., 85.)),
            Some(1)
        );
        assert_eq!(
            hit_route(&[horizontal(74.), horizontal(74.)], point(360., 74.)),
            Some(1)
        );
        for zoom in [0.7, 1., 1.6] {
            let a = point(-35. + 185. * zoom, 92. + 60. * zoom);
            let b = point(-35. + 555. * zoom, 92. + 120. * zoom);
            let (c, d, _) = wire(a, b, true, false, -72. * zoom, 66., &mut vec![]);
            for t in [0., 0.05, 0.25, 0.5, 0.8, 1.] {
                let p = point(bezier(a.x, c.x, d.x, b.x, t), bezier(a.y, c.y, d.y, b.y, t));
                assert_eq!(hit_route(&[([a, c, d, b], 0)], p), Some(0));
            }
        }
    }
    #[::core::prelude::v1::test]
    fn clicks_do_not_move_nodes_or_fire_after_pan() {
        let mut l = Layout::default();
        let p = point(px(10.), px(20.));
        let jitter = point(px(12.), px(18.));
        for locked in [true, false] {
            l.locked = locked;
            l.begin(
                p,
                Some("A".into()),
                point(2., 3.),
                ActionSpec::Card("A".into()),
            );
            assert!(!l.update(jitter, 1., false));
            assert!(matches!(l.release_click(jitter), Some(ActionSpec::Card(_))));
            assert!(l.positions.is_empty());
        }
        l.begin(
            p,
            Some("A".into()),
            point(2., 3.),
            ActionSpec::Card("A".into()),
        );
        assert!(l.update(point(px(18.), px(20.)), 1., false));
        assert!(l.release_click(p).is_none());
        l.update(p, 1., true);
        l.begin(p, None, l.pan, ActionSpec::Focus(4));
        assert!(l.update(point(px(18.), px(20.)), 1., false));
        assert!(l.release_click(p).is_none());
        assert!(l.update(p, 1., true));
        assert_eq!(l.pan, point(0., 0.));
    }
    #[::core::prelude::v1::test]
    fn deletion_reorder_or_rebinding_never_redirect_selection() {
        let build = |ids: &[&str]| {
            let routes = ids
                .iter()
                .map(|id| json!({"id":id,"from":"input","to":"FX"}))
                .collect::<Vec<_>>();
            json!({"graph":{"routes":routes,"devices":[{"name":"input","device":"id:A"}]},"snapshot":{"routes":routes}})
        };
        let old = build(&["a", "b"]);
        let mut new = build(&["b"]);
        assert_eq!(relocated(&old, 1, &new), Some(0));
        assert_eq!(relocated(&old, 0, &new), None);
        new["graph"]["devices"][0]["device"] = json!("id:B");
        assert_eq!(relocated(&old, 1, &new), None);
    }
    #[::core::prelude::v1::test]
    fn wires_use_state_not_index() {
        assert_eq!(route_color("", 0, 0, false), 0x28acdf);
        assert_eq!(route_color("", 0, 1, false), 0x28acdf);
        assert_eq!(route_color("selected", 1, 0, true), 0x317098);
        assert_eq!(route_color("selected", 1, 1, false), 0x00beff);
        assert_eq!(route_color("channels", 1, 1, true), 0x89a9c1);
    }
    #[::core::prelude::v1::test]
    fn visible_alignment_is_one_shot_and_camera_is_independent() {
        let (mut l, z) = Layout::decode(
            &json!({"pins":{"A":"A"},"zoom":1.5,"nodes":{"A":[-80,50],"hidden":[90,10]},"pan":[44,-20]}),
        );
        let nodes = Positions::from([("A".into(), point(0., 0.)), ("B".into(), point(300., 100.))]);
        let track = |l: &mut Layout, n: &Positions| {
            l.track_canvas(n, point(600., 400.), point(180., 150.), point(16., 30.), z)
        };
        track(&mut l, &nodes);
        let original = l.encode(z);
        assert!(l.can_align());
        l.locked = true;
        l.align();
        assert_eq!(l.pan, point(44., -20.));
        l.center();
        assert_eq!(l.pan, point(29., -17.5));
        assert_eq!(l.encode(z)["nodes"], original["nodes"]);
        l.locked = false;
        l.pan = point(44., -20.);
        l.align();
        assert_eq!(l.pan, point(-31., 20.));
        assert_eq!(l.encode(z)["nodes"], json!({"hidden":[90.0,10.0]}));
        assert!(!l.can_align());
        track(&mut l, &nodes);
        assert!(!l.can_center());
        assert_eq!(l.encode(z)["pins"], original["pins"]);
        let p = point(px(0.), px(0.));
        l.begin(p, Some("A".into()), point(0., 0.), ActionSpec::Panel(""));
        l.update(point(px(30.), px(18.)), z, true);
        assert!(l.can_align());
        track(&mut l, &nodes);
        assert!(l.can_align());
        l.align();
        track(&mut l, &Positions::from([("A".into(), point(0., 0.))]));
        assert!(!l.can_align());
    }

    #[::core::prelude::v1::test]
    fn alignment_does_not_change_user_preferences() {
        let mut l = Layout {
            locked: true,
            pan: point(12., 12.),
            ..Layout::default()
        };
        l.align();
        assert!(l.locked);
        assert_eq!(l.pan, point(12., 12.));
    }
    #[::core::prelude::v1::test]
    fn pinned_devices_survive_layout_reset_and_reload() {
        let (mut layout, z) = Layout::decode(&json!({"pins":{"device:usb":"Kraken"}}));
        layout.align();
        let encoded = layout.encode(z);
        assert_eq!(encoded["pins"]["device:usb"], "Kraken");
        assert_eq!(Layout::decode(&encoded).0.pins, layout.pins);
    }
    #[::core::prelude::v1::test]
    fn persisted_layout_ignores_transient_drag() {
        let mut old = Layout {
            locked: true,
            pan: point(11., -2.),
            ..Layout::default()
        };
        old.positions.insert("device:A".into(), point(9., 35.));
        let (layout, zoom) = Layout::decode(&old.encode(1.2));
        assert_eq!(layout.positions, old.positions);
        assert_eq!(layout.pan, old.pan);
        assert!(layout.locked && layout.drag.is_none());
        assert_eq!(zoom, 1.2);
        assert_eq!(Layout::decode(&Value::Null).1, 1.);
    }
    #[::core::prelude::v1::test]
    fn shared_device() {
        let nodes = arrange(&[["A".into(), "B".into()], ["B".into(), "C".into()]]);
        assert_eq!(nodes.len(), 3);
        assert_ne!(nodes["A"], nodes["C"]);
        assert_eq!(nodes["B"].y, (nodes["A"].y + nodes["C"].y) * 0.5);
        let mut occupied = vec![];
        let (_, _, a) = wire(
            point(195., 65.),
            point(580., 155.),
            true,
            false,
            0.,
            66.,
            &mut occupied,
        );
        let (_, _, b) = wire(
            point(580., 189.),
            point(195., 279.),
            false,
            true,
            0.,
            66.,
            &mut occupied,
        );
        assert!(b.y - a.y > 150.);
    }
    #[::core::prelude::v1::test]
    fn parallel_and_reciprocal_links_get_distinct_positions_on_their_curves() {
        let mut used = vec![];
        for reverse in [false, true, false] {
            let (a, b, t) = if reverse {
                (point(580., 65.), point(195., 31.), 0.6)
            } else {
                (point(195., 65.), point(580., 31.), 0.4)
            };
            let (c1, c2, p) = wire(
                a,
                b,
                !reverse,
                reverse,
                if reverse { 72. } else { -72. },
                66.,
                &mut used,
            );
            assert!((p.x - bezier(a.x, c1.x, c2.x, b.x, t)).abs() < 0.01);
            assert!((p.y - bezier(a.y, c1.y, c2.y, b.y, t)).abs() < 0.01);
        }
        assert!(used.windows(2).all(|p| (p[0].y - p[1].y).abs() >= 66.));
    }
}
