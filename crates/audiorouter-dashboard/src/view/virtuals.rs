//! Output limiting and virtual device creation.
use super::*;

pub(super) struct OutputLimit<'a> {
    pub active: bool,
    pub enabled: bool,
    pub label: String,
    pub identity: Value,
    alias: &'a str,
    data: &'a Value,
}
impl<'a> OutputLimit<'a> {
    pub fn new(data: &'a Value, alias: &'a str) -> Self {
        let graph = &data["graph"];
        let d = list(&graph["devices"])
            .iter()
            .find(|d| d["name"] == alias || (!d["name"].is_string() && d["device"] == alias));
        let device = d.and_then(|d| d["device"].as_str()).unwrap_or(alias);
        let declared = list(&data["snapshot"]["virtual_refs"])
            .iter()
            .any(|v| v["id"] == device);
        if let Some(id) = data["virtual_outputs"][alias]
            .as_str()
            .or_else(|| declared.then_some(device))
        {
            let row = list(&data["virtual_devices"])
                .iter()
                .find(|d| d["id"] == id);
            let name = row.and_then(|d| d["name"].as_str()).unwrap_or(id);
            let valid = row.filter(|d| {
                d["uid"].as_str().is_some_and(|s| !s.is_empty()) && d["limiter"].is_boolean()
            });
            let enabled = valid.is_some() && !data["virtual_restore_error"].is_string();
            let label = if enabled {
                format!("AudioRouterから「{name}」に送る全経路・全プリセット共通")
            } else {
                format!("「{name}」の仮想デバイス設定を確認できません")
            };
            return Self {
                active: valid.is_some_and(|d| d["limiter"] == true),
                enabled,
                label,
                identity: json!({"id":id,"uid":valid.map(|v|&v["uid"])}),
                alias,
                data,
            };
        }
        let draft = data["has_draft"] == true;
        Self {
            active: d.is_some_and(|d| d["limiter"] == true),
            enabled: d.is_some() && !draft,
            label: if draft {
                "変更するには下書きを適用または破棄してください。".into()
            } else {
                "この出力に送る全経路に適用".into()
            },
            identity: json!({"device":device}),
            alias,
            data,
        }
    }
    pub fn action(&self, value: bool) -> Option<ActionSpec> {
        if !self.enabled || self.active == value {
            return None;
        }
        if self.identity["id"].is_string() {
            return Some(call(
                "virtual.update",
                json!({"id":self.identity["id"],"uid":self.identity["uid"],"limiter":value}),
            ));
        }
        let mut graph = self.data["graph"].clone();
        let d = graph["devices"].as_array_mut()?.iter_mut().find(|d| {
            d["name"] == self.alias || (!d["name"].is_string() && d["device"] == self.alias)
        })?;
        d["limiter"] = json!(value);
        let count = list(&graph["routes"])
            .iter()
            .filter(|r| r["to"] == self.alias)
            .count();
        let summary = format!(
            "「{}」の出力リミッター（LIM）を{}にします。\nこの出力に送る全 {} 接続に適用します。{}",
            self.alias,
            if value { "オン" } else { "オフ" },
            count,
            route_access::manual_warning(self.data, list(&graph["routes"]).len())
        );
        Some(call(
            "graph.apply",
            json!({"graph":graph,
            "inventory_generation":self.data["inventory_generation"],
            "selection_generation":self.data["snapshot"]["selection_generation"],
            "_device_edit":{"base":self.data["graph"],"summary":summary}}),
        ))
    }
}

#[cfg(test)]
fn create_args(value: &Value, existing: &Value) -> Result<Value, &'static str> {
    let mut args = json!({"channels":value["channels"],"low_latency":value["low_latency"]!=false,"limiter":value["limiter"]==true});
    if value["input_only"] == true {
        args["input_only"] = json!(true);
    }
    let id = strval(&value["id"]).trim();
    if !id.is_empty() {
        if list(existing).iter().any(|d| d["id"] == id) {
            return Err("このIDはすでに使われています。");
        }
        args["id"] = json!(id);
    }
    prepare(&mut args, strval(&value["name"]), existing)?;
    let id = strval(&args["id"]);
    if id.len() > 127
        || id.chars().any(char::is_control)
        || id.starts_with("id:")
        || matches!(id, "system:input" | "system:output")
    {
        return Err("予約済みのIDや制御文字は使えません。IDは127バイト以内で指定してください。");
    }
    Ok(args)
}
pub(crate) fn prepare(args: &mut Value, name: &str, existing: &Value) -> Result<(), &'static str> {
    let name = name.trim();
    if name.is_empty() || name.len() > 127 || name.chars().any(char::is_control) {
        return Err("表示名を入力してください。長い場合は短くしてください。");
    }
    if !args["channels"]
        .as_u64()
        .is_some_and(|n| (1..=16).contains(&n))
    {
        return Err("チャンネル数は 1〜16 です。");
    }
    if list(existing)
        .iter()
        .any(|d| d["name"] == name && d["id"] != args["id"])
    {
        return Err("同じ名前の仮想デバイスがあります。");
    }
    if args["id"].is_null() {
        // Reuse of a former display name must not overwrite its original device.
        let mut id = name.to_owned();
        for i in 2.. {
            if !list(existing).iter().any(|d| d["id"] == id) {
                break;
            }
            let suffix = format!("-{i}");
            let mut end = name.len().min(127 - suffix.len());
            while !name.is_char_boundary(end) {
                end -= 1;
            }
            id = format!("{}{suffix}", &name[..end]);
        }
        args["id"] = json!(id);
    }
    args["name"] = json!(name);
    Ok(())
}
impl Dashboard {
    pub(super) fn virtual_list(&mut self, cx: &Context<Self>) -> Div {
        let mut root = col().gap_1();
        let (mut cards, _) = group::displayed_cards(self.data(), &self.state.devices);
        group::include_pins(&mut cards, &self.state.devices, &self.layout.pins);
        let mut choices = group::picker(&self.state.devices)
            .into_iter()
            .filter(|choice| !cards.contains_key(strval(&choice["id"])))
            .peekable();
        if choices.peek().is_none() {
            root = root.child(label("追加できるデバイスはありません。"));
        }
        for choice in choices {
            root = root.child(self.entry(
                strval(&choice["label"]).to_owned(),
                "パッチベイに表示",
                ActionSpec::Pin(strval(&choice["id"]).to_owned()),
                cx,
            ));
        }
        if !cfg!(target_os = "macos") {
            return root;
        }
        root = root.child(div().my_2().h_px().bg(rgb(LINE)));

        if let Some(reason) = self.state.devices["virtual_error"].as_str() {
            return root.child(label(reason.to_owned()));
        }
        let devices = list(&self.state.devices["virtual"]).to_vec();
        if devices.is_empty() {
            root = root.child(label("アプリ間で音声を受け渡すための入出力を作成します。").p_2());
        }
        for d in devices {
            let detail = format!(
                "{} ch{}",
                d["channels"],
                if d["limiter"] == true { " · LIM" } else { "" }
            );
            if !group::has_device_settings(&self.state.devices, strval(&d["uid"])) {
                root = root.child(label(format!("{}　{detail}", strval(&d["name"]))).p_2());
                continue;
            }
            root = root.child(self.entry(
                strval(&d["name"]).to_owned(),
                detail,
                ActionSpec::DeviceOptions(strval(&d["uid"]).into()),
                cx,
            ));
        }
        root.child(
            self.entry(
                "＋ デバイスを追加…",
                "",
                ask(
                    "virtual.create",
                    json!({"channels":2,"low_latency":true,"limiter":false}),
                    "virtual.name",
                    "",
                ),
                cx,
            )
            .text_color(rgb(ACCENT)),
        )
    }
    pub(crate) fn virtual_creation_controls(&mut self, args: &Value, cx: &Context<Self>) -> Div {
        let ch = args["channels"].as_u64().unwrap_or(2).clamp(1, 16);
        let mut stepper = row()
            .gap_0()
            .rounded_md()
            .bg(rgb(BG))
            .border_1()
            .border_color(rgb(LINE));
        for (symbol, n) in [("−", ch - 1), ("＋", ch + 1)] {
            if symbol == "＋" {
                stepper = stepper.child(
                    div()
                        .w(px(52.))
                        .text_center()
                        .text_size(px(13.))
                        .child(format!("{ch} ch")),
                );
            }
            stepper = if (1..=16).contains(&n) {
                stepper.child(
                    self.btn(symbol, LINE, ActionSpec::Virtual("channels", json!(n)), cx)
                        .w(px(31.))
                        .text_center(),
                )
            } else {
                stepper.child(label(symbol).w(px(31.)).text_center().opacity(0.45))
            }
        }
        let mut body = col().max_w(px(380.)).gap_1().child(
            row()
                .px_2()
                .py_1()
                .child("チャンネル数")
                .child(div().flex_1())
                .child(stepper),
        );
        let mic = args["input_only"] == true;
        body = body.child(self.switch(
            "入力専用（マイク）",
            mic,
            ActionSpec::Virtual("input_only", json!(!mic)),
            cx,
        ));
        let low = args["low_latency"] != false;
        body = body.child(self.switch(
            "低遅延モード",
            low,
            ActionSpec::Virtual("low_latency", json!(!low)),
            cx,
        ));
        let enabled = args["limiter"] == true;
        body = body
            .child(self.switch(
                "出力リミッター（LIM）",
                enabled,
                ActionSpec::Virtual("limiter", json!(!enabled)),
                cx,
            ))
            .child(label(
                "AudioRouterからこのデバイスに送る全経路・全プリセット共通",
            ));
        body
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn japanese_name_and_stable_rename() {
        let mut args = json!({"channels":2,"low_latency":false});
        prepare(&mut args, "音楽", &Value::Null).unwrap();
        prepare(&mut args, "配信", &Value::Null).unwrap();
        assert_eq!(args["id"], "音楽");
        assert_eq!(args["name"], "配信");
        assert_eq!(args["low_latency"], false);
        let mut other = json!({"channels":16});
        prepare(&mut other, "音楽", &json!([args])).unwrap();
        assert_eq!(other["id"], "音楽-2");
        assert!(prepare(&mut other, "", &Value::Null).is_err());
    }

    #[::core::prelude::v1::test]
    fn limiter_virtual_scope_tracks_published_output_and_draft() {
        let mut data = json!({"virtual_outputs":{"monitor":"mix","send":"mix"},"has_draft":true,
         "graph":{"devices":[{"name":"monitor","device":"system:output","limiter":true}]},
         "virtual_devices":[{"id":"mix","uid":"published","name":"Renamed","limiter":false}]});
        let limit = OutputLimit::new(&data, "monitor");
        assert!(!limit.active && limit.enabled && limit.label.contains("Renamed"));
        let ActionSpec::Call(op, args) = limit.action(true).unwrap() else {
            panic!()
        };
        assert_eq!(op, "virtual.update");
        assert_eq!(args, json!({"id":"mix","uid":"published","limiter":true}));
        assert_eq!(limit.identity, OutputLimit::new(&data, "send").identity);
        let old = limit.identity;
        data["virtual_devices"][0]["uid"] = json!("recreated");
        assert_ne!(old, OutputLimit::new(&data, "monitor").identity);
        data["virtual_devices"] = json!([]);
        assert!(OutputLimit::new(&data, "monitor").action(true).is_none());
        data["virtual_outputs"] = json!({});
        let physical = OutputLimit::new(&data, "monitor");
        assert!(physical.active && !physical.enabled);
        assert_ne!(physical.identity, old);
        data["has_draft"] = json!(false);
        let ActionSpec::Call(op, _) = OutputLimit::new(&data, "monitor").action(false).unwrap()
        else {
            panic!()
        };
        assert_eq!(op, "graph.apply");
        data["snapshot"] = json!({"virtual_refs":[{"id":"send","missing":true}]});
        assert!(!OutputLimit::new(&data, "send").enabled);
    }
    #[::core::prelude::v1::test]
    fn virtual_creation_id_and_latency_are_explicit_or_defaulted() {
        let existing = json!([{"id":"taken","name":"Other"}]);
        let mut request =
            json!({"id":"new","channels":1,"name":"taken","low_latency":false,"limiter":true});
        assert_eq!(create_args(&request, &existing).unwrap(), request);
        for id in [
            "taken",
            "system:input",
            "system:output",
            "id:foo",
            &"あ".repeat(43),
        ] {
            request["id"] = json!(id);
            assert!(create_args(&request, &existing).is_err());
        }
        let auto = create_args(&json!({"channels":2,"name":"taken"}), &existing).unwrap();
        assert_eq!(
            auto,
            json!({"id":"taken-2","name":"taken","channels":2,"low_latency":true,"limiter":false})
        );
    }
}
