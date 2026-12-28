//! Read-only route processing details. Use the engine's expansion for macro
//! values, nested instance paths, fan-in and compensated latency.
use super::*;
use audiorouter::composite::{Instance, Operation, RATE};

pub(super) fn badge(r: &Value) -> Option<String> {
    let fx = &r["composite"];
    (!fx.is_null()).then(|| format!("FX  {}", fx["id"].as_str().unwrap_or("未確認")))
}

pub(super) fn details(graph: &Value, r: &Value) -> Option<String> {
    let badge = badge(r)?;
    let invalid = || Some(format!("{badge}　処理内容を確認できません"));
    let Ok(fx) = serde_json::from_value::<Instance>(r["composite"].clone()) else {
        return invalid();
    };
    let Ok(plan) = fx.compile() else {
        return invalid();
    };
    let count = list(&graph["routes"])
        .iter()
        .filter(|route| route["composite"]["id"] == fx.id)
        .count();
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
    if count > 1 {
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
            Operation::Gain(gain) => format!("ゲイン {:+.2} dB", 20. * gain.log10()),
            Operation::Mix => format!("ミックス（{} 入力）", step.sources.len()),
        };
        lines.push(format!("{name}　{operation}"));
    }
    Some(lines.join("\n"))
}

// JSON from policy scripts can omit defaults that graph.validate fills in.
fn same_instance(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    let instance = |v: &Value| serde_json::from_value::<Instance>(v.clone()).ok();
    instance(a).zip(instance(b)).is_some_and(|(a, b)| a == b)
}

// Local device, limiter and channel edits never add/remove/reorder routes.
// Refuse an old daemon's lossy normalization before offering its plan.
pub(crate) fn preserve(base: &Value, next: &Value) -> Result<(), String> {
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
        return Err("接続の FX が変わるため適用できません。配線を再確認してください。".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::core::prelude::v1::test;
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
        assert!(badge(&dry).is_none() && details(&Value::Null, &dry).is_none());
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
