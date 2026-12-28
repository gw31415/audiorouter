//! Device identity is supplied by the inventory. Never pair by display name.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

// Registry references are independent of the current HAL enumeration.
pub(crate) fn attach_registry(devices: &mut Value, data: &Value) {
    if !devices.is_object() {
        return;
    }
    // Keep the registry's logical IDs out of hardware pickers. Only status
    // knows which published UID corresponds to each reference in this graph.
    devices["virtual_outputs"] = data["virtual_outputs"].clone();
    devices["virtual_refs"] = data["snapshot"]["virtual_refs"].clone();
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
    let all = list(&devices["all"]);
    if let Some(reference) = list(&devices["virtual_refs"])
        .iter()
        .find(|v| v["id"] == target)
    {
        let uid = reference["uid"].as_str().filter(|uid| !uid.is_empty())?;
        return all
            .iter()
            .find(|d| d["uid"] == uid && system_name(d).is_none());
    }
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
pub(crate) struct Side {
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
pub(crate) struct Card {
    pub title: String,
    pub subtitle: Option<String>,
    pub input: Side,
    pub output: Side,
    pub online: bool,
    pub limiter: bool,
    pub symbol: &'static str,
    pub public: Option<bool>,
    pub effect: bool,
    pub virtual_device: bool,
    pub processor: Option<String>,
    pub capture: Option<String>,
}
impl Card {
    pub(super) fn alias(&self) -> Option<&str> {
        let mut names = self.input.aliases.keys().chain(self.output.aliases.keys());
        let first = names.next()?;
        (!first.contains(':') && names.all(|v| v == first)).then_some(first)
    }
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
pub(crate) type Links = Vec<[String; 2]>;
pub(crate) fn displayed_cards(data: &Value, devices: &Value) -> (BTreeMap<String, Card>, Links) {
    let graph = &data["graph"];
    cards(
        list(&graph["routes"]),
        graph,
        &data["snapshot"]["processors"],
        devices,
    )
}

pub(crate) fn provider_error(reason: &str) -> String {
    if reason.contains("restart AudioRouter") {
        "提供元が更新されました。AudioRouter を終了して再起動してください。".into()
    } else if reason.starts_with("unverified") {
        "提供元の署名を確認できません。アプリのインストール状態を確認してください。".into()
    } else if reason.starts_with("unsupported") {
        "このバージョンの提供元には対応していません。".into()
    } else if reason.starts_with("denied:") {
        "提供元がアクセスを拒否しました。アクセス権を確認してください。".into()
    } else if reason.chars().any(|c| matches!(c,'ぁ'..='ヿ'|'一'..='鿿')) {
        reason.into()
    } else {
        "提供元と通信できません。自動で接続を試みます。".into()
    }
}

pub(crate) fn provider<'a>(devices: &'a Value, uid: &str) -> Option<&'a Value> {
    if uid.is_empty() {
        return None;
    }
    let mut matches = list(&devices["providers"])
        .iter()
        .filter(|p| list(&p["devices"]).iter().any(|d| d["uid"] == uid));
    let p = matches.next()?;
    (matches.next().is_none()
        && list(&p["devices"])
            .iter()
            .filter(|d| d["uid"] == uid)
            .count()
            == 1)
        .then_some(p)
}
pub(crate) fn has_device_settings(devices: &Value, uid: &str) -> bool {
    let Some(p) = provider(devices, uid) else {
        return false;
    };
    #[cfg(target_os = "macos")]
    if crate::signed_ui::allowed(p) {
        return true;
    }
    let Some(d) = list(&p["devices"]).iter().find(|d| d["uid"] == uid) else {
        return false;
    };
    list(&p["kinds"]).iter().any(|k| {
        k["id"].is_string()
            && k["id"] == d["kind"]
            && ((k["update"].is_string()
                && list(&k["settings"])
                    .iter()
                    .any(|f| f["key"].is_string() && f["readonly"] != true))
                || (k["rename"].is_string()
                    && list(&k["createFields"])
                        .iter()
                        .any(|f| f["key"] == "name" && f["readonly"] != true)))
    })
}

// Card identity is also used for routes and limiter shortcuts. Only opening
// the settings window requires an editor for the current snapshot.
#[cfg(target_os = "macos")]
pub(crate) fn has_settings(
    data: &Value,
    devices: &Value,
    links: &Links,
    action: &ActionSpec,
) -> bool {
    match action {
        ActionSpec::DeviceOptions(uid) => has_device_settings(devices, uid),
        ActionSpec::Processor(id) => list(&data["snapshot"]["processors"])
            .iter()
            .find(|p| p["id"] == *id)
            .is_some_and(|p| has_device_settings(devices, strval(&p["uid"]))),
        ActionSpec::Card(key) => {
            !device_edit::editors(data, devices, key, links).is_empty()
                || context_menu::limiter_item(data, devices, key, links, action, &mut json!({}))
                    .is_some_and(|row| row["enabled"] == true)
        }
        _ => false,
    }
}

pub(crate) fn owner_key(p: &Value) -> Value {
    json!([p["id"], p["declarationHash"]])
}
pub(crate) fn bound_provider<'a>(devices: &'a Value, uid: &str, key: &Value) -> Option<&'a Value> {
    provider(devices, uid).filter(|p| owner_key(p) == *key)
}
// Resolve again at release. A title or a system device's current destination
// is never sufficient evidence for opening a registry editor.
pub(crate) fn card_action(
    data: &Value,
    devices: &Value,
    pins: &BTreeMap<String, String>,
    card_key: &str,
) -> Option<ActionSpec> {
    let (mut nodes, _) = displayed_cards(data, devices);
    include_pins(&mut nodes, devices, pins);
    action_for_card(data, devices, card_key, nodes.get(card_key)?)
}

pub(crate) fn action_for_card(
    data: &Value,
    devices: &Value,
    card_key: &str,
    card: &Card,
) -> Option<ActionSpec> {
    if let Some(id) = &card.processor {
        return Some(ActionSpec::Processor(id.clone()));
    }
    let options = || ActionSpec::Card(card_key.to_owned());
    let group = card_key.strip_prefix("device:");
    if matches!(group, Some("system:input" | "system:output")) {
        return Some(options());
    }
    if let Some(id) = &card.capture {
        return Some(ActionSpec::DeviceOptions(id.clone()));
    }
    let uid = group.and_then(|id| id.strip_prefix("coreaudio:"));
    let endpoints = list(&devices["all"]);
    let uid = uid.or_else(|| {
        endpoints
            .iter()
            .find(|d| group == Some(key(d)))
            .and_then(|d| d["uid"].as_str())
    });
    if let Some(uid) = uid
        && provider(devices, uid).is_some()
    {
        return Some(ActionSpec::DeviceOptions(uid.into()));
    }
    let registry = list(&devices["virtual"]);
    let mut matches = registry.iter().filter(|v| {
        let Some(uid_value) = v["uid"].as_str().filter(|s| !s.is_empty()) else {
            return false;
        };
        if let Some(id) = group {
            return uid == Some(uid_value)
                || endpoints
                    .iter()
                    .any(|d| key(d) == id && d["uid"] == uid_value);
        }
        let Some(alias) = card_key.strip_prefix("missing:") else {
            return false;
        };
        let reference = list(&data["graph"]["devices"])
            .iter()
            .find(|d| d["name"] == alias)
            .and_then(|d| d["device"].as_str())
            .unwrap_or(alias);
        list(&devices["virtual_refs"])
            .iter()
            .any(|r| r["id"] == reference && v["id"] == reference && r["uid"] == uid_value)
            || reference.strip_prefix("id:coreaudio:") == Some(uid_value)
    });
    let Some(row) = matches.next() else {
        return Some(options());
    };
    if matches.next().is_some() {
        return Some(options());
    }
    Some(ActionSpec::DeviceOptions(row["uid"].as_str()?.into()))
}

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
                .or_else(|| {
                    let uid = id.strip_prefix("id:coreaudio:")?.trim();
                    (!uid.is_empty()).then(|| format!("device:coreaudio:{uid}"))
                })
                .unwrap_or_else(|| format!("missing:{alias}"));
            let card = cards.entry(group.clone()).or_insert_with(|| Card {
                title: list(&devices["virtual_refs"])
                    .iter()
                    .find(|v| v["id"] == id)
                    .and_then(|v| v["name"].as_str())
                    .unwrap_or(alias)
                    .to_owned(),
                ..Default::default()
            });
            // Registry state overrides any physical fallback carried by a preset.
            let registry = list(&devices["virtual"]);
            let declared = list(&devices["virtual_refs"])
                .iter()
                .find(|v| v["id"] == id);
            let logical = devices["virtual_outputs"][alias]
                .as_str()
                .or_else(|| declared.and_then(|v| v["id"].as_str()));
            let managed = if let Some(logical) = logical {
                registry.iter().find(|v| v["id"] == logical)
            } else {
                dev.and_then(|d| d["uid"].as_str())
                    .and_then(|uid| registry.iter().find(|v| v["uid"] == uid))
            };
            card.limiter |= managed.map_or_else(
                || logical.is_none() && config.is_some_and(|d| d["limiter"] == true),
                |d| d["limiter"] == true,
            );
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
    decorate(&mut cards, devices);
    (cards, links)
}

pub(crate) fn empty_summary<'a>(data: &Value, devices: &'a Value, i: usize) -> Option<&'a str> {
    let graph = &data["graph"];
    let alias = strval(&graph["routes"][i]["from"]);
    let id = list(&graph["devices"])
        .iter()
        .find(|d| d["name"] == alias)
        .and_then(|d| d["device"].as_str())
        .unwrap_or(alias);
    let uid = resolve(devices, id)
        .and_then(|d| d["uid"].as_str())
        .or_else(|| id.strip_prefix("id:coreaudio:"));
    let uid = uid?;
    let p = provider(devices, uid)?;
    let d = list(&p["devices"]).iter().find(|d| d["uid"] == uid)?;
    if p["pending"] == true || p["error"].is_string() || d["display"]["empty"] != true {
        return None;
    }
    d["display"]["summary"].as_str().filter(|s| !s.is_empty())
}

// Registration supplies metadata only. Membership comes from routes and pins.
fn decorate(cards: &mut BTreeMap<String, Card>, devices: &Value) {
    for (key, card) in cards.iter_mut() {
        if key == "device:system:output" {
            card.symbol = "system-out";
        }
        if key == "device:system:input" {
            card.symbol = "system-in";
        }
        if card.processor.is_some() {
            card.effect = true;
            card.virtual_device = true;
        }
        if card.online {
            card.public = Some(true);
        }
        let Some(uid) = key.strip_prefix("device:coreaudio:") else {
            continue;
        };
        if let Some(v) = list(&devices["virtual"]).iter().find(|v| v["uid"] == uid) {
            card.virtual_device = true;
            card.symbol = "mix";
            card.public = Some(v["published"] != false);
            if v["input_only"] == true && card.input.aliases.is_empty() {
                card.input = Default::default();
            }
        }
        if let Some(p) = provider(devices, uid)
            && let Some(d) = list(&p["devices"]).iter().find(|d| d["uid"] == uid)
        {
            let class = audiorouter::device::Device::provided(strval(&p["id"]), uid, &d["values"]);
            card.effect |= class.has("Effect");
            card.virtual_device = class.has("Virtual");
            card.public = Some(
                d["published"]
                    .as_bool()
                    .unwrap_or_else(|| class.has("Published")),
            );
            if class.symbol != "hardware" {
                card.symbol = class.symbol;
            }
            if let Some(name) = d["name"].as_str().filter(|s| !s.is_empty()) {
                card.title = name.into();
            }
            if p["selection"].is_object() && p["transport"] == "service" {
                card.symbol = "capture";
                card.subtitle = Some(
                    if !card.online {
                        "未接続"
                    } else if !strval(&p["error"]).is_empty() {
                        "入力状態を確認できません"
                    } else if p["pending"] == true {
                        "準備中"
                    } else {
                        "設定未確認"
                    }
                    .into(),
                );
            }
        }
    }
    for p in list(&devices["providers"])
        .iter()
        .filter(|p| p["selection"].is_object())
    {
        for g in list(&p["devices"]) {
            if p["pending"] == true || p["error"].is_string() {
                continue;
            }
            let Some(summary) = g["display"]["summary"].as_str() else {
                continue;
            };
            let Some(uid) = g["uid"].as_str() else {
                continue;
            };
            if !provider(devices, uid).is_some_and(|owner| std::ptr::eq(owner, p)) {
                continue;
            }
            let endpoint = list(&devices["all"])
                .iter()
                .find(|d| d["uid"] == uid && system_name(d).is_none());
            let card_key = endpoint
                .map(|d| format!("device:{}", key(d)))
                .unwrap_or_else(|| format!("device:coreaudio:{uid}"));
            let Some(card) = cards.get_mut(&card_key) else {
                continue;
            };
            if let Some(d) = endpoint {
                card.attach(d);
            }
            card.title = strval(&g["name"]).into();
            card.subtitle = Some(if card.online {
                summary.into()
            } else {
                format!("未接続 · {summary}")
            });
            card.capture = Some(uid.into());
        }
    }
}

// A typed name is an offline placeholder. Resolve it only when exactly
// one hardware group matches, even when USB input/output IDs differ.
pub(crate) fn pinned_key(devices: &Value, key_id: &str) -> String {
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

pub(crate) fn include_pins(
    cards: &mut BTreeMap<String, Card>,
    devices: &Value,
    pins: &BTreeMap<String, String>,
) {
    for (id, title) in pins {
        let resolved = pinned_key(devices, id);
        cards.entry(resolved.clone()).or_insert_with(|| {
            let mut card = Card {
                limiter: resolved
                    .strip_prefix("device:coreaudio:")
                    .is_some_and(|uid| {
                        list(&devices["virtual"])
                            .iter()
                            .any(|v| v["uid"] == uid && v["limiter"] == true)
                    }),
                title: title.clone(),
                ..Default::default()
            };
            for d in list(&devices["all"]) {
                if resolved.strip_prefix("device:") == Some(key(d)) {
                    card.attach(d);
                    if let Some(v) = list(&devices["virtual"])
                        .iter()
                        .find(|v| v["uid"].is_string() && v["uid"] == d["uid"])
                    {
                        card.limiter = v["limiter"] == true;
                    }
                }
            }
            card
        });
    }
    decorate(cards, devices);
}

pub(crate) fn picker(devices: &Value) -> Vec<Value> {
    let mut groups = BTreeMap::<&str, Card>::new();
    for d in list(&devices["all"]) {
        if !key(d).is_empty() {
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
    fn attach_fixture(devices: &mut Value, data: &Value) {
        attach_registry(devices, data);
        if data.get("selection_fixture").is_some() {
            devices["providers"] =
                json!([{"selection":{},"devices":data["selection_fixture"]["rows"]}]);
        }
    }

    use super::*;
    #[::core::prelude::v1::test]
    fn settings_require_an_editor_owned_by_the_exact_uid_and_kind() {
        let mut devices = json!({"all":[{"uid":"A"}],"providers":[{
            "panel":"AudioDeviceOptions","devices":[{"uid":"A","kind":"source"}],
            "kinds":[{"id":"source","remove":"delete","createFields":[{"key":"name"}]},
                     {"id":"other","update":"change","settings":[{"key":"channels"}]}]
        }]});
        assert!(!has_device_settings(&devices, "A"));
        devices["providers"][0]["kinds"][0]["rename"] = json!("rename");
        assert!(has_device_settings(&devices, "A"));
        devices["providers"][0]["kinds"][0] =
            json!({"id":"source","update":"change","settings":[]});
        assert!(!has_device_settings(&devices, "A"));
        devices["providers"][0]["kinds"][0]["settings"] = json!([{"key":"level","type":"integer"}]);
        assert!(has_device_settings(&devices, "A"));
        let p = devices["providers"][0].clone();
        devices["providers"] = json!([p, p]);
        assert!(!has_device_settings(&devices, "A"));
        devices["providers"] = json!([]);
        assert!(!has_device_settings(&devices, "A"));
    }

    #[::core::prelude::v1::test]
    fn open_panel_never_changes_owners_on_duplicate_or_replaced_uid() {
        let a = json!({"id":"a","declarationHash":"A","devices":[{"uid":"U","name":"Same"}]});
        let b = json!({"id":"b","declarationHash":"B","devices":[{"uid":"U","name":"Same"}]});
        let key = owner_key(&a);
        assert!(bound_provider(&json!({"providers":[a]}), "U", &key).is_some());
        for rows in [
            json!([a, b]),
            json!([b]),
            json!([{"id":"a","declarationHash":"B","devices":a["devices"]}]),
            json!([{"id":"a","declarationHash":"A","devices":[a["devices"][0],a["devices"][0]]}]),
        ] {
            assert!(bound_provider(&json!({"providers":rows}), "U", &key).is_none());
        }
    }
    #[::core::prelude::v1::test]
    fn registration_does_not_create_cards_or_redirect_missing_uids() {
        let mut data = json!({"selection_fixture":{"rows":[{"uid":"1","name":"Same","display":{"empty":true,"summary":"未選択"}},{"uid":"2","name":"Same","display":{"empty":false,"summary":"X"}}]}});
        let mut devices = json!({"all":[{"id":"coreaudio:2","uid":"2","name":"Same"}]});
        attach_fixture(&mut devices, &data);
        assert!(displayed_cards(&data, &devices).0.is_empty());
        data["graph"] = json!({"devices":[{"name":"src","device":"id:coreaudio:1"}],"routes":[{"from":"src","to":"sink"}]});
        assert!(empty_summary(&data, &devices, 0).is_some());
        let (cards, links) = displayed_cards(&data, &devices);
        assert_eq!(links[0][0], "device:coreaudio:1");
        assert!(!cards.contains_key("device:coreaudio:2"));
        assert_eq!(
            cards["device:coreaudio:1"].subtitle.as_deref(),
            Some("未接続 · 未選択")
        );
        data["selection_fixture"] = Value::Null;
        attach_fixture(&mut devices, &data);
        assert_eq!(displayed_cards(&data, &devices).1, links);
        assert!(!empty_summary(&data, &devices, 0).is_some());
    }
    #[::core::prelude::v1::test]
    fn declared_uid_resolves_without_title_or_provider_branches() {
        let key = "device:coreaudio:net.example.fixture";
        let pins = BTreeMap::from([(key.into(), "名前".into())]);
        let external = json!({"id":"net.example","transport":"helper","devices":[{"uid":"net.example.fixture","name":"Renamed"}]});
        let mut d = json!({"providers":[external]});
        assert!(
            matches!(card_action(&json!({}),&d,&pins,key),Some(ActionSpec::DeviceOptions(uid)) if uid=="net.example.fixture")
        );
        d["providers"] = json!([external, external]);
        assert!(provider(&d, "net.example.fixture").is_none());
        assert!(provider(&d, "Renamed").is_none());
    }
    #[::core::prelude::v1::test]
    fn card_clicks_track_identity_not_names_or_system_destinations() {
        let mut devices = json!({"all":[
            {"id":"physical","name":"Same","uid":"hardware","maxInputChannels":1},
            {"id":"system:output","resolvedId":"coreaudio:v","uid":"v","maxOutputChannels":2}
        ],"virtual":[{"id":"bus","name":"Same","uid":"v","channels":2}]});
        let data = json!({"graph":{"routes":[{"from":"physical","to":"system:output"},{"from":"bus","to":"fx"}]},
            "snapshot":{"virtual_refs":[{"id":"bus","uid":"v"}],"processors":[{"id":"koe","device":"fx"}]}});
        attach_fixture(&mut devices, &data);
        let pins = BTreeMap::from([
            ("device:coreaudio:v".into(), "Old".into()),
            ("missing:Unknown".into(), "Unknown".into()),
        ]);
        let click = |k| card_action(&data, &devices, &pins, k);
        for k in ["device:physical", "device:system:output", "missing:Unknown"] {
            assert!(matches!(click(k),Some(ActionSpec::Card(id)) if id==k));
        }
        for k in ["device:coreaudio:v", "missing:bus"] {
            assert!(matches!(click(k),Some(ActionSpec::DeviceOptions(uid)) if uid=="v"));
        }
        assert!(matches!(click("missing:fx"),Some(ActionSpec::Processor(id)) if id=="koe"));
        assert!(click("device:gone").is_none());
    }

    #[::core::prelude::v1::test]
    fn group_is_a_single_input_even_before_connecting_it() {
        let mut data = json!({"selection_fixture":{"rows":[{"id":"bus","uid":"v","name":"アプリ音声","display":{"empty":false,"summary":"Player"}}]}});
        let mut devices = json!({"all":[{"id":"coreaudio:v","uid":"v","name":"アプリ音声","maxInputChannels":2},{"id":"wet","uid":"W","name":"AU WET","maxOutputChannels":2}]});
        attach_fixture(&mut devices, &data);
        let pins = BTreeMap::from([("device:coreaudio:v".into(), "Old".into())]);
        assert!(displayed_cards(&data, &devices).0.is_empty());
        for connected in [false, true] {
            if connected {
                data["graph"] = json!({"routes":[{"from":"id:coreaudio:v","to":"id:wet","from_channels":[1,2],"to_channels":[1,2]}]});
            }
            let (mut nodes, links) = displayed_cards(&data, &devices);
            include_pins(&mut nodes, &devices, &pins);
            assert_eq!(nodes.len(), 1 + usize::from(connected));
            assert_eq!(links.len(), usize::from(connected));
            let input = &nodes["device:coreaudio:v"];
            assert_eq!(input.title, "アプリ音声");
            assert_eq!(input.subtitle.as_deref(), Some("Player"));
            assert_eq!(input.input.handle.as_deref(), Some("id:coreaudio:v"));
            assert!(input.output.handle.is_none());
            assert!(
                matches!(card_action(&data,&devices,&pins,"device:coreaudio:v"),Some(ActionSpec::DeviceOptions(id)) if id=="v")
            );
        }
        data["selection_fixture"]["rows"][0]["name"] = json!("配信用");
        devices["all"].as_array_mut().unwrap().remove(0);
        attach_fixture(&mut devices, &data);
        let (nodes, links) = displayed_cards(&data, &devices);
        assert_eq!(nodes.len(), 2);
        assert_eq!(links[0][0], "device:coreaudio:v");
        assert_eq!(nodes["device:coreaudio:v"].title, "配信用");
        assert!(!nodes["device:coreaudio:v"].online);
    }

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
    #[::core::prelude::v1::test]
    fn virtual_ids_resolve_only_to_the_registered_uid() {
        let mut devices = json!({"all":[
            {"id":"other","name":"stream","uid":"unrelated"},
            {"id":"mix","name":"Renamed","uid":"published"}
        ]});
        attach_registry(
            &mut devices,
            &json!({"snapshot":{"virtual_refs":[{"id":"stream","uid":"published"}]}}),
        );
        assert_eq!(resolve(&devices, "stream").unwrap()["name"], "Renamed");
        assert_eq!(resolve(&devices, "id:other").unwrap()["uid"], "unrelated");
        devices["all"].as_array_mut().unwrap().pop();
        assert!(resolve(&devices, "stream").is_none());
        attach_registry(
            &mut devices,
            &json!({"snapshot":{"virtual_refs":[{"id":"stream","missing":true}]}}),
        );
        assert!(resolve(&devices, "stream").is_none());
    }

    #[::core::prelude::v1::test]
    fn limiter_virtual_card_uses_registry_even_when_pinned_or_renamed() {
        let mut devices = json!({"virtual_outputs":{"out":"mix"},"virtual":[{"id":"mix","uid":"pub","limiter":false}],
        "all":[{"id":"system:output","uid":"system:output","resolvedId":"coreaudio:pub"},{"id":"coreaudio:pub","uid":"pub","name":"Renamed"}]});
        let graph = json!({"devices":[{"name":"out","device":"system:output","limiter":true}]});
        let routes = [json!({"from":"id:coreaudio:pub","to":"out"})];
        let (before, _) = cards(&routes, &graph, &Value::Null, &devices);
        assert!(!before["device:system:output"].limiter);
        devices["virtual"][0]["limiter"] = json!(true);
        let (after, _) = cards(&routes, &graph, &Value::Null, &devices);
        assert!(after["device:system:output"].limiter);
        assert!(after["device:coreaudio:pub"].limiter);
        let mut pins = BTreeMap::new();
        include_pins(
            &mut pins,
            &devices,
            &BTreeMap::from([("device:coreaudio:pub".into(), "Old".into())]),
        );
        assert!(pins["device:coreaudio:pub"].limiter);
        assert_eq!(pins["device:coreaudio:pub"].title, "Renamed");
    }
}
