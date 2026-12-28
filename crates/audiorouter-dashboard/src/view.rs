#[cfg(target_os = "macos")]
mod capture;
pub(crate) mod channels;
pub(crate) mod compact;
#[cfg(target_os = "macos")]
pub(crate) mod context_menu;
#[cfg(target_os = "macos")]
pub(crate) mod device_edit;
use patchbay::PatchMenu;
pub(crate) mod group;
#[cfg(native_forms)]
pub(crate) mod internal;
pub(crate) mod live;
pub(crate) mod manage;
pub(crate) mod mutes;
#[cfg(target_os = "macos")]
#[path = "native.rs"]
pub(crate) mod native;
#[cfg(target_os = "macos")]
#[path = "native_preset.rs"]
pub(crate) mod native_preset;
pub(crate) mod patchbay;
mod roles;
mod route_access;
pub(crate) mod route_fx;
pub(crate) mod tools;
pub(crate) mod virtuals;
mod widgets;
use super::*;

fn route(from: &str, to: &str) -> Value {
    json!({"route":{"from":from,"to":to,"from_channels":[1],"to_channels":[1],"gain_db":0.0,"mute":false}})
}
fn inventory_title(devices: &Value, d: &Value) -> String {
    let title = strval(&d["name"]);
    if let Some(actual) = group::system_name(d) {
        return format!("{title}（{actual}）");
    }
    let peers = list(&devices["all"]);
    if peers
        .iter()
        .any(|p| p["name"] == title && group::key(p) != group::key(d))
    {
        let id = strval(&d["id"]);
        let pos = id.char_indices().rev().nth(7).map_or(0, |(i, _)| i);
        let suffix = &id[pos..];
        let unique = !peers
            .iter()
            .any(|p| p["name"] == title && p["id"] != id && strval(&p["id"]).ends_with(suffix));
        return format!("{title}  ·  {}", if unique { suffix } else { id });
    }
    title.to_owned()
}

pub(crate) fn describe_route(graph: &Value, route: &Value, devices: &Value) -> String {
    route_description(graph, route, devices, false)
}
pub(crate) fn route_description(
    graph: &Value,
    route: &Value,
    devices: &Value,
    compact: bool,
) -> String {
    let side = |key: &str, channels: &str, unknown: &str| {
        let alias = strval(&route[key]);
        let target = list(&graph["devices"])
            .iter()
            .find(|d| d["name"] == alias)
            .and_then(|d| d["device"].as_str())
            .unwrap_or(alias);
        let name = group::resolve(devices, target)
            .map(|d| inventory_title(devices, d))
            .unwrap_or_else(|| {
                if alias.contains(':') || alias.is_empty() {
                    format!("{unknown}（未接続）")
                } else {
                    alias.to_owned()
                }
            });
        let mapping = list(&route[channels])
            .iter()
            .filter_map(Value::as_u64)
            .map(|n| n.to_string())
            .collect::<Vec<_>>();
        if mapping.is_empty() {
            name
        } else if compact {
            let mut seen = std::collections::HashSet::new();
            let numbers = mapping
                .into_iter()
                .filter(|ch| seen.insert(ch.clone()))
                .collect::<Vec<_>>();
            format!("{name} ch{}", numbers.join("・"))
        } else {
            format!("{name}（{} ch）", mapping.join(", "))
        }
    };
    let mut text = format!(
        "{} → {}",
        side("from", "from_channels", "入力"),
        side("to", "to_channels", "出力")
    );
    if let Some(badge) = route_fx::badge(graph, route) {
        text.push_str("  ·  ");
        text.push_str(&badge);
    }
    text
}

pub(crate) fn endpoint(d: &Value) -> String {
    format!("id:{}", strval(&d["id"]))
}
fn recovery(s: &Value) -> Option<(&'static str, &str)> {
    let reason = match s["reason"].as_str()? {
        "scene_topology_unavailable" => "保存時の機器構成で接続できません。",
        "scene_output_unconfirmed" => "保存時の出力先を確認できません。",
        _ => return None,
    };
    Some((reason, s["preset"].as_str()?))
}
fn stepped(f: &Value, d: f64) -> Value {
    let step = f["step"].as_f64().filter(|v| *v > 0.).unwrap_or(1.);
    let n = f["value"].as_f64().unwrap_or_default() + d * step;
    let min = f["min"].as_f64().unwrap_or(-12.);
    let max = f["max"].as_f64().unwrap_or(12.);
    let slots = ((max - min) / step + 1e-8).floor().max(0.);
    let v = min + ((n - min) / step).round().clamp(0., slots) * step;
    if f["type"] == "integer" {
        return json!(v.round() as i64);
    }
    json!((v * 1e8).round() / 1e8)
}
pub(crate) fn number_input(args: &Value, text: &str) -> Result<Value, &'static str> {
    let n = &args["numeric"];
    let value = text
        .trim()
        .parse::<f64>()
        .map_err(|_| "数値を入力してください。")?;
    let min = n["min"].as_f64().ok_or("設定範囲を確認できません。")?;
    let max = n["max"].as_f64().ok_or("設定範囲を確認できません。")?;
    let step = n["step"]
        .as_f64()
        .filter(|v| *v > 0.)
        .ok_or("設定間隔を確認できません。")?;
    if !value.is_finite() || value < min || value > max {
        return Err("指定範囲内の数値を入力してください。");
    }
    let ticks = (value - min) / step;
    if !ticks.is_finite() || (ticks - ticks.round()).abs() > 1e-7 {
        return Err("設定できる間隔に合わせて入力してください。");
    }
    if n["integer"] == true {
        if value.fract() != 0. {
            return Err("整数を入力してください。");
        }
        return Ok(json!(value as i64));
    }
    Ok(json!(value))
}

// Anchor the grid at min to match Luau parameter validation.
fn gain_step(field: &Value, from: f64, delta: f64) -> Value {
    let lo = field["min"].as_f64().unwrap_or(-60.);
    let hi = field["max"].as_f64().unwrap_or(20.);
    let step = field["step"].as_f64().filter(|s| *s > 0.).unwrap_or(0.5);
    let slots = ((hi - lo) / step + 1e-8).floor().max(0.);
    let n = (((from + delta - lo) / step + 0.5).floor()).clamp(0., slots);
    json!(((lo + n * step) * 1e8).round() / 1e8)
}
struct LiveGain {
    tx: async_channel::Sender<Value>,
    cancelled: Arc<AtomicBool>,
}
pub(super) struct Gesture {
    origin: Point<Pixels>,
    moved: bool,
    field: Value,
    route: Option<String>,
    generation: Value,
    revision: Value,
    last: Value,
    live: Option<LiveGain>,
    track: Option<Bounds<Pixels>>,
}
impl Gesture {
    fn outside_click(&self, p: Point<Pixels>) -> bool {
        let d = p - self.origin;
        f32::from(d.x).abs().max(f32::from(d.y).abs()) > 3.
    }
    fn motion(&mut self, p: Point<Pixels>) -> bool {
        self.moved |= self.outside_click(p);
        if !self.moved || self.field["locked"] == true {
            return false;
        }
        let dy = f32::from(self.origin.y - p.y) as f64;
        let value = if self.route.is_some() && self.track.is_none() {
            gain_step(
                &self.field,
                self.field["value"].as_f64().unwrap_or(0.),
                dy * 0.25,
            )
        } else {
            let ticks = if let Some(b) = self.track {
                let fraction = (f32::from(p.x - b.origin.x) / f32::from(b.size.width).max(1.))
                    .clamp(0., 1.) as f64;
                let min = self.field["min"].as_f64().unwrap_or(-12.);
                let max = self.field["max"].as_f64().unwrap_or(12.);
                (min + fraction * (max - min) - self.field["value"].as_f64().unwrap_or_default())
                    / self.field["step"].as_f64().unwrap_or(1.).max(1e-9)
            } else {
                (dy / 3.).round()
            };
            stepped(&self.field, ticks)
        };
        if self.last == value {
            return false;
        }
        self.last = value;
        true
    }
    // Only a pressed mouse-move can change gain. Never compute it from a
    // mouse-up, which might belong to a later click after losing capture.
    fn release(&self, p: Point<Pixels>) -> Option<(&'static str, Value)> {
        if self.moved {
            return (self.last.as_f64() != self.field["value"].as_f64())
                .then(|| ("gain_db", self.last.clone()));
        }
        if self.outside_click(p) {
            return None;
        }
        self.field["mute"]
            .as_bool()
            .map(|mute| ("mute", json!(!mute)))
    }
}
impl Dashboard {
    pub(super) fn modal_shield(cx: &Context<Self>) -> Div {
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, w, cx| {
                    this.dialog_blocks(&ActionSpec::Cancel, w, cx);
                    cx.stop_propagation();
                }),
            )
    }
    // Div hover listeners miss motion over occluding drawers and releases
    // consumed by child buttons. Listen once per window in the capture phase.
    fn pointer_capture(cx: &Context<Self>) -> impl IntoElement + use<> {
        let down = cx.listener(|this, _: &MouseDownEvent, _, _| this.cancel_drag());
        let motion =
            cx.listener(|this, e: &MouseMoveEvent, _, cx| this.drag(e.position, false, cx));
        let up = cx.listener(|this, e: &MouseUpEvent, w, cx| {
            if this.layout.pending_cable() {
                cx.notify();
            }
            if cx.has_active_drag() {
                this.layout.cancel_drag();
            } else if let Some(action) = this.layout.release_click(e.position) {
                this.act(action, w, cx);
            } else {
                this.drag(e.position, true, cx);
            }
        });
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                window.on_mouse_event(move |e: &MouseDownEvent, phase, w, cx| {
                    if phase.capture() {
                        down(e, w, cx)
                    }
                });
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                    if phase.capture() && e.pressed_button == Some(MouseButton::Left) {
                        motion(e, w, cx)
                    }
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, w, cx| {
                    if phase.capture() && e.button == MouseButton::Left {
                        up(e, w, cx)
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }
    pub(super) fn cancel_drag(&mut self) {
        if let Some(g) = self.gesture.take()
            && let Some(live) = g.live
        {
            live.cancelled.store(true, Ordering::Release);
        }
        self.layout.cancel_drag();
    }

    fn device(&self, name: &str) -> Option<&Value> {
        let target = list(&self.data()["graph"]["devices"])
            .iter()
            .find(|d| d["name"] == name)
            .and_then(|d| d["device"].as_str())
            .unwrap_or(name);
        group::resolve(&self.state.devices, target)
    }
    fn device_label(&self, name: &str) -> String {
        let Some(d) = self.device(name) else {
            return name.to_owned();
        };
        self.device_title(d)
    }
    // Fixed endpoints have no provider rename operation. Keep their local
    // labels separate from both HAL names and per-scene processing nodes.
    pub(crate) fn endpoint_scope(&self, uid: &str) -> Option<String> {
        let p = group::provider(&self.state.devices, uid)?;
        (p["transport"] == "fixed").then(|| json!(["endpoint", p["id"], uid]).to_string())
    }
    pub(crate) fn endpoint_name(&self, uid: &str) -> Option<&String> {
        self.layout.names.get(&self.endpoint_scope(uid)?)
    }
    pub(crate) fn device_title(&self, d: &Value) -> String {
        self.endpoint_name(strval(&d["uid"]))
            .cloned()
            .unwrap_or_else(|| inventory_title(&self.state.devices, d))
    }
    fn route_id(&self, i: usize, r: &Value) -> String {
        self.snapshot()["routes"][i]["id"]
            .as_str()
            .or_else(|| r["id"].as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| i.to_string())
    }
    fn route_muted(&self, i: usize, r: &Value) -> bool {
        self.live
            .mutes
            .value(&self.route_id(i, r))
            .unwrap_or(r["mute"] == true)
    }
    pub(crate) fn route_label(&self, i: usize) -> String {
        let d = self.data();
        let mut states = vec![];
        if d["panic"] == true {
            states.push("緊急停止中");
        } else if d["paused"] == true {
            states.push("オフ");
        }
        if d["muted"] == true {
            states.push("全体をミュート");
        }
        match strval(&d["route_reasons"][i]["code"]) {
            "stream_unavailable" => states.push("音声ストリームを利用できません"),
            "digital_feedback" => states.push("ループを検出"),
            "device_unavailable" => states.push("機器待ち"),
            "app_unavailable" => states.push("入力を利用できません"),
            _ => states.extend(group::empty_summary(d, &self.state.devices, i)),
        }
        if self.route_muted(i, &d["graph"]["routes"][i]) {
            states.push("ミュート");
        }
        if states.is_empty() {
            states.push(
                if d["runtime"]["state"] == "running" && d["error"].is_null() {
                    "稼働中"
                } else {
                    "待機中"
                },
            );
        }
        states.join(" · ")
    }
    // A direct edit must not open or front a window. A visible connection
    // inspector, however, must immediately target the same route as the chip.
    fn follow_gain(&mut self, i: usize, cx: &mut Context<Self>) {
        if matches!(self.panel, "selected" | "channels") && self.focus != i {
            self.focus = i;
            self.matrix = None;
            self.panel = "selected";
            self.tool_epoch = self.tool_epoch.wrapping_add(1);
        }
        cx.notify();
    }
    fn start_drag(&mut self, origin: Point<Pixels>, field: Value, route: Option<String>) {
        if self.edit.is_some() {
            return;
        }
        self.layout.cancel_drag();
        let mut field = field;
        let control = route
            .as_ref()
            .map(|id| live::Control::Route(id.clone()))
            .unwrap_or_else(|| live::Control::Parameter(strval(&field["id"]).to_owned()));
        if let Some(value) = self.live.value(&control) {
            field["value"] = value.clone();
        }
        self.gesture = Some(Gesture {
            origin,
            moved: false,
            last: field["value"].clone(),
            live: None,
            track: None,
            field,
            route,
            generation: self.snapshot()["selection_generation"].clone(),
            revision: self.state.status["revision"].clone(),
        })
    }
    fn drag(&mut self, p: Point<Pixels>, done: bool, cx: &mut Context<Self>) {
        if self.edit.is_some() {
            self.cancel_drag();
            return;
        }
        if let Some((x, initial)) = self.layout.scaling {
            self.tool_epoch = self.tool_epoch.wrapping_add(1);
            if done {
                self.layout.scaling = None;
                self.save_layout();
            } else {
                self.zoom =
                    ((initial * 100. + f32::from(p.x - x) * 0.5).round() / 100.).clamp(0.7, 1.6);
            }
            cx.notify();
            return;
        }
        if self.gesture.is_none() && self.layout.update(p, self.zoom, done) {
            if done {
                self.save_layout();
            }
            cx.notify();
            return;
        }
        let Some(mut drag) = self.gesture.take() else {
            return;
        };
        if !done {
            if drag.motion(p) {
                self.tool_epoch = self.tool_epoch.wrapping_add(1);
                if drag.field["node"].is_null() {
                    self.live_value(&mut drag, cx);
                }
                cx.notify();
            }
            self.gesture = Some(drag);
            return;
        }
        cx.notify();
        // Dropping the last sender drains the final value, including a drag
        // back to its origin. Mouse-up never introduces a new position.
        if drag.live.is_some() {
            return;
        }
        let Some((key, val)) = drag.release(p) else {
            return;
        };
        #[cfg(native_forms)]
        if let Some(id) = drag.field["node"].as_str() {
            if drag.revision == self.state.status["revision"]
                && drag.generation == self.snapshot()["selection_generation"]
                && self.internal.as_ref().is_some_and(|s| {
                    drag.field["scope"] == self.node_scope(id)
                        && s.edit.settings(id).iter().any(|f| {
                            f["key"] == drag.field["key"] && f["value"] == drag.field["value"]
                        })
                })
            {
                if let Err(msg) = self.update_node(id, &json!({(strval(&drag.field["key"])):val})) {
                    crate::failure::report(None, &msg);
                }
            }
            return;
        }
        if let Some(id) = drag.route {
            self.send(
                "route.set".into(),
                json!({"id":id,"set":{(key):val},"selection_generation":drag.generation}),
                drag.revision,
            )
        } else {
            self.send("param.set".into(),json!({"set":{(strval(&drag.field["id"])):val},"selection_generation":drag.generation}),drag.revision)
        }
    }

    // Both the platform inspector and custom GPUI layouts use the evaluated
    // schema. In particular, inventory is never an implicit option list.
    pub(crate) fn field_title(f: &Value) -> String {
        let id = strval(&f["id"]);
        if let Some(label) = f["label"]
            .as_str()
            .filter(|v| !v.trim().is_empty() && *v != id)
        {
            return label.to_owned();
        }
        let mut name = id
            .split(['_', '-', '.'])
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(initial) = name.get_mut(..1) {
            initial.make_ascii_uppercase();
        }
        if name.is_empty() { id.to_owned() } else { name }
    }

    fn project_field(f: &Value) -> Value {
        let mut row = f.clone();
        row["label"] = json!(Self::field_title(f));
        let mut editable = f["enabled"] != false && f["locked"] != true;
        let mut note = match strval(&f["reason"]) {
            "device_unavailable" => "未接続",
            "" if f["locked"] == true => "変更できません",
            "" if f["enabled"] == false => "現在は使用できません",
            reason => reason,
        };
        if matches!(strval(&f["type"]), "enum" | "device" | "multiselect") {
            let mut options: Vec<Value> = list(&f["options"])
                .iter()
                .filter_map(|item| {
                    let id = item.get("id").unwrap_or(item).as_str()?;
                    let name = ["label", "name"]
                        .iter()
                        .find_map(|key| item[*key].as_str().filter(|s| !s.trim().is_empty()))
                        .unwrap_or(id);
                    let mut option = json!({"id":id,"label":name});
                    if item["unavailable"] == true {
                        option["unavailable"] = json!(true);
                    }
                    Some(option)
                })
                .collect();
            if f["type"] == "multiselect" {
                for id in list(&f["value"]) {
                    if !options.iter().any(|o| o["id"] == *id) {
                        options.push(json!({"id":id,"label":id,"unavailable":true}));
                    }
                }
            }
            // Distinguish equal display names without changing the endpoint IDs.
            let mut counts = HashMap::new();
            for item in &options {
                *counts
                    .entry(strval(&item["label"]).to_owned())
                    .or_insert(0usize) += 1;
            }
            for item in &mut options {
                let name = strval(&item["label"]);
                if counts[name] > 1 {
                    item["label"] = json!(format!("{} · {}", name, strval(&item["id"])));
                }
            }
            let missing = !options.iter().any(|item| item["id"] == f["value"]);
            if missing && f["type"] != "multiselect" {
                let placeholder = if f["unavailable"] == true
                    || (f["type"] == "device" && !strval(&f["value"]).is_empty())
                {
                    "未接続"
                } else {
                    "未選択"
                };
                row["placeholder"] = json!(placeholder);
                if note == placeholder {
                    note = "";
                }
            }
            if options.is_empty() {
                editable = false;
                if note.is_empty() {
                    note = "選択できる項目がありません";
                }
            }
            row["options"] = Value::Array(options);
        }
        row["note"] = json!(note);
        row["editable"] = json!(editable);
        row
    }

    fn parameter_edit(f: &Value, generation: &Value) -> ActionSpec {
        let mut args = json!({"selection_generation":generation});
        if matches!(strval(&f["type"]), "number" | "integer") {
            if ["min", "max", "step"].iter().all(|key| f[*key].is_number()) {
                args["numeric"] = json!({"min":f["min"],"max":f["max"],"step":f["step"],"integer":f["type"]=="integer"});
            }
        } else {
            args["text"] = json!(true);
        }
        ask(
            "param.set",
            args,
            &format!("set.{}", strval(&f["id"])),
            &f["value"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| f["value"].to_string()),
        )
    }

    pub(crate) fn multi_toggle(
        &mut self,
        id: &str,
        option: &str,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        let s = self.snapshot();
        let Some(field) = list(&s["form"])
            .iter()
            .find(|f| f["id"] == id && f["type"] == "multiselect")
        else {
            return;
        };
        let field = Self::project_field(field);
        if field["editable"] != true
            || self.state.status["ok"] != true
            || self.edit.is_some()
            || !self.state.status["revision"].is_u64()
        {
            return;
        }
        let current = self
            .live
            .value(&live::Control::Parameter(id.into()))
            .unwrap_or(&field["value"]);
        let Some(last) = multi_change(&field, current, option, on) else {
            return;
        };
        let mut gesture = Gesture {
            origin: point(px(0.), px(0.)),
            moved: true,
            field,
            route: None,
            generation: s["selection_generation"].clone(),
            revision: self.state.status["revision"].clone(),
            last,
            live: None,
            track: None,
        };
        self.queue_value(&mut gesture, !on, cx);
        cx.notify();
    }
    fn field(&mut self, f: &Value, cx: &Context<Self>) -> Div {
        let row_data = Self::project_field(f);
        let f = &row_data;
        let id = strval(&f["id"]);
        let v = &f["value"];
        let generation = self.snapshot()["selection_generation"].clone();
        let set = |v: Value| {
            call(
                "param.set",
                json!({"set":{(id):v},"selection_generation":generation}),
            )
        };
        let mut root = col().gap_1().p_2().bg(rgb(BG)).rounded_md().child(
            row()
                .justify_between()
                .child(strval(&f["label"]).to_owned())
                .when(f["source"] == "live", |r| r.child(label("一時調整"))),
        );
        let kind = strval(&f["type"]);
        let note = strval(&f["note"]);
        if !note.is_empty() {
            root = root.child(label(note.to_owned()));
        }
        if kind == "multiselect" {
            let current = self
                .live
                .value(&live::Control::Parameter(id.into()))
                .unwrap_or(v)
                .clone();
            for item in list(&f["options"]) {
                let checked = list(&current).contains(&item["id"]);
                let name = strval(&item["label"]).to_owned();
                if f["editable"] != true || (!checked && item["unavailable"] == true) {
                    root = root.child(label(format!(
                        "{} {}",
                        if checked { "☑" } else { "☐" },
                        name
                    )));
                } else {
                    root = root.child(self.choice(
                        name,
                        checked,
                        ActionSpec::Multi(
                            id.into(),
                            strval(&item["id"]).into(),
                            !checked,
                            generation.clone(),
                        ),
                        cx,
                    ));
                }
            }
            return root;
        }
        if f["editable"] != true {
            let current = match kind {
                "matrix" => format!("割り当て {} 件", list(v).len()),
                "boolean" => if v == true { "オン" } else { "オフ" }.to_owned(),
                "device" | "enum" => list(&f["options"])
                    .iter()
                    .find(|o| o["id"] == *v)
                    .map(|o| strval(&o["label"]))
                    .unwrap_or(strval(&f["placeholder"]))
                    .to_owned(),
                _ => v
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{} {}", v, strval(&f["unit"]))),
            };
            return root.child(label(current));
        }
        let mut body = row().flex_wrap();
        let text = || Self::parameter_edit(f, &generation);
        match kind {
            "matrix" => {
                let summary = format!("割り当て {} 件", list(v).len());
                return root.child(self.entry(
                    "チャンネル",
                    summary,
                    ask(
                        "param.set",
                        json!({"selection_generation":generation}),
                        &format!("matrix.{id}"),
                        "",
                    ),
                    cx,
                ));
            }
            "boolean" => {
                return col()
                    .when(!note.is_empty(), |r| r.child(label(note.to_owned())))
                    .child(self.switch(
                        strval(&f["label"]).to_owned(),
                        v == true,
                        set(json!(v != true)),
                        cx,
                    ));
            }
            "number" | "integer" => {
                let displayed = self
                    .gesture
                    .as_ref()
                    .filter(|g| g.route.is_none() && g.field["id"] == f["id"])
                    .map(|g| &g.last)
                    .or_else(|| self.live.value(&live::Control::Parameter(id.to_owned())))
                    .unwrap_or(v);
                let val = displayed.as_f64().unwrap_or_default();
                let min = f["min"].as_f64().unwrap_or_else(|| val.min(-12.));
                let max = f["max"].as_f64().unwrap_or_else(|| val.max(12.));
                let frac = ((val - min) / (max - min).max(0.001)).clamp(0., 1.) as f32;
                let value = self.btn(
                    format!("{} {}", displayed, strval(&f["unit"])),
                    BG,
                    text(),
                    cx,
                );
                let field = f.clone();
                let bounds = std::rc::Rc::new(std::cell::Cell::new(None));
                let measured = bounds.clone();
                let track = widgets::slider(frac).mx_2().child(
                    canvas(move |b, _, _| measured.set(Some(b)), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                );
                let value =
                    value.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                let control = if f["widget"] == "knob" {
                    let angle = std::f32::consts::PI * (frac * 1.5 - 0.75);
                    let dial = div()
                        .relative()
                        .size(px(42.))
                        .rounded_full()
                        .border_2()
                        .border_color(rgb(ACCENT))
                        .bg(rgb(PANEL))
                        .child(
                            div()
                                .absolute()
                                .size(px(6.))
                                .rounded_full()
                                .bg(rgb(ACCENT))
                                .top(px(16. - angle.cos() * 13.))
                                .left(px(16. + angle.sin() * 13.)),
                        );
                    row()
                        .gap_2()
                        .cursor(CursorStyle::ResizeUpDown)
                        .child(dial)
                        .child(div().flex_1())
                        .child(value)
                } else {
                    row().child(track.flex_1()).child(value)
                };
                root = root.child(control.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                        if this.edit.is_some() || !list(&this.snapshot()["form"]).iter().any(|current| current["id"]==field["id"] && Self::project_field(current)==field) { return; }
                        if e.click_count==2 && field.get("default").is_some(){
                            let revision=this.snapshot()["selection_generation"].clone();
                            this.send("param.set".into(), json!({"selection_generation":revision,"set":{(strval(&field["id"])):field["default"]}}),this.state.status["revision"].clone());
                        } else {
                            let mut drag_field = field.clone();
                            drag_field["min"] = json!(min);
                            drag_field["max"] = json!(max);
                            this.start_drag(e.position, drag_field, None);
                            if let Some(b) = bounds.get() && let Some(drag) = this.gesture.as_mut() {
                                drag.track = Some(b);
                                drag.moved = true;
                                this.drag(e.position, false, cx);
                            }
                        }
                    }),
                ));
            }
            "enum" | "device" => {
                if let Some(msg) = f["placeholder"].as_str() {
                    root = root.child(label(msg.to_owned()));
                }
                let options = list(&f["options"]);
                let items = options
                    .iter()
                    .map(|item| {
                        let value = item.get("id").unwrap_or(item);
                        let name = item["label"]
                            .as_str()
                            .or_else(|| item["name"].as_str())
                            .or_else(|| value.as_str())
                            .unwrap_or_default();
                        (name.to_owned(), v == value, set(value.clone()))
                    })
                    .collect::<Vec<_>>();
                if !items.is_empty()
                    && items.len() <= 3
                    && items.iter().all(|(title, _, _)| title.chars().count() <= 7)
                {
                    return root.child(self.segment(items, cx));
                }
                if items.is_empty() {
                    return root.child(label("選択できる項目がありません"));
                }
                for (title, selected, action) in items {
                    root = root.child(self.choice(title, selected, action, cx));
                }
                return root;
            }
            _ => {
                body = body.child(
                    self.btn(
                        v.as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| v.to_string()),
                        LINE,
                        text(),
                        cx,
                    ),
                )
            }
        }
        root.child(body)
    }

    fn meter_bar(peak: f64) -> Div {
        let peak = peak.clamp(0., 1.) as f32;
        let width = if peak > 0. {
            (1. + peak.log10() / 3.).clamp(0., 1.)
        } else {
            0.
        };
        div().h(px(4.)).bg(rgb(LINE)).rounded_md().child(
            div()
                .h_full()
                .w(relative(width))
                .bg(rgb(if peak >= 1. { 0xe57679 } else { ACCENT })),
        )
    }
    fn controls(
        &mut self,
        i: usize,
        r: &Value,
        edge: &Value,
        hint_above: Option<bool>,
        cx: &Context<Self>,
    ) -> Div {
        let id = self.route_id(i, r);
        let db = r["gain_db"].as_f64().unwrap_or_default();
        let mute = self.live.mutes.value(&id).unwrap_or(r["mute"] == true);

        let mut controls = row().gap_1().justify_center().flex_none();
        let mut refs = Vec::new();
        edge_refs(edge, &mut refs);
        if edge.is_null() {
            refs = vec!["edge.gain_db", "edge.mute"]
        }
        let route = &self.snapshot()["routes"][i];
        let bound = |key: &str| {
            let id = route["bindings"][key].as_str()?;
            list(&self.snapshot()["form"])
                .iter()
                .find(|f| f["id"] == id)
        };
        let gain = bound("gain_db").unwrap_or(&Value::Null);
        let access = self.route_access(i);
        let gain_locked = access.gain.is_some();
        let mute_locked = access.mute.is_some();
        if !refs.is_empty() {
            let gain_locked = gain_locked || !refs.contains(&"edge.gain_db");
            let mute_locked = mute_locked || !refs.contains(&"edge.mute");
            let active = self
                .gesture
                .as_ref()
                .filter(|g| g.route.as_ref() == Some(&id))
                .and_then(|g| g.last.as_f64())
                .or_else(|| {
                    self.live
                        .value(&live::Control::Route(id.clone()))
                        .and_then(Value::as_f64)
                })
                .unwrap_or(db);
            let show_gain = refs.contains(&"edge.gain_db");
            let name = if mute && !show_gain {
                "ミュート".to_owned()
            } else if !show_gain {
                "音声".to_owned()
            } else {
                format!("{active:+.1} dB")
            };
            let field = json!({"label":"Gain","value":db,"min":gain["min"].as_f64().unwrap_or(-60.),"max":gain["max"].as_f64().unwrap_or(20.),"step":gain["step"].as_f64().unwrap_or(0.5),"unit":"dB","locked":gain_locked,"mute":if mute_locked{None}else{Some(mute)}});
            if hint_above.is_none() {
                let generation = self.snapshot()["selection_generation"].clone();
                let mut gain_row = row().px_2().child("ゲイン").child(div().flex_1());
                let value = format!("{active:+} dB");
                gain_row = if gain_locked {
                    gain_row.child(label(value))
                } else {
                    let numeric =
                        json!({"min":field["min"],"max":field["max"],"step":field["step"]});
                    let args = json!({"id":id,"selection_generation":generation,"numeric":numeric});
                    gain_row.child(
                        self.btn(
                            value,
                            BG,
                            ask("route.set", args, "set.gain_db", &active.to_string()),
                            cx,
                        )
                        .px_3()
                        .py_2()
                        .text_color(rgb(ACCENT)),
                    )
                };
                let mut details = col().gap_1().child(gain_row);
                if !gain_locked {
                    let min = field["min"].as_f64().unwrap();
                    let max = field["max"].as_f64().unwrap();
                    let frac = ((active - min) / (max - min).max(1e-9)).clamp(0., 1.) as f32;
                    let bounds = std::rc::Rc::new(std::cell::Cell::new(None));
                    let measured = bounds.clone();
                    let slider_id = id.clone();
                    let mut slider_field = field.clone();
                    slider_field["mute"] = Value::Null;
                    details = details.child(
                        row()
                            .px_2()
                            .gap_2()
                            .child(label(format!("{min}")))
                            .child(
                                widgets::slider(frac)
                                    .debug_selector(|| "gain-slider".to_string())
                                    .mx_2()
                                    .flex_1()
                                    .child(
                                        canvas(
                                            move |b, _, _| measured.set(Some(b)),
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .size_full(),
                                    )
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                            cx.stop_propagation();
                                            if this.edit.is_some() {
                                                return;
                                            }
                                            this.start_drag(
                                                e.position,
                                                slider_field.clone(),
                                                Some(slider_id.clone()),
                                            );
                                            if let Some(b) = bounds.get()
                                                && let Some(g) = this.gesture.as_mut()
                                            {
                                                g.track = Some(b);
                                                g.moved = true;
                                                this.drag(e.position, false, cx);
                                            }
                                        }),
                                    ),
                            )
                            .child(label(format!("{max}"))),
                    );
                }
                if mute_locked {
                    details = details.child(
                        row()
                            .px_2()
                            .child("ミュート")
                            .child(div().flex_1())
                            .child(label(if mute { "オン" } else { "オフ" })),
                    );
                } else {
                    details = details.child(self.switch(
                        "ミュート",
                        mute,
                        call(
                            "route.set",
                            json!({"id":id,"set":{"mute":!mute},"selection_generation":generation}),
                        ),
                        cx,
                    ));
                }
                return details;
            }
            let hint = match (gain_locked, mute_locked) {
                (false, false) if mute => "クリックで解除 · 上下ドラッグで調整",
                (false, false) => "クリックで消音 · 上下ドラッグで調整",
                (false, true) => "上下にドラッグでゲイン調整",
                (true, false) => "クリックでミュート切替",
                (true, true) => "接続の詳細",
            };
            let chip = div()
                .id(SharedString::from(format!("gain:{i}:{id}")))
                .group("gain-control")
                .debug_selector(|| format!("gain:{i}"))
                // Keep the gain hit area independent of mute and digit count.
                .w(px(78.))
                .h(px(28.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .hover(move |d| d.bg(rgb(if mute { 0x56323a } else { 0x254554 })))
                .text_size(px(13.))
                .text_color(rgb(if mute { 0xffa9af } else { ACCENT }))
                .child(name)
                .when(self.gesture.is_none() && !self.layout.context_open, |d| {
                    let above = hint_above.unwrap_or(true);
                    let offset = if above && mute && show_gain { 54. } else { 35. };
                    d.child(
                        div()
                            .absolute()
                            .when_else(above, |h| h.bottom(px(offset)), |h| h.top(px(offset)))
                            .left(px(-64.))
                            .w(px(206.))
                            .py_1()
                            .rounded_md()
                            .bg(rgb(PANEL))
                            .text_color(rgb(TEXT))
                            .text_center()
                            .text_size(px(11.))
                            .opacity(0.)
                            .group_hover("gain-control", |h| h.opacity(1.))
                            .child(hint),
                    )
                })
                .when(mute && show_gain, |d| {
                    d.child(
                        div()
                            .absolute()
                            .bottom(px(32.))
                            .left(px(5.))
                            .w(px(68.))
                            .text_center()
                            .text_size(px(11.))
                            .text_color(rgb(0xffb6bc))
                            .rounded_md()
                            .bg(rgb(0x482630))
                            .child("ミュート"),
                    )
                })
                .cursor(if gain_locked {
                    CursorStyle::PointingHand
                } else {
                    CursorStyle::ResizeUpDown
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &MouseDownEvent, w, cx| {
                        cx.stop_propagation();
                        if e.modifiers.shift || (gain_locked && mute_locked) {
                            this.act(ActionSpec::Focus(i), w, cx)
                        } else {
                            if this.edit.is_some() {
                                return;
                            }
                            this.follow_gain(i, cx);
                            this.start_drag(e.position, field.clone(), Some(id.clone()))
                        }
                    }),
                );
            controls = controls.child(chip);
        }
        controls
    }
    fn layout_tools(&mut self, cx: &Context<Self>) -> Div {
        let mut body = col().gap_3();
        let locked = self.layout.locked;
        for (title, action, enabled) in [
            ("機器を整列", ActionSpec::Align, self.layout.can_align()),
            (
                "表示を中央に戻す",
                ActionSpec::Center,
                self.layout.can_center(),
            ),
        ] {
            body = if enabled {
                body.child(self.btn(title, PANEL, action, cx))
            } else {
                body.child(label(title).opacity(0.5))
            };
        }
        body = body.child(self.switch("機器の位置を固定", locked, ActionSpec::Lock, cx));
        let scale = widgets::slider((self.zoom - 0.7) / 0.9)
            .flex_1()
            .mx_2()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    this.layout.scaling = Some((e.position.x, this.zoom));
                    cx.stop_propagation()
                }),
            );
        body.child(div().h_px().bg(rgb(LINE)))
            .child(
                row()
                    .child("拡大率")
                    .child(label(format!("{:.0}%", self.zoom * 100.)))
                    .child(div().flex_1())
                    .child(self.btn("等倍に戻す", PANEL, ActionSpec::Zoom(0), cx)),
            )
            .child(row().child(scale))
    }
    fn graph(&mut self, node: &Value, cx: &Context<Self>) -> Div {
        let routes = list(&self.data()["graph"]["routes"]).to_vec();
        let glass = cfg!(all(target_os = "macos", not(test))) && compact::active(self.snapshot());
        let mut root = col().flex_1().min_w_0().when(!glass, |d| d.bg(rgb(BG)));
        #[cfg(native_forms)]
        let has_nodes = self
            .internal
            .as_ref()
            .is_some_and(|s| s.live.is_some() && !s.edit.root().nodes.is_empty());
        #[cfg(not(native_forms))]
        let has_nodes = false;
        let empty = !has_nodes && routes.is_empty() && self.layout.pins.is_empty();
        if empty {
            self.layout.clear_canvas();
            root = root.patch_menu(&self.state.status["revision"], cx, false, |_| {
                ActionSpec::Panel("")
            });
        }
        if empty && let Some((reason, id)) = recovery(self.snapshot()) {
            let action = call("preset.apply", json!({"id":id}));
            root = root.child(
                col()
                    .p_6()
                    .gap_2()
                    .when(glass, |d| d.bg(rgb(PANEL)).rounded_md())
                    .child(reason)
                    .child(row().child(self.btn("元のプリセットに切り替える", ACTIVE, action, cx))),
            );
        } else if empty {
            let s = self.snapshot();
            let device = list(&s["form"]).iter().any(|f| {
                f["type"] == "device"
                    && f["enabled"] != false
                    && f["locked"] != true
                    && compact::preset_field(s, f)
            });
            let (title, panel) = if device {
                ("現在のプリセットを調整…", "preset")
            } else {
                ("デバイスを追加…", "virtuals")
            };
            root = root.child(
                col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .h(px(if compact::active(s) {
                        (self.viewport.y - 110.).max(140.)
                    } else {
                        240.
                    }))
                    .child(
                        label("接続はありません")
                            .when(glass, |d| d.bg(rgb(PANEL)).rounded_md().px_3().py_1()),
                    )
                    .child(self.btn(title, ACTIVE, ActionSpec::Panel(panel), cx)),
            )
        } else {
            root = root.child(self.patchbay(&routes, &node["options"]["edge"], cx));
        }
        if !self.state.draft.is_null() && self.state.draft != self.data()["graph"] {
            root = root.child(
                row()
                    .when(glass, |d| d.bg(rgb(PANEL)).px_3())
                    .child(label("未適用の配線があります"))
                    .child(self.btn("適用", ACTIVE, call("draft.apply", json!({})), cx))
                    .child(self.btn(
                        "確認",
                        ACTIVE,
                        ActionSpec::Tab("bottom".into(), "changes".into()),
                        cx,
                    ))
                    .child(self.btn("破棄", LINE, call("draft.discard", json!({})), cx)),
            )
        }
        root
    }
    fn patch_menu(&mut self, cx: &Context<Self>) -> Div {
        let mut root = col();
        let devices = list(&self.state.devices["all"])
            .iter()
            .filter(|d| d["unavailable"] != true)
            .cloned()
            .collect::<Vec<_>>();
        let source = self
            .port
            .as_ref()
            .filter(|id| {
                devices
                    .iter()
                    .any(|d| endpoint(d) == **id && d["maxInputChannels"].as_u64().unwrap_or(0) > 0)
            })
            .cloned();
        if let Some(id) = &source {
            root = root
                .child(self.entry(
                    self.device_label(id),
                    "入力を変更",
                    ActionSpec::Port(id.clone()),
                    cx,
                ))
                .child(label("接続先の出力"));
        } else {
            root = root.child(label("新しい接続の入力"));
        }
        let mut groups = std::collections::BTreeMap::<&str, Vec<&Value>>::new();
        for d in &devices {
            groups.entry(group::key(d)).or_default().push(d);
        }
        let mut count = 0;
        let mut output_only = Vec::new();
        for (id, members) in groups {
            let title = self.device_title(
                members
                    .iter()
                    .copied()
                    .find(|d| d["id"] == id)
                    .unwrap_or(members[0]),
            );
            let field = if source.is_some() {
                "maxOutputChannels"
            } else {
                "maxInputChannels"
            };
            let Some(d) = members
                .iter()
                .copied()
                .find(|d| d[field].as_u64().unwrap_or(0) > 0)
            else {
                if source.is_none() {
                    let outputs = members
                        .iter()
                        .filter_map(|d| d["maxOutputChannels"].as_u64())
                        .sum::<u64>();
                    if outputs > 0 {
                        output_only.push((title, outputs));
                    }
                }
                continue;
            };
            if source.as_deref() == Some(endpoint(d).as_str()) {
                continue;
            }
            count += 1;
            let (action, detail) = if let Some(from) = &source {
                (
                    ActionSpec::Connect(from.clone(), endpoint(d)),
                    format!("{} ch", d[field]),
                )
            } else {
                let outputs = members
                    .iter()
                    .filter_map(|d| d["maxOutputChannels"].as_u64())
                    .sum::<u64>();
                let detail = if outputs > 0 {
                    format!("入力 {}  出力 {outputs}", d[field])
                } else {
                    format!("入力 {}", d[field])
                };
                (ActionSpec::Port(endpoint(d)), detail)
            };
            root = root.child(self.entry(title, detail, action, cx));
        }
        if count == 0 {
            root = root.child(label(if source.is_some() {
                "出力機器が見つかりません。"
            } else {
                "入力機器が見つかりません。"
            }));
        }
        if !output_only.is_empty() {
            root = root
                .child(div().h_px().bg(rgb(LINE)))
                .child(label("出力専用の機器は入力を選んだ後に指定できます。"));
            for (title, outputs) in output_only {
                root = root.child(
                    row()
                        .px_3()
                        .py_1()
                        .child(label(title).flex_1().truncate())
                        .child(label(format!("{outputs} ch"))),
                );
            }
        }
        root
    }
    fn inspector(&mut self, channels: bool, cx: &Context<Self>) -> Div {
        let i = self.focus;
        if channels {
            return self.channel_editor(cx);
        }
        let graph = self.data()["graph"].clone();
        let r = &graph["routes"][i];
        if !r.is_object() {
            return label("配線を選択してください");
        }
        let access = self.route_access(i);
        let mut root = col().child(format!(
            "{}  →  {}",
            self.device_label(strval(&r["from"])),
            self.device_label(strval(&r["to"]))
        ));
        root = root.child(label(self.route_label(i)));
        if let Some(details) = route_fx::details(&graph, r) {
            root = root.child(label(details).text_color(rgb(ACCENT)));
        }
        let count = list(&r["from_channels"]).len();
        root = if let Some(reason) = access.channels {
            root.child(label(reason))
        } else {
            root.child(self.entry(
                "チャンネル",
                if count == 1
                    && let (Some(a), Some(b)) =
                        (r["from_channels"][0].as_u64(), r["to_channels"][0].as_u64())
                {
                    format!("{a} → {b}")
                } else {
                    format!("割り当て {count} 件")
                },
                ActionSpec::Panel("channels"),
                cx,
            ))
        };
        let limit = virtuals::OutputLimit::new(self.data(), strval(&r["to"]));
        let action = limit.action(!limit.active);
        let active = limit.active;
        let scope = limit.label;
        root = if let Some(action) = action {
            root.child(self.switch("出力リミッター（LIM）", active, action, cx))
        } else {
            root.child(label(if active {
                "出力リミッター（LIM） オン"
            } else {
                "出力リミッター（LIM） 変更不可"
            }))
        }
        .child(label(scope));
        root = root.child(self.controls(i, r, &Value::Null, None, cx));
        if let Some(reason) = access.remove {
            root.child(label(reason))
        } else {
            root.child(
                self.btn(access.remove_title, PANEL, self.remove_action(i), cx)
                    .text_color(rgb(0xff9eab)),
            )
        }
    }
    fn component(&mut self, n: &Value, s: &Value, cx: &Context<Self>) -> AnyElement {
        let kind = strval(&n["kind"]);
        let id = strval(&n["id"]);
        let reference = strval(&n["ref"]);
        let children = list(&n["children"]);
        let mut root = col();
        match kind {
            "column" | "dialog" | "row" | "split" => {
                let split = kind == "split";
                if split || kind == "row" {
                    root = div().flex().flex_row().gap_2();
                    if !split {
                        root = root
                            .items_center()
                            .flex_wrap()
                            .p_2()
                            .bg(rgb(PANEL))
                            .rounded_lg()
                    }
                }
                for (i, c) in children.iter().enumerate() {
                    let child = self.component(c, s, cx);
                    if split && i == 1 {
                        let width = n["options"]["initial_right_width"]
                            .as_f64()
                            .unwrap_or(320.)
                            .clamp(250., 600.) as f32;
                        root = root.child(
                            div()
                                .id(SharedString::from(format!("split-{id}")))
                                .flex_none()
                                .w(px(width))
                                .h(px(410.))
                                .overflow_y_scroll()
                                .child(child),
                        )
                    } else if split {
                        root = root.child(
                            div()
                                .id(SharedString::from(format!("left-{id}")))
                                .flex_1()
                                .min_w_0()
                                .h(px(410.))
                                .overflow_y_scroll()
                                .child(child),
                        )
                    } else {
                        root = root.child(child)
                    }
                }
            }
            "tabs" => {
                let selected = self
                    .tabs
                    .get(id)
                    .map(String::as_str)
                    .filter(|key| children.iter().any(|c| c["id"] == *key))
                    .unwrap_or_else(|| children.first().map(|c| strval(&c["id"])).unwrap_or(""))
                    .to_owned();
                let tabs = self.segment(
                    children.iter().map(|c| {
                        let k = strval(&c["id"]);
                        (
                            title(k).to_owned(),
                            k == selected,
                            ActionSpec::Tab(id.into(), k.into()),
                        )
                    }),
                    cx,
                );
                root = root.p_2().bg(rgb(PANEL)).rounded_lg().child(tabs);
                if let Some(c) = children.iter().find(|c| c["id"] == selected) {
                    root = root.child(self.component(c, s, cx))
                }
            }
            "graph" => root = self.graph(n, cx),
            "preset_picker" | "scene_picker" => {
                let selected = s["scene"]
                    .as_str()
                    .or_else(|| s["preset"].as_str())
                    .unwrap_or("自動");
                root = root.child(self.entry(
                    "プリセット",
                    selected.to_owned(),
                    ActionSpec::Panel("pick"),
                    cx,
                ));
            }
            "form" if reference == "engine" => root = self.engine_settings("settings", cx),
            "form" if reference == "focus.form" => root = self.inspector(false, cx),
            "form" | "field" => {
                let mut group = "";
                for f in list(&s["form"]) {
                    if kind == "field"
                        && Some(strval(&f["id"])) != reference.strip_prefix("params.")
                    {
                        continue;
                    }
                    if !compact::preset_field(s, f) {
                        continue;
                    }
                    let next = strval(&f["group"]);
                    if next != group {
                        group = next;
                        root = root.child(label(group.to_owned()))
                    }
                    root = root.child(self.field(f, cx))
                }
                if kind == "form" && list(&s["form"]).is_empty() && !compact::active(s) {
                    root = root.child(label("プリセットを選択すると調整項目が表示されます"))
                }
            }
            "action" => {
                let op = strval(&n["action"]);
                let action = if op == "scene.save" {
                    ask(op, json!({}), "id", "")
                } else {
                    call(op, json!({}))
                };
                root = root.child(self.btn(title(op).to_owned(), LINE, action, cx))
            }
            "channel_matrix" => root = self.inspector(true, cx),
            "device_picker" | "port" => root = self.patch_menu(cx),
            "list" if reference == "devices" => root = self.patch_menu(cx),
            "list" if reference == "logs" => {
                let events = list(&self.state.logs["events"]);
                if events.is_empty() {
                    root = root.child(label("ログはありません"))
                }
                for log in events.iter().rev() {
                    root = root.child(label(strval(&log["message"]).to_owned()))
                }
            }
            "preview" => {
                if self.state.draft == self.data()["graph"] || self.state.draft.is_null() {
                    root = root.child(label("変更はありません"))
                } else {
                    for r in list(&self.state.draft["routes"]) {
                        let ch = list(&r["from_channels"])
                            .iter()
                            .zip(list(&r["to_channels"]))
                            .map(|(a, b)| format!("{a} → {b}"))
                            .collect::<Vec<_>>()
                            .join("   ");
                        root = root.child(
                            col()
                                .bg(rgb(BG))
                                .p_2()
                                .rounded_md()
                                .child(format!(
                                    "{} → {}",
                                    self.device_label(strval(&r["from"])),
                                    self.device_label(strval(&r["to"]))
                                ))
                                .when_some(route_fx::badge(&self.state.draft, r), |d, badge| {
                                    d.child(label(badge).text_color(rgb(ACCENT)))
                                })
                                .child(label(format!("ch  {ch}"))),
                        );
                    }
                }
            }
            "meter" => {
                for m in list(&self.state.meters["meters"]) {
                    let k = strval(&m["id"]);
                    root = root
                        .child(label(format!(
                            "{} · {k}",
                            if m["side"] == "input" {
                                "入力"
                            } else {
                                "出力"
                            }
                        )))
                        .child(Self::meter_bar(m["peak"].as_f64().unwrap_or_default()))
                }
            }
            "list" => {
                if let Some((status, _)) = recovery(s) {
                    root = root.child(label(status));
                }
                for r in list(&s["inactive"]) {
                    root = root.child(label(format!(
                        "{}   ·   {}",
                        strval(&r["id"]),
                        strval(&r["reason"])
                    )))
                }
                for (i, r) in list(&self.data()["graph"]["routes"])
                    .to_vec()
                    .iter()
                    .enumerate()
                {
                    root = root.child(self.btn(
                        format!(
                            "{}  →  {}     ·     {}",
                            self.device_label(strval(&r["from"])),
                            self.device_label(strval(&r["to"])),
                            self.route_label(i)
                        ),
                        LINE,
                        ActionSpec::Focus(i),
                        cx,
                    ))
                }
            }
            _ => root = root.child(label(format!("{kind}  {reference}"))),
        }
        root.into_any_element()
    }
}
fn edge_refs<'a>(n: &'a Value, out: &mut Vec<&'a str>) {
    if let Some(r) = n["ref"].as_str() {
        out.push(r)
    }
    for child in list(&n["children"]) {
        edge_refs(child, out)
    }
}
impl Dashboard {
    fn router_off(&self) -> bool {
        self.state.status["ok"] == true
            && self.data()["paused"] == true
            && self.data()["panic"] != true
    }

    fn off_overlay(&mut self, _cx: &Context<Self>) -> Div {
        let shade = div().absolute().size_full().bg(rgba(0x060a11c9));
        let shade = if cfg!(test) || patchbay::reduced_motion() {
            shade.into_any_element()
        } else {
            shade
                .with_animation(
                    "router-off-fade",
                    Animation::new(Duration::from_millis(180)),
                    |view, t| view.opacity(t * t * (3. - 2. * t)),
                )
                .into_any_element()
        };
        #[cfg(all(target_os = "macos", not(test)))]
        let resume = native::resume_slot();
        #[cfg(any(not(target_os = "macos"), test))]
        let resume = div()
            .id("router-resume")
            .debug_selector(|| "オンにする".into())
            .child("オンにする")
            .cursor_pointer()
            .tab_index(0)
            .on_click(_cx.listener(|this, _, w, cx| {
                if this.router_off() && this.edit.is_none() {
                    this.act(call("engine.resume", json!({})), w, cx);
                }
            }))
            .px_5()
            .py_2()
            .rounded_lg()
            .text_size(px(14.))
            .bg(rgb(0x72dcca))
            .text_color(rgb(0x07221f))
            .hover(|d| d.bg(rgb(0x98ecde)))
            .focus(|d| d.bg(rgb(0x98ecde)));
        col()
            .debug_selector(|| "router-off".into())
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .items_center()
            .justify_center()
            .gap_4()
            .child(shade)
            .child(
                div()
                    .text_color(rgb(0xffffff))
                    .text_size(px(19.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("AudioRouterはオフです"),
            )
            .child(resume)
    }
}

impl Render for Dashboard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.serial = 0;
        self.layout.flowing = false;
        #[cfg(native_forms)]
        {
            self.sync_nodes();
            if let Some(menu) = self
                .internal
                .as_mut()
                .filter(|s| s.inline())
                .and_then(|s| s.menu.take())
            {
                Self::draft_menu(window, menu);
            }
        }
        #[cfg(native_forms)]
        if self.internal.as_ref().is_some_and(|s| !s.inline()) {
            self.viewport = point(
                window.viewport_size().width.into(),
                window.viewport_size().height.into(),
            );
            if !cfg!(test) {
                self.native_sync(window, cx);
            }
            return self.internal_view(window, cx).into_any_element();
        }
        let connected = self.state.status["ok"] == true;
        let off = self.router_off();
        let shield_keys = off && self.edit.is_none() && self.popup.is_empty();
        if shield_keys && !self.keyboard.is_focused(window) {
            self.keyboard.focus(window);
        }
        let s = self.snapshot().clone();
        // Never replace a text edit or safety confirmation with an external request.
        // Initial startup can render before the first status reply.
        if connected
            && self.edit.is_none()
            && self.state.devices["registry_discovering"] != true
            && let Some(id) = self.pending_processor.take()
        {
            if let Some(p) = list(&s["processors"]).iter().find(|p| p["id"] == id) {
                if group::has_device_settings(&self.state.devices, strval(&p["uid"])) {
                    self.popup = "";
                    self.act(ActionSpec::Processor(id), window, cx);
                } else {
                    crate::failure::report(None, "指定したデバイスの設定を開けません。");
                }
            } else {
                crate::failure::report(None, "指定したデバイスは現在の接続で使用されていません。");
            }
        }
        if connected
            && self.edit.is_none()
            && self.state.devices["registry_discovering"] != true
            && let Some((provider, uid)) = self.pending_device.take()
        {
            if activation::valid_target(&self.state.devices, &provider, &uid) {
                self.popup = "";
                self.act(ActionSpec::DeviceOptions(uid), window, cx);
            } else {
                crate::failure::report(None, "指定したデバイスの設定を開けません。");
            }
        }
        self.sync_inspector(window, cx);
        self.viewport = point(
            f32::from(window.viewport_size().width),
            f32::from(window.viewport_size().height),
        );
        let mut bar = row()
            .px_4()
            .py_3()
            .bg(rgb(PANEL))
            .child("AudioRouter")
            .child(div().flex_1());
        let glass = cfg!(all(target_os = "macos", not(test))) && connected && compact::active(&s);
        let mut body = col().p_3();
        if connected {
            if compact::active(&s) {
                bar = self.compact_bar(&s, cx)
            }
            bar = self.status_bar(bar, cx);
            let new_setup = self.layout.pins.is_empty()
                && list(&s["presets"]).is_empty()
                && !compact::has_preset_fields(&s)
                && list(&self.data()["graph"]["routes"]).is_empty();
            if new_setup {
                body = body.child(
                    row()
                        .p_3()
                        .bg(rgb(PANEL))
                        .rounded_md()
                        .child("設定を読み込んでください")
                        .child(self.btn(
                            "初期設定を作成",
                            ACTIVE,
                            call("config.init", json!({})),
                            cx,
                        ))
                        .child(self.btn("設定再読込", LINE, call("config.reload", json!({})), cx)),
                )
            }
            if compact::active(&s) {
                if !new_setup {
                    if cfg!(all(target_os = "macos", not(test)))
                        && (!self.layout.pins.is_empty()
                            || !list(&self.data()["graph"]["routes"]).is_empty())
                    {
                        body = body.p_0();
                    }
                    body = body.child(self.compact_body(&s, cx));
                }
            } else if s["view"].is_object() {
                body = body.child(self.component(&s["view"], &s, cx))
            }
        } else {
            body = body.child(
                col()
                    .p_6()
                    .gap_4()
                    .child("常駐サービスに接続していません")
                    .child(self.btn(
                        "サービスを開始",
                        ACTIVE,
                        call("service.start", json!({})),
                        cx,
                    )),
            )
        }
        #[cfg(target_os = "macos")]
        if !cfg!(test) {
            self.native_sync(window, cx);
            #[cfg(native_forms)]
            self.sync_manager_panel(window, cx);
        }
        let mut root = col()
            .gap_0()
            .when(!glass, |d| d.bg(rgb(BG)))
            .text_color(rgb(TEXT))
            .text_size(px(14.))
            .size_full()
            .track_focus(&self.keyboard)
            .when(shield_keys, |root| {
                root.capture_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                    match e.keystroke.key.as_str() {
                        "tab" => {
                            this.keyboard.focus(w);
                            #[cfg(all(target_os = "macos", not(test)))]
                            native::activate_resume(true);
                        }
                        "enter" | "space" => {
                            if !e.is_held
                                && e.keystroke.modifiers == Modifiers::default()
                                && this.router_off()
                                && this.edit.is_none()
                                && this.popup.is_empty()
                            {
                                #[cfg(all(target_os = "macos", not(test)))]
                                native::activate_resume(false);
                                #[cfg(any(not(target_os = "macos"), test))]
                                this.act(call("engine.resume", json!({})), w, cx);
                            }
                        }
                        "+" | "=" | "-" | "0" => {}
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
                .capture_key_up(|e, _, cx| {
                    if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                    }
                })
            })
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                let key = e.keystroke.key.as_str();
                if this.edit.is_some() {
                    return;
                }
                if tools::tab(e, w) {
                    return;
                }
                if tools::command(e) && key == "w" {
                    w.remove_window();
                    return;
                }
                if key == "escape" {
                    if this.layout.pending_cable() {
                        this.layout.cancel_drag();
                        cx.notify();
                        return;
                    }
                    if !this.popup.is_empty() {
                        this.popup = "";
                        this.keyboard.focus(w);
                        cx.notify();
                        return;
                    }
                    this.clear_nodes();
                    this.layout.clear_card();
                    this.panel = "";
                    this.act(ActionSpec::Cancel, w, cx);
                    return;
                }
                if this.state.status["ok"] != true {
                    return;
                }
                let a = match key {
                    "p" => ActionSpec::Panel("pick"),
                    "i" if compact::has_preset_fields(this.snapshot()) => {
                        ActionSpec::Panel("preset")
                    }
                    "," | "comma" if tools::command(e) => ActionSpec::Panel("settings"),
                    "," | "comma" => ActionSpec::Panel("more"),
                    "d" => ActionSpec::Panel("patch"),
                    "+" | "=" => ActionSpec::Zoom(10),
                    "-" => ActionSpec::Zoom(-10),
                    "0" => ActionSpec::Zoom(0),
                    _ => return,
                };
                this.act(a, w, cx)
            }))
            .when(!off, |root| root.child(Self::pointer_capture(cx)))
            .when(cfg!(test) || !cfg!(target_os = "macos"), |d| d.child(bar));
        let workspace = div()
            .id("workspace-scroll")
            .overflow_scroll()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(body);
        root = if off {
            // Keep the shield fixed to the visible workspace, even over a
            // scrollable graph, empty state or pending draft action row.
            root.child(
                col()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .gap_0()
                    .child(workspace)
                    .child(self.off_overlay(cx)),
            )
        } else {
            root.child(workspace)
        };
        if connected && !self.popup.is_empty() && self.edit.is_none() {
            root = root.child(self.drawer(&s, cx));
        }
        if self.edit.is_some() {
            root = root.child(Self::modal_shield(cx));
        }
        root.into_any_element()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn click_toggles_without_recomputing_gain() {
        let pos = |y| point(px(150.), px(y));
        let mut drag = Gesture {
            origin: pos(200.),
            moved: false,
            field: json!({"value":-12,"mute":false,"step":1,"min":-60,"max":0}),
            route: Some("return".into()),
            generation: Value::Null,
            revision: Value::Null,
            last: json!(-12),
            live: None,
            track: None,
        };
        assert_eq!(drag.release(pos(200.)), Some(("mute", json!(true))));
        assert_eq!(drag.release(pos(10.)), None);
        drag.motion(pos(198.));
        assert_eq!(drag.release(pos(198.)), Some(("mute", json!(true))));
        drag.motion(pos(194.));
        assert_eq!(drag.release(pos(10.)), Some(("gain_db", json!(-10.))));
        drag.motion(pos(200.));
        assert_eq!(drag.release(pos(200.)), None);
        drag.motion(pos(10.));
        assert_eq!(drag.release(pos(10.)), Some(("gain_db", json!(0.))));
    }
    #[::core::prelude::v1::test]
    fn numeric_forms_validate_bound_steps_and_buffer_units() {
        let gain = json!({"numeric":{"min":-1.25,"max":0.75,"step":0.5}});
        assert_eq!(number_input(&gain, " -0.75 ").unwrap(), -0.75);
        for bad in ["0", "-1.75", "1.25", "NaN", "inf", ""] {
            assert!(number_input(&gain, bad).is_err());
        }
        let frames = super::manage::buffer_input();
        for n in [1, 96, 480, 8192] {
            assert_eq!(
                number_input(&frames, &n.to_string()).unwrap().as_u64(),
                Some(n)
            );
        }
        for bad in ["0", "8193", "1.5", "NaN"] {
            assert!(number_input(&frames, bad).is_err());
        }
    }
    #[::core::prelude::v1::test]
    fn edge_gain_steps_are_anchored_and_bounded() {
        let standard = json!({});
        assert_eq!(gain_step(&standard, 0., 0.25 * 6.), 1.5);
        assert_eq!(gain_step(&standard, 0., 0.25 * -5.), -1.);
        assert_eq!(gain_step(&standard, 19.5, 1.), 20.);
        assert_eq!(gain_step(&standard, -59.5, -1.), -60.);
        let custom = json!({"min":-1.25,"max":1.,"step":0.5});
        assert_eq!(gain_step(&custom, -1.25, 0.5), -0.75);
        assert_eq!(gain_step(&custom, 0.75, 1.), 0.75);
    }
    #[::core::prelude::v1::test]
    fn recovery_requires_a_saved_wiring_failure() {
        for code in ["scene_output_unconfirmed", "scene_topology_unavailable"] {
            assert_eq!(
                recovery(&json!({"preset":"voice","reason":code}))
                    .unwrap()
                    .1,
                "voice"
            );
        }
        assert!(recovery(&json!({"preset":"voice","reason":"idle"})).is_none());
    }
    #[::core::prelude::v1::test]
    fn bounded_steps() {
        assert_eq!(
            stepped(
                &json!({"min":0,"max":10,"value":0,"step":3,"type":"integer"}),
                4.
            ),
            9
        );
        let f = json!({"min":-12,"max":12,"step":0.1,"value":11.9});
        assert_eq!(stepped(&f, 1.), 12.);
        assert_eq!(stepped(&f, 2.), 12.);
    }
    #[::core::prelude::v1::test]
    fn edge_template_order() {
        let n = json!({"children":[{"ref":"edge.mute"},{"ref":"edge.gain_db"}]});
        let mut refs = vec![];
        edge_refs(&n, &mut refs);
        assert_eq!(refs, ["edge.mute", "edge.gain_db"]);
    }
}

fn multi_change(field: &Value, current: &Value, id: &str, on: bool) -> Option<Value> {
    let item = list(&field["options"]).iter().find(|o| o["id"] == id)?;
    let mut ids = list(current).to_vec();
    if ids.contains(&item["id"]) == on || (on && item["unavailable"] == true) {
        return None;
    }
    if on {
        ids.push(json!(id))
    } else {
        ids.retain(|v| v != id);
    }
    Some(Value::Array(ids))
}
#[cfg(test)]
#[::core::prelude::v1::test]
fn multi_preserves_closed_choices_and_composes_clicks() {
    let f = Dashboard::project_field(
        &json!({"type":"multiselect","options":[{"id":"a","label":"One"},{"id":"b","label":"One"}],"value":["closed"]}),
    );
    assert_ne!(f["options"][0]["label"], f["options"][1]["label"]);
    let a = multi_change(&f, &f["value"], "a", true).unwrap();
    let b = multi_change(&f, &a, "b", true).unwrap();
    assert_eq!(b, json!(["closed", "a", "b"]));
    assert_eq!(
        multi_change(&f, &b, "closed", false),
        Some(json!(["a", "b"]))
    );
    assert!(multi_change(&f, &json!([]), "closed", true).is_none());
}
