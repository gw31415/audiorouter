use super::*;
use audiorouter::device::Device;

// The same bipolar 270° sweep as Koe's standalone dials.
fn dial(value: f64, tint: u32, size: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let angle = (value as f32).clamp(-12., 12.) * 11.25_f32.to_radians();
            let at = |a: f32, r: f32| {
                bounds.origin
                    + point(
                        px(size * (0.5 + r * a.sin())),
                        px(size * (0.5 - r * a.cos())),
                    )
            };
            let mut stroke =
                |a: f32, b: f32, r1: f32, r2: f32, steps: usize, color: u32, width: f32| {
                    let mut path = PathBuilder::stroke(px(width * size));
                    path.move_to(at(a, r1));
                    for i in 1..=steps {
                        let t = i as f32 / steps as f32;
                        path.line_to(at(a + (b - a) * t, r1 + (r2 - r1) * t));
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, rgb(color));
                    }
                };
            let limit = 135_f32.to_radians();
            stroke(-limit, limit, 0.44, 0.44, 48, 0x495971, 0.082);
            if angle.abs() > 0.001 {
                stroke(0., angle, 0.44, 0.44, 24, tint, 0.09);
            }
            stroke(angle, angle, 0.105, 0.33, 1, tint, 0.095);
        },
    )
    .size(px(size))
    .flex_none()
}

impl Dashboard {
    // Resolve backend controls through the actual connection. Names never
    // select a route. Both the form and the card consume these descriptors.
    pub(crate) fn node_fields(&self, id: &str) -> Vec<Value> {
        let Some(s) = self.internal.as_ref() else {
            return vec![];
        };
        let mut fields = s.edit.settings(id);
        for f in &mut fields {
            f["step"] = json!(0.1);
            if !s.inline() || s.edit.dirty() || f["key"] != "gain" {
                continue;
            }
            let d = s.edit.root();
            if d.controls
                .iter()
                .any(|c| c.targets.iter().any(|t| t.node == id))
            {
                continue;
            }
            let mut edges = d.edges.iter().filter(|e| e.from[0] == id);
            let Some(edge) = edges.next() else { continue };
            if edges.next().is_some() || edge.to[0] != "$out" {
                continue;
            }
            let Some(i) = edge
                .id
                .strip_prefix("route_")
                .and_then(|v| v.parse::<usize>().ok())
            else {
                continue;
            };
            let Some(r) = list(&self.snapshot()["routes"]).get(i) else {
                continue;
            };
            let bound = list(&self.snapshot()["form"])
                .iter()
                .find(|v| v["id"] == r["bindings"]["gain_db"])
                .unwrap_or(&Value::Null);
            let access = self.route_access(i);
            f["route"] = json!(self.route_id(i, r));
            f["locked"] = json!(access.gain.is_some());
            if access.mute.is_none() {
                f["mute"] = r["mute"].clone();
            }
            for (key, default) in [("min", -60.), ("max", 20.), ("step", 0.5)] {
                f[key] = json!(bound[key].as_f64().unwrap_or(default));
            }
        }
        fields
    }
    // A preset processor binds controls to live parameters. Patch effects
    // commit a single undoable edit on release, even for a long drag.
    pub(super) fn quick_controls(
        &self,
        name: &str,
        processor: Option<&str>,
        h: f32,
        z: f32,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let mut fields = Vec::new();
        if let Some(id) = name.strip_prefix("node:") {
            let s = self.internal.as_ref()?;
            let n = s.edit.current().nodes.iter().find(|n| n.id == id)?;
            let rows = self.node_fields(id);
            for key in Device::node(n).quick_settings() {
                let mut f = rows.iter().find(|r| r["key"] == *key)?.clone();
                if f["route"].is_null() {
                    f["node"] = json!(id);
                    f["scope"] = json!(self.node_scope(id));
                }
                f["id"] = json!(format!("{name}:{key}"));

                fields.push(f);
            }
        } else if let Some(id) = processor {
            let p = list(&self.snapshot()["processors"])
                .iter()
                .find(|p| p["id"] == id)?;
            let class = Device::processor(p);
            let keys: Vec<_> = if p["quick"].is_array() {
                list(&p["quick"])
                    .iter()
                    .filter_map(Value::as_str)
                    .take(2)
                    .collect()
            } else {
                class.quick_settings().to_vec()
            };
            for key in keys {
                let Some(param) = p["bindings"][key].as_str() else {
                    continue;
                };
                if let Some(f) = list(&self.snapshot()["form"]).iter().find(|f| {
                    f["id"] == param
                        && f["type"] == "number"
                        && f["enabled"] != false
                        && f["locked"] != true
                }) {
                    let mut field = f.clone();
                    field["key"] = json!(key);
                    fields.push(field);
                }
            }
        }
        if fields.is_empty() {
            return None;
        }
        let knobs = fields
            .iter()
            .all(|f| matches!(strval(&f["key"]), "pitch" | "formant"));
        let compact = processor.is_some() && !knobs;
        let small = h < 110. * z;
        let mut out = if knobs {
            row().gap(px(2. * z))
        } else if compact {
            row().justify_between()
        } else {
            col().gap_0()
        };
        let y = if knobs {
            if small {
                h * 0.6 - 14. * z
            } else {
                h * 0.57 - 37. * z
            }
        } else if compact {
            h * 0.605 - 9. * z
        } else {
            h * 0.58 - fields.len() as f32 * 13. * z
        };
        for field in fields {
            let id = strval(&field["id"]).to_owned();
            let route = field["route"].as_str().map(str::to_owned);
            let control = route
                .clone()
                .map(live::Control::Route)
                .unwrap_or_else(|| live::Control::Parameter(id.clone()));
            let value = self
                .gesture
                .as_ref()
                .filter(|g| g.route == route && g.field["id"] == id)
                .map(|g| &g.last)
                .or_else(|| self.live.value(&control))
                .unwrap_or(&field["value"])
                .as_f64()?;
            let label = strval(&field["label"]);
            let caption = if compact {
                format!("{} {value:+.1}", label)
            } else if field["key"] == "reduction" {
                format!("低減量 {value:.1} dB")
            } else if field["unit"] == "dB" {
                format!(
                    "{}{value:+.1} dB",
                    if field["mute"] == true {
                        "ミュート  "
                    } else {
                        ""
                    }
                )
            } else {
                format!("{label}  {value:+.1} 半音")
            };
            let body = if knobs {
                let tint = if field["key"] == "pitch" {
                    0x529aff
                } else {
                    0xae89ff
                };
                let size = if small { 24. } else { 42. };
                let number = if value == 0. {
                    "0.0".to_string()
                } else {
                    format!("{value:+.1}")
                };
                let text = col()
                    .items_center()
                    .gap_0()
                    .line_height(px(if small { 11. } else { 16. } * z))
                    .text_size(px(if small { 10. } else { 12. } * z))
                    .child(div().text_color(rgb(MUTED)).child(label.to_owned()))
                    .child(div().text_color(rgb(tint)).child(number));
                let stack = if small { row() } else { col().items_center() };
                stack
                    .justify_center()
                    .gap(px(2. * z))
                    .child(dial(value, tint, size * z))
                    .child(text)
            } else {
                div().child(caption)
            };
            let selector = format!("quick:{name}:{id}");
            out = out.child(
                div()
                    .debug_selector(|| selector.clone())
                    .id(SharedString::from(selector))
                    .flex_1()
                    .text_center()
                    .text_color(rgb(ACCENT))
                    .text_size(px(if compact { 10.5 } else { 12. } * z))
                    .line_height(px(if compact { 18. } else { 26. } * z))
                    .rounded_md()
                    .hover(|c| c.bg(rgb(ACTIVE)))
                    .cursor(CursorStyle::ResizeUpDown)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            if e.modifiers.shift || e.modifiers.platform {
                                return;
                            }
                            cx.stop_propagation();
                            this.start_drag(e.position, field.clone(), route.clone());
                            if knobs
                                && e.click_count == 2
                                && this.edit.is_none()
                                && let Some(g) = this.gesture.as_mut()
                            {
                                g.last = json!(0.0);
                                g.moved = true;
                                this.drag(e.position, true, cx);
                            }
                        }),
                    )
                    .child(body),
            );
        }
        let inset = if knobs { 5. } else { 9. };
        Some(
            out.absolute()
                .top(px(y))
                .left(px(inset * z))
                .right(px(inset * z)),
        )
    }
}
