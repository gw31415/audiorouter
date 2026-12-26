//! The public device name is editable. Its registry ID stays fixed on rename.
use super::*;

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
            let mut end = name.len().min(128 - suffix.len());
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
pub(crate) fn summary(e: &Edit) -> String {
    format!(
        "仮想デバイス「{}」を削除しますか？",
        strval(&e.args["name"])
    )
}
impl Dashboard {
    pub(super) fn virtual_list(&mut self, cx: &Context<Self>) -> Div {
        let mut root = col().gap_1().child(label("既存のデバイス"));
        for choice in group::picker(&self.state.devices) {
            root = root.child(self.entry(
                strval(&choice["label"]).to_owned(),
                "配線図に表示",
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
            let args = json!({"id":d["id"],"name":d["name"],"channels":d["channels"],"low_latency":d["low_latency"]!=false});
            let detail = format!("{} ch", d["channels"]);
            root = root.child(self.entry(
                strval(&d["name"]).to_owned(),
                detail,
                ask("virtual.update", args, "virtual.name", strval(&d["name"])),
                cx,
            ));
        }
        root.child(
            self.entry(
                "＋ 仮想デバイスを作成…",
                "",
                ask(
                    "virtual.create",
                    json!({"channels":2,"low_latency":true}),
                    "virtual.name",
                    "",
                ),
                cx,
            )
            .text_color(rgb(ACCENT)),
        )
    }
    pub(crate) fn virtual_options(&mut self, args: &Value, cx: &Context<Self>) -> Div {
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
        if args["id"].is_string() {
            body = body.child(
                div().border_t_1().border_color(rgb(LINE)).py_1().child(
                    self.btn(
                        "このデバイスを削除…",
                        PANEL,
                        ask("virtual.remove", args.clone(), "", ""),
                        cx,
                    )
                    .text_color(rgb(0xff98a4)),
                ),
            );
        }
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
}
