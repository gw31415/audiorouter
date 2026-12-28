//! AppKit utilities consume the dashboard's existing inventory and event stream.
//! Cache on the UI thread, independent of the meter and cable animation cadence.
use super::*;
#[path = "native_devices.rs"]
mod devices;
use std::{cell::RefCell, collections::BTreeMap};
#[derive(Default)]
struct Windows {
    sequence: u64,
    manager_front: u64,
    manager_updates: [BTreeMap<usize, (String, Value)>; 2],
    settings_front: u64,
    replies: BTreeMap<u64, Value>,
    target: String,
    review: Value,
    open: BTreeMap<&'static str, (u64, &'static str)>,
    stamp: Option<(u64, u64, u32, bool, u64, bool)>,
}
thread_local! {static WINDOWS:RefCell<Windows>=RefCell::new(Windows::default());}
impl Windows {
    fn present(&mut self, window: &'static str, page: &'static str) {
        self.sequence = self.sequence.wrapping_add(1);
        if window == "devices" {
            self.manager_front = self.sequence;
            if self.open.contains_key(window) {
                return;
            }
        }
        if let Some((old, _)) = self.open.insert(window, (self.sequence, page)) {
            self.replies.remove(&old);
        }
    }
}

pub(crate) fn track_manager_update(slot: usize, token: usize, uid: String, provider: &Value) {
    WINDOWS.with_borrow_mut(|forms| {
        if forms
            .open
            .contains_key(["devices", "device_settings"][slot])
        {
            forms.manager_updates[slot].insert(token, (uid, view::group::owner_key(provider)));
        }
    });
}

pub(crate) fn finish_manager_update(token: usize, devices: &Value) -> bool {
    WINDOWS.with_borrow_mut(|forms| {
        forms
            .manager_updates
            .iter_mut()
            .find_map(|updates| updates.remove(&token))
            .is_some_and(|(uid, owner)| {
                view::group::bound_provider(devices, &uid, &owner).is_some()
            })
    })
}

fn home(page: &str) -> Option<&'static str> {
    match page {
        "settings" | "sample_rate" | "buffer_size" => Some("settings"),
        "virtuals" => Some("virtuals"),
        "devices" => Some("devices"),
        "device_settings" | "card_settings" => Some("device_settings"),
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
fn virtual_review(data: &Value, plan: &Value, rev: &Value) -> Value {
    let old = list(&data["virtual_devices"]);
    let next = list(&plan["virtual_devices"]);
    let mut lines = Vec::new();
    if data["virtual_sample_rate"] != plan["sample_rate"] {
        lines.push(format!(
            "全機器のレート　{} → {} Hz",
            data["virtual_sample_rate"], plan["sample_rate"]
        ));
    }
    let detail = |d: &Value| {
        format!(
            "{}{}　{} ch　低遅延 {}　LIM {}",
            strval(&d["name"]),
            if d["input_only"] == true {
                "（入力専用）"
            } else {
                ""
            },
            d["channels"],
            if d["low_latency"] != false {
                "オン"
            } else {
                "オフ"
            },
            if d["limiter"] == true {
                "オン"
            } else {
                "オフ"
            }
        )
    };
    for d in old {
        let id = strval(&d["id"]);
        if let Some(n) = next.iter().find(|v| v["id"] == id) {
            if detail(d) != detail(n) {
                lines.push(format!("変更　{id}\n　{}\n→ {}", detail(d), detail(n)));
            }
        } else {
            lines.push(format!("削除　{id}\n　{}", detail(d)));
        }
    }
    for d in next
        .iter()
        .filter(|n| !old.iter().any(|v| v["id"] == n["id"]))
    {
        lines.push(format!("追加　{}\n　{}", strval(&d["id"]), detail(d)));
    }
    let can_apply = !lines.is_empty()
        && plan["changed"] == true
        && plan["blocked_reason"].is_null()
        && plan["hash"].as_str().is_some_and(|s| !s.is_empty())
        && data["has_draft"] != true;
    if lines.is_empty() {
        lines.push("適用できる機器設定の変更はありません。".into());
    }
    if let Some(reason) = plan["blocked_reason"].as_str() {
        lines.insert(0, reason.into());
    }
    if data["has_draft"] == true {
        lines.insert(0, "先に配線の下書きを適用または破棄してください。".into());
    }
    json!({"text":lines.join("\n\n"),"rev":rev,"hash":plan["hash"],"enabled":can_apply})
}
impl Dashboard {
    pub(super) fn receive_virtual_plan(&mut self, serial: Value, rev: Value, plan: Value) {
        WINDOWS.with_borrow_mut(|forms| {
            if rev == self.state.status["revision"]
                && forms
                    .open
                    .get("settings")
                    .is_some_and(|(id, _)| serial == *id)
            {
                forms.review = virtual_review(self.data(), &plan, &rev);
            }
        });
    }

    pub(crate) fn open_device_settings(
        &mut self,
        key: String,
        uid: String,
        cx: &mut Context<Self>,
    ) {
        self.layout.edit_card(key);
        self.options_uid = uid;
        self.matrix = None;
        self.panel = "";
        self.forms_tool("device_settings", cx);
    }
    pub(crate) fn forms_tool(&mut self, page: &'static str, cx: &mut Context<Self>) -> bool {
        let Some(window) = home(page) else {
            return false;
        };
        // A custom log component must stay in its supplied view.
        if self.snapshot()["view"]["options"]["compact"] != true && page == "bottom" {
            return false;
        }
        self.popup = "";
        if window == "device_settings" {
            self.clear_nodes();
            if let Some(s) = self.internal.as_mut().filter(|s| !s.inline()) {
                s.layout.draft_selection.clear();
                s.layout.clear_card();
            }
        }
        WINDOWS.with_borrow_mut(|forms| {
            if window == "device_settings" {
                let target = if page == "card_settings" {
                    &self.item
                } else {
                    &self.options_uid
                };
                forms.settings_front = forms.settings_front.wrapping_add(1);
                if forms.target == *target
                    && forms.open.get(window).is_some_and(|(_, old)| *old == page)
                {
                    forms.stamp = None;
                    return;
                }
                forms.target = target.clone();
            } else if window == "settings" {
                forms.review = Value::Null;
            }
            forms.present(window, page);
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
        let mut detail = String::new();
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
            let stamp=(forms.sequence,self.tool_epoch,self.zoom.to_bits(),self.layout.locked,self.layout.layout_epoch,self.edit.is_some());
            if forms.open.is_empty()||forms.stamp==Some(stamp){return Value::Null;}
            forms.stamp=Some(stamp);
            let mut values=json!({});
            let mut catalog=None;
            for (&key,&(serial,page)) in &forms.open {
                let mut v=match key{
                    "settings"=>json!({"rate":self.data()["virtual_sample_rate"],"draft":self.data()["has_draft"]==true,"review":forms.review,"virtualError":strval(&self.state.devices["virtual_error"]),"engine":self.data()["graph"]["engine"],"zoom":(self.zoom*100.).round() as i32,"locked":self.layout.locked,"layout":self.layout.layout_epoch,"align":self.layout.can_align(),"center":self.layout.can_center()}),
                    "virtuals"|"devices"|"device_settings"=>{
                        let mut data=catalog.get_or_insert_with(||self.device_inventory()).clone();
                        data["reply"]=forms.replies.remove(&serial).unwrap_or_default();
                        data["target"]=json!(forms.target);
                        if page=="card_settings" {
                            data["rows"]=json!(self.card_settings_rows(&forms.target));
                        }
                        data
                    },
                    _=>self.diagnostics_state(),
                };
                v["page"]=json!(if key=="diagnostics"{self.tabs.get("bottom").map(String::as_str).unwrap_or("diagnostics")}else{page});
                if key=="devices" {v["front"]=json!(forms.manager_front);}
                if key=="device_settings" {v["front"]=json!(forms.settings_front);}
                v["serial"]=json!(serial);
                v["rev"]=self.state.status["revision"].clone();
                v["inventory"]=self.state.status["inventory_generation"].clone();
                v["blocked"]=json!(self.edit.is_some());
                v["connected"]=json!(self.state.status["ok"]==true);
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
            if key == "device_settings" && op == "blur" {
                self.layout.close_card();
                cx.notify();
                return false;
            }
            if op == "close" {
                if key == "devices" {
                    forms.manager_updates[0].clear();
                } else if key == "device_settings" {
                    self.layout.close_card();
                    forms.manager_updates[1].clear();
                }
                if let Some((seq, _)) = forms.open.remove(key) {
                    forms.replies.remove(&seq);
                }
                return false;
            }
            true
        }) {
            return;
        }
        if matches!(key, "virtuals" | "devices" | "device_settings") {
            self.device_form_event(e, w, cx);
            return;
        }
        if self.edit.is_some() || self.state.status["ok"] != true {
            return;
        }
        if e["rev"] != self.state.status["revision"]
            || (matches!(op, "rate" | "review" | "publish")
                && e["inventory"] != self.state.status["inventory_generation"])
        {
            crate::failure::report(None, "設定が変更されました。現在の値を確認してください。");
            self.tool_epoch = self.tool_epoch.wrapping_add(1);
            return;
        }
        if matches!(op, "align" | "center") && e["layout"] != self.layout.layout_epoch {
            return;
        }
        let value = &e["value"];
        let action = match op {
            "folder" if key == "settings" => call("config.openFolder", json!({})),
            "roles" if key == "settings" => ActionSpec::Panel("roles"),
            "sample_rate" | "buffer_size" => {
                let options: &[u64] = if op == "sample_rate" {
                    &[44100, 48000, 88200, 96000, 176400, 192000]
                } else {
                    &[15, 32, 64, 128, 256, 512, 1024, 2048]
                };
                if op == "sample_rate" && value == "custom" {
                    let old = self.data()["graph"]["engine"]["sample_rate"]
                        .as_u64()
                        .unwrap_or(48000);
                    ask(
                        "engine.set",
                        view::manage::rate_input(),
                        "set.sample_rate",
                        &old.to_string(),
                    )
                } else if op == "buffer_size" && value == "custom" {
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
            "center" => ActionSpec::Center,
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
            "rate"
                if key == "settings"
                    && matches!(value.as_u64(), Some(44100 | 48000))
                    && value != &self.data()["virtual_sample_rate"]
                    && self.data()["has_draft"] != true =>
            {
                ask("virtual.rate", json!({"sample_rate":value}), "", "")
            }
            "review" if key == "settings" => {
                WINDOWS.with_borrow_mut(|forms| forms.review = Value::Null);
                call("virtual.plan", json!({"serial":e["serial"]}))
            }
            "publish" if key == "settings" && self.data()["has_draft"] != true => {
                let review = WINDOWS.with_borrow(|forms| forms.review.clone());
                if review["enabled"] != true
                    || review["rev"] != e["rev"]
                    || review["hash"] != *value
                {
                    return;
                }
                ask("virtual.publish", json!({"hash":value}), "", "")
            }
            _ => return,
        };
        self.act(action, w, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn presenting_manager_keeps_session_and_pending_replies() {
        let mut forms = Windows::default();
        forms.present("devices", "devices");
        let serial = forms.open["devices"].0;
        forms.replies.insert(serial, json!({"done":true}));
        forms.present("devices", "devices");
        assert_ne!(forms.manager_front, serial);
        assert_eq!(forms.open["devices"].0, serial);
        assert!(forms.replies.contains_key(&serial));
    }
    #[::core::prelude::v1::test]
    fn old_manager_update_only_matches_existing_device_once() {
        let p = json!({"id":"p","declarationHash":"h","devices":[{"uid":"A"}]});
        let devices = json!({"providers":[p]});
        WINDOWS.with_borrow_mut(|f| f.present("devices", "devices"));
        track_manager_update(0, 1, "A".into(), &p);
        assert!(finish_manager_update(1, &devices));
        assert!(!finish_manager_update(1, &devices));
        track_manager_update(0, 2, "A".into(), &p);
        assert!(!finish_manager_update(2, &Value::Null));
        WINDOWS.with_borrow_mut(|f| *f = Windows::default());
    }
    #[::core::prelude::v1::test]
    fn diagnostic_summary_keeps_distinct_channel_numbers() {
        let route = json!({"from":"Koe","to":"USB","from_channels":[1,1],"to_channels":[1,2]});
        assert_eq!(
            view::route_description(&Value::Null, &route, &Value::Null, true),
            "Koe ch1 → USB ch1・2"
        );
    }

    #[::core::prelude::v1::test]
    fn virtual_file_preview_requires_hash_and_clear_draft() {
        let mut data = json!({"virtual_sample_rate":48000,"virtual_devices":[{"id":"a","name":"A","channels":2},{"id":"old","name":"Old","channels":2}]});
        let mut plan = json!({"sample_rate":44100,"hash":"file","changed":true,"virtual_devices":[{"id":"a","name":"A","channels":2,"limiter":true},{"id":"new","name":"B","channels":1,"low_latency":false}]});
        let review = virtual_review(&data, &plan, &json!(7));
        for label in [
            "48000 → 44100",
            "変更　a",
            "削除　old",
            "追加　new",
            "低遅延 オフ",
            "LIM オン",
        ] {
            assert!(strval(&review["text"]).contains(label));
        }
        assert_eq!(review["enabled"], true);
        data["has_draft"] = json!(true);
        assert_eq!(virtual_review(&data, &plan, &json!(7))["enabled"], false);
        data["has_draft"] = json!(false);
        plan["blocked_reason"] = json!("in use");
        assert_eq!(virtual_review(&data, &plan, &json!(7))["enabled"], false);
        plan["blocked_reason"] = Value::Null;
        plan["hash"] = Value::Null;
        assert_eq!(virtual_review(&data, &plan, &json!(7))["enabled"], false);
    }
}
