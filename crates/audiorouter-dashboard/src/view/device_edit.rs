//! Edits to one alias can affect both sides of several routes on a grouped card.
use super::*;

fn physical(devices: &Value, d: &Value) -> bool {
    let uid = strval(&d["uid"]);
    d["physical"] == true
        && d["unavailable"] != true
        && group::system_name(d).is_none()
        && !uid.is_empty()
        && !strval(&d["id"]).is_empty()
        && !list(&devices["virtual"]).iter().any(|v| v["uid"] == uid)
        && list(&devices["all"])
            .iter()
            .filter(|p| p["id"] == d["id"] || p["uid"] == uid)
            .count()
            == 1
}

pub(super) fn editors(
    data: &Value,
    devices: &Value,
    key: &str,
    links: &group::Links,
) -> Vec<Value> {
    let s = &data["snapshot"];
    let graph = &data["graph"];
    if data["has_draft"] != false
        || !data["inventory_generation"].is_u64()
        || !s["selection_generation"].is_u64()
        || (s["static_graph"] != true && s["selection"]["manual"] != true)
        || !list(&s["processors"]).is_empty()
        || !list(&graph["virtual_devices"]).is_empty()
        || data["virtual_outputs"]
            .as_object()
            .is_some_and(|v| !v.is_empty())
    {
        return vec![];
    }
    list(&graph["devices"]).iter().filter_map(|d| {
        let alias = d["name"].as_str()?;
        let reference = d["device"].as_str()?;
        let current = group::resolve(devices,reference)?;
        if !physical(devices,current) {return None;}
        let mut affected = vec![];
        let mut required = [0_u64;2];
        for (i,r) in list(&graph["routes"]).iter().enumerate() {
            if r["from"] != alias && r["to"] != alias {continue;}
            affected.push(i+1);
            for (j,(side,channels)) in [("from","from_channels"),("to","to_channels")].into_iter().enumerate(){
                if r[side] == alias {
                    if links.get(i)?[j] != key {return None;}
                    required[j] = required[j].max(list(&r[channels]).iter().filter_map(Value::as_u64).max()?);
                }
            }
        }
        if affected.is_empty(){return None;}
        let compatible = |p:&Value| p["maxInputChannels"].as_u64().unwrap_or(0)>=required[0] && p["maxOutputChannels"].as_u64().unwrap_or(0)>=required[1];
        if !compatible(current){return None;}
        let mut choices = vec![json!({"label":format!("現在の参照を維持　{reference}"),"value":reference,"uid":current["uid"]})];
        for p in list(&devices["all"]) {
            if !physical(devices,p) || !compatible(p){continue;}
            let value = format!("id:{}",strval(&p["id"]));
            if value==reference || list(&graph["devices"]).iter().any(|other| other["name"]!=alias && group::resolve(devices,strval(&other["device"]))==Some(p)){continue;}
            choices.push(json!({"label":format!("{}　{value}",inventory_title(devices,p)),"value":value,"uid":p["uid"]}));
        }
        Some(json!({"alias":alias,"choices":choices,"affected":affected,"output":required[1]>0,"limiter":d["limiter"]==true}))
    }).collect()
}

#[cfg(native_forms)]
pub(crate) fn manager_controls(
    data: &Value,
    devices: &Value,
    key: &str,
    links: &group::Links,
) -> Value {
    let mut controls = json!({"editors":editors(data, devices, key, links),
        "inventory":data["inventory_generation"],"selection":data["snapshot"]["selection_generation"]});
    if let Some(row) = context_menu::limiter_item(
        data,
        devices,
        key,
        links,
        &ActionSpec::Card(key.into()),
        &mut controls,
    ) && row["enabled"] == true
    {
        controls["limiter"] = row;
    }
    controls
}

#[cfg(native_forms)]
pub(crate) fn manager_action(
    data: &Value,
    devices: &Value,
    controls: &Value,
    event: &Value,
) -> Result<ActionSpec, &'static str> {
    if event["editor"].is_object() {
        return change(data, devices, controls, event).map(|args| call("graph.apply", args));
    }
    if controls["limiter"]["enabled"] == true
        && let Some(action) = context_menu::limit_action(data, controls)
    {
        return Ok(action);
    }
    Err("設定が変わりました。もう一度選択してください。")
}

pub(super) fn change(
    data: &Value,
    devices: &Value,
    state: &Value,
    event: &Value,
) -> Result<Value, &'static str> {
    let model = &event["editor"];
    if !list(&state["editors"]).contains(model) {
        return Err("機器が変わりました。もう一度選択してください。");
    }
    let choice = event["choice"]
        .as_u64()
        .and_then(|i| list(&model["choices"]).get(i as usize))
        .ok_or("参照先を選んでください。")?;
    let alias = strval(&model["alias"]);
    let new = strval(&event["alias"]).trim();
    let mut graph = data["graph"].clone();
    if new != alias
        && (new.is_empty()
            || new.len() > 127
            || new.chars().any(char::is_control)
            || ["system:", "id:"].iter().any(|p| new.starts_with(p))
            || [&graph["devices"], &devices["all"], &devices["virtual"]]
                .iter()
                .any(|v| list(v).iter().any(|d| d["name"] == new || d["id"] == new)))
    {
        return Err("別名には重複や予約名を避け、127バイト以内の名前を入力してください。");
    }
    let d = graph["devices"]
        .as_array_mut()
        .and_then(|ds| ds.iter_mut().find(|d| d["name"] == alias))
        .ok_or("機器が見つかりません。")?;
    d["name"] = json!(new);
    d["device"] = choice["value"].clone();
    if model["output"] == true {
        d["limiter"] = json!(
            event["limiter"]
                .as_bool()
                .ok_or("LIM を確認してください。")?
        );
    }
    let lim = if model["output"] != true {
        ""
    } else if d["limiter"] == true {
        "　LIM オン"
    } else {
        "　LIM オフ"
    };
    for r in graph["routes"].as_array_mut().ok_or("配線がありません。")? {
        for k in ["from", "to"] {
            if r[k] == alias {
                r[k] = json!(new);
            }
        }
    }
    if graph == data["graph"] {
        return Err("変更はありません。");
    }
    let summary = format!(
        "別名　{alias} → {new}{lim}\n参照先　{} → {}\n関連する全 {} 接続が対象です。手動配線に切り替え、プリセット・シーンとの連動を解除します。元の設定ファイルと起動設定は変更しません。残すには「ファイル → 別名で保存…」を選びます。",
        strval(&model["choices"][0]["uid"]),
        strval(&choice["label"]),
        list(&model["affected"]).len()
    );
    Ok(
        json!({"graph":graph,"inventory_generation":data["inventory_generation"],"selection_generation":data["snapshot"]["selection_generation"],"_device_edit":{"base":data["graph"],"summary":summary}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (Value, Value, group::Links) {
        let graph = json!({"devices":[{"name":"mic","device":"id:a","limiter":false},{"name":"monitor","device":"id:b","limiter":true}],"routes":[{"from":"mic","to":"monitor","from_channels":[1],"to_channels":[1]},{"from":"mic","to":"monitor","from_channels":[1],"to_channels":[2]}]});
        let data = json!({"graph":graph,"inventory_generation":3,"has_draft":false,"snapshot":{"static_graph":true,"selection_generation":4}});
        let devices = json!({"all":[{"id":"a","uid":"A","physical":true,"maxInputChannels":1},{"id":"b","uid":"B","physical":true,"maxOutputChannels":2,"name":"DAC"},{"id":"c","uid":"C","physical":true,"maxOutputChannels":2,"name":"DAC"},{"id":"d","uid":"D","physical":true,"maxOutputChannels":1},{"id":"e","uid":"E","physical":false,"maxOutputChannels":2}]});
        (data, devices, vec![["a".into(), "b".into()]; 2])
    }
    #[::core::prelude::v1::test]
    fn updates_all_routes_by_alias_and_only_compatible_physical_id() {
        let (data, dev, links) = fixture();
        let models = editors(&data, &dev, "b", &links);
        assert_eq!(list(&models[0]["choices"]).len(), 2);
        let state = json!({"editors":models});
        let mut event = json!({"editor":models[0],"alias":"desk","choice":1,"limiter":false});
        let args = change(&data, &dev, &state, &event).unwrap();
        assert_eq!(
            args["graph"]["devices"][1],
            json!({"device":"id:c","name":"desk","limiter":false})
        );
        assert!(
            list(&args["graph"]["routes"])
                .iter()
                .all(|r| r["to"] == "desk" && r["from"] == "mic")
        );
        event["alias"] = json!("mic");
        assert!(change(&data, &dev, &state, &event).is_err());
        assert!(change(&data, &dev, &json!({}), &event).is_err());
        assert_eq!(editors(&data, &dev, "a", &links)[0]["output"], false);
        assert!(group::has_settings(
            &data,
            &dev,
            &links,
            &ActionSpec::Card("a".into())
        ));
    }
    #[::core::prelude::v1::test]
    fn protects_managed_dynamic_draft_and_ambiguous_devices() {
        let (mut data, dev, links) = fixture();
        for (key, value) in [("processors", json!([{}])), ("static_graph", json!(false))] {
            let mut test = data.clone();
            test["snapshot"][key] = value;
            assert!(editors(&test, &dev, "b", &links).is_empty());
        }
        data["has_draft"] = json!(true);
        assert!(editors(&data, &dev, "b", &links).is_empty());
        data["has_draft"] = json!(false);
        data["graph"]["devices"][1]["device"] = json!("DAC");
        assert!(editors(&data, &dev, "b", &links).is_empty());
    }
}
