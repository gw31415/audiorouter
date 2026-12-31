use serde_json::{Value, json};

/// Derive logical endpoints from the same physical inventory used for routing.
/// Refresh existing logical rows too, including in simulated policy inventories.
pub fn with_system_devices(inventory: &Value) -> Value {
    // Direction lists are derived below. Keep metadata, but don't duplicate
    // lists we are about to replace or stale logical endpoints.
    let (mut out, rows) = match inventory {
        Value::Object(fields) => {
            let metadata = fields
                .iter()
                .filter(|(key, _)| !matches!(key.as_str(), "all" | "inputs" | "outputs"))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            (Value::Object(metadata), &inventory["all"])
        }
        _ => (json!({}), inventory),
    };
    let all = rows
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| !matches!(d["id"].as_str(), Some("system:input" | "system:output")));
    let mut devices = Vec::with_capacity(rows.as_array().map_or(0, Vec::len) + 2);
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
            .clone()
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
        side.extend(all.clone().filter(matches_direction).cloned());
        out[field] = Value::Array(side);
        devices.push(row);
    }
    devices.extend(all.cloned());
    out["all"] = Value::Array(devices);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_refresh_replaces_derived_lists_and_preserves_metadata() {
        let empty = with_system_devices(&json!([]));
        for bad in [
            Value::Null,
            json!(false),
            json!({}),
            json!({"all":1,"inputs":[1],"outputs":true}),
        ] {
            assert_eq!(with_system_devices(&bad), empty);
        }
        let rows = json!([null,{"id":"system:input"},{"id":"speaker","isDefaultOutput":true,"maxOutputChannels":2},{"id":"system:output"}]);
        let mut expected = with_system_devices(&rows);
        assert_eq!(expected["all"].as_array().unwrap().len(), 4);
        assert_eq!(expected["outputs"][0]["resolvedId"], "speaker");
        assert_eq!(expected["inputs"].as_array().unwrap().len(), 1);
        expected["extra"] = json!({"nested":[1]});
        let stale = json!({"all":rows,"extra":expected["extra"],"inputs":[1],"outputs":[2]});
        assert_eq!(with_system_devices(&stale), expected);
        assert_eq!(with_system_devices(&expected), expected);
    }
}
