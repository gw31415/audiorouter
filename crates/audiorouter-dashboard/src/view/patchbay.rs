use super::*;
mod cable;
mod flow;
pub(super) fn reduced_motion() -> bool {
    flow::reduced_motion()
}
use cable::{Cable, Port};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};

#[derive(Default)]
pub(crate) struct Layout {
    origin: Rc<Cell<Point<Pixels>>>,
    fit_pending: bool,
    wheel_origin: Option<Point<f32>>,
    wheel_save: Option<gpui::Task<()>>,
    targets: Vec<Port>,
    cable: Option<Cable>,
    hover: Option<usize>,
    pub(crate) flowing: bool,
    pub(crate) pins: BTreeMap<String, String>,
    reveal: Option<String>,
    positions: HashMap<String, Point<f32>>,
    pan: Point<f32>,
    projection: f32,
    press_cancelled: bool,
    press: Option<(Point<Pixels>, ActionSpec)>,
    drag: Option<(Option<String>, Point<Pixels>, Point<f32>)>,
    pub(super) scaling: Option<(Pixels, f32)>,
    pub(crate) locked: bool,
}
impl Layout {
    fn busy(&self) -> bool {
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
    pub(crate) fn load() -> (Self, f32) {
        let value = audiorouter::state_dir()
            .ok()
            .and_then(|dir| std::fs::read(dir.join("dashboard-layout.json")).ok())
            .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
            .unwrap_or_default();
        Self::decode(&value)
    }
    fn decode(v: &Value) -> (Self, f32) {
        let coordinate = |v: &Value| v.as_f64().unwrap_or_default().clamp(-1e5, 1e5) as f32;
        let pair = |v: &Value| point(coordinate(&v[0]), coordinate(&v[1]));
        let mut layout = Self {
            pins: serde_json::from_value(v["pins"].clone()).unwrap_or_default(),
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
        json!({"pins":self.pins,"pan":[self.pan.x,self.pan.y],"nodes":nodes,"zoom":zoom,"locked":self.locked})
    }
    pub(crate) fn store(v: Value) -> std::io::Result<()> {
        let dir = audiorouter::state_dir()?;
        let tmp = dir.join(format!("dashboard-layout-{}.tmp", std::process::id()));
        std::fs::write(&tmp, v.to_string())?;
        std::fs::rename(tmp, dir.join("dashboard-layout.json"))
    }

    pub(crate) fn is_aligned(&self) -> bool {
        self.positions.is_empty() && self.pan == point(0., 0.)
    }
    pub(crate) fn align(&mut self) {
        self.positions.clear();
        self.pan = point(0., 0.);
        self.cancel_drag();
    }
    pub(super) fn cancel_drag(&mut self) {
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
            Some(action)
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
        } else {
            self.pan = pos;
        }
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
        group::attach_capture(&mut devices, data);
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
        } + if data["error"].is_string() { 30. } else { 0. };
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
    if !a.is_object() || !b.is_object() {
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
        let graph = &self.data()["graph"];
        let (cards, _) = group::cards(
            list(&graph["routes"]),
            graph,
            &self.snapshot()["processors"],
            &self.state.devices,
        );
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
        self.layout.reveal = Some(key);
        self.panel = "";
        self.message.clear();
        self.save_layout();
    }
    pub(crate) fn unpin_device(&mut self, id: &str) {
        let graph = &self.data()["graph"];
        let (connected, _) = group::cards(
            list(&graph["routes"]),
            graph,
            &self.snapshot()["processors"],
            &self.state.devices,
        );
        if self.panel != "device" || self.item != id || connected.contains_key(id) {
            return;
        }
        self.layout
            .pins
            .retain(|k, _| group::pinned_key(&self.state.devices, k) != id);
        self.layout.positions.remove(id);
        self.panel = "";
        self.save_layout();
    }
    pub(super) fn card_name(&self, key: &str, fallback: &str) -> String {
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
        let graph = &self.data()["graph"];
        let (mut cards, links) = group::cards(
            list(&graph["routes"]),
            graph,
            &self.snapshot()["processors"],
            &self.state.devices,
        );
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
    pub(super) fn patchbay(&mut self, routes: &[Value], edge: &Value, cx: &Context<Self>) -> Div {
        let compact = super::compact::active(self.snapshot());
        let native_canvas = compact && cfg!(all(target_os = "macos", not(test)));
        let height = if native_canvas {
            let draft = !self.state.draft.is_null() && self.state.draft != self.data()["graph"];
            let footer = (!self.message.is_empty()
                && self.edit.is_none()
                && !self.message.starts_with("完了"))
                || self.data()["error"].is_string();
            (self.viewport.y - if draft { 46. } else { 0. } - if footer { 30. } else { 0. })
                .max(218.)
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
        let (mut positions, triple) = place(&links, &cards, compact, width);
        let multi = (native_canvas || triple) && positions.values().any(|p| p.y > 0.);
        let (card, lane) = dimensions(&mut positions, triple, multi, width, height, 1.);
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
        let content_w = if cards.len() == 1 {
            w + if links.is_empty() { 0. } else { 280. * z }
        } else if triple {
            3. * w + 2. * gap
        } else {
            2. * w + gap
        };
        let mut pan = self.layout.pan
            + point(
                ((width - content_w) / 2.).max(16.),
                ((height - content_h) / 2.).max(16.),
            );
        // Account for automatic centering changing with the new scale.
        if let Some(target) = self.layout.wheel_origin.take() {
            self.layout.pan = self.layout.pan + (target - pan);
            pan = target;
        }
        if let Some(key) = self.layout.reveal.take()
            && let Some(base) = self
                .layout
                .positions
                .get(&key)
                .or_else(|| positions.get(&key))
        {
            let x = base.x * z + pan.x;
            let y = base.y * z + pan.y;
            let delta = point(
                x.clamp(16., (width - w - 16.).max(16.)) - x,
                y.clamp(16., (height - h - 16.).max(16.)) - y,
            );
            self.layout.pan = self.layout.pan + delta;
            pan = pan + delta;
            self.save_layout();
        }
        for (k, p) in &mut positions {
            let base = self.layout.positions.get(k).copied().unwrap_or(*p);
            *p = point(base.x * z * projection + pan.x, base.y * z + pan.y);
        }
        // Pick one side per port, shared by all fan-in/fan-out links.
        let ports = port_routes(&links);
        let mut source_side = HashMap::new();
        let mut sink_side = HashMap::new();
        for [from, to] in &links {
            let right = positions[from].x <= positions[to].x;
            source_side.entry(from.as_str()).or_insert(right);
            sink_side
                .entry(to.as_str())
                .or_insert(if from == to { right } else { !right });
        }
        let port_y = |name: &str, source: bool| {
            // System cards use only one port, leaving room for the current device.
            if matches!(name, "device:system:input" | "device:system:output") {
                return h * 0.68;
            }
            let input_first = source_side
                .get(name)
                .or_else(|| sink_side.get(name))
                .copied()
                .unwrap_or(true);
            if source == input_first {
                h * 0.42
            } else {
                h * 0.79
            }
        };
        self.layout.targets.clear();
        let mut curves = vec![];
        let mut inks = vec![];
        let running = active(self.data());
        let mut endpoints = HashMap::new();
        let mut chips = vec![];
        let mut occupied = Vec::new();
        // Only admitted routes reach the audio engine, in graph order.
        let mut runtime_index = 0usize;
        for (i, r) in routes.iter().enumerate() {
            let [from, to] = &links[i];
            let a = positions[from];
            let b = positions[to];
            let reverse = b.x < a.x;
            let source_right = source_side[from.as_str()];
            let sink_right = sink_side[to.as_str()];
            let start = point(
                a.x + if source_right { w } else { 0. },
                a.y + port_y(from, true),
            );
            let end = point(
                b.x + if sink_right { w } else { 0. },
                b.y + port_y(to, false),
            );
            let reciprocal = from != to && links.iter().any(|[u, v]| u == to && v == from);
            let lift = if reciprocal {
                let arc = if multi { 56. } else { 72. };
                if reverse { arc * z } else { -arc * z }
            } else {
                0.
            };
            let (c1, c2, mid) = wire(
                start,
                end,
                source_right,
                sink_right,
                lift,
                if multi { 44. } else { 66. },
                &mut occupied,
            );
            let reason = &self.data()["route_reasons"][i]["code"];
            let pending = reason == "approval_required";
            let disabled = if reason.is_string() {
                true
            } else {
                let disabled = list(&self.data()["runtime"]["disabledRouteIndices"])
                    .iter()
                    .any(|v| *v == runtime_index);
                runtime_index += 1;
                disabled
            };
            let dim = self.route_muted(i, r) || disabled || !running;
            let route_id = self.route_id(i, r);
            let adjusting = self
                .gesture
                .as_ref()
                .is_some_and(|g| g.route.as_ref() == Some(&route_id));
            let selected = matches!(self.panel, "selected" | "channels") && self.focus == i;
            let hovered = self.layout.hover == Some(i) && self.layout.cable.is_none();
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
            inks.push(flow::Ink {
                width,
                running: !dim,
                selected: bright,
            });
            curves.push(([start, c1, c2, end], color));
            let above = mid.y >= 74. && (mid.y <= height * 0.5 || mid.y + 60. > height);
            let controls = self.controls(i, r, edge, Some(above), cx);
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
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.layout.press = Some((e.position, ActionSpec::Focus(i)));
                                }),
                            )
                            .child(link)
                            .when(pending, |bar| {
                                bar.child(
                                    self.btn("許可…", PANEL, self.grant_action(i, r), cx)
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .rounded_full(),
                                )
                            })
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
                                hit_route(&hover_curves, point(f32::from(p.x), f32::from(p.y))),
                                cx,
                            );
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &MouseDownEvent, _, _| {
                            let p = e.position - origin.get();
                            let action = hit_route(&curves, point(f32::from(p.x), f32::from(p.y)))
                                .map(ActionSpec::Focus)
                                .unwrap_or(ActionSpec::Panel(""));
                            this.layout.begin(e.position, None, this.layout.pan, action);
                        }),
                    )
                    .child(lines),
            );
        for (name, p) in positions {
            let key = name.clone();
            let info = cards.remove(&name).expect("layout keys are card keys");
            let loc = point((p.x - pan.x) / (z * projection), (p.y - pan.y) / z);
            let action = info
                .processor
                .map(ActionSpec::Processor)
                .unwrap_or_else(|| ActionSpec::Device(key.clone()));
            let title = if info.subtitle.is_some() {
                info.title
            } else {
                self.card_name(&name, &info.title)
            };
            let head = row()
                .when(
                    native_canvas && !info.online && info.subtitle.is_some(),
                    |r| r.text_color(rgb(MUTED)),
                )
                .justify_between()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(14. * z))
                        .truncate()
                        .child(title),
                )
                .when(matches!(&action, ActionSpec::Processor(_)), |r| {
                    r.child(
                        div()
                            .text_size(px(12. * z))
                            .text_color(rgb(ACCENT))
                            .child("調整 ›"),
                    )
                })
                .when(!info.online && info.subtitle.is_none(), |r| {
                    r.child(label("未接続"))
                })
                .when(info.limiter, |r| r.child(label("LIM")));
            let sink_right = sink_side.get(name.as_str()).copied().unwrap_or(false);
            let source_right = source_side.get(name.as_str()).copied().unwrap_or(true);
            let source_y = port_y(&name, true);
            let sink_y = port_y(&name, false);
            let source = info.input.handle.clone();
            let target = info.output.handle.clone();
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
            let mut port_view = |id: String, input: bool, right: bool, y: f32, channels: u64| {
                let side = if input { 0 } else { 1 };
                let kind = if input { "source" } else { "sink" };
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
                let action = ports
                    .get(&(name.as_str(), side))
                    .copied()
                    .flatten()
                    .map(ActionSpec::Focus)
                    .unwrap_or_else(|| ActionSpec::Device(name.clone()));
                div()
                    .id(SharedString::from(format!("{kind}:{name}")))
                    .debug_selector(|| format!("{kind}:{name}"))
                    .absolute()
                    .top(px(y - diameter * 0.5 - 1.))
                    .left(px(if right { w } else { 0. } - diameter * 0.5 - 1.))
                    .size(px(diameter))
                    .rounded_full()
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
            let selected = (self.panel == "device" && self.item == key)
                || matches!(&action,ActionSpec::Processor(id) if self.panel=="processor" && self.processor==*id);
            let card = col()
                .debug_selector(|| name.clone())
                .gap_1()
                .absolute()
                .left(px(p.x))
                .top(px(p.y))
                .w(px(w))
                .h(px(h))
                .p(px(10. * z))
                .rounded_lg()
                .border_1()
                .border_color(rgb(if selected { 0x00beff } else { LINE }))
                .when(selected, |d| d.shadow(flow::glow(0x00beff)))
                .when(!selected, |d| d.hover(|x| x.border_color(rgb(0x6699b6))))
                .bg(rgb(PANEL))
                .cursor_move()
                .block_mouse_except_scroll()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseDownEvent, _, _| {
                        this.layout
                            .begin(e.position, Some(key.clone()), loc, action.clone());
                    }),
                )
                .when(
                    !native_canvas && !info.online && info.subtitle.is_some(),
                    |card| card.opacity(0.6),
                )
                .child(head)
                .when_some(info.subtitle, |card, actual| {
                    card.child(
                        div()
                            .text_size(px(12. * z))
                            .text_color(rgb(MUTED))
                            .truncate()
                            .child(actual),
                    )
                })
                .when(source.is_some(), |card| {
                    card.child(line(&info.input, true, source_y))
                })
                .when(target.is_some(), |card| {
                    card.child(line(&info.output, false, sink_y))
                })
                .when_some(target, |card, to| {
                    card.child(port_view(to, false, sink_right, sink_y, info.output.total))
                })
                .when_some(source, |card, from| {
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
                ActionSpec::Device("A".into()),
            );
            assert!(!l.update(jitter, 1., false));
            assert!(matches!(
                l.release_click(jitter),
                Some(ActionSpec::Device(_))
            ));
            assert!(l.positions.is_empty());
        }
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
    fn alignment_does_not_change_user_preferences() {
        let mut l = Layout {
            locked: true,
            pan: point(12., 12.),
            ..Layout::default()
        };
        l.align();
        assert!(l.locked);
        assert_eq!(l.pan, point(0., 0.));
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
