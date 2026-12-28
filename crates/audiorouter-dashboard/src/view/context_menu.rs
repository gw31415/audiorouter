//! A secondary click has its own target, independent of the open inspector.
use super::*;

fn item(op: &str, title: &str, enabled: bool) -> Value {
    json!({"title":title,"op":op,"enabled":enabled,"checked":false})
}

fn background(empty: bool, adjust: bool, zoom: f32, layout: &patchbay::Layout) -> Vec<Value> {
    let mut items = vec![item("add", "デバイスを追加…", true)];
    #[cfg(native_forms)]
    items.extend([
        item("node-gain", "Gain を追加", true),
        item("node-mix", "Mix を追加", true),
        item("node-koe", "Koe を追加", true),
        item("node-nested", "保存した複合デバイスを追加…", true),
    ]);
    items.push(item("composite", "複合デバイスを新規作成…", true));
    items.push(item("library", "複合デバイスのライブラリ…", true));
    if empty {
        if adjust {
            items.push(item("preset", "現在のプリセットを調整…", true));
        }
    } else {
        let locked = layout.locked;
        items.extend([Value::Null, item("align", "機器を整列", layout.can_align())]);
        let mut lock = item("lock", "機器の位置を固定", true);
        lock["checked"] = json!(locked);
        items.extend([
            lock,
            Value::Null,
            item("center", "表示を中央に戻す", layout.can_center()),
            item("zoom", "等倍に戻す", zoom != 1.),
        ]);
    }
    items
}

fn route_items(
    s: &Value,
    i: usize,
    state: &Value,
    heading: &str,
    show_mute: bool,
    draft: bool,
) -> Vec<Value> {
    let access = route_access::access(s, i, draft);
    let mut items = vec![
        json!({"title":heading,"enabled":false}),
        item("inspect", "接続設定を開く", true),
        item("channels", "チャンネル割り当て…", access.channels.is_none()),
    ];
    if let Some(reason) = access.channels {
        items[2]["reason"] = json!(reason);
    }
    if show_mute {
        let title = if state["mute"] == true {
            "ミュートを解除"
        } else {
            "ミュート"
        };
        let mut mute = item("mute", title, access.mute.is_none());
        if let Some(reason) = access.mute {
            mute["reason"] = json!(reason);
        }
        items.extend([Value::Null, mute]);
    }
    let mut remove = item("remove", access.remove_title, access.remove.is_none());
    if let Some(reason) = access.remove {
        remove["reason"] = json!(reason);
    }
    items.extend([
        Value::Null,
        remove,
        item("composite", "複合デバイスを作成・編集…", true),
        item("library", "保存した FX を選択…", true),
    ]);
    #[cfg(native_forms)]
    if !draft {
        items.extend([
            item("node-gain", "Gain を挿入", true),
            item("node-koe", "Koe を挿入", true),
        ]);
    }
    items
}

pub(super) fn limiter_item(
    data: &Value,
    devices: &Value,
    key: &str,
    links: &group::Links,
    action: &ActionSpec,
    target: &mut Value,
) -> Option<Value> {
    let mut alias = None;
    let mut real = Value::Null;
    let (identity, active, enabled, label) = match action {
        ActionSpec::DeviceOptions(uid) => {
            let v = list(&data["virtual_devices"])
                .iter()
                .find(|v| v["uid"] == *uid && list(&devices["virtual"]).contains(v))?;
            (
                json!({"id":v["id"],"uid":v["uid"]}),
                v["limiter"].as_bool()?,
                !data["virtual_restore_error"].is_string(),
                format!(
                    "AudioRouterから「{}」に送る全経路・全プリセット共通",
                    strval(&v["name"])
                ),
            )
        }
        ActionSpec::Card(_) => {
            let graph = &data["graph"];
            for (r, link) in list(&graph["routes"]).iter().zip(links) {
                if link[1] != key {
                    continue;
                }
                let name = r["to"].as_str()?;
                if alias.is_some_and(|a| a != name) {
                    return None;
                }
                alias = Some(name);
            }
            let name = alias?;
            let limit = virtuals::OutputLimit::new(data, name);
            let d = list(&graph["devices"]).iter().find(|d| d["name"] == name)?;
            let mut resolved = group::resolve(devices, d["device"].as_str()?)?;
            if group::system_name(resolved).is_some() {
                let id = resolved["resolvedId"].as_str()?;
                resolved = list(&devices["all"]).iter().find(|d| d["id"] == id)?;
            }
            if !resolved["uid"].is_string()
                || resolved["unavailable"] == true
                || resolved["maxOutputChannels"].as_u64()? == 0
            {
                return None;
            }
            if limit.identity["id"].is_string() {
                if limit.identity["uid"] != resolved["uid"] {
                    return None;
                }
            } else if resolved["physical"] != true {
                return None;
            }
            real = json!([resolved["id"], resolved["uid"]]);
            (limit.identity, limit.active, limit.enabled, limit.label)
        }
        _ => return None,
    };
    let shared = identity["id"].is_string();
    target["limit"] = json!({"alias":alias,"identity":identity,"active":active,"real":real});
    let mut row = item(
        "limiter",
        if shared {
            "出力リミッター（LIM・全プリセット共通）"
        } else {
            "出力リミッター（LIM）…"
        },
        enabled,
    );
    row["reason"] = json!(label);
    row["checked"] = json!(active);
    Some(row)
}

pub(super) fn limit_action(data: &Value, target: &Value) -> Option<ActionSpec> {
    let limit = &target["limit"];
    let identity = &limit["identity"];
    let value = !limit["active"].as_bool()?;
    if let Some(id) = identity["id"].as_str() {
        let uid = identity["uid"].as_str()?;
        if data["virtual_restore_error"].is_string()
            || !list(&data["virtual_devices"])
                .iter()
                .any(|v| v["id"] == id && v["uid"] == uid && v["limiter"] == limit["active"])
        {
            return None;
        }
        return Some(call(
            "virtual.update",
            json!({"id":id,"uid":uid,"limiter":value}),
        ));
    }
    let output = virtuals::OutputLimit::new(data, limit["alias"].as_str()?);
    if output.identity != *identity {
        return None;
    }
    output.action(value)
}

fn card_items(
    action: &ActionSpec,
    target: &mut Value,
    data: &Value,
    devices: &Value,
    pins: &std::collections::BTreeMap<String, String>,
    draft_graph: Option<&Value>,
) -> Vec<Value> {
    let s = &data["snapshot"];
    let (cards, links) = group::displayed_cards(data, devices);
    let key = match action {
        ActionSpec::Processor(id) => {
            let Some((key, _)) = cards.iter().find(|(_, c)| c.processor.as_ref() == Some(id))
            else {
                return vec![];
            };
            target["processor"] = json!(id);
            key
        }
        ActionSpec::Port(key) => {
            target["port"] = json!(true);
            key
        }
        ActionSpec::Device(key) => key,
        _ => return vec![],
    };
    let Some(resolved) = group::card_action(data, devices, pins, key) else {
        return vec![];
    };
    target["key"] = json!(key);
    let mut items = vec![];
    let mut shortcuts = vec![];
    if target["port"] != true {
        let title = match &resolved {
            ActionSpec::Processor(id) => {
                target["uid"] = list(&s["processors"])
                    .iter()
                    .find(|p| p["id"] == *id)
                    .map(|p| p["uid"].clone())
                    .unwrap_or_default();
                Some("デバイスの設定…")
            }
            ActionSpec::DeviceOptions(uid) => {
                target["uid"] = json!(uid);
                Some("デバイスの設定…")
            }
            ActionSpec::Card(_) => Some("デバイスの設定…"),
            _ => None,
        };
        if let Some(title) = title
            && group::has_settings(data, devices, &links, &resolved)
        {
            items.push(item("options", title, true));
        }
        if let Some(lim) = limiter_item(data, devices, key, &links, &resolved, target) {
            shortcuts.push(lim);
        }
    }
    if cards.contains_key(key) {
        items.push(item(
            "device",
            if target["port"] == true {
                "デバイスの接続一覧を表示"
            } else {
                "接続一覧を表示"
            },
            true,
        ));
    }
    if !shortcuts.is_empty() {
        if !items.is_empty() {
            items.push(Value::Null);
        }
        items.extend(shortcuts);
    }
    if target["port"] != true && !cards.contains_key(key) {
        let pending = draft_graph.is_some_and(|d| {
            d.is_null()
                || group::cards(list(&d["routes"]), d, &s["processors"], devices)
                    .0
                    .contains_key(key)
        });
        if !items.is_empty() {
            items.push(Value::Null);
        }
        items.push(item("unpin", "配線図から取り除く", !pending));
        if pending {
            items.push(json!({"title":"下書きで使用中","enabled":false}));
        }
    }
    items
}

fn allowed(menu: &Value, e: &Value) -> bool {
    menu["target"] == e["target"]
        && e["op"].is_string()
        && list(&menu["items"])
            .iter()
            .any(|item| item["op"] == e["op"] && item["enabled"] == true)
}

impl Dashboard {
    pub(super) fn context_menu(&self, action: &ActionSpec, show_mute: bool) -> Value {
        let s = self.snapshot();
        let graph = &self.data()["graph"];
        let routes = list(&graph["routes"]);
        let draft = self.data()["has_draft"] == true
            || (!self.state.draft.is_null() && self.state.draft != *graph);
        let mut target = json!({"revision":self.state.status["revision"],"selection":s["selection_generation"],"inventory":self.data()["inventory_generation"],"showMute":show_mute});
        let mut items = match action {
            ActionSpec::Panel("") => {
                target["background"] = json!(true);
                target["locked"] = json!(self.layout.locked);
                target["layout"] = json!(self.layout.layout_epoch);
                target["zoom"] = json!(self.zoom.to_bits());
                let empty = routes.is_empty() && self.layout.pins.is_empty();
                let adjust = empty
                    && recovery(s).is_none()
                    && list(&s["form"]).iter().any(|f| {
                        f["type"] == "device"
                            && f["enabled"] != false
                            && f["locked"] != true
                            && compact::preset_field(s, f)
                    });
                background(empty, adjust, self.zoom, &self.layout)
            }
            ActionSpec::Focus(i) if *i < routes.len() && s["routes"][*i].is_object() => {
                let state = self.native_route_state(*i);
                target["index"] = json!(i);
                target["route"] = state["target"].clone();
                target["mute"] = state["mute"].clone();
                target["binding"] = s["routes"][*i]["bindings"]["mute"].clone();
                let heading = describe_route(graph, &routes[*i], &self.state.devices);
                route_items(s, *i, &state, &heading, show_mute, draft)
            }
            ActionSpec::Device(_) | ActionSpec::Port(_) | ActionSpec::Processor(_) => card_items(
                action,
                &mut target,
                self.data(),
                &self.state.devices,
                &self.layout.pins,
                draft.then_some(&self.state.draft),
            ),
            _ => return Value::Null,
        };
        if !items.is_empty()
            && target["port"] != true
            && let Some(key) = target["key"].as_str()
            && let Some(selected) = self.layout.selectable(key)
        {
            target["layout"] = json!(self.layout.layout_epoch);
            items.extend([
                Value::Null,
                item(
                    "fold-select",
                    if selected {
                        "選択から外す"
                    } else {
                        "グループ用に選択  ⇧クリック"
                    },
                    true,
                ),
            ]);
        }
        json!({"target":target,"items":items})
    }

    pub(super) fn context_event(&mut self, e: &Value, w: &mut Window, cx: &mut Context<Self>) {
        let t = &e["target"];
        let key = strval(&t["key"]).to_owned();
        let source = if let Some(i) = t["index"].as_u64() {
            ActionSpec::Focus(i as usize)
        } else if let Some(id) = t["processor"].as_str() {
            ActionSpec::Processor(id.into())
        } else if t["background"] == true {
            ActionSpec::Panel("")
        } else if t["port"] == true {
            ActionSpec::Port(key.clone())
        } else {
            ActionSpec::Device(key.clone())
        };
        // Rebuild permissions too. The daemon can recycle numeric route IDs.
        if !allowed(&self.context_menu(&source, t["showMute"] == true), e) {
            return;
        }
        let action = match strval(&e["op"]) {
            "fold-select" => {
                self.layout.toggle_selection(key);
                cx.notify();
                return;
            }
            #[cfg(native_forms)]
            op if op.starts_with("node-") => {
                self.add_processing(&op[5..], t["index"].as_u64().map(|i| i as usize), cx);
                return;
            }
            "add" => ActionSpec::Panel("virtuals"),
            "preset" => ActionSpec::Panel("preset"),
            "zoom" => ActionSpec::Zoom(0),
            "lock" => ActionSpec::Lock,
            "align" => ActionSpec::Align,
            "center" => ActionSpec::Center,
            "device" => ActionSpec::Device(key),
            "options" => ActionSpec::Card(key),
            "limiter" => {
                let Some(action) = limit_action(self.data(), t) else {
                    return;
                };
                action
            }
            "composite" => {
                self.open_composite(t["index"].as_u64().map(|i| i as usize));
                return;
            }
            "library" => {
                self.open_library(t["index"].as_u64().map(|i| i as usize));
                return;
            }
            "inspect" => source,
            "unpin" => {
                self.remove_pin(&key);
                return;
            }
            "channels" => {
                self.act(source, w, cx);
                ActionSpec::Panel("channels")
            }
            "mute" => call(
                "route.set",
                json!({"id":t["route"][0],"selection_generation":t["selection"],"set":{"mute":t["mute"]!=true}}),
            ),
            "remove" => {
                let ActionSpec::Focus(i) = source else { return };
                self.remove_action(i)
            }
            _ => return,
        };
        self.act(action, w, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ops(items: &[Value]) -> Vec<&str> {
        items
            .iter()
            .map(|item| {
                item["op"]
                    .as_str()
                    .unwrap_or(if item.is_null() { "|" } else { "heading" })
            })
            .collect()
    }
    #[::core::prelude::v1::test]
    fn route_order_and_independent_guards() {
        let mut s = json!({"routes":[{"id":"a","to":"fx","bindings":{"mute":"m"}},{"id":"b","to":"out"}],"form":[{"id":"m"}],"processors":[{"device":"fx"}]});
        let state = json!({"mute":true});
        let items = route_items(&s, 0, &state, "A → B", true, true);
        assert_eq!(
            ops(&items),
            [
                "heading",
                "inspect",
                "channels",
                "|",
                "mute",
                "|",
                "remove",
                "composite",
                "library"
            ]
        );
        assert_eq!(items[0]["enabled"], false);
        assert_eq!(items[2]["enabled"], false);
        assert_eq!(items[4]["title"], "ミュートを解除");
        assert_eq!(items[4]["enabled"], true);
        assert_eq!(items[6]["enabled"], false);
        assert_eq!(
            route_items(&s, 0, &state, "", true, false)[6]["enabled"],
            false
        );
        assert_eq!(
            route_items(&s, 1, &state, "", true, false)[6]["enabled"],
            true
        );
        assert_eq!(
            ops(&route_items(&s, 0, &state, "", false, false)),
            [
                "heading",
                "inspect",
                "channels",
                "|",
                "remove",
                "composite",
                "library",
                "node-gain",
                "node-koe"
            ]
        );
        s["form"][0]["locked"] = json!(true);
        assert_eq!(
            route_items(&s, 0, &state, "", true, false)[4]["enabled"],
            false
        );
        s["form"][0]["locked"] = json!(false);
        s["routes"][1]["bindings"] = json!({"mute":"m"});
        assert_eq!(
            route_items(&s, 0, &state, "", true, false)[4]["enabled"],
            false
        );
        s["routes"][1]["id"] = json!("a");
        assert_eq!(
            route_items(&s, 1, &state, "", true, false)[6]["enabled"],
            false
        );
    }

    #[::core::prelude::v1::test]
    fn empty_and_locked_background() {
        let mut layout = patchbay::Layout::default();
        assert_eq!(
            ops(&background(true, false, 1., &layout)),
            [
                "add",
                "node-gain",
                "node-mix",
                "node-koe",
                "node-nested",
                "composite",
                "library"
            ]
        );
        assert_eq!(
            ops(&background(true, true, 1., &layout)),
            [
                "add",
                "node-gain",
                "node-mix",
                "node-koe",
                "node-nested",
                "composite",
                "library",
                "preset"
            ]
        );
        layout.locked = true;
        let items = background(false, true, 1., &layout);
        assert_eq!(
            ops(&items),
            [
                "add",
                "node-gain",
                "node-mix",
                "node-koe",
                "node-nested",
                "composite",
                "library",
                "|",
                "align",
                "lock",
                "|",
                "center",
                "zoom"
            ]
        );
        assert_eq!(items[8]["enabled"], false);
        assert_eq!(items[12]["enabled"], false);
        assert_eq!(items[8]["title"], "機器を整列");
        assert_eq!(items[9]["checked"], true);
    }

    #[::core::prelude::v1::test]
    fn stale_or_disabled_event_never_runs() {
        let mut menu = json!({"target":{"index":0,"revision":4,"route":["0","mic","out"],"mute":true},"items":[item("mute","ミュートを解除",true),null]});
        let e = json!({"target":menu["target"],"op":"mute"});
        assert!(allowed(&menu, &e));
        for (k, v) in [
            ("revision", json!(5)),
            ("mute", json!(false)),
            ("route", json!(["0", "other", "out"])),
        ] {
            let mut changed = menu.clone();
            changed["target"][k] = v;
            assert!(!allowed(&changed, &e));
        }
        menu["items"][0]["enabled"] = json!(false);
        assert!(!allowed(&menu, &e));
    }

    #[::core::prelude::v1::test]
    fn card_port_and_draft_have_distinct_scopes() {
        let mut s = json!({"processors":[{"id":"fx","device":"Koe","uid":"Koe_UID"}]});
        let g = json!({"routes":[{"from":"In","to":"Koe"},{"from":"In","to":"Out"}]});
        let pins = std::collections::BTreeMap::from([("missing:In".into(), "In".into())]);
        let build = |action: &ActionSpec, s: &Value, graph: &Value, draft| {
            card_items(
                action,
                &mut json!({}),
                &json!({"graph":graph,"snapshot":s}),
                &Value::Null,
                &pins,
                draft,
            )
        };
        let fx = ActionSpec::Processor("fx".into());
        assert_eq!(ops(&build(&fx, &s, &g, None)), ["device"]);
        let devices = json!({"providers":[{"devices":[{"uid":"Koe_UID","kind":"fx"}],"kinds":[{"id":"fx","update":"edit","settings":[{"key":"name"}]}]}]});
        let with_editor = |s: &Value| {
            card_items(
                &fx,
                &mut json!({}),
                &json!({"graph":g,"snapshot":s}),
                &devices,
                &pins,
                None,
            )
        };
        assert_eq!(ops(&with_editor(&s)), ["options", "device"]);
        s["processors"][0]["uid"] = json!("other");
        assert_eq!(ops(&with_editor(&s)), ["device"]);
        assert_eq!(ops(&build(&fx, &s, &g, None)), ["device"]);
        let port = ActionSpec::Port("missing:In".into());
        let card = ActionSpec::Device("missing:In".into());
        assert_eq!(ops(&build(&port, &s, &g, None)), ["device"]);
        assert_eq!(
            build(&port, &s, &g, None)[0]["title"],
            "デバイスの接続一覧を表示"
        );
        assert_eq!(ops(&build(&card, &s, &g, None)), ["device"]);
        let empty = json!({});
        assert_eq!(ops(&build(&card, &s, &empty, None)), ["unpin"]);
        assert_eq!(build(&card, &s, &empty, Some(&g))[0]["enabled"], false);
        assert_eq!(build(&card, &s, &empty, Some(&empty))[0]["enabled"], true);
    }

    #[::core::prelude::v1::test]
    fn removal_asks_for_exact_mapping_and_warns_only_on_last_route() {
        let r = json!({"from":"A","to":"B","from_channels":[1],"to_channels":[2]});
        let mut graph = json!({"routes":[r]});
        let args = |graph: &Value| {
            let ActionSpec::Edit(op, args, _, _) = route_access::remove_action(
                &json!({"graph":graph,"snapshot":{"routes":[{"id":"send"}]}}),
                0,
                &Value::Null,
            ) else {
                panic!("expected confirmation")
            };
            assert_eq!(op, "route.remove");
            assert_eq!(args["id"], "send");
            args["display"].clone()
        };
        assert_eq!(
            args(&graph),
            "A（1 ch） → B（2 ch）\n最後の接続を削除すると、AudioRouter の配線を通る音がすべて止まります。"
        );
        graph["routes"].as_array_mut().unwrap().push(r);
        assert_eq!(args(&graph), "A（1 ch） → B（2 ch）");
    }
    #[::core::prelude::v1::test]
    fn pinned_virtual_toggle_is_global_and_stale_uid_is_rejected() {
        let key = "device:coreaudio:abc";
        let pins = std::collections::BTreeMap::from([(key.to_owned(), "Mix".into())]);
        let mut data = json!({"graph":{"routes":[]},"virtual_devices":[{"id":"AU WET","uid":"abc","name":"Mix","limiter":false}]});
        for active in [false, true] {
            data["virtual_devices"][0]["limiter"] = json!(active);
            let devices = json!({"virtual":data["virtual_devices"]});
            let mut t = json!({});
            let items = card_items(
                &ActionSpec::Device(key.into()),
                &mut t,
                &data,
                &devices,
                &pins,
                None,
            );
            assert_eq!(ops(&items), ["limiter", "|", "unpin"]);
            assert_eq!(items[0]["checked"], active);
            let Some(ActionSpec::Call(op, args)) = limit_action(&data, &t) else {
                panic!()
            };
            assert_eq!(op, "virtual.update");
            assert_eq!(args, json!({"id":"AU WET","uid":"abc","limiter":!active}));
            let mut changed = data.clone();
            changed["virtual_devices"][0]["uid"] = json!("retargeted");
            assert!(limit_action(&changed, &t).is_none());
        }
    }
    #[::core::prelude::v1::test]
    fn physical_requires_one_alias_and_checks_resolved_system_identity() {
        let key = "device:system:output";
        let mut devices = json!({"all":[{"id":"system:output","resolvedId":"A"},{"id":"A","uid":"U","physical":true,"maxOutputChannels":2}]});
        let mut data = json!({"inventory_generation":7,"snapshot":{"selection_generation":1},"graph":{"routes":[{"from":"mic","to":"out"}],"devices":[{"name":"out","device":"id:system:output","limiter":true}]}});
        let build = |data: &Value, devices: &Value| {
            let mut target = json!({});
            let items = card_items(
                &ActionSpec::Device(key.into()),
                &mut target,
                data,
                devices,
                &Default::default(),
                None,
            );
            json!({"items":items,"target":target})
        };
        let menu = build(&data, &devices);
        assert_eq!(
            ops(list(&menu["items"])),
            ["options", "device", "|", "limiter"]
        );
        let Some(ActionSpec::Call(op, args)) = limit_action(&data, &menu["target"]) else {
            panic!()
        };
        assert_eq!(op, "graph.apply");
        assert_eq!(args["graph"]["devices"][0]["limiter"], false);
        let event = json!({"op":"limiter","target":menu["target"]});
        devices["all"][1]["uid"] = json!("V");
        assert!(!allowed(&build(&data, &devices), &event));
        data["graph"]["routes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"from":"mic","to":"other"}));
        data["graph"]["devices"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"other","device":"id:system:output"}));
        assert_eq!(ops(list(&build(&data, &devices)["items"])), ["device"]);
    }
    #[::core::prelude::v1::test]
    fn pinned_input_has_settings_and_unpin_only() {
        for empty in [true, false] {
            let g = json!({"id":"mix","uid":"U","kind":"input","display":{"empty":empty,"summary":"example"}});
            let data = json!({});
            let devices = json!({"all":[{"id":"coreaudio:U","uid":"U","maxInputChannels":2}],"providers":[{"id":"example.audio","kinds":[{"id":"input","update":"set","settings":[{"key":"name"}]}],"selection":{},"devices":[g]}]});
            let rows = card_items(
                &ActionSpec::Device("device:coreaudio:U".into()),
                &mut json!({}),
                &data,
                &devices,
                &std::collections::BTreeMap::from([("device:coreaudio:U".into(), "Input".into())]),
                None,
            );
            assert_eq!(ops(&rows), ["options", "|", "unpin"]);
            assert!(
                card_items(
                    &ActionSpec::Port("device:coreaudio:U".into()),
                    &mut json!({}),
                    &data,
                    &devices,
                    &std::collections::BTreeMap::from([(
                        "device:coreaudio:U".into(),
                        "Input".into()
                    )]),
                    None
                )
                .is_empty()
            );
        }
    }
}
