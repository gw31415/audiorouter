//! Role overrides store exact inventory IDs. Never look up a device by label.
use super::*;

fn describe(devices: &Value, id: &Value) -> String {
    let Some(key) = id.as_str() else {
        return "未指定".into();
    };
    let d = list(&devices["all"])
        .iter()
        .find(|d| d["id"] == key && d["unavailable"] != true);
    d.map(|d| format!("{} · {}", inventory_title(devices, d), key))
        .unwrap_or_else(|| format!("未接続 · {key}"))
}

fn candidates(devices: &Value) -> impl Iterator<Item = &Value> {
    list(&devices["all"]).iter().filter(|d| {
        d["id"].as_str().is_some_and(|id| !id.is_empty())
            && d["unavailable"] != true
            && ["maxInputChannels", "maxOutputChannels"]
                .iter()
                .any(|k| d[k].as_u64().unwrap_or(0) > 0)
    })
}

fn change(
    s: &Value,
    inventory: &Value,
    role: &str,
    device: Option<&str>,
    display: String,
) -> ActionSpec {
    let mut args = json!({"id":role,"display":display,"selection_generation":s["selection_generation"],"inventory_generation":inventory});
    if let Some(id) = device {
        args["value"] = json!(id);
        ask("role.bind", args, "", "")
    } else {
        ask("role.unbind", args, "", "")
    }
}
impl Dashboard {
    pub(super) fn role_settings(&mut self, cx: &Context<Self>) -> Div {
        let s = self.snapshot().clone();
        let devices = self.state.devices.clone();
        let inventory = self.state.status["inventory_generation"].clone();
        let role = self.tabs.get("role.key").cloned().unwrap_or_default();
        let mut body=col().gap_3().child(label("割り当てはこのMacに保存され、devices.toml より優先されます。上書きを解除するとファイルの指定に戻ります。"))
            .child(label("役割を初期値として使う項目では、保存済みの値や一時変更が優先されます。"));
        if role.is_empty() {
            body = body.child(self.btn(
                "役割を追加…",
                ACTIVE,
                ask("local.role", json!({}), "role.key", ""),
                cx,
            ));
            for (key, id) in s["roles"].as_object().into_iter().flatten() {
                let source = if s["role_overrides"].get(key).is_some() {
                    "ローカル上書き"
                } else {
                    "ファイル"
                };
                body = body.child(
                    col()
                        .gap_1()
                        .child(self.entry(
                            key.clone(),
                            source,
                            ActionSpec::Tab("role.key".into(), key.clone()),
                            cx,
                        ))
                        .child(label(describe(&devices, id))),
                );
            }
            if s["roles"] == json!({}) {
                body = body.child(label(
                    "役割はまだありません。プリセットで参照する名前を追加してください。",
                ));
            }
            return body;
        }
        let file = &s["configured_roles"][&role];
        let local = &s["role_overrides"][&role];
        let effective = &s["roles"][&role];
        body = body
            .child(self.btn(
                "‹ 役割一覧",
                LINE,
                ActionSpec::Tab("role.key".into(), String::new()),
                cx,
            ))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(role.clone()));
        for (title, value) in [
            ("現在の割り当て", effective),
            ("ファイル", file),
            ("ローカル上書き", local),
        ] {
            body = body.child(
                col()
                    .gap_1()
                    .child(title)
                    .child(label(describe(&devices, value))),
            );
        }
        if local.is_string() {
            body = body.child(self.btn(
                "上書きを解除…",
                LINE,
                change(&s, &inventory, &role, None, describe(&devices, file)),
                cx,
            ));
        }
        if !audiorouter::policy::valid_role(&role) {
            return body.child(label("この役割名はファイルで変更してください。"));
        }
        body = body.child(label("割り当て先を選択"));
        for d in candidates(&devices) {
            let id = strval(&d["id"]);
            let title = inventory_title(&devices, d);
            let counts = format!(
                "入力 {} · 出力 {}",
                d["maxInputChannels"].as_u64().unwrap_or(0),
                d["maxOutputChannels"].as_u64().unwrap_or(0)
            );
            let id_label = label(id.to_owned());
            let item = if local == id {
                col().child(format!("✓ {title}")).child(label(counts))
            } else {
                col().child(self.entry(
                    title,
                    counts,
                    change(
                        &s,
                        &inventory,
                        &role,
                        Some(id),
                        describe(&devices, &d["id"]),
                    ),
                    cx,
                ))
            };
            body = body.child(item.gap_1().child(id_label));
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn role_pickers_use_exact_ids_and_preserve_disconnected_values() {
        let inv = json!({"all":[{"name":"USB","id":"a","maxInputChannels":1},{"name":"USB","id":"b","maxOutputChannels":1},{"name":"USB","id":"c","unavailable":true,"maxInputChannels":1}]});
        assert!(describe(&inv, &json!("USB")).starts_with("未接続"));
        assert_eq!(candidates(&inv).count(), 2);
        let s = json!({"selection_generation":7});
        let ActionSpec::Edit(op, args, _, _) =
            change(&s, &json!(8), "role", Some("b"), "USB".into())
        else {
            panic!()
        };
        assert_eq!(op, "role.bind");
        assert_eq!(args["value"], "b");
        assert_eq!(args["inventory_generation"], 8);
        assert_eq!(args["selection_generation"], 7);
    }
}
