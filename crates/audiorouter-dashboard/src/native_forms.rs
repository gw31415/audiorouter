//! AppKit utilities consume the dashboard's existing inventory and event stream.
//! Cache on the UI thread, independent of the meter and cable animation cadence.
use super::*;
use std::{cell::RefCell, collections::BTreeMap};
#[derive(Default)]
struct Windows {
    sequence: u64,
    created: Option<String>,
    open: BTreeMap<&'static str, (u64, &'static str)>,
    stamp: Option<(u64, u64, u32, bool, bool, bool)>,
}
thread_local! {static WINDOWS:RefCell<Windows>=RefCell::new(Windows::default());}
pub(super) fn created(name: &str) {
    WINDOWS.with_borrow_mut(|forms| forms.created = Some(name.to_owned()));
}
fn home(page: &str) -> Option<&'static str> {
    match page {
        "settings" | "sample_rate" | "buffer_size" => Some("settings"),
        "virtuals" => Some("virtuals"),
        "bottom" => Some("diagnostics"),
        _ => None,
    }
}
fn draft_summary(graph: &Value, draft: &Value, inventory: &Value) -> String {
    if draft.is_null() || graph == draft {
        return "未適用の配線はありません。".into();
    }
    let mut lines = vec!["未適用の下書きと現在の配線の差分".to_owned()];
    for (label, from, other) in [("追加", draft, graph), ("削除", graph, draft)] {
        let mut remaining = list(&other["routes"]).iter().collect::<Vec<_>>();
        for r in list(&from["routes"]) {
            if let Some(j) = remaining.iter().position(|item| *item == r) {
                remaining.swap_remove(j);
                continue;
            }
            lines.push(format!(
                "{label}　{}　{:+} dB{}",
                view::describe_route(from, r, inventory),
                r["gain_db"].as_f64().unwrap_or_default(),
                if r["mute"] == true {
                    " · ミュート"
                } else {
                    ""
                }
            ));
        }
    }
    if graph["engine"] != draft["engine"] {
        lines.push("オーディオ設定を変更".into());
    }
    if graph["devices"] != draft["devices"] {
        lines.push("機器設定を変更".into());
    }
    lines.join("\n\n")
}
impl Dashboard {
    pub(crate) fn forms_tool(&mut self, page: &'static str, cx: &mut Context<Self>) -> bool {
        let Some(window) = home(page) else {
            return false;
        };
        // A custom log component must stay in its supplied view.
        if self.snapshot()["view"]["options"]["compact"] != true && page == "bottom" {
            return false;
        }
        self.popup = "";
        WINDOWS.with_borrow_mut(|forms| {
            if window == "virtuals" {
                forms.created = None;
            }
            forms.sequence = forms.sequence.wrapping_add(1);
            forms.open.insert(window, (forms.sequence, page));
        });
        cx.notify();
        true
    }
    fn diagnostics_state(&self) -> Value {
        let graph = &self.data()["graph"];
        let routes=list(&graph["routes"]).iter().enumerate().map(|(i,r)|json!({"label":view::route_description(graph,r,&self.state.devices,true),"detail":self.route_label(i)})).collect::<Vec<_>>();
        let logs = list(&self.state.logs["events"])
            .iter()
            .rev()
            .filter_map(|log| log["message"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let s = self.snapshot();
        let mut detail = self.data()["error"].as_str().unwrap_or("").to_owned();
        for item in list(&s["inactive"]) {
            if !detail.is_empty() {
                detail.push('\n');
            }
            detail.push_str(item["message"].as_str().unwrap_or(strval(&item["reason"])));
        }
        json!({"routes":routes,"status":detail,"logs":logs,"draft":draft_summary(graph,&self.state.draft,&self.state.devices)})
    }
    pub(super) fn forms_state(&self) -> Value {
        WINDOWS.with_borrow_mut(|forms|{
            let stamp=(forms.sequence,self.tool_epoch,self.zoom.to_bits(),self.layout.locked,self.layout.is_aligned(),self.edit.is_some());
            if forms.open.is_empty()||forms.stamp==Some(stamp){return Value::Null;}
            forms.stamp=Some(stamp);
            let mut values=json!({});
            for (&key,&(serial,page)) in &forms.open {
                let mut v=match key{
                    "settings"=>json!({"engine":self.data()["graph"]["engine"],"zoom":(self.zoom*100.).round() as i32,"locked":self.layout.locked,"aligned":self.layout.is_aligned()}),
                    "virtuals"=>json!({"created":forms.created,"choices":view::group::picker(&self.state.devices),"virtual":list(&self.state.devices["virtual"]),"virtualError":strval(&self.state.devices["virtual_error"])}),
                    _=>self.diagnostics_state(),
                };
                v["page"]=json!(if key=="diagnostics"{self.tabs.get("bottom").map(String::as_str).unwrap_or("diagnostics")}else{page});
                v["serial"]=json!(serial);
                v["rev"]=self.state.status["revision"].clone();
                v["inventory"]=self.state.status["inventory_generation"].clone();
                v["blocked"]=json!(self.edit.is_some());
                v["connected"]=json!(self.state.status["ok"]==true);
                v["message"]=json!(if self.state.status["ok"]!=true {"常駐サービスに接続していません。"} else if self.message.starts_with("完了") || self.edit.is_some(){""} else {self.message.as_str()});
                values[key]=v;
            }
            values
        })
    }
    pub(super) fn forms_event(&mut self, e: &Value, w: &mut Window, cx: &mut Context<Self>) {
        let key = strval(&e["window"]);
        let op = strval(&e["op"]);
        if !WINDOWS.with_borrow_mut(|forms| {
            if forms
                .open
                .get(key)
                .is_none_or(|(seq, _)| e["serial"] != *seq)
            {
                return false;
            }
            if op == "close" {
                forms.open.remove(key);
                return false;
            }
            true
        }) || self.edit.is_some()
            || self.state.status["ok"] != true
        {
            return;
        }
        if e["rev"] != self.state.status["revision"]
            || (key == "virtuals" && e["inventory"] != self.state.status["inventory_generation"])
        {
            self.message = "設定が変更されました。現在の値を確認してください。".into();
            self.tool_epoch = self.tool_epoch.wrapping_add(1);
            return;
        }
        let value = &e["value"];
        let action = match op {
            "sample_rate" | "buffer_size" => {
                let options: &[u64] = if op == "sample_rate" {
                    &[44100, 48000, 88200, 96000, 176400, 192000]
                } else {
                    &[15, 32, 64, 128, 256, 512, 1024, 2048]
                };
                if op == "buffer_size" && value == "custom" {
                    let old = self.data()["graph"]["engine"]["buffer_size"]
                        .as_u64()
                        .unwrap_or(15);
                    ask(
                        "engine.set",
                        view::manage::buffer_input(),
                        "set.buffer_size",
                        &old.to_string(),
                    )
                } else if value.as_u64().is_some_and(|n| options.contains(&n)) {
                    ask("engine.set", json!({"set":{(op):value}}), "", "")
                } else {
                    return;
                }
            }
            "zoom" => {
                let Some(n) = value.as_u64().filter(|n| (70..=160).contains(n)) else {
                    return;
                };
                self.zoom = n as f32 / 100.;
                if e["done"] == true {
                    self.save_layout();
                }
                return;
            }
            "align" => ActionSpec::Align,
            "lock"
                if value
                    .as_bool()
                    .is_some_and(|locked| locked != self.layout.locked) =>
            {
                ActionSpec::Lock
            }
            "route" => {
                let Some(i) = value
                    .as_u64()
                    .map(|n| n as usize)
                    .filter(|i| *i < list(&self.data()["graph"]["routes"]).len())
                else {
                    return;
                };
                ActionSpec::Focus(i)
            }
            "pin" => {
                let name = strval(&value["name"]).trim();
                let choices = view::group::picker(&self.state.devices);
                let (id, title) = if let Some(id) = value["id"].as_str() {
                    let Some(d) = choices.iter().find(|d| d["id"] == id) else {
                        return;
                    };
                    (id.to_owned(), strval(&d["name"]).to_owned())
                } else if !name.is_empty()
                    && name.len() <= 512
                    && !name.chars().any(char::is_control)
                {
                    (format!("missing:{name}"), name.to_owned())
                } else {
                    return;
                };
                self.pin_device(id, title);
                cx.notify();
                return;
            }
            "create" => {
                let mut args = json!({"channels":value["channels"],"low_latency":true});
                if let Err(message) = view::virtuals::prepare(
                    &mut args,
                    strval(&value["name"]),
                    &self.state.devices["virtual"],
                ) {
                    self.message = message.into();
                    self.tool_epoch = self.tool_epoch.wrapping_add(1);
                    cx.notify();
                    return;
                }
                call("virtual.create", args)
            }
            "edit" => {
                let Some(d) = list(&self.state.devices["virtual"])
                    .iter()
                    .find(|d| d["id"] == *value)
                else {
                    return;
                };
                ask(
                    "virtual.update",
                    json!({"id":d["id"],"name":d["name"],"channels":d["channels"],"low_latency":d["low_latency"]!=false}),
                    "virtual.name",
                    strval(&d["name"]),
                )
            }
            _ => return,
        };
        self.message.clear();
        self.act(action, w, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn diagnostic_summary_keeps_distinct_channel_numbers() {
        let route = json!({"from":"Koe","to":"USB","from_channels":[1,1],"to_channels":[1,2]});
        assert_eq!(
            view::route_description(&Value::Null, &route, &Value::Null, true),
            "Koe ch1 → USB ch1・2"
        );
    }
}
