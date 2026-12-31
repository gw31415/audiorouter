//! Route processing details. Use the engine's expansion for macro
//! values, nested instance paths, fan-in and compensated latency.
use super::*;
use audiorouter::composite::{Instance, Operation, RATE};

fn input_badge(r: &Value) -> Option<String> {
    let fx = &r["composite"];
    (!fx.is_null()).then(|| format!("FX  {}", fx["id"].as_str().unwrap_or("未確認")))
}

pub(super) fn details(graph: &Value, r: &Value) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(label) = input_badge(r) {
        let count = list(&graph["routes"])
            .iter()
            .filter(|route| route["composite"]["id"] == r["composite"]["id"])
            .count();
        parts.push(summary(&r["composite"], &label, count, false));
    }
    let output = &graph["output_fx"][strval(&r["to"])];
    if !output.is_null() {
        let count = list(&graph["routes"])
            .iter()
            .filter(|route| route["to"] == r["to"])
            .count();
        let label = format!("出力 FX  {}", strval(&output["id"]));
        parts.push(summary(output, &label, count, true));
    }
    (!parts.is_empty()).then(|| parts.join("\n"))
}

pub(super) fn badge(graph: &Value, r: &Value) -> Option<String> {
    let input = input_badge(r);
    match graph["output_fx"][strval(&r["to"])]["id"].as_str() {
        Some(id) => {
            Some(input.map_or_else(|| format!("出力 FX  {id}"), |name| format!("{name} → {id}")))
        }
        None => input,
    }
}

fn summary(fx: &Value, badge: &str, count: usize, output: bool) -> String {
    let invalid = || format!("{badge}　処理内容を確認できません");
    let Ok(fx) = serde_json::from_value::<Instance>(fx.clone()) else {
        return invalid();
    };
    let Ok(plan) = fx.compile() else {
        return invalid();
    };
    let mut lines = vec![
        format!(
            "{badge}　{}  rev.{}",
            fx.definition.id, fx.definition.revision
        ),
        format!(
            "処理遅延  {} フレーム（{:.2} ms）",
            plan.latency,
            plan.latency as f64 * 1000. / RATE as f64
        ),
    ];
    if output {
        lines.push(format!("{count} 本の接続の合流後・リミッター前"));
    } else if count > 1 {
        lines.push(format!("{count} 本の接続で同じ処理結果を共有"));
    }
    if plan.steps.is_empty() {
        lines.push("入力をそのまま出力".into());
    }
    for step in plan.steps {
        let name = step
            .name
            .split_once('/')
            .map_or(step.name.as_str(), |(_, node)| node);
        let operation = match step.operation {
            Operation::Koe([pitch, formant]) => {
                format!("Koe　Pitch {pitch:+} / Formant {formant:+} 半音")
            }
            Operation::Denoise(db) => format!("ノイズ除去 {db:.1} dB"),
            Operation::Gain(gain) => format!("ゲイン {:+.2} dB", 20. * gain.log10()),
            Operation::Mix => format!("ミックス（{} 入力）", step.sources.len()),
        };
        lines.push(format!("{name}　{operation}"));
    }
    lines.join("\n")
}

// JSON from policy scripts can omit defaults that graph.validate fills in.
fn same_instance(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    let instance = |v: &Value| serde_json::from_value::<Instance>(v.clone()).ok();
    instance(a).zip(instance(b)).is_some_and(|(a, b)| a == b)
}

// A channel map alone cannot identify a parallel cable. Confirm that
// validation and preview retained both the ID and the edited wiring.
pub(crate) fn check_routes(request: &Value, validated: &Value) -> Result<(), String> {
    let before = list(&request["routes"]);
    let after = list(&validated["routes"]);
    if before.len() != after.len()
        || before.iter().zip(after).any(|(a, b)| {
            ["from", "to", "from_channels", "to_channels"]
                .iter()
                .any(|k| a[*k] != b[*k])
                || (a["mute"] == true) != (b["mute"] == true)
                || list(&a["nodes"]) != list(&b["nodes"]) && !same_nodes(a, b)
                || (a["id"].is_string() && a["id"] != b["id"])
        })
    {
        return Err("検証中に接続内容が変わりました。もう一度選択してください。".into());
    }
    Ok(())
}

fn same_nodes(a: &Value, b: &Value) -> bool {
    let nodes = |r: &Value| {
        serde_json::from_value::<Vec<audiorouter::composite::Node>>(r["nodes"].clone()).ok()
    };
    nodes(a).zip(nodes(b)).is_some_and(|(a, b)| a == b)
}

// Local device, limiter and channel edits never add/remove/reorder routes.
// Refuse an old daemon's lossy normalization before offering its plan.
pub(crate) fn preserve(base: &Value, next: &Value) -> Result<(), String> {
    for (a, b) in [(base, next), (next, base)] {
        if a["output_fx"].as_object().is_some_and(|effects| {
            effects
                .iter()
                .any(|(to, fx)| !same_instance(fx, &b["output_fx"][to]))
        }) {
            return Err(
                "出力 FX が変わるため適用できません。ルーティングを再確認してください。".into(),
            );
        }
    }
    let a = list(&base["routes"]);
    let b = list(&next["routes"]);
    if a.iter().chain(b).any(|r| !r["composite"].is_null())
        && (a.len() != b.len()
            || a.iter().zip(b).any(|(old, new)| {
                !same_instance(&old["composite"], &new["composite"])
                    || (!old["composite"].is_null()
                        && (old["from"] != new["from"] || old["to"] != new["to"]))
            }))
    {
        return Err(
            "接続の FX が変わるため適用できません。ルーティングを再確認してください。".into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::core::prelude::v1::test;
    #[test]
    fn validation_retains_identity_for_parallel_channel_edits() {
        let row = json!({"from":"a","to":"b","from_channels":[1],"to_channels":[1]});
        let mut edited = json!({"routes":[row,row]});
        edited["routes"][0]["id"] = json!("first");
        edited["routes"][1]["id"] = json!("second");
        edited["routes"][1]["to_channels"] = json!([2]);
        let mut validated = edited.clone();
        check_routes(&edited, &validated).unwrap();
        validated["routes"][1]["id"] = Value::Null;
        assert!(check_routes(&edited, &validated).is_err());
        validated = edited.clone();
        validated["routes"].as_array_mut().unwrap().reverse();
        assert!(check_routes(&edited, &validated).is_err());
        validated["routes"].as_array_mut().unwrap().pop();
        assert!(check_routes(&edited, &validated).is_err());
    }

    fn route_with_fx() -> Value {
        let mut r = route("mic", "call")["route"].take();
        r["composite"] = json!({"id":"voiceA","definition":{
            "schema":1,"id":"voice","revision":3,"rate":48000,
            "inputs":[{"id":"in","channels":1}],"outputs":[{"id":"out","channels":1}],
            "nodes":[{"id":"pitch","plugin":"dev.amas.koe.clap","parameters":{"2":-3.5}}],
            "edges":[{"id":"a","from":["$in","in"],"to":["pitch","0"]},
                     {"id":"b","from":["pitch","0"],"to":["$out","out"]}],
            "controls":[{"id":"shift","unit":"semitone","min":-12,"max":12,"default":0,
                "targets":[{"node":"pitch","param":1,"scale":1,"offset":0}]}]},
            "values":{"shift":4}});
        r
    }
    #[test]
    fn route_details_use_compiled_values_without_changing_dry_labels() {
        let dry = route("mic", "call")["route"].take();
        assert!(badge(&Value::Null, &dry).is_none() && details(&Value::Null, &dry).is_none());
        assert_eq!(
            describe_route(&Value::Null, &dry, &Value::Null),
            "mic（1 ch） → call（1 ch）"
        );
        let r = route_with_fx();
        let mut monitor = r.clone();
        monitor["to"] = json!("monitor");
        let graph = json!({"routes":[r,monitor]});
        let description = details(&graph, &r).unwrap();
        for value in [
            "voiceA",
            "voice  rev.3",
            "88 フレーム",
            "2 本",
            "Koe",
            "Pitch +4",
            "Formant -3.5",
        ] {
            assert!(description.contains(value), "{description}");
        }
    }
    #[test]
    fn output_effects_are_scoped_to_the_destination_and_survive_normalization() {
        let dry = route("mic", "call")["route"].take();
        let graph = json!({"routes":[dry,{"from":"other","to":"call"}],"output_fx":{"call":route_with_fx()["composite"]}});
        let description = details(&graph, &dry).unwrap();
        assert!(description.contains("出力 FX") && description.contains("2 本の接続の合流後"));
        assert!(badge(&graph, &json!({"to":"phones"})).is_none());
        assert!(preserve(&graph, &graph).is_ok());
        let mut changed = graph.clone();
        changed["output_fx"] = json!({});
        assert!(preserve(&graph, &changed).is_err());
    }
    #[test]
    fn mapping_edits_keep_the_whole_instance_and_reject_lossy_roundtrips() {
        let graph = json!({"routes":[route_with_fx()]});
        let mut edited = graph.clone();
        channels::Mapping::Dual.apply(&mut edited["routes"][0]);
        assert!(preserve(&graph, &edited).is_ok());
        let mut normalized = edited.clone();
        let fx =
            serde_json::from_value::<Instance>(edited["routes"][0]["composite"].clone()).unwrap();
        normalized["routes"][0]["composite"] = json!(fx);
        assert!(preserve(&graph, &normalized).is_ok());
        for field in ["id", "definition", "values"] {
            let mut changed = edited.clone();
            changed["routes"][0]["composite"][field] = Value::Null;
            assert!(preserve(&graph, &changed).is_err());
        }
        edited["routes"][0]
            .as_object_mut()
            .unwrap()
            .remove("composite");
        assert!(preserve(&graph, &edited).is_err());
    }
}
