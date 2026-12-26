use serde_json::{Value, json};

/// Derive logical endpoints from the same physical inventory used for routing.
/// Refresh existing logical rows too, including in simulated policy inventories.
pub fn with_system_devices(inventory: &Value) -> Value {
    let mut out = if inventory.is_object() {
        inventory.clone()
    } else {
        json!({ "all":inventory })
    };
    let mut all = out["all"].take().as_array().cloned().unwrap_or_default();
    all.retain(|d| !matches!(d["id"].as_str(), Some("system:input" | "system:output")));
    let mut devices = Vec::new();
    for (id, name, field, default, max, preferred) in [
        (
            "system:input",
            "システム入力",
            "inputs",
            "isDefaultInput",
            "maxInputChannels",
            "preferredInputChannels",
        ),
        (
            "system:output",
            "システム出力",
            "outputs",
            "isDefaultOutput",
            "maxOutputChannels",
            "preferredOutputChannels",
        ),
    ] {
        let matches_direction = |d: &&Value| d[max].as_u64().unwrap_or(0) > 0;
        let target = all
            .iter()
            .filter(matches_direction)
            .find(|d| d[default] == true && d["unavailable"] != true && d["id"].is_string())
            .unwrap_or(&Value::Null);
        let mut row = json!({
            "id":id, "uid":id, "groupId":id, "name":name,
            "resolvedId":target["id"], "resolvedName":target["name"].as_str(),
            "isDefaultInput":false, "isDefaultOutput":false,
            "unavailable":target.is_null(),
            "safeMonitor":field=="outputs" && target["safeMonitor"]==true,
            "maxInputChannels":0,"maxOutputChannels":0,
            "preferredInputChannels":0,"preferredOutputChannels":0,
        });
        row[max] = json!(target[max].as_u64().unwrap_or(0));
        row[preferred] = json!(target[preferred].as_u64().unwrap_or(0));
        let mut side = vec![row.clone()];
        side.extend(all.iter().filter(matches_direction).cloned());
        out[field] = Value::Array(side);
        devices.push(row);
    }
    devices.append(&mut all);
    out["all"] = Value::Array(devices);
    out
}
