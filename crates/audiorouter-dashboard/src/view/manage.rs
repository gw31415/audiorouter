//! Library and settings drill-down panels. Commands live beside their target.
use super::*;

pub(crate) fn buffer_input() -> Value {
    json!({"numeric":{"min":1,"max":8192,"step":1,"integer":true}})
}
pub(crate) fn rate_input() -> Value {
    json!({"numeric":{"min":1,"max":u32::MAX,"step":1,"integer":true}})
}
fn name(item: &Value) -> &str {
    item["label"].as_str().unwrap_or(strval(&item["id"]))
}
fn preset_name<'a>(s: &'a Value, id: &'a Value) -> &'a str {
    list(&s["presets"])
        .iter()
        .find(|p| p["id"] == *id)
        .map(name)
        .unwrap_or(strval(id))
}
// A saved version represents its base in both pickers, unless the base
// itself is selected, scheduled, or currently running via automatic selection.
pub(super) fn choices(s: &Value) -> Vec<(&'static str, &Value)> {
    let scenes = list(&s["scenes"]);
    let bases: std::collections::HashSet<_> =
        scenes.iter().filter_map(|v| v["preset"].as_str()).collect();
    let direct = [target(&s["selection"]), target(&s["startup"]), target(s)];
    scenes
        .iter()
        .map(|v| ("scene", v))
        .chain(
            list(&s["presets"])
                .iter()
                .filter(|v| {
                    !bases.contains(strval(&v["id"])) || direct.contains(&("preset", &v["id"]))
                })
                .map(|v| ("preset", v)),
        )
        .collect()
}
pub(super) fn display_name(
    s: &Value,
    key: &str,
    item: &Value,
    visible: &[(&str, &Value)],
) -> String {
    let title = name(item);
    let conflict = visible.iter().filter(|(_, d)| name(d) == title).count() > 1
        || matches!(title, "自動" | "オフ" | "現在の配線");
    if !conflict {
        return title.into();
    }
    if key == "scene" {
        format!("{title} · {} の保存版", preset_name(s, &item["preset"]))
    } else {
        format!("{title} · {}", strval(&item["id"]))
    }
}
pub(super) fn target(selection: &Value) -> (&'static str, &Value) {
    if selection["scene"].is_string() {
        ("scene", &selection["scene"])
    } else if selection["preset"].is_string() {
        ("preset", &selection["preset"])
    } else {
        ("auto", &Value::Null)
    }
}
fn startup(s: &Value) -> String {
    let (key, id) = target(&s["startup"]);
    if key == "auto" {
        return "自動".into();
    }
    list(&s[if key == "scene" { "scenes" } else { "presets" }])
        .iter()
        .find(|i| i["id"] == *id)
        .map(|i| display_name(s, key, i, &choices(s)))
        .unwrap_or_else(|| strval(id).to_owned())
}
// A manual overlay on a processor preset still belongs to that preset.
// Never flatten its managed endpoints into a standalone static graph.
fn save_as_scene(s: &Value) -> bool {
    s["preset"].is_string() && (s["override"] != true || !list(&s["processors"]).is_empty())
}
pub(super) fn allowed(item: &Value) -> bool {
    item["enabled"] != false && item["available"] != false
}
pub(super) fn protected(s: &Value, key: &str, id: &Value) -> bool {
    s[key] == *id
        || s["selection"][key] == *id
        || s["startup"][key] == *id
        || (key == "preset"
            && list(&s["scenes"])
                .iter()
                .any(|scene| scene["preset"] == *id))
}
impl Dashboard {
    pub(super) fn management(&mut self, s: &Value, cx: &Context<Self>) -> Div {
        let mut body = col().gap_2();
        let visible = choices(s);
        match self.popup {
            "pick" | "manage" | "startup" => {
                let expanded = !cfg!(target_os = "macos") && self.popup == "startup";
                let (mode, current) = target(&s[if expanded { "startup" } else { "selection" }]);
                let manual = !expanded && s["override"] == true;
                let off = !expanded && self.data()["paused"] == true;
                let auto = if !off && mode == "auto" && !manual {
                    ActionSpec::Panel(if expanded { "pick" } else { "dismiss" })
                } else if expanded {
                    call("startup.set", json!({"id":"auto"}))
                } else if off && mode == "auto" && !manual {
                    call("engine.resume", json!({}))
                } else if manual
                    || (!self.state.draft.is_null() && self.state.draft != self.data()["graph"])
                {
                    ask("selection.auto", json!({}), "", "")
                } else {
                    call("selection.auto", json!({}))
                };
                let mut group = col()
                    .gap_0()
                    .rounded_md()
                    .overflow_hidden()
                    .border_1()
                    .border_color(rgb(LINE));
                if !expanded {
                    let pause = if off {
                        ActionSpec::Panel("dismiss")
                    } else {
                        call("engine.pause", json!({}))
                    };
                    group = group.child(self.choice("ルーティングをオフ", off, pause, cx));
                    if off && (manual || self.data()["has_draft"] == true) {
                        group = group.child(self.choice(
                            "現在の配線を再開",
                            false,
                            call("engine.resume", json!({})),
                            cx,
                        ));
                    }
                }
                group =
                    group.child(self.choice("自動", !off && mode == "auto" && !manual, auto, cx));
                for &(key, item) in &visible {
                    let id = &item["id"];
                    let title = display_name(s, key, item, &visible);
                    let selected = !manual && mode == key && current == id;
                    let checked = selected && !off;
                    let details = ActionSpec::Item(key, strval(id).to_owned());
                    let mut line = row().gap_0().border_t_1().border_color(rgb(LINE));
                    if allowed(item) {
                        let action = if off && selected {
                            call("engine.resume", json!({}))
                        } else if checked {
                            ActionSpec::Panel(if expanded { "pick" } else { "dismiss" })
                        } else if expanded {
                            call("startup.set", json!({"mode":key,"id":id}))
                        } else {
                            call(&format!("{key}.apply"), json!({"id":id}))
                        };
                        line = line.child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(self.choice(title, checked, action, cx)),
                        );
                    } else {
                        line = line.child(
                            label(format!("{title} · 使用不可"))
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .p_2(),
                        );
                    }
                    if !expanded && (!protected(s, key, id) || !allowed(item)) {
                        line = line.child(
                            self.btn("•••", PANEL, details, cx)
                                .text_color(rgb(MUTED))
                                .px_3()
                                .py_2(),
                        );
                    }
                    group = group.child(line);
                }
                let disclosure = row()
                    .id("startup-disclosure")
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(BG))
                    .cursor_pointer()
                    .hover(|r| r.bg(rgb(LINE)))
                    .child("起動時")
                    .child(div().flex_1())
                    .child(label(startup(s)).truncate().max_w(px(210.)))
                    .child(label(if expanded { "▴" } else { "▾" }))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.act(
                            ActionSpec::Panel(if expanded { "pick" } else { "startup" }),
                            w,
                            cx,
                        )
                    }));
                if expanded {
                    return body.child(disclosure).child(group);
                }
                body = body.child(group);
                if super::compact::has_preset_fields(s) {
                    body = body.child(self.entry(
                        "現在のプリセットを調整",
                        "",
                        ActionSpec::Panel("preset"),
                        cx,
                    ));
                }
                let mut edits = col().gap_0();
                let modified = list(&s["form"]).iter().any(|f| f["source"] == "live");
                if save_as_scene(s) {
                    if (modified || manual) && s["scene"].is_string() {
                        edits = edits.child(self.entry(
                            "上書き保存…",
                            strval(&s["scene"]).to_owned(),
                            ask(
                                "scene.save",
                                json!({"id":s["scene"],"overwrite":true}),
                                "",
                                "",
                            ),
                            cx,
                        ));
                    }
                    edits = edits.child(self.entry(
                        "別名で保存…",
                        "",
                        ask("scene.save", json!({}), "id", ""),
                        cx,
                    ));
                } else if list(&s["processors"]).is_empty()
                    && !list(&self.data()["graph"]["routes"]).is_empty()
                {
                    edits = edits.child(self.entry(
                        "別名で保存…",
                        "",
                        ask(
                            "preset.create",
                            json!({"graph":self.data()["graph"]}),
                            "id",
                            "",
                        ),
                        cx,
                    ));
                }
                if modified {
                    edits = edits.child(self.entry(
                        "一時的な変更を取り消す…",
                        "",
                        ask("live.reset", json!({}), "", ""),
                        cx,
                    ));
                }
                body = body.child(edits);
                if !cfg!(target_os = "macos") {
                    body = body.child(disclosure);
                }
            }
            _ => {
                let scene = self.popup == "scene";
                let key = if scene { "scene" } else { "preset" };
                let plural = if scene { "scenes" } else { "presets" };
                let Some(item) = list(&s[plural])
                    .iter()
                    .find(|it| it["id"] == self.preset_item)
                else {
                    return body.child(label("一覧が更新されました。"));
                };
                let id = &item["id"];
                body = body.child(
                    div()
                        .text_size(px(18.))
                        .child(display_name(s, key, item, &visible)),
                );
                if !allowed(item) {
                    body = body.child(label(strval(&item["reason"]).to_owned()))
                }
                if !protected(s, key, id) {
                    if scene {
                        body = body.child(self.entry(
                            "名前を変更…",
                            "",
                            ask("scene.rename", json!({"id":id}), "name", strval(id)),
                            cx,
                        ));
                    }
                    body = body.child(
                        div()
                            .mt_3()
                            .pt_2()
                            .border_t_1()
                            .border_color(rgb(LINE))
                            .child(
                                self.btn(
                                    "プリセットを削除…",
                                    PANEL,
                                    ask(&format!("{key}.delete"), json!({"id":id}), "", ""),
                                    cx,
                                )
                                .text_color(rgb(0xff98a4)),
                            ),
                    );
                }
            }
        }
        body
    }
    pub(super) fn engine_settings(&mut self, page: &str, cx: &Context<Self>) -> Div {
        let e = self.data()["graph"]["engine"].clone();
        let mut body = col();
        for (key, name, unit, choices) in [
            (
                "sample_rate",
                "サンプルレート",
                "Hz",
                &[44100u64, 48000, 88200, 96000, 176400, 192000][..],
            ),
            (
                "buffer_size",
                "バッファサイズ",
                "フレーム",
                &[15, 32, 64, 128, 256, 512, 1024, 2048][..],
            ),
        ] {
            let display = |n: u64| {
                if key == "buffer_size" && n == 15 {
                    "自動".to_owned()
                } else {
                    format!("{n} {unit}")
                }
            };
            if page == key {
                let mut group = col().gap_0().bg(rgb(BG)).rounded_md();
                for n in choices {
                    let checked = e[key] == *n || (e[key].is_null() && *n == 15);
                    let action = if checked {
                        ActionSpec::Panel("settings")
                    } else {
                        ask("engine.set", json!({"set":{(key):n}}), "", "")
                    };
                    group = group.child(self.choice(display(*n), checked, action, cx));
                }
                if key == "sample_rate" {
                    let n = e[key].as_u64().unwrap_or(48000);
                    group = group.child(self.entry(
                        "その他…",
                        if choices.contains(&n) {
                            String::new()
                        } else {
                            display(n)
                        },
                        ask(
                            "engine.set",
                            rate_input(),
                            "set.sample_rate",
                            &n.to_string(),
                        ),
                        cx,
                    ));
                } else if key == "buffer_size" {
                    let buffer = e[key].as_u64().unwrap_or(15);
                    let current = if choices.contains(&buffer) {
                        String::new()
                    } else {
                        display(buffer)
                    };
                    group = group.child(self.entry(
                        "その他…",
                        current,
                        ask(
                            "engine.set",
                            buffer_input(),
                            "set.buffer_size",
                            &buffer.to_string(),
                        ),
                        cx,
                    ));
                }
                body = body.child(group);
            } else if !matches!(page, "sample_rate" | "buffer_size") {
                let now = e[key]
                    .as_u64()
                    .map(display)
                    .unwrap_or_else(|| "自動".into());
                body = body.child(self.entry(name, now, ActionSpec::Panel(key), cx));
            }
        }
        if page == "settings" {
            body = body.child(self.entry(
                "設定フォルダを開く",
                "",
                call("config.openFolder", json!({})),
                cx,
            ));
        }
        body
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn managed_wiring_keeps_the_processor_on_save() {
        let mut s = json!({"preset":"voice","override":true,"processors":[{"id":"voice_fx"}]});
        assert!(save_as_scene(&s));
        s["processors"] = json!([]);
        assert!(!save_as_scene(&s));
        s["override"] = json!(false);
        assert!(save_as_scene(&s));
        s["preset"] = Value::Null;
        assert!(!save_as_scene(&s));
    }
    #[::core::prelude::v1::test]
    fn guard_active_startup_and_referenced_entries() {
        let s = json!({"scene":"a","startup":{"scene":"b"},"scenes":[{"preset":"x"}]});
        for id in ["a", "b"] {
            assert!(protected(&s, "scene", &json!(id)))
        }
        assert!(!protected(&s, "scene", &json!("c")));
        assert!(protected(&s, "preset", &json!("x")));
        assert_eq!(startup(&s), "b");
        assert_eq!(target(&json!({})).0, "auto");
        assert_eq!(target(&json!({"scene":"a","preset":"voice"})).0, "scene");
    }

    #[::core::prelude::v1::test]
    fn saved_versions_replace_only_unused_bases() {
        let mut s = json!({
            "presets":[{"id":"voice","label":"通話"},{"id":"other"}],
            "scenes":[{"id":"通話","preset":"voice"},{"id":"desk","preset":"voice"}],
            "preset":"voice","scene":"desk","selection":{"scene":"desk"},"startup":{"scene":"通話"}
        });
        let labels = |s: &Value| {
            let visible = choices(s);
            visible
                .iter()
                .map(|(k, v)| display_name(s, k, v, &visible))
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(&s), ["通話", "desk", "other"]);
        assert_eq!(startup(&s), "通話");
        s["selection"] = json!({});
        assert_eq!(labels(&s), ["通話", "desk", "other"]);
        for key in ["selection", "startup"] {
            s[key] = json!({"preset":"voice"});
            assert_eq!(
                labels(&s),
                ["通話 · 通話 の保存版", "desk", "通話 · voice", "other"]
            );
            s[key] = json!({});
        }
        s["scene"] = Value::Null;
        assert_eq!(choices(&s).len(), 4);
        s["scenes"] = json!([]);
        assert_eq!(labels(&s), ["通話", "other"]);
    }

    #[::core::prelude::v1::test]
    fn custom_rate_must_be_positive_integral_hz() {
        assert_eq!(number_input(&rate_input(), "32000").unwrap(), 32000);
        for invalid in ["0", "-1", "96000.5", "NaN", "4294967296"] {
            assert!(number_input(&rate_input(), invalid).is_err());
        }
    }
}
