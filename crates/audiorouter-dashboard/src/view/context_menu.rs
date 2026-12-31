//! A secondary click has its own target, independent of the open inspector.
use super::*;

fn item(op: &str, title: &str, enabled: bool) -> Value {
    json!({"title":title,"op":op,"enabled":enabled,"checked":false})
}

fn background(empty: bool, adjust: bool, zoom: f32, layout: &patchbay::Layout) -> Vec<Value> {
    let mut items = vec![item("add", "デバイスを追加…", true)];
    if empty {
        if adjust {
            items.push(item("preset", "現在のプリセットを調整…", true));
        }
    } else {
        let locked = layout.locked;
        items.extend([
            Value::Null,
            item("align", "デバイスを整列", layout.can_align()),
        ]);
        let mut lock = item("lock", "デバイスの位置を固定", true);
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
    path_items(
        heading,
        state["mute"] == true,
        show_mute,
        draft,
        Some(route_access::access(s, i, draft)),
    )
}

pub(super) fn path_items(
    heading: &str,
    muted: bool,
    show_mute: bool,
    draft: bool,
    route: Option<route_access::Access>,
) -> Vec<Value> {
    let mapped = route.is_some();
    let reason = Some("この区間に対応する接続を一意に特定できません。");
    let access = route.unwrap_or(route_access::Access {
        channels: reason,
        remove: None,
        remove_title: "接続を削除",
        mute: reason,
    });
    let mut items = vec![
        json!({"title":heading,"enabled":false}),
        item("inspect", "接続設定を開く", mapped),
        item("channels", "チャンネル割り当て…", access.channels.is_none()),
    ];
    if let Some(reason) = access.channels {
        items[2]["reason"] = json!(reason);
    }
    if show_mute {
        let title = if muted {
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
    let mut remove = item(
        if mapped { "remove" } else { "disconnect" },
        access.remove_title,
        access.remove.is_none(),
    );
    if let Some(reason) = access.remove {
        remove["reason"] = json!(reason);
    }
    #[cfg(native_forms)]
    if !draft {
        items.insert(3, item("insert-device", "デバイスを挿入…", true));
    }
    items.extend([Value::Null, remove]);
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
    if target["port"] != true
        && let Some(uid) = key.strip_prefix("device:coreaudio:")
    {
        if let Some(v) = list(&devices["virtual"]).iter().find(|v| v["uid"] == uid) {
            target["publication"] =
                json!({"uid":uid,"id":v["id"],"published":v["published"]!=false});
        } else if let Some(p) = group::provider(devices, uid)
            && let Some(v) = list(&p["devices"])
                .iter()
                .find(|v| v["uid"] == uid && v["published"].is_boolean())
        {
            target["publication"] = json!({"uid":uid,"published":v["published"]});
        }
        if let Some(on) = target["publication"]["published"].as_bool() {
            items.insert(items.len().min(1),json!({"op":"publish","title":"他のアプリに公開","enabled":draft_graph.is_none(),"checked":on}));
        }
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
        items.push(item("unpin", "パッチベイから取り除く", !pending));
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
            ActionSpec::Device(key) if self.layout.fold_actions(key).0.is_some() => {
                target["key"] = json!(key);
                target["layout"] = json!(self.layout.layout_epoch);
                let mut rows = vec![
                    item("fold-settings", "デバイスの設定…", self.internal.is_some()),
                    item("fold-open", "内部を開く", true),
                    item("fold-register", "複合デバイスとして登録…", true),
                    item("fold-remove", "複合デバイスを展開", true),
                ];
                #[cfg(native_forms)]
                {
                    let choices =
                        self.boundary_publications(self.layout.fold_actions(key).0.unwrap());
                    let mut pos = 1;
                    for (i, r) in choices.iter().enumerate() {
                        let suffix = if choices.len() > 1 {
                            format!("（{}）", strval(&r["label"]))
                        } else {
                            String::new()
                        };
                        let options: &[(u16, &str)] = if r["publication"]["uid"].is_string() {
                            &[(0, "他のアプリに公開")]
                        } else {
                            &[
                                (1, "モノラルの仮想入力を作成して公開"),
                                (2, "ステレオの仮想入力を作成して公開"),
                            ]
                        };
                        for (channels, title) in options {
                            rows.insert(pos,json!({"title":format!("{title}{suffix}"),"op":format!("boundary:{i}:{channels}"),"enabled":!draft,"checked":r["publication"]["published"]==true}));
                            pos += 1;
                        }
                    }
                    target["boundary"] = json!(choices);
                }
                return json!({"target":target,"items":rows});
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
                        "複数選択"
                    },
                    true,
                ),
            ]);
        }
        let (_, open, n) = self.layout.fold_actions("");
        if (open.is_some() || n > 0) && target["port"] != true && target["index"].is_null() {
            target["layout"] = json!(self.layout.layout_epoch);
            items.push(Value::Null);
            if n >= 2 {
                items.push(item("fold-combine", "複合デバイスにまとめる", true));
            }
            if n > 0 {
                items.push(item("fold-clear", "選択解除", true));
            }
            if open.is_some() {
                items.extend([
                    item("fold-close", "内部を閉じる", true),
                    item("fold-remove", "複合デバイスを展開", true),
                ]);
            }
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
        #[cfg(native_forms)]
        let current = if let Some(edge) = t["segment"].as_str() {
            self.segment_menu(edge, t["showMute"] == true)
        } else {
            self.context_menu(&source, t["showMute"] == true)
        };
        #[cfg(not(native_forms))]
        let current = self.context_menu(&source, t["showMute"] == true);
        // Rebuild permissions too. The daemon can recycle numeric route IDs.
        if !allowed(&current, e) {
            return;
        }
        #[cfg(native_forms)]
        match strval(&e["op"]) {
            op if op.starts_with("boundary:") => {
                let Some((i, channels)) = op[9..]
                    .split_once(':')
                    .and_then(|(i, n)| Some((i.parse::<usize>().ok()?, n.parse::<u16>().ok()?)))
                else {
                    return;
                };
                let Some(row) = list(&t["boundary"]).get(i) else {
                    return;
                };
                if let Err(m) = self.request_publication(
                    row,
                    &json!({"port":row["port"],"channels":channels,"published":row["publication"]["published"]!=true}),
                    0,
                ) {
                    crate::failure::report(None, &m);
                }
                return;
            }
            "publish" => {
                let mut args = t["publication"].clone();
                args["published"] = json!(args["published"] != true);
                self.send(
                    if args["id"].is_string() {
                        "virtual.update"
                    } else {
                        "device.publish"
                    }
                    .into(),
                    args,
                    t["revision"].clone(),
                );
                return;
            }
            "fold-combine" => {
                self.combine_selection(cx);
                return;
            }
            "fold-settings" => {
                self.open_device_settings(key.clone(), key, cx);
                return;
            }
            "fold-register" => {
                if let Some(id) = self.layout.fold_actions(&key).0 {
                    self.register_members(id)
                }
                return;
            }
            "fold-clear" => {
                self.clear_nodes();
                cx.notify();
                return;
            }
            _ => (),
        }
        let action = match strval(&e["op"]) {
            op @ ("fold-open" | "fold-close" | "fold-remove" | "fold-combine" | "fold-clear") => {
                if op == "fold-remove"
                    && self.internal.is_some()
                    && let Some(id) = self
                        .layout
                        .fold_actions(&key)
                        .0
                        .or(self.layout.fold_actions("").1)
                {
                    let scope = self.node_scope(&format!("fold:{id}"));
                    self.layout.names.remove(&scope);
                }
                self.layout.apply_fold(&key, op);
                self.save_layout();
                cx.notify();
                return;
            }
            "fold-select" => {
                self.layout.toggle_selection(key);
                cx.notify();
                return;
            }
            #[cfg(native_forms)]
            "insert-device" => {
                if let Some(edge) = t["segment"].as_str() {
                    self.choose_insert(edge, cx)
                } else if let Some(i) = t["index"].as_u64() {
                    self.choose_insert(&format!("route_{i}"), cx)
                }
                return;
            }
            #[cfg(native_forms)]
            op if op.starts_with("node-") => {
                self.add_processing(&op[5..], t["index"].as_u64().map(|i| i as usize), "", cx);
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
            ["heading", "inspect", "channels", "|", "mute", "|", "remove"]
        );
        assert_eq!(items[0]["enabled"], false);
        assert_eq!(items[2]["enabled"], false);
        assert_eq!(items[4]["title"], "ミュートを解除");
        assert_eq!(items[4]["enabled"], true);
        assert_eq!(items[6]["enabled"], false);
        assert_eq!(
            route_items(&s, 0, &state, "", true, false).last().unwrap()["enabled"],
            false
        );
        assert_eq!(
            route_items(&s, 1, &state, "", true, false).last().unwrap()["enabled"],
            true
        );
        assert_eq!(
            ops(&route_items(&s, 0, &state, "", false, false)),
            [
                "heading",
                "inspect",
                "channels",
                "insert-device",
                "|",
                "remove"
            ]
        );
        s["form"][0]["locked"] = json!(true);
        assert_eq!(
            route_items(&s, 0, &state, "", true, false)[5]["enabled"],
            false
        );
        s["form"][0]["locked"] = json!(false);
        s["routes"][1]["bindings"] = json!({"mute":"m"});
        assert_eq!(
            route_items(&s, 0, &state, "", true, false)[5]["enabled"],
            false
        );
        s["routes"][1]["id"] = json!("a");
        assert_eq!(
            route_items(&s, 1, &state, "", true, false).last().unwrap()["enabled"],
            false
        );
    }

    #[::core::prelude::v1::test]
    fn empty_and_locked_background() {
        let mut layout = patchbay::Layout::default();
        assert_eq!(ops(&background(true, false, 1., &layout)), ["add"]);
        assert_eq!(ops(&background(true, true, 1., &layout)), ["add", "preset"]);
        layout.locked = true;
        let items = background(false, true, 1., &layout);
        assert_eq!(
            ops(&items),
            ["add", "|", "align", "lock", "|", "center", "zoom"]
        );
        assert_eq!(items[2]["enabled"], false);
        assert_eq!(items[6]["enabled"], false);
        assert_eq!(items[2]["title"], "デバイスを整列");
        assert_eq!(items[3]["checked"], true);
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
            "A（1 ch） → B（2 ch）\n最後の接続を削除すると、AudioRouter のルーティングを通る音がすべて止まります。"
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
            assert_eq!(ops(&items), ["limiter", "publish", "|", "unpin"]);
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
