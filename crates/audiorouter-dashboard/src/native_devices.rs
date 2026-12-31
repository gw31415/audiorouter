//! The same UID-indexed inventory feeds the picker, manager and settings.
//! Labels are for presentation only. In particular, do not merge by name.
use super::*;

fn inventory(devices: &Value, visible: impl Fn(&str) -> bool) -> Value {
    let mut rows = BTreeMap::new();
    let mut kinds =
        vec![json!({"key":["","connected"],"title":"接続済みのデバイス","source":"システム"})];
    for d in list(&devices["all"]) {
        let key = view::group::key(d);
        let uid = strval(&d["uid"]);
        if key.is_empty() || uid.is_empty() || matches!(key, "system:input" | "system:output") {
            continue;
        }
        let id = format!("device:{key}");
        let row=rows.entry(uid).or_insert_with(||json!({"uid":uid,"pin":id,"name":d["name"],"key":["","connected"],"title":if d["physical"]==true{"物理デバイス"}else{"接続済みのデバイス"},"source":"システム","status":"接続済み","shown":visible(&id),"inputs":0,"outputs":0}));
        for (field, prop) in [
            ("inputs", "maxInputChannels"),
            ("outputs", "maxOutputChannels"),
        ] {
            row[field] = json!(
                row[field]
                    .as_u64()
                    .max(d[prop].as_u64())
                    .unwrap_or_default()
            );
        }
    }
    let mut notices = Vec::new();
    let mut failures = Vec::new();
    let mut failure_keys = Vec::<Value>::new();
    if !devices["providers"].is_array() {
        failures.push("提供元の情報を取得できません。".into());
        failure_keys.push(json!(["", "inventory"]));
    } else if devices["discovering"] == true {
        notices.push("提供元を確認中…".into())
    }
    for p in list(&devices["providers"]) {
        let error = strval(&p["error"]);
        let unknown = p["queried"] == false
            || !error.is_empty()
            || p["pending"] == true
            || !p["devices"].is_array();
        let inspect = p["inspect"] == "inventory";
        let notice = if !error.is_empty() {
            if error.contains("restart AudioRouter")
                || error.starts_with("unverified")
                || !error.is_ascii()
            {
                view::group::provider_error(error)
            } else if p["queried"] == true {
                "更新に失敗しました。前回の一覧を表示しています。".to_owned()
            } else {
                "一覧の取得に失敗しました。".to_owned()
            }
        } else if p["pending"] == true {
            "一覧を更新中…".to_owned()
        } else if unknown {
            "登録状況は未確認です。".to_owned()
        } else {
            String::new()
        };
        if !error.is_empty() {
            failures.push(format!("{}　{notice}", strval(&p["name"])));
            failure_keys.push(json!([p["id"], error]));
        } else if !notice.is_empty() {
            notices.push(format!("{}　{notice}", strval(&p["name"])))
        }
        for k in list(&p["kinds"]) {
            let key = json!([p["id"], k["id"]]);
            let mut kind = k.clone();
            kind["source"] = p["name"].clone();
            kind["key"] = key.clone();
            kind["inspect"] = json!(inspect);
            kind["notice"] = json!(if !error.is_empty() {
                if p["queried"] == true {
                    "前回の一覧"
                } else {
                    "一覧は未取得"
                }
            } else if !notice.is_empty() {
                notice.as_str()
            } else if !list(&p["devices"]).iter().any(|d| d["kind"] == k["id"]) {
                "登録済みのデバイスはありません。"
            } else {
                ""
            });
            kinds.push(kind);
            for d in list(&p["devices"]).iter().filter(|d| d["kind"] == k["id"]) {
                let uid = strval(&d["uid"]);
                if uid.is_empty() || view::group::provider(devices, uid).is_none() {
                    continue;
                }
                let live = rows.get(uid);
                let pin = live
                    .and_then(|r| r["pin"].as_str())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("device:coreaudio:{uid}"));
                let busy = ["active", "pending", "running", "busy"]
                    .iter()
                    .any(|s| d[*s] == true)
                    || matches!(
                        strval(&d["code"]),
                        "active" | "waiting" | "pending" | "starting"
                    );
                let status = if d["halOnly"] == true {
                    "公開中・設定未確認"
                } else if p["pending"] == true {
                    "更新中"
                } else if !error.is_empty() && p["queried"] == true {
                    "前回の情報"
                } else if unknown {
                    "状態不明"
                } else if let Some(summary) =
                    d["display"]["summary"].as_str().filter(|s| !s.is_empty())
                {
                    summary
                } else if let Some(s) = d["state_label"].as_str().filter(|s| !s.is_empty()) {
                    s
                } else if busy {
                    "使用中"
                } else if live.is_some() {
                    "接続済み"
                } else {
                    "未接続"
                };
                let mut row = json!({"uid":uid,"name":d["name"],"pin":pin,"shown":visible(&pin),"title":k["title"],"source":p["name"],"key":key,"revision":d["revision"],"status":status,"busy":busy||unknown||!d["revision"].is_u64(),"remove":k["remove"].is_string(),"values":d["values"],"panel":crate::signed_ui::allowed(p)});

                // Running audio blocks removal but does not lock a declared name.
                let name_field = |fields: &Value| {
                    list(fields)
                        .iter()
                        .find(|f| {
                            f["key"] == "name" && f["type"] == "text" && f["readonly"] != true
                        })
                        .map(|f| f["maxBytes"].as_u64().unwrap_or(127))
                };
                let rename = if k["rename"].is_string() {
                    name_field(&k["createFields"]).map(|n| ("provider.rename", n))
                } else if k["update"].is_string() {
                    name_field(&k["settings"]).map(|n| ("provider.update", n))
                } else {
                    None
                };
                if let Some((op, limit)) = rename
                    && !unknown
                    && d["revision"].is_u64()
                    && d["readonly"] != true
                    && d["halOnly"] != true
                    && d["pending"] != true
                    && d["busy"] != true
                    && (p["transport"] != "service" || p["owner_epoch"].is_string())
                {
                    row["renameOp"] = json!(op);
                    row["nameBytes"] = json!(limit);
                    row["republish"] = json!(p["transport"] == "builtin");
                }
                if p["transport"] == "fixed" && rename.is_none() && d["revision"].is_u64() {
                    row["renameOp"] = json!("node.rename");
                    row["nameBytes"] = json!(127);
                }
                if row["panel"] == true {
                    row["panelSize"] = json!(crate::signed_ui::dimensions(p));
                    row["prepare"] = json!(
                        p["transport"] == "service"
                            && p["selection"].is_object()
                            && p["owner_epoch"].is_null()
                            && p["pending"] != true
                    );
                    if let Some(size) = crate::signed_ui::manager_size(p) {
                        row["managerSize"] = json!(size);
                    }
                }
                row["published"] = d["published"].clone();
                row["declarationHash"] = p["declarationHash"].clone();
                row["removeBlocked"] = d["removeBlocked"].clone();
                if let Some(epoch) = p["owner_epoch"].as_str() {
                    row["owner_epoch"] = json!(epoch);
                }
                for field in ["inputs", "outputs", "rate"] {
                    row[field] = d.get(field).unwrap_or(&k[field]).clone();
                }
                rows.insert(uid, row);
            }
        }
    }
    kinds.push(json!({"key":["","offline"],"title":"未接続のデバイス","source":"名前で仮置き","offline":true,"createFields":[{"key":"name","title":"名前","type":"text","required":true,"maxBytes":512}]}));
    let mut counts = BTreeMap::new();
    for row in rows.values() {
        *counts
            .entry(strval(&row["name"]).to_owned())
            .or_insert(0usize) += 1;
    }
    for row in rows.values_mut() {
        row["duplicate"] = json!(counts[strval(&row["name"])] > 1);
    }
    let mut items = rows.into_values().collect::<Vec<_>>();
    items.sort_by(|a, b| strval(&a["name"]).cmp(strval(&b["name"])));
    json!({"kinds":kinds,"rows":items,"notice":notices.join("　"),"failures":failures,"failureKeys":failure_keys})
}

// A registered device can already have a routed card before HAL publishes
// its endpoint. Use the settings identity, never a display name.
fn bind_missing_cards(
    catalog: &mut Value,
    data: &Value,
    devices: &Value,
    cards: &BTreeMap<String, view::group::Card>,
) {
    for (key, card) in cards {
        if !key.starts_with("missing:") {
            continue;
        }
        let uid = match view::group::action_for_card(data, devices, key, card) {
            Some(ActionSpec::DeviceOptions(uid)) => uid,
            Some(ActionSpec::Processor(id)) => {
                let Some(uid) = list(&data["snapshot"]["processors"])
                    .iter()
                    .find(|p| p["id"] == id)
                    .and_then(|p| p["uid"].as_str())
                else {
                    continue;
                };
                uid.to_owned()
            }
            _ => continue,
        };
        if let Some(row) = catalog["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|r| r["uid"] == uid && r["shown"] != true)
        {
            row["shown"] = json!(true);
            row["pin"] = json!(key);
        }
    }
}

impl Dashboard {
    // A routing card can represent a system default or multiple physical
    // endpoints. Keep its identity separate from the provider UID namespace.
    pub(super) fn card_settings_rows(&self, key: &str) -> Vec<Value> {
        let (mut cards, links) = view::group::displayed_cards(self.data(), &self.state.devices);
        view::group::include_pins(&mut cards, &self.state.devices, &self.layout.pins);
        let Some(card) = cards.get(key) else {
            return vec![];
        };
        if !matches!(
            view::group::card_action(self.data(), &self.state.devices, &self.layout.pins, key),
            Some(ActionSpec::Card(_))
        ) {
            return vec![];
        }
        let controls =
            view::device_edit::manager_controls(self.data(), &self.state.devices, key, &links);
        let editable = controls["limiter"]["enabled"] == true;
        let mut row =
            json!({"uid":key,"key":["","connected"],"name":card.title,"hasSettings":editable});
        if editable {
            row["routing"] = controls;
        }
        vec![row]
    }
    pub(crate) fn device_inventory(&self) -> Value {
        let (cards, links) = view::group::displayed_cards(self.data(), &self.state.devices);
        let mut catalog = inventory(&self.state.devices, |id| {
            cards.contains_key(id)
                || self
                    .layout
                    .pins
                    .keys()
                    .any(|k| view::group::pinned_key(&self.state.devices, k) == id)
        });
        bind_missing_cards(&mut catalog, self.data(), &self.state.devices, &cards);
        for row in catalog["rows"].as_array_mut().unwrap() {
            if let Some(name) = self.endpoint_name(strval(&row["uid"])) {
                row["name"] = json!(name);
            }
            if row["republish"] == true && self.data()["has_draft"] == true {
                row["renameOp"] = Value::Null;
            }
            let action = if row["key"][0] == "" {
                ActionSpec::Card(strval(&row["pin"]).into())
            } else {
                ActionSpec::DeviceOptions(strval(&row["uid"]).into())
            };
            row["hasSettings"] = json!(view::group::has_settings(
                self.data(),
                &self.state.devices,
                &links,
                &action
            ));
            if let ActionSpec::Card(key) = action
                && row["hasSettings"] == true
            {
                row["routing"] = view::device_edit::manager_controls(
                    self.data(),
                    &self.state.devices,
                    &key,
                    &links,
                );
            }
        }
        use audiorouter::device::Device;
        for entry in catalog["rows"].as_array_mut().unwrap() {
            let class = Device::provided(
                strval(&entry["key"][0]),
                strval(&entry["uid"]),
                &entry["values"],
            );
            entry["device"] = if let Some(on) = entry["published"].as_bool() {
                class.visibility(on)
            } else {
                class
            }
            .descriptor();
        }
        if let Some(s) = self.internal.as_ref() {
            for class in Device::PROCESSING
                .into_iter()
                .filter_map(Device::processing)
            {
                let mut kind = json!({"key":["local",class.kind],"source":"AudioRouter","title":class.title,"id":class.kind,"node":true,"device":class.descriptor(),"createFields":[],"notice":if class.kind=="nested"{"登録済みの複合デバイスを選びます。"}else{"端子をドラッグして接続できます。"}});
                if class.kind != "mix" {
                    kind["create"] = json!("processing");
                    kind["createFields"] = json!([{"key":"name","type":"text","title":"名前","required":false,"maxBytes":127,"placeholder":"空欄の場合は自動で命名"}]);
                }
                catalog["kinds"].as_array_mut().unwrap().push(kind);
            }
            for n in &s.edit.current().nodes {
                let class = s.node_class(n);
                let uid = format!(
                    "node:{}",
                    s.edit
                        .path()
                        .iter()
                        .map(String::as_str)
                        .chain([n.id.as_str()])
                        .collect::<Vec<_>>()
                        .join("/")
                );
                let name = self.node_title(n);
                let fields = self.node_fields(&n.id);
                let mut values = json!({});
                for f in &fields {
                    values[strval(&f["key"])] = f["value"].clone();
                }
                let publication = s.publication(n);
                let revision = json!([
                    self.node_scope(&n.id),
                    values,
                    name,
                    class.kind,
                    publication
                ])
                .to_string();
                let editor = if class.settings().contains(&"patchbay") {
                    "内部ルーティングを開く"
                } else if class.settings().contains(&"parameters") {
                    "設定を開く…"
                } else {
                    "パッチベイで表示"
                };
                catalog["rows"].as_array_mut().unwrap().push(json!({"uid":uid,"pin":uid,"node":n.id,"name":name,"shown":true,"key":["local",class.kind],"source":"AudioRouter","title":class.title,"hasSettings":true,"status":n.id,"device":class.descriptor(),"editor":editor,"publication":publication,"values":values,"parameters":fields,"revision":revision,"renameOp":"node.rename","nameBytes":127,"busy":false}));
            }
            if s.inline() {
                for (id, members) in self.layout.composites() {
                    let uid = format!("fold:{id}");
                    let scope = self.node_scope(&uid);
                    let name =
                        self.layout.names.get(&scope).cloned().unwrap_or_else(|| {
                            format!("複合デバイス {id}  ·  {} 台", members.len())
                        });
                    let public = self
                        .boundary_publications(*id)
                        .iter()
                        .any(|v| v["publication"]["published"] == true);
                    let class = Device::processing("nested").unwrap().visibility(public);
                    let revision = json!([scope, members, name, public]).to_string();
                    catalog["rows"].as_array_mut().unwrap().push(json!({"uid":uid,"pin":uid,"node":uid,"name":name,"shown":true,"key":["local",class.kind],"source":"AudioRouter","title":class.title,"hasSettings":true,"status":class.title,"device":class.descriptor(),"editor":"内部ルーティングを開く","values":{},"parameters":[],"revision":revision,"renameOp":"node.rename","nameBytes":127,"busy":false}));
                }
            }
        }
        catalog
    }
}

fn reply(serial: u64, error: Option<String>) {
    reply_for(serial, error, "");
}
fn reply_for(serial: u64, error: Option<String>, provider: &str) {
    WINDOWS.with_borrow_mut(|forms| {
        if forms.open.values().any(|(seq, _)| *seq == serial) {
            forms
                .replies
                .insert(serial, json!({"error":error.as_deref().map(crate::failure::summary),"cause":[provider,error],"done":true}));
            forms.stamp = None;
        } else if let Some(msg)=error {
            crate::failure::report(None,&format!("「{provider}」　{}",crate::failure::summary(&msg)));
        }
    });
}

impl Dashboard {
    pub(crate) fn receive_form_reply(
        &mut self,
        serial: u64,
        result: Result<Value, String>,
        op: &str,
        args: &Value,
    ) {
        let result = result.and_then(|d| {
            if op == "provider.create" {
                let uid = d["uid"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or("追加結果を確認できません。一覧を確認してください。")?;
                let name = d["name"]
                    .as_str()
                    .or_else(|| args["values"]["name"].as_str())
                    .unwrap_or(uid);
                self.pin_device(format!("device:coreaudio:{uid}"), name.into());
            } else if op == "provider.remove" {
                let id = format!("device:coreaudio:{}", strval(&args["uid"]));
                self.forget_device(&id);
            }
            Ok(())
        });
        reply_for(serial, result.err(), strval(&args["provider"]));
    }

    pub(super) fn device_form_event(&mut self, e: &Value, w: &mut Window, cx: &mut Context<Self>) {
        let Some(serial) = e["serial"].as_u64() else {
            return;
        };
        if e["op"] == "selection" {
            cx.notify();
            return;
        }
        if self.edit.is_some() || self.state.status["ok"] != true {
            reply(
                serial,
                Some("操作できません。接続と編集中の設定を確認してください。".into()),
            );
            cx.notify();
            return;
        }
        let op = strval(&e["op"]);
        let v = &e["value"];
        if op == "mixRate" {
            if e["window"] != "devices"
                || e["rev"] != self.state.status["revision"]
                || e["inventory"] != self.state.status["inventory_generation"]
                || !has_virtual_mixes(self.data(), &self.state.devices)
                || self.data()["has_draft"] == true
                || self.data()["virtual_restore_error"].is_string()
                || !matches!(
                    self.data()["virtual_sample_rate"].as_u64(),
                    Some(44100 | 48000)
                )
                || !matches!(v.as_u64(), Some(44100 | 48000))
            {
                reply(
                    serial,
                    Some("設定が変更されました。現在の値を確認してください。".into()),
                );
                cx.notify();
            } else if v != &self.data()["virtual_sample_rate"] {
                self.act(ask("virtual.rate", json!({"sample_rate":v}), "", ""), w, cx);
            }
            return;
        }
        let mut catalog = self.device_inventory();
        if e["window"] == "device_settings" {
            let (target, card) = WINDOWS.with_borrow(|forms| {
                (
                    forms.target.clone(),
                    forms
                        .open
                        .get("device_settings")
                        .is_some_and(|(_, page)| *page == "card_settings"),
                )
            });
            if v["uid"] != target {
                reply(serial, Some("デバイスが変更されました。".into()));
                return;
            }
            if card {
                catalog["rows"] = json!(self.card_settings_rows(&target));
            }
        }
        let row = list(&catalog["rows"]).iter().find(|d| d["uid"] == v["uid"]);
        let conflict = || {
            reply(
                serial,
                Some("情報が変更されました。現在の一覧を確認してください。".into()),
            )
        };
        self.tool_epoch = self.tool_epoch.wrapping_add(1);
        cx.notify();
        match op {
            "prepare" => {
                if matches!(e["window"].as_str(), Some("devices" | "device_settings"))
                    && let Some(d) = row
                    && d["key"] == v["key"]
                    && d["declarationHash"] == v["declarationHash"]
                    && let Some(p) = view::group::provider(&self.state.devices, strval(&d["uid"]))
                    && crate::signed_ui::allowed(p)
                    && p["transport"] == "service"
                    && p["selection"].is_object()
                    && p["owner_epoch"].is_null()
                    && p["pending"] != true
                {
                    self.send(
                        "provider.refresh".into(),
                        json!({"provider":p["id"]}),
                        Value::Null,
                    );
                }
                return;
            }
            "add" => {
                self.forms_tool("virtuals", cx);
                return;
            }
            "inspect" => {
                if let Some(id) = v["provider"].as_str() {
                    if !list(&catalog["kinds"])
                        .iter()
                        .any(|k| k["key"][0] == id && k["inspect"] == true)
                    {
                        return conflict();
                    }
                    self.send(
                        "provider.inspect".into(),
                        json!({"provider":id}),
                        Value::Null,
                    );
                } else {
                    return conflict();
                }
                return;
            }
            "routing" => {
                let Some(d) = row else { return conflict() };
                if d["key"][0] != ""
                    || !d["routing"].is_object()
                    || d["routing"] != v["routing"]
                    || e["rev"] != self.state.status["revision"]
                {
                    return conflict();
                }
                match view::device_edit::manager_action(self.data(), &d["routing"]) {
                    Ok(action) => self.act(action, w, cx),
                    Err(error) => reply(serial, Some(error.into())),
                }
                return;
            }
            "node.rename" | "node.update" => {
                let Some(d) = row.filter(|d| {
                    d["revision"] == v["revision"]
                        && (d["node"].is_string() || (op == "node.rename" && d["renameOp"] == op))
                }) else {
                    return conflict();
                };
                let id = strval(&d["node"]);
                if op == "node.rename" {
                    let name = strval(&v["values"]["name"]).trim();
                    if d["name"] != v["_previous"]
                        || name.is_empty()
                        || name.len() > 127
                        || name.chars().any(char::is_control)
                    {
                        return conflict();
                    }
                    let scope = if d["node"].is_string() {
                        self.node_scope(id)
                    } else {
                        if d["key"][0] != v["provider"]
                            || d["key"][1] != v["_kind"]
                            || d["declarationHash"] != v["_declaration"]
                        {
                            return conflict();
                        }
                        let Some(scope) = self.endpoint_scope(strval(&d["uid"])) else {
                            return conflict();
                        };
                        scope
                    };
                    self.layout.names.insert(scope, name.into());
                    self.save_layout();
                    reply(serial, None);
                } else {
                    reply(serial, self.update_node(id, &v["values"]).err());
                }
                return;
            }
            "processing" | "pin"
                if op == "processing" || row.is_some_and(|d| d["node"].is_string()) =>
            {
                if !self.internal.as_ref().is_some_and(|s| s.inline()) {
                    return conflict();
                }
                crate::activation::show(w);
                self.keyboard.focus(w);
                if let Some(d) = row.filter(|d| d["node"].is_string()) {
                    self.layout.locate(strval(&d["pin"]).into());
                    if op == "processing" && strval(&d["uid"]).starts_with("fold:") {
                        self.layout.apply_fold(strval(&d["uid"]), "fold-open");
                        cx.notify();
                    } else if op == "processing" && d["device"]["kind"] != "mix" {
                        self.internal_action(json!({"op":"edit","id":d["node"]}), cx);
                    }
                } else if let Some(kind) = v["kind"]
                    .as_str()
                    .filter(|k| matches!(*k, "gain" | "koe" | "denoise" | "nested"))
                {
                    let name = strval(&v["values"]["name"]).trim();
                    if name.len() > 127 || name.chars().any(char::is_control) {
                        return conflict();
                    }
                    self.add_processing(kind, None, name, cx);
                } else {
                    return conflict();
                }
                reply(serial, None);
                return;
            }
            "pin" => {
                if let Some(d) = row {
                    self.pin_device(strval(&d["pin"]).into(), strval(&d["name"]).into());
                } else {
                    let name = strval(&v["name"]).trim();
                    if !v["uid"].is_null()
                        || name.is_empty()
                        || name.len() > 512
                        || name.chars().any(char::is_control)
                        || list(&catalog["rows"]).iter().any(|d| d["name"] == name)
                    {
                        return conflict();
                    }
                    self.pin_device(format!("missing:{name}"), name.into());
                }
                crate::activation::show(w);
                self.keyboard.focus(w);
                reply(serial, None);
                return;
            }
            "provider.create" => {
                if !list(&catalog["kinds"]).iter().any(|k| {
                    k["key"][0] == v["provider"] && k["id"] == v["kind"] && k["create"].is_string()
                }) {
                    return conflict();
                }
            }
            "provider.remove" | "provider.update" | "provider.rename" => {
                let Some(d) = row else { return conflict() };
                if v["values"].get("name").is_some()
                    && self
                        .form_hosts
                        .iter()
                        .any(|host| host.uid == strval(&d["uid"]) && host.pending != 0)
                {
                    return conflict();
                }
                let rename = op == "provider.rename" || v["values"].get("name").is_some();
                if (rename
                    && (d["renameOp"] != op
                        || d["declarationHash"] != v["_declaration"]
                        || d["key"][1] != v["_kind"]
                        || d["name"] != v["_previous"]
                        || !v["values"].as_object().is_some_and(|m| m.len() == 1)
                        || !v["values"]["name"].as_str().is_some_and(|name| {
                            !name.trim().is_empty()
                                && !name.chars().any(char::is_control)
                                && name.len() as u64 <= d["nameBytes"].as_u64().unwrap_or(0)
                        })))
                    || (!rename && d["busy"] == true)
                    || d["key"][0] != v["provider"]
                    || d["revision"] != v["revision"]
                    || d["owner_epoch"] != v["owner_epoch"]
                    || (op == "provider.remove"
                        && (d["remove"] != true || d["removeBlocked"].is_string()))
                {
                    return conflict();
                }
            }
            _ => return,
        }
        let mut args = v.clone();
        for key in ["_kind", "_declaration", "_previous"] {
            args.as_object_mut().unwrap().remove(key);
        }
        args["_form"] = json!(serial);
        WINDOWS.with_borrow_mut(|forms| {
            forms.replies.remove(&serial);
        });
        if self.tx.try_send((op.into(), args, Value::Null)).is_err() {
            reply(serial, Some("操作が混み合っています。".into()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn missing_cards_bind_registered_devices_by_uid() {
        let devices = json!({
            "virtual":[{"id":"bus","uid":"v","name":"Same"}],
            "virtual_refs":[{"id":"bus","uid":"v"}]
        });
        let data = json!({
            "graph":{"routes":[{"from":"bus","to":"fx"}]},
            "snapshot":{"processors":[{"id":"koe","device":"fx","uid":"p"}]}
        });
        let (cards, _) = view::group::displayed_cards(&data, &devices);
        let mut catalog = json!({"rows":[
            {"uid":"v","name":"Same","shown":false,"pin":"device:coreaudio:v"},
            {"uid":"p","shown":false,"pin":"device:coreaudio:p"},
            {"uid":"other","name":"Same","shown":false}
        ]});
        bind_missing_cards(&mut catalog, &data, &devices, &cards);
        let rows = list(&catalog["rows"]);
        assert_eq!(rows[0]["pin"], "missing:bus");
        assert_eq!(rows[1]["pin"], "missing:fx");
        assert_eq!(rows[0]["shown"], true);
        assert_eq!(rows[1]["shown"], true);
        assert_eq!(rows[2]["shown"], false);
    }

    #[::core::prelude::v1::test]
    fn distinguish_unqueried_from_empty_and_keep_verified_hal_rows_selectable() {
        let mut p = json!({"id":"org.example","name":"Example","transport":"service","selection":{},"kinds":[{"id":"audio","title":"Input","uidPrefix":"org.example.audio.","inputs":2,"outputs":0,"remove":"forget"}],"queried":false,"devices":[]});
        let item = |provider: &Value| inventory(&json!({"providers":[provider]}), |_| false);
        assert!(strval(&item(&p)["kinds"][1]["notice"]).contains("未確認"));
        assert!(strval(&item(&p)["notice"]).contains("未確認"));
        assert_eq!(item(&p)["kinds"][1]["inspect"], false);
        p["inspect"] = json!("inventory");
        assert_eq!(item(&p)["kinds"][1]["inspect"], true);
        p["pending"] = json!(true);
        assert!(strval(&item(&p)["kinds"][1]["notice"]).contains("更新中"));
        p["pending"] = json!(false);
        p["queried"] = json!(true);
        assert!(strval(&item(&p)["kinds"][1]["notice"]).contains("ありません"));
        p["error"] = json!("timeout");
        assert!(strval(&item(&p)["failures"][0]).contains("失敗"));
        assert_eq!(item(&p)["notice"], "");
        assert_eq!(item(&p)["kinds"][1]["notice"], "前回の一覧");
        let uid = "org.example.audio.42";
        assert!(view::group::provider(&json!({"providers":[p]}), uid).is_none());
        p["devices"] = json!([{"uid":uid,"name":"Input","kind":"audio","halOnly":true}]);
        let data = json!({"providers":[p],"all":[{"uid":uid,"id":"coreaudio:org.example.audio.42","name":"Input"}]});
        assert!(view::group::provider(&data, uid).is_some());
        let catalog = inventory(&data, |_| false);
        assert_eq!(list(&catalog["rows"]).len(), 1);
        assert_eq!(catalog["rows"][0]["key"], json!(["org.example", "audio"]));
        assert_eq!(catalog["rows"][0]["busy"], true);
        assert_eq!(catalog["rows"][0]["status"], "公開中・設定未確認");
    }
    #[::core::prelude::v1::test]
    fn rename_requires_a_live_declared_name_and_stable_owner() {
        let mut p: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/selection-provider.json"
        ))
        .unwrap();
        p["devices"] = json!([{"uid":"dev.amas.appcapture.test","name":"A","kind":"input","revision":2,"active":true}]);
        let operation = |provider: &Value| {
            inventory(&json!({"providers":[provider]}), |_| false)["rows"][0]["renameOp"].clone()
        };
        assert!(operation(&p).is_null());
        p["owner_epoch"] = json!("owner");
        assert_eq!(operation(&p), "provider.rename");
        p["devices"][0]["readonly"] = json!(true);
        assert!(operation(&p).is_null());
        p["devices"][0]["readonly"] = json!(false);
        p["kinds"][0]["rename"] = Value::Null;
        assert!(operation(&p).is_null());
    }
    #[::core::prelude::v1::test]
    fn merge_by_uid_keep_unpublished_and_same_name_distinct() {
        let mut provider: Value =
            serde_json::from_str(include_str!("../../../protocol/tests/device-provider.json"))
                .unwrap();
        provider["devices"] = json!([{"uid":"x","kind":"line","name":"A","revision":7,"busy":true},{"uid":"z","kind":"line","name":"A","revision":9}]);
        let data = json!({"all":[{"uid":"x","id":"coreaudio:x","name":"Old"},{"uid":"y","id":"coreaudio:y","name":"A"},{"uid":"x","id":"system:input","name":"Alias"}],"providers":[provider]});
        let result = inventory(&data, |id| id == "device:coreaudio:x");
        let rows = list(&result["rows"]);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["shown"], true);
        assert_eq!(rows[0]["busy"], true);
        assert_eq!(rows[0]["name"], "A");
        assert_eq!(rows[2]["status"], "未接続");
        assert_eq!(list(&result["kinds"]).len(), 4);
        assert_eq!(result["notice"], "");
        let missing = inventory(&Value::Null, |_| false);
        assert_eq!(missing["notice"], "");
        assert_eq!(list(&missing["failures"]).len(), 1);
    }
}
