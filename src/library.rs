//! Shared validation for the editor, source API and offline CLI.
use crate::composite::{Definition, Instance};
use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};

pub const EXAMPLE: &str = include_str!("../design/graph/voice.toml");

pub fn parse(source: &str) -> Result<Definition> {
    ensure!(source.len() <= 512 * 1024, "definition too large");
    let definition: Definition = toml::from_str(source)?;
    let fx = Instance {
        id: definition.id.clone(),
        definition,
        values: Default::default(),
    };
    fx.compile()?;
    Ok(fx.definition)
}
pub fn digest(source: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(source.as_bytes()))
}
pub fn path(d: &Definition) -> String {
    format!("composites/{}-{}.toml", d.id, d.revision)
}

/// A patchbay device can expose several boundary pins, while the FX slot
/// still accepts only a single input and output. The validation harness
/// joins boundary signals only on a copy, never in the stored or live graph.
pub fn parse_device(source: &str) -> Result<Definition> {
    ensure!(source.len() <= 512 * 1024, "definition too large");
    let d: Definition = toml::from_str(source)?;
    validate_device(&d)?;
    Ok(d)
}
pub fn validate_device(d: &Definition) -> Result<()> {
    use crate::composite::{Edge, Node};
    use std::collections::BTreeSet;
    let mut check = d.clone();
    if d.inputs.len() != 1 || d.outputs.len() != 1 {
        for pins in [&d.inputs, &d.outputs] {
            let mut seen = BTreeSet::new();
            ensure!(
                !pins.is_empty()
                    && pins.iter().all(|p| p.channels == 1
                        && (1..=64).contains(&p.id.len())
                        && p.id
                            .bytes()
                            .all(|v| v.is_ascii_alphanumeric() || matches!(v, b'_' | b'-'))
                        && seen.insert(&p.id)),
                "invalid device boundary"
            );
        }
        let unique = (0..)
            .map(|i| format!("validation_{i}"))
            .find(|k| !d.nodes.iter().any(|n| n.id == *k) && !d.edges.iter().any(|e| e.id == *k))
            .unwrap();
        check.inputs.truncate(1);
        check.outputs.truncate(1);
        let mut inputs = BTreeSet::new();
        let mut outputs = BTreeSet::new();
        for (e, original) in check.edges.iter_mut().zip(&d.edges) {
            if e.from[0] == "$in" {
                ensure!(d.inputs.iter().any(|p| p.id == e.from[1]), "unknown input");
                inputs.insert(&original.from[1]);
                e.from[1] = d.inputs[0].id.clone();
            }
            if e.to[0] == "$out" {
                ensure!(
                    d.outputs.iter().any(|p| p.id == e.to[1]) && outputs.insert(&original.to[1]),
                    "unknown or ambiguous output"
                );
                e.to = [unique.clone(), "in".into()];
            }
        }
        ensure!(
            inputs.len() == d.inputs.len() && outputs.len() == d.outputs.len(),
            "unconnected boundary"
        );
        check.nodes.push(Node {
            id: unique.clone(),
            builtin: Some("mix".into()),
            plugin: None,
            gain_db: None,
            parameters: Default::default(),
            composite: None,
        });
        check.edges.push(Edge {
            id: unique.clone(),
            from: [unique, "out".into()],
            to: ["$out".into(), d.outputs[0].id.clone()],
        });
    }
    Instance {
        id: d.id.clone(),
        definition: check,
        values: Default::default(),
    }
    .compile()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composite::Operation;
    use audiorouter_core::{
        Config,
        api_types::{DashboardConfig, stringify_dashboard_config},
        validate_config,
    };
    use serde_json::json;

    #[test]
    fn gain_macro_validates_full_mapping_and_renders_effective_value() {
        let mut d = parse(EXAMPLE).unwrap();
        let c = &mut d.controls[0];
        c.unit = "dB".into();
        c.targets[0].node = "trim".into();
        let mut i = Instance {
            id: "one".into(),
            definition: d,
            values: [("pitch".to_owned(), -6.)].into(),
        };
        let plan = i.compile().unwrap();
        assert!(
            matches!(plan.steps[0].operation,Operation::Gain(x) if (x-0.5011872).abs()<0.00001)
        );
        i.definition.controls[0].targets[0].scale = 4.;
        assert!(i.compile().is_err());
    }

    #[test]
    fn both_placements_round_trip_and_aliases_cannot_bypass_fx() {
        let d = parse(EXAMPLE).unwrap();
        let graph = json!({"routes":[{"from":"mic","to":"out","from_channels":[1],"to_channels":[1],"composite":{"id":"mic_fx","definition":d}}],
            "output_fx":{"out":{"id":"post","definition":d}}});
        let model: DashboardConfig = serde_json::from_value(graph.clone()).unwrap();
        let cfg: Config = toml::from_str(&stringify_dashboard_config(&model).unwrap()).unwrap();
        assert_eq!(cfg.output_fx["out"].id, "post");
        assert_eq!(cfg.routes[0].composite.as_deref().unwrap().id, "mic_fx");
        validate_config(cfg).unwrap();
        let reject = |v| assert!(validate_config(serde_json::from_value(v).unwrap()).is_err());
        let mut g = graph.clone();
        g["output_fx"]["out"]["id"] = json!("mic_fx");
        reject(g);
        let mut g = graph.clone();
        g["engine"] = json!({"sample_rate":44100});
        reject(g);
        let mut g = graph.clone();
        g["routes"] = json!([]);
        reject(g);
        let mut g = graph;
        g["devices"] = json!([{"name":"copy","device":"mic"}]);
        g["routes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"from":"copy","to":"out","from_channels":[1],"to_channels":[1]}));
        reject(g);
    }
}
