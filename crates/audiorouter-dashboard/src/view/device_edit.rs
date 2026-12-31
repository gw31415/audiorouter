use super::*;
#[cfg(native_forms)]
pub(crate) fn manager_controls(
    data: &Value,
    devices: &Value,
    key: &str,
    links: &group::Links,
) -> Value {
    let mut controls = json!({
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
pub(crate) fn manager_action(data: &Value, controls: &Value) -> Result<ActionSpec, &'static str> {
    if controls["limiter"]["enabled"] == true
        && let Some(action) = context_menu::limit_action(data, controls)
    {
        return Ok(action);
    }
    Err("設定が変わりました。もう一度選択してください。")
}
