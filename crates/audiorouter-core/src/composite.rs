//! Compile a single-clock mono subgraph on the control thread. The callback
//! only walks prepared operations, never the user-facing node hierarchy.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub fn linear_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}
impl Node {
    pub fn gain(id: &str, db: f32) -> Self {
        Self {
            id: id.into(),
            builtin: Some("gain".into()),
            gain_db: Some(db),
            plugin: None,
            composite: None,
            parameters: Default::default(),
        }
    }
    pub fn gain_value(&self) -> Result<f32> {
        ensure!(
            valid(&self.id)
                && self.builtin.as_deref() == Some("gain")
                && self.plugin.is_none()
                && self.composite.is_none()
                && self.parameters.is_empty(),
            "invalid Gain device"
        );
        let db = self.gain_db.context("missing Gain value")?;
        ensure!(db.is_finite(), "not a finite number");
        ensure!((-120.0..=24.0).contains(&db), "gain out of range");
        Ok(db)
    }
}

pub const KOE: &str = "dev.amas.koe.clap";
pub const RATE: u32 = 48000;
pub const DENOISE_DELAY: usize = 128;
pub const KOE_DELAY: usize = 88;
fn valid(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub schema: u32,
    pub id: String,
    pub revision: u32,
    pub rate: u32,
    pub inputs: Vec<Port>,
    pub outputs: Vec<Port>,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    #[serde(default)]
    pub controls: Vec<Control>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Port {
    pub id: String,
    pub channels: u16,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    pub builtin: Option<String>,
    pub plugin: Option<String>,
    pub gain_db: Option<f32>,
    #[serde(default)]
    pub parameters: BTreeMap<String, f32>,
    #[serde(default)]
    pub composite: Option<Box<Definition>>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    pub id: String,
    pub from: [String; 2],
    pub to: [String; 2],
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Control {
    pub id: String,
    pub unit: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub targets: Vec<Target>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub node: String,
    pub param: u32,
    pub scale: f32,
    pub offset: f32,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Instance {
    pub id: String,
    pub definition: Definition,
    #[serde(default)]
    pub values: BTreeMap<String, f32>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub steps: Vec<Step>,
    pub result: usize,
    pub latency: usize,
    pub delay_storage: usize,
}
#[derive(Debug, Clone, Serialize)]
pub struct Step {
    pub name: String,
    pub operation: Operation,
    pub sources: Vec<(usize, usize)>,
}
#[derive(Debug, Clone, Serialize)]
pub enum Operation {
    Gain(f32),
    Denoise(f32),
    Mix,
    Koe([f32; 2]),
}
impl Instance {
    pub fn compile(&self) -> Result<Plan> {
        ensure!(valid(&self.id), "invalid instance ID");
        let mut p = Plan {
            steps: vec![],
            result: 0,
            latency: 0,
            delay_storage: 0,
        };
        let mut budget = (256usize, 1024usize);
        (p.result, p.latency) =
            self.definition
                .expand(&self.id, &self.values, &mut p, 0, (0, 0), &mut budget)?;
        Ok(p)
    }
}
impl Definition {
    fn expand(
        &self,
        name: &str,
        values: &BTreeMap<String, f32>,
        plan: &mut Plan,
        depth: usize,
        input: (usize, usize),
        budget: &mut (usize, usize),
    ) -> Result<(usize, usize)> {
        ensure!(
            depth < 8 && self.nodes.len() <= budget.0 && self.edges.len() <= budget.1,
            "composite expansion limit"
        );
        budget.0 -= self.nodes.len();
        budget.1 -= self.edges.len();
        ensure!(
            self.schema == 1 && valid(&self.id) && self.revision > 0 && self.rate == RATE,
            "invalid composite header"
        );
        ensure!(
            self.inputs.len() == 1
                && self.outputs.len() == 1
                && self
                    .inputs
                    .iter()
                    .chain(&self.outputs)
                    .all(|p| valid(&p.id) && p.channels == 1),
            "expected mono input and output"
        );
        let mut ports = BTreeMap::from([
            ("$in", ("", self.inputs[0].id.as_str())),
            ("$out", (self.outputs[0].id.as_str(), "")),
        ]);
        let mut params = BTreeMap::new();
        let mut reductions = BTreeMap::new();
        let mut gains = BTreeMap::new();
        for node in &self.nodes {
            let pair = match (
                node.builtin.as_deref(),
                node.plugin.as_deref(),
                node.composite.as_deref(),
            ) {
                (Some("gain"), None, None) => {
                    gains.insert(&node.id, node.gain_value()?);
                    ("in", "out")
                }
                (Some("denoise"), None, None) => {
                    let db = node.parameters.get("1").copied().unwrap_or(9.);
                    ensure!(
                        node.parameters.keys().all(|k| k == "1") && (0.0..=24.).contains(&db),
                        "invalid noise reduction"
                    );
                    reductions.insert(&node.id, db);
                    ("in", "out")
                }
                (Some("mix"), None, None) => ("in", "out"),
                (None, Some(KOE), None) => {
                    let mut pair = [0.0; 2];
                    for (k, v) in &node.parameters {
                        ensure!(
                            matches!(k.as_str(), "1" | "2") && v.abs() <= 12.0,
                            "invalid Koe parameter"
                        );
                        pair[usize::from(k == "2")] = *v;
                    }
                    params.insert(&node.id, pair);
                    ("0", "0")
                }
                (None, None, Some(d)) if d.inputs.len() == 1 && d.outputs.len() == 1 => {
                    (d.inputs[0].id.as_str(), d.outputs[0].id.as_str())
                }
                _ => bail!("unsupported node {}", node.id),
            };
            ensure!(
                node.gain_db.is_none() || node.builtin.as_deref() == Some("gain"),
                "unexpected gain"
            );
            ensure!(
                node.parameters.is_empty()
                    || node.plugin.is_some()
                    || node.builtin.as_deref() == Some("denoise"),
                "unexpected parameters"
            );
            ensure!(
                valid(&node.id) && ports.insert(&node.id, pair).is_none(),
                "invalid or duplicate node"
            );
        }
        let mut controls = BTreeSet::new();
        let mut targets = BTreeSet::new();
        for c in &self.controls {
            ensure!(
                valid(&c.id)
                    && controls.insert(&c.id)
                    && !c.targets.is_empty()
                    && c.min.is_finite()
                    && c.max.is_finite()
                    && c.min < c.max
                    && matches!(c.unit.as_str(), "semitone" | "dB"),
                "invalid control"
            );
            let val = values.get(&c.id).copied().unwrap_or(c.default);
            ensure!(
                (c.min..=c.max).contains(&val) && (c.min..=c.max).contains(&c.default),
                "control range"
            );
            for t in &c.targets {
                ensure!(
                    matches!(t.param, 1 | 2) && targets.insert((&t.node, t.param)),
                    "duplicate or invalid target"
                );
                let map = |x: f32| x * t.scale + t.offset;
                if let Some(db) = reductions.get_mut(&t.node) {
                    ensure!(
                        c.unit == "dB"
                            && t.param == 1
                            && [c.min, c.max, val]
                                .into_iter()
                                .all(|v| (0.0..=24.).contains(&map(v)))
                            && !self
                                .nodes
                                .iter()
                                .any(|n| n.id == t.node && !n.parameters.is_empty()),
                        "invalid denoise control"
                    );
                    *db = map(val);
                    continue;
                }
                if c.unit == "dB" {
                    ensure!(
                        t.param == 1
                            && [c.min, c.max, val]
                                .into_iter()
                                .all(|x| (-120.0..=24.0).contains(&map(x))),
                        "gain control out of range"
                    );
                    *gains
                        .get_mut(&t.node)
                        .context("gain control requires a gain node")? = map(val);
                    continue;
                }
                let param = params.get_mut(&t.node).context("unknown control target")?;
                ensure!(
                    !self
                        .nodes
                        .iter()
                        .any(|n| n.id == t.node && n.parameters.contains_key(&t.param.to_string())),
                    "controlled parameter has two sources"
                );
                let map = |x: f32| x * t.scale + t.offset;
                ensure!(
                    [c.min, c.max, val]
                        .into_iter()
                        .all(|x| map(x).abs() <= 12.0),
                    "macro out of range"
                );
                param[t.param as usize - 1] = map(val);
            }
        }
        ensure!(
            values.keys().all(|id| controls.contains(id)),
            "unknown control"
        );
        let mut ids = BTreeSet::new();
        let mut inputs: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut used = BTreeSet::new();
        for e in &self.edges {
            let [a, b] = &e.from;
            let [c, d] = &e.to;
            ensure!(
                valid(&e.id)
                    && ids.insert(&e.id)
                    && !b.is_empty()
                    && !d.is_empty()
                    && ports.get(a.as_str()).is_some_and(|p| p.1 == b)
                    && ports.get(c.as_str()).is_some_and(|p| p.0 == d),
                "invalid edge {}",
                e.id
            );
            inputs.entry(c).or_default().push(a);
            used.insert(a);
        }
        let mut done = BTreeMap::from([("$in", input)]);
        while done.len() <= self.nodes.len() {
            let before = done.len();
            for n in &self.nodes {
                let id = n.id.as_str();
                if done.contains_key(id) {
                    continue;
                }
                let sources = inputs.get(id).context("unconnected node")?;
                ensure!(
                    used.contains(&n.id)
                        && (sources.len() == 1 || n.builtin.as_deref() == Some("mix")),
                    "missing output or ambiguous input"
                );
                if !sources.iter().all(|s| done.contains_key(s)) {
                    continue;
                }
                let path = format!("{name}/{id}");
                if let Some(child) = &n.composite {
                    let output = child.expand(
                        &path,
                        &BTreeMap::new(),
                        plan,
                        depth + 1,
                        done[sources[0]],
                        budget,
                    )?;
                    done.insert(id, output);
                    continue;
                }
                let max = sources.iter().map(|s| done[s].1).max().unwrap();
                let mut routes = vec![];
                for s in sources {
                    let (index, latency) = done[s];
                    let pad = max - latency;
                    plan.delay_storage += pad;
                    ensure!(
                        pad <= RATE as usize && plan.delay_storage <= 1024 * 1024,
                        "delay budget exceeded"
                    );
                    routes.push((index, pad));
                }
                let (operation, delay) = if n.plugin.is_some() {
                    (Operation::Koe(params[&n.id]), KOE_DELAY)
                } else if let Some(db) = reductions.get(&n.id) {
                    (Operation::Denoise(*db), DENOISE_DELAY)
                } else if let Some(g) = gains.get(&n.id) {
                    (Operation::Gain(linear_gain(*g)), 0)
                } else {
                    (Operation::Mix, 0)
                };
                plan.steps.push(Step {
                    name: path,
                    operation,
                    sources: routes,
                });
                done.insert(id, (plan.steps.len(), max + delay));
            }
            ensure!(before != done.len(), "cyclic graph");
        }
        let out = inputs.get("$out").context("missing output")?;
        ensure!(out.len() == 1, "use an explicit mix");
        Ok(done[out[0]])
    }
}
