//! Device identity is supplied by the inventory. Never pair by display name.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

// App capture is a route-only endpoint. Keep it out of device pickers.
pub(crate) fn attach_capture(devices: &mut Value, data: &Value) {
    let capture = &data["snapshot"]["app_capture"];
    let Some(alias) = capture["alias"].as_str() else {
        return;
    };
    if !devices.is_object() {
        return;
    }
    let names = list(&capture["bundle_ids"])
        .iter()
        .map(|id| {
            list(&devices["applications"])
                .iter()
                .find(|a| a["id"] == *id)
                .and_then(|a| a["label"].as_str())
                .unwrap_or_else(|| strval(id))
        })
        .collect::<Vec<_>>();
    let title = if names.is_empty() {
        "アプリ".to_owned()
    } else {
        names.join("、")
    };
    devices["capture"] = json!({"id":alias,"name":title,"maxInputChannels":2,"offline":matches!(strval(&data["app_capture"]["code"]),"app_pending"|"app_disabled"|"app_unavailable")});
}
pub(crate) fn key(d: &Value) -> &str {
    d["groupId"]
        .as_str()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| strval(&d["id"]))
}

pub(super) fn system_name(d: &Value) -> Option<&str> {
    matches!(key(d), "system:input" | "system:output").then(|| {
        d["resolvedName"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("未接続")
    })
}

// Resolve a configured endpoint before grouping. Explicit IDs are never names.
pub(super) fn resolve<'a>(devices: &'a Value, target: &str) -> Option<&'a Value> {
    if devices["capture"]["id"] == target {
        return Some(&devices["capture"]);
    }
    let all = list(&devices["all"]);
    let id = target.strip_prefix("id:").unwrap_or(target);
    if id.is_empty() {
        return None;
    }
    let exact = all.iter().find(|d| d["id"] == id);
    if exact.is_some() || target.starts_with("id:") {
        return exact;
    }
    let mut names = all
        .iter()
        .filter(|d| d["name"] == target && system_name(d).is_none());
    let first = names.next()?;
    names.next().is_none().then_some(first)
}

#[derive(Default)]
pub(super) struct Side {
    pub handle: Option<String>,
    pub total: u64,
    pub used: BTreeSet<u64>,
    aliases: BTreeMap<String, BTreeSet<u64>>,
}
impl Side {
    fn add(&mut self, alias: &str, channels: &Value) {
        self.handle.get_or_insert_with(|| alias.to_owned());
        let used = self.aliases.entry(alias.to_owned()).or_default();
        for ch in list(channels).iter().filter_map(Value::as_u64) {
            used.insert(ch);
            self.used.insert(ch);
        }
    }
    pub fn count(&self) -> String {
        if self.total > 0 {
            format!("{}/{}", self.used.len(), self.total)
        } else {
            self.used.len().to_string()
        }
    }
    pub fn peak(&self, meters: &Value, side: &str) -> f64 {
        list(&meters["meters"])
            .iter()
            .filter(|m| {
                if m["side"] != side {
                    return false;
                }
                let Some(ch) = m["channel"].as_u64() else {
                    return false;
                };
                self.aliases
                    .get(strval(&m["alias"]))
                    .is_some_and(|used| used.contains(&ch))
            })
            .filter_map(|m| m["peak"].as_f64())
            .fold(0., f64::max)
    }
}
#[derive(Default)]
pub(super) struct Card {
    pub title: String,
    pub subtitle: Option<String>,
    pub input: Side,
    pub output: Side,
    pub online: bool,
    pub limiter: bool,
    pub processor: Option<String>,
}
impl Card {
    pub(super) fn attach(&mut self, d: &Value) {
        if !self.online || d["id"] == key(d) {
            self.title = strval(&d["name"]).to_owned();
        }
        self.subtitle = system_name(d).map(str::to_owned);
        self.online = d["unavailable"] != true;
        for (side, field) in [
            (&mut self.input, "maxInputChannels"),
            (&mut self.output, "maxOutputChannels"),
        ] {
            let total = d[field].as_u64().unwrap_or(0);
            if total > 0 {
                side.total = side.total.max(total);
                side.handle.get_or_insert_with(|| endpoint(d));
            }
        }
    }
}
pub(super) type Links = Vec<[String; 2]>;
pub(super) fn cards(
    routes: &[Value],
    graph: &Value,
    processors: &Value,
    devices: &Value,
) -> (BTreeMap<String, Card>, Links) {
    let mut cards = BTreeMap::<String, Card>::new();
    let mut links = Vec::with_capacity(routes.len());
    for r in routes {
        let wire = [("from", "from_channels"), ("to", "to_channels")].map(|(role, channels)| {
            let alias = strval(&r[role]);
            let config = list(&graph["devices"]).iter().find(|d| d["name"] == alias);
            let id = config.and_then(|d| d["device"].as_str()).unwrap_or(alias);
            let dev = resolve(devices, id);
            let group = dev
                .map(|d| format!("device:{}", key(d)))
                .unwrap_or_else(|| format!("missing:{alias}"));
            let card = cards.entry(group.clone()).or_insert_with(|| Card {
                title: alias.to_owned(),
                ..Default::default()
            });
            card.limiter |= config.is_some_and(|d| d["limiter"] == true);
            if let Some(p) = list(processors).iter().find(|p| p["device"] == alias) {
                card.processor = Some(strval(&p["id"]).to_owned());
            }
            let side = if role == "from" {
                &mut card.input
            } else {
                &mut card.output
            };
            side.add(alias, &r[channels]);
            group
        });
        links.push(wire);
    }
    for d in list(&devices["all"]) {
        if let Some(card) = cards.get_mut(&format!("device:{}", key(d))) {
            card.attach(d)
        }
    }
    let capture = &devices["capture"];
    if let Some(card) = cards.get_mut(&format!("device:{}", key(capture))) {
        card.attach(capture);
        card.online = capture["offline"] != true;
    }
    (cards, links)
}

// A typed name is an offline placeholder. Resolve it only when exactly
// one hardware group matches, even when USB input/output IDs differ.
pub(super) fn pinned_key(devices: &Value, key_id: &str) -> String {
    let Some(name) = key_id.strip_prefix("missing:") else {
        return key_id.into();
    };
    let mut ids = list(&devices["all"])
        .iter()
        .filter(|d| d["name"] == name && system_name(d).is_none())
        .map(key);
    if let Some(id) = ids.next()
        && ids.all(|other| other == id)
    {
        return format!("device:{id}");
    }
    key_id.into()
}

pub(super) fn include_pins(
    cards: &mut BTreeMap<String, Card>,
    devices: &Value,
    pins: &BTreeMap<String, String>,
) {
    for (id, title) in pins {
        let resolved = pinned_key(devices, id);
        cards.entry(resolved.clone()).or_insert_with(|| {
            let mut card = Card {
                title: title.clone(),
                ..Default::default()
            };
            for d in list(&devices["all"]) {
                if resolved.strip_prefix("device:") == Some(key(d)) {
                    card.attach(d)
                }
            }
            card
        });
    }
}

pub(crate) fn picker(devices: &Value) -> Vec<Value> {
    let mut groups = BTreeMap::<&str, Card>::new();
    for d in list(&devices["all"]) {
        if !key(d).is_empty() && !key(d).starts_with("app:") {
            groups.entry(key(d)).or_default().attach(d);
        }
    }
    let mut choices = groups
        .into_iter()
        .map(|(id, card)| {
            let d = list(&devices["all"]).iter().find(|d| key(d) == id).unwrap();
            let label = if card.subtitle.is_some() {
                inventory_title(devices, d)
            } else {
                format!(
                    "{}　入力 {} / 出力 {}",
                    inventory_title(devices, d),
                    card.input.total,
                    card.output.total
                )
            };
            json!({"id":format!("device:{id}"),"name":card.title,"label":label})
        })
        .collect::<Vec<_>>();
    choices.sort_by_cached_key(|item| {
        let rank = match strval(&item["id"]) {
            "device:system:input" => 0,
            "device:system:output" => 1,
            _ => 2,
        };
        (rank, strval(&item["label"]).to_owned())
    });
    choices
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn system_cards_follow_defaults_without_rebinding_or_merging() {
        let mut inv = json!({"all":[
            {"id":"mic","name":"USB","maxInputChannels":1},
            {"id":"system:output","name":"システム出力","maxOutputChannels":2,"resolvedName":"Speaker"},
            {"id":"system:input","name":"システム入力","maxInputChannels":1,"resolvedName":"USB","resolvedId":"mic"}
        ]});
        let choices = picker(&inv);
        assert_eq!(choices[0]["label"], "システム入力（USB）");
        assert_eq!(choices[1]["label"], "システム出力（Speaker）");
        let pins = BTreeMap::from([("device:system:input".into(), "システム入力".into())]);
        let build = |inv: &Value| {
            let (mut nodes, _) = cards(
                &[route("id:mic", "id:system:output")["route"].clone()],
                &Value::Null,
                &Value::Null,
                inv,
            );
            include_pins(&mut nodes, inv, &pins);
            nodes
        };
        let nodes = build(&inv);
        assert_eq!(nodes.len(), 3);
        assert!(nodes["device:system:output"].input.handle.is_none());
        let mic = &nodes["device:system:input"];
        assert!(mic.output.handle.is_none());
        assert_eq!(mic.input.handle.as_deref(), Some("id:system:input"));
        assert_eq!(mic.subtitle.as_deref(), Some("USB"));
        inv["all"][2]["resolvedName"] = json!("Built-in");
        inv["all"][2]["resolvedId"] = json!("internal");
        let updated = build(&inv);
        let next = &updated["device:system:input"];
        assert_eq!(next.subtitle.as_deref(), Some("Built-in"));
        assert_eq!(next.input.handle, mic.input.handle);
        inv["all"][2]["resolvedName"] = Value::Null;
        inv["all"][2]["resolvedId"] = Value::Null;
        inv["all"][2]["unavailable"] = json!(true);
        assert!(!build(&inv)["device:system:input"].online);
        assert_eq!(picker(&inv)[0]["label"], "システム入力（未接続）");
    }
    #[::core::prelude::v1::test]
    fn manual_device_names_never_guess_between_distinct_groups() {
        let devices = json!({"all":[
            {"id":"a","name":"Same","maxInputChannels":1},
            {"id":"b","name":"Same","maxOutputChannels":2},
            {"id":"c","name":"Unique","maxInputChannels":2}
        ]});
        assert_eq!(pinned_key(&devices, "missing:Same"), "missing:Same");
        assert_eq!(
            pinned_key(&devices, "missing:Unavailable"),
            "missing:Unavailable"
        );
        assert_eq!(pinned_key(&devices, "missing:Unique"), "device:c");
        let pins = BTreeMap::from([
            ("missing:Unique".into(), "Unique".into()),
            ("device:c".into(), "Unique".into()),
            ("missing:Second".into(), "Second".into()),
        ]);
        let mut nodes = BTreeMap::new();
        include_pins(&mut nodes, &devices, &pins);
        assert_eq!(nodes.len(), 2);
        assert!(!nodes["missing:Second"].online);
    }
    #[::core::prelude::v1::test]
    fn standalone_usb_pair_is_one_card_with_two_drag_handles() {
        let devices = json!({"all":[
            {"id":"mic","groupId":"usb","name":"Kraken","maxInputChannels":1},
            {"id":"phones","groupId":"usb","name":"Kraken","maxOutputChannels":2}
        ]});
        let choices = picker(&devices);
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0]["id"], "device:usb");
        let mut nodes = BTreeMap::new();
        let pins = BTreeMap::from([("missing:Kraken".into(), "Kraken".into())]);
        include_pins(&mut nodes, &devices, &pins);
        let card = &nodes["device:usb"];
        assert_eq!(card.input.total, 1);
        assert_eq!(card.output.total, 2);
        assert_ne!(card.input.handle, card.output.handle);
        include_pins(&mut nodes, &devices, &pins);
        assert_eq!(nodes.len(), 1);
    }
    #[::core::prelude::v1::test]
    fn capture_is_named_without_leaking_into_hardware_choices() {
        let mut devices = json!({"all":[],"applications":[{"id":"org.player","label":"Player"}]});
        attach_capture(
            &mut devices,
            &json!({"snapshot":{"app_capture":{"alias":"app:selected","bundle_ids":["org.player"]}},"app_capture":{"code":"active"}}),
        );
        let (nodes, _) = cards(
            &[json!({"from":"app:selected","to":"sink","from_channels":[1,2]})],
            &Value::Null,
            &Value::Null,
            &devices,
        );
        assert_eq!(nodes["device:app:selected"].title, "Player");
        assert!(nodes["device:app:selected"].online);
        assert!(list(&devices["all"]).is_empty());
    }
    #[::core::prelude::v1::test]
    fn bare_names_match_only_unique_inventory_entries() {
        let inv = json!({"all":[{"name":"PC音声","id":"A","maxInputChannels":2,"maxOutputChannels":2},
            {"name":"カラオケ","id":"B","maxInputChannels":2,"maxOutputChannels":2},
            {"name":"Kraken","id":"C"},{"name":"Kraken","id":"D"},{"name":"A","id":"E"}]});
        assert!(resolve(&inv, "Kraken").is_none());
        assert!(resolve(&inv, "id:PC音声").is_none());
        assert_eq!(resolve(&inv, "A").unwrap()["id"], "A");
        let routes =
            [json!({"from":"PC音声","to":"カラオケ","from_channels":[1,2],"to_channels":[1,2]})];
        let (nodes, _) = cards(&routes, &Value::Null, &Value::Null, &inv);
        assert_eq!(nodes["device:A"].input.count(), "2/2");
        assert_eq!(nodes["device:B"].output.count(), "2/2");
        let (missing, _) = cards(&routes, &Value::Null, &Value::Null, &Value::Null);
        assert!(missing["missing:PC音声"].output.handle.is_none());
        assert!(missing["missing:カラオケ"].input.handle.is_none());
    }
    #[::core::prelude::v1::test]
    fn duplex_preserves_ids_and_directions() {
        let inv = json!({"all":[
            {"name":"Kraken output","id":"B","groupId":"A","maxOutputChannels":2},
            {"name":"Kraken","id":"A","groupId":"A","maxInputChannels":1},
            {"name":"Kraken","id":"C","maxInputChannels":2,"maxOutputChannels":2}]});
        let graph = json!({"devices":[{"name":"src","device":"id:A","limiter":true},{"name":"dst","device":"id:B"}]});
        let routes = [
            route("src", "C")["route"].clone(),
            json!({"from":"C","to":"dst","from_channels":[1,1],"to_channels":[1,2]}),
        ];
        let (nodes, links) = cards(&routes, &graph, &json!([{"device":"C","id":"fx"}]), &inv);
        assert_eq!(nodes.len(), 2);
        assert_eq!(links[0][0], links[1][1]);
        assert_ne!(links[0][0], links[0][1]);
        let a = &nodes["device:A"];
        assert_eq!(a.title, "Kraken");
        assert!(a.limiter);
        assert_eq!(a.input.handle.as_deref(), Some("src"));
        assert_eq!(a.output.handle.as_deref(), Some("dst"));
        assert_eq!(a.output.count(), "2/2");
        let c = &nodes["device:C"];
        assert_eq!(c.processor.as_deref(), Some("fx"));
        assert_eq!(c.input.count(), "1/2");
        let meters = json!({"meters":[
            {"alias":"C","channel":1,"side":"input","peak":0.4},
            {"alias":"C","channel":2,"side":"input","peak":0.9},
            {"alias":"C","channel":1,"side":"output","peak":0.2}]});
        assert_eq!(c.input.peak(&meters, "input"), 0.4);
        assert_eq!(c.output.peak(&meters, "output"), 0.2);
        let (offline, _) = cards(&routes, &graph, &Value::Null, &Value::Null);
        assert_eq!(offline.len(), 3);
        assert!(!offline["missing:src"].online);
    }
}
