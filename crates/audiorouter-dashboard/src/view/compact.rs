//! Compact presentation for a column opting into options.compact.
//! Layout declarations still supply the patchbay, fields, actions and tools.
use super::*;

pub(super) fn slot<'a>(n: &'a Value, id: &str) -> Option<&'a Value> {
    if n["id"] == id {
        return Some(n);
    }
    list(&n["children"])
        .iter()
        .find_map(|child| slot(child, id))
}
pub(super) fn active(s: &Value) -> bool {
    s["view"]["options"]["compact"] == true
}
fn bound_to(proc: &Value, f: &Value) -> bool {
    proc["bindings"]
        .as_object()
        .is_some_and(|bindings| bindings.values().any(|id| *id == f["id"]))
}
pub(super) fn preset_field(s: &Value, f: &Value) -> bool {
    if s["override"] == true && list(&s["processors"]).is_empty() {
        return false;
    }
    f["visible"] != false && !list(&s["processors"]).iter().any(|proc| bound_to(proc, f))
}
pub(super) fn has_preset_fields(s: &Value) -> bool {
    if s["override"] == true && list(&s["processors"]).is_empty() {
        return false;
    }
    list(&s["form"]).iter().any(|f| preset_field(s, f))
}
impl Dashboard {
    pub(super) fn compact_bar(&mut self, s: &Value, cx: &Context<Self>) -> Div {
        let mut bar = row()
            .px_4()
            .py_3()
            .bg(rgb(PANEL))
            .border_b_1()
            .border_color(rgb(LINE));
        let automatic = s["selection"] == json!({});
        let name = list(&s["presets"])
            .iter()
            .find(|p| p["id"] == s["preset"])
            .and_then(|p| p["label"].as_str())
            .unwrap_or(strval(&s["preset"]));
        let selected = s["scene"].as_str().unwrap_or(name);
        let name = if self.data()["paused"] == true {
            "オフ".into()
        } else if s["override"] == true {
            "手動".to_owned()
        } else {
            match (automatic, selected) {
                (_, "") => "自動".to_string(),
                (true, name) => format!("自動 · {name}"),
                (_, name) => name.to_owned(),
            }
        };
        bar = bar.child(self.btn(format!("{name}   ▾"), LINE, ActionSpec::Panel("pick"), cx));
        bar.child(div().flex_1())
    }
    pub(super) fn status_bar(&mut self, bar: Div, cx: &Context<Self>) -> Div {
        let panic = self.data()["panic"] == true;
        let mut bar = bar;
        if panic {
            bar = bar.child(self.btn(
                "緊急停止を解除…",
                RED,
                ask("panic.clear", json!({}), "", ""),
                cx,
            ));
        } else {
            if self.data()["paused"] == true {
                bar = bar.child(label("●  オフ"));
            } else if self.data()["muted"] == true {
                bar = bar.child(self.btn(
                    "ミュートを解除…",
                    ACTIVE,
                    ask("mic.unmute", json!({}), "", ""),
                    cx,
                ));
            } else {
                bar = bar.child(label(if self.data()["runtime"]["state"] == "running" {
                    "●  稼働中"
                } else {
                    "●  待機中"
                }));
            }
        }
        bar.child(self.btn(
            "•••",
            if self.popup == "more" { LINE } else { PANEL },
            ActionSpec::Panel("more"),
            cx,
        ))
    }
    pub(super) fn compact_body(&mut self, s: &Value, cx: &Context<Self>) -> Div {
        let mut body = col();
        let view = &s["view"];
        if let Some(g) = slot(view, "patchbay") {
            body = body.child(self.component(g, s, cx));
        }
        for child in list(&view["children"]) {
            if !matches!(strval(&child["id"]), "toolbar" | "main" | "bottom") {
                body = body.child(self.component(child, s, cx));
            }
        }
        body
    }
    pub(super) fn inspector_panel(&mut self, s: &Value, cx: &Context<Self>) -> AnyElement {
        let view = &s["view"];
        let mut body = col().gap_2().p_3();
        if self.panel == "channels" {
            body = body.child(self.btn("‹  接続", PANEL, ActionSpec::Panel("selected"), cx));
        }
        match self.panel {
            "processor" => {
                #[cfg(target_os = "macos")]
                {
                    if self.edit.is_none() {
                        body = body.child(
                            row().justify_center().child(
                                div()
                                    .max_w(px(328.))
                                    .w_full()
                                    .child(self.host.element(270.)),
                            ),
                        );
                    }
                }
                #[cfg(not(target_os = "macos"))]
                {
                    body = body.child(label("Koe の操作画面は macOS で利用できます。"));
                }
            }
            "device" => body = body.child(self.device_details(cx)),
            "selected" | "channels" => {
                let fallback = if self.panel == "channels" {
                    json!({"kind":"channel_matrix"})
                } else {
                    json!({"kind":"form","ref":"focus.form"})
                };
                body =
                    body.child(self.component(slot(view, self.panel).unwrap_or(&fallback), s, cx));
            }
            "new" => body = body.child(self.channel_editor(cx)),
            "preset" => {
                let mut group = "";
                for f in list(&s["form"]).iter().filter(|f| preset_field(s, f)) {
                    let next = strval(&f["group"]);
                    if group != next {
                        group = next;
                        body = body.child(label(group.to_owned()));
                    }
                    body = body.child(self.field(f, cx));
                }
            }
            _ => {}
        }
        col()
            .gap_1()
            .size_full()
            .child(
                div()
                    .id(SharedString::from(format!(
                        "inspector:{}:{}",
                        self.panel, self.focus
                    )))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .into_any_element()
    }

    pub(super) fn drawer(&mut self, s: &Value, cx: &Context<Self>) -> AnyElement {
        let more = self.popup == "more";
        let mut body = col().gap_1().p_2();
        if self.popup == "patch" {
            body = body.child(self.patch_menu(cx));
        } else if more {
            for (title, page) in [
                ("デバイスを追加…", "virtuals"),
                ("設定…", "settings"),
                ("診断とログ…", "bottom"),
            ] {
                body = body.child(
                    self.btn(title, PANEL, ActionSpec::Panel(page), cx)
                        .text_size(px(14.))
                        .py_2(),
                );
            }
            body = body.child(div().h_px().bg(rgb(LINE))).child(
                self.btn(
                    "設定を再読み込み…",
                    PANEL,
                    call("config.reload", json!({})),
                    cx,
                )
                .text_size(px(14.))
                .py_2(),
            );
        } else {
            if self.popup != "pick" {
                body = body.child(row().child(self.btn(
                    "‹  プリセット",
                    PANEL,
                    ActionSpec::Panel("pick"),
                    cx,
                )));
            }
            body = body.child(self.management(s, cx));
        }
        div()
            .id(SharedString::from(format!("popover:{}", self.popup)))
            .absolute()
            .top(px(if cfg!(target_os = "macos") { 6. } else { 54. }))
            .when_else(more, |p| p.right(px(16.)), |p| p.left(px(16.)))
            .w(px(if more { 230. } else { 354. }))
            .max_h(px((self.viewport.y - 72.).max(160.)))
            .rounded_lg()
            .border_1()
            .border_color(rgb(LINE))
            .shadow_lg()
            .bg(rgb(PANEL))
            .overflow_y_scroll()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, e: &MouseDownEvent, _, cx| {
                if e.button == MouseButton::Left && e.position.y > px(54.) {
                    this.popup = "";
                    cx.notify();
                }
            }))
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn processor_controls_are_excluded_from_router_forms() {
        let mut s = json!({"form":[{"id":"pitch"},{"id":"level","visible":false}],"processors":[{"bindings":{"pitch":"pitch"}}]});
        assert!(!has_preset_fields(&s));
        assert!(bound_to(&s["processors"][0], &s["form"][0]));
        s["form"][1]["visible"] = json!(true);
        assert!(has_preset_fields(&s));
        assert!(!preset_field(&s, &s["form"][0]));
        s["processors"] = json!([]);
        s["override"] = json!(true);
        assert!(!has_preset_fields(&s));
    }

    #[::core::prelude::v1::test]
    fn compact_layout_requires_explicit_opt_in() {
        let mut snapshot = json!({"view":{"children":[{"id":"main","children":[{"id":"patchbay","kind":"graph"}]}]}});
        assert!(!active(&snapshot));
        snapshot["view"]["options"]["compact"] = json!(true);
        assert!(active(&snapshot));
        assert_eq!(
            slot(&snapshot["view"], "patchbay").unwrap()["kind"],
            "graph"
        );
        assert!(slot(&snapshot["view"], "preset").is_none());
    }
}
