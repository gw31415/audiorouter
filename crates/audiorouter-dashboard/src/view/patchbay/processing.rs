// Processing cards join the same device layout, cable targets and selection
// plane. An edge index here is never sent to the daemon as a route index.
use super::*;
#[derive(Default)]
pub(super) struct Wiring {
    pub links: group::Links,
    pub edges: Vec<String>,
    pub routes: Vec<Option<usize>>,
    pub pins: Vec<[String; 2]>,
    pub ports: HashMap<(String, bool), Vec<String>>,
    pub pending: bool,
}
impl Wiring {
    pub fn action(&self, i: usize) -> ActionSpec {
        if self.edges.is_empty() {
            return ActionSpec::Focus(i);
        }
        if let Some(r) = self.routes[i]
            && !self.pending
            && !self.links[i].iter().any(|k| k.starts_with("node:"))
        {
            return ActionSpec::Focus(r);
        }
        ActionSpec::Item("segment", self.edges[i].clone())
    }
    pub fn y(&self, key: &str, source: bool, index: usize, h: f32) -> Option<f32> {
        let ports = self.ports.get(&(key.into(), source))?;
        Some(control_port_y(h, index, ports.len()))
    }
    pub fn wire_y(&self, i: usize, key: &str, source: bool, h: f32) -> Option<f32> {
        let ports = self.ports.get(&(key.into(), source))?;
        let pin = &self.pins[i][usize::from(!source)];
        self.y(key, source, ports.iter().position(|p| p == pin)?, h)
    }
    pub fn project(
        this: &Dashboard,
        cards: &mut BTreeMap<String, group::Card>,
        links: group::Links,
    ) -> Self {
        let mut w = Self {
            links,
            ..Self::default()
        };
        #[cfg(native_forms)]
        if let Some(s) = this.internal.as_ref().filter(|s| s.inline()) {
            let p = s.live.as_ref().unwrap();
            let d = s.edit.root();
            if d.nodes.is_empty() && !s.edit.dirty() {
                return w;
            }
            let base = list(&p.snapshot["routes"]);
            let mut endpoints = HashMap::new();
            for (i, link) in w.links.iter().enumerate() {
                for (side, field, k) in [("$in", "from", 0), ("$out", "to", 1)] {
                    if let Some(r) = base.get(i) {
                        endpoints.insert((side, strval(&r[field]).to_string()), link[k].clone());
                    }
                }
            }
            for v in p.outlets.values() {
                if let Some(uid) = v["uid"].as_str() {
                    cards.remove(&format!("device:coreaudio:{uid}"));
                }
            }
            w.links.clear();
            w.pending = s.edit.dirty() || p.pending;
            for n in &d.nodes {
                let key = format!("node:{}", n.id);
                let class = s.node_class(n);
                let title = this.node_title(n);
                let rows = s.edit.settings(&n.id);
                let val = |i: usize| {
                    rows.get(i)
                        .and_then(|r| r["value"].as_f64())
                        .unwrap_or_default()
                };
                let detail = if class.kind == "denoise" {
                    format!("低減量 {:.1} dB", val(0))
                } else if n.gain_db.is_some() {
                    format!("{:+.1} dB", val(0))
                } else if n.plugin.is_some() {
                    format!("{:+.1} / {:+.1} 半音", val(0), val(1))
                } else if n.composite.is_some() {
                    format!(
                        "{} → {}",
                        n.composite.as_ref().unwrap().inputs.len(),
                        n.composite.as_ref().unwrap().outputs.len()
                    )
                } else {
                    format!(
                        "{} 入力",
                        d.edges.iter().filter(|e| e.to[0] == n.id).count()
                    )
                };
                let mut card = group::Card {
                    online: true,
                    symbol: class.symbol,
                    effect: class.has("Effect"),
                    virtual_device: class.has("Virtual"),
                    public: Some(class.has("Published")),
                    title,
                    subtitle: Some(detail),
                    ..Default::default()
                };
                for source in [false, true] {
                    let pins = if let Some(c) = &n.composite {
                        (if source { &c.outputs } else { &c.inputs })
                            .iter()
                            .map(|p| p.id.clone())
                            .collect::<Vec<_>>()
                    } else {
                        vec![if n.plugin.is_some() {
                            "0".into()
                        } else if source {
                            "out".into()
                        } else {
                            "in".into()
                        }]
                    };
                    let side = if source {
                        &mut card.input
                    } else {
                        &mut card.output
                    };
                    side.total = pins.len() as u64;
                    side.handle = pins.first().map(|id| format!("{key}:{id}"));
                    w.ports.insert((key.clone(), source), pins);
                }
                cards.insert(key, card);
            }
            for e in &d.edges {
                if e.to[0] == "$out" && p.outlets.contains_key(&format!("$out:{}", e.to[1])) {
                    continue;
                }
                let resolve = |pin: &[String; 2]| -> Option<String> {
                    if !pin[0].starts_with('$') {
                        return Some(format!("node:{}", pin[0]));
                    }
                    let alias = p.bindings.get(&format!("{}:{}", pin[0], pin[1]))?;
                    endpoints
                        .get(&(pin[0].as_str(), alias.clone()))
                        .cloned()
                        .or_else(|| {
                            this.device(alias)
                                .map(|v| format!("device:{}", group::key(v)))
                        })
                };
                let (Some(a), Some(b)) = (resolve(&e.from), resolve(&e.to)) else {
                    continue;
                };
                if !cards.contains_key(&a) || !cards.contains_key(&b) {
                    continue;
                }
                let idx =
                    e.id.strip_prefix("route_")
                        .and_then(|i| i.parse::<usize>().ok())
                        .filter(|i| *i < base.len());
                w.links.push([a, b]);
                w.edges.push(e.id.clone());
                w.routes.push(idx);
                w.pins.push([e.from[1].clone(), e.to[1].clone()]);
            }
        }
        w
    }
}
// Lay out newly exposed processing stages from left to right. Longest paths
// determine columns. Device and node positions explicitly set by the user win.
pub(super) fn arrange_nodes(
    links: &group::Links,
    cards: &BTreeMap<String, group::Card>,
    width: f32,
    height: f32,
) -> (Positions, f32) {
    let mut depth = HashMap::<String, usize>::new();
    for _ in 0..cards.len() {
        let old = depth.len();
        for name in cards.keys() {
            if depth.contains_key(name) {
                continue;
            }
            let mut d = 0;
            if links.iter().filter(|l| l[1] == *name).all(|l| {
                depth.get(&l[0]).is_some_and(|n| {
                    d = d.max(n + 1);
                    true
                })
            }) {
                depth.insert(name.clone(), d);
            }
        }
        if depth.len() == old {
            break;
        }
    }
    let last = depth.values().copied().max().unwrap_or(0).max(1);
    let mut cols = vec![Vec::new(); last + 1];
    for key in cards.keys() {
        let i = *depth.get(key).unwrap_or(&0);
        let has_src = links.iter().any(|l| l[1] == *key);
        let has_dst = links.iter().any(|l| l[0] == *key);
        let i = if has_src && !has_dst {
            last
        } else if !has_src && has_dst {
            links
                .iter()
                .filter(|l| l[0] == *key)
                .map(|l| {
                    if links.iter().any(|p| p[0] == l[1]) {
                        *depth.get(&l[1]).unwrap_or(&1)
                    } else {
                        last
                    }
                })
                .min()
                .unwrap_or(1)
                .saturating_sub(1)
        } else {
            i
        };
        cols[i].push(key.clone());
    }
    let card = ((width - 48. - last as f32 * 74.) / (last + 1) as f32).clamp(138., 190.);
    let pitch = ((width - 100. - card) / last as f32).clamp(card + 52., card + 150.);
    let mut out = Positions::new();
    for (x, col) in cols.iter_mut().enumerate() {
        col.sort_by_key(|n| {
            (
                !n.starts_with("node:") && n != "device:system:output",
                !links.iter().any(|l| l[1] == *n),
            )
        });
        for (y, k) in col.iter().enumerate() {
            out.insert(
                k.clone(),
                point(
                    x as f32 * pitch,
                    y as f32 * (height * 0.44).clamp(175., 230.),
                ),
            );
        }
    }
    (out, card)
}

// Return three directly pickable segments through the gap between rows
// when a branch skips a column. Its middle span must clear both cards.
pub(super) fn bypass(
    start: Point<f32>,
    end: Point<f32>,
    a: Point<f32>,
    b: Point<f32>,
    w: f32,
    h: f32,
) -> Option<[Curve; 3]> {
    let span = end.x - start.x;
    if span < w + 52. || (b.y - a.y).abs() < h + 10. {
        return None;
    }
    let lane = (a.y + b.y + h) * 0.5;
    let dx = ((span - w) * 0.25).clamp(14., 55.);
    let left = point(start.x + dx, lane);
    let right = point(end.x - dx, lane);
    Some([
        [
            start,
            point(left.x, start.y),
            point(start.x + dx * 0.32, lane),
            left,
        ],
        [left, left, right, right],
        [
            right,
            point(end.x - dx * 0.32, lane),
            point(right.x, end.y),
            end,
        ],
    ])
}
