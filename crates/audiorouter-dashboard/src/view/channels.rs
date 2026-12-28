//! Typed connection editor. A new connection goes into the daemon's draft;
//! an existing one previews a graph override before the user accepts it.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Hash)]
pub(crate) enum Mapping {
    Mono,
    Dual,
    Stereo,
}
impl Mapping {
    pub(super) fn available(inputs: usize, outputs: usize) -> &'static [Self] {
        use Mapping::*;
        if outputs == 1 {
            &[Mono]
        } else if inputs == 1 {
            &[Mono, Dual]
        } else {
            &[Mono, Dual, Stereo]
        }
    }
    fn default_for(inputs: usize, outputs: usize) -> Self {
        if inputs == 0 || outputs == 0 {
            return Self::Mono;
        }
        *Self::available(inputs, outputs)
            .last()
            .unwrap_or(&Self::Mono)
    }
    pub(super) fn apply(self, r: &mut Value) {
        let (a, b) = match self {
            Self::Mono => (json!([1]), json!([1])),
            Self::Dual => (json!([1, 1]), json!([1, 2])),
            Self::Stereo => (json!([1, 2]), json!([1, 2])),
        };
        r["from_channels"] = a;
        r["to_channels"] = b;
    }
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Mono => "モノラル",
            Self::Dual => "左右に複製",
            Self::Stereo => "ステレオ",
        }
    }
}

#[derive(Clone)]
pub(crate) struct Editor {
    pub(super) index: Option<usize>,
    pub(super) route: Value,
    pub(super) revision: Value,
    pub(super) selection: Value,
    pub(super) inventory: Value,
    pub(super) start: [usize; 2],
}
#[derive(Clone, Hash)]
pub(crate) enum Change {
    Toggle(usize, usize),
    Map(Mapping),
    Page(usize, usize),
    Submit,
}
pub(super) fn pairs(r: &Value) -> impl Iterator<Item = (usize, usize)> + '_ {
    list(&r["from_channels"])
        .iter()
        .zip(list(&r["to_channels"]))
        .filter_map(|(a, b)| Some((a.as_u64()? as usize, b.as_u64()? as usize)))
}
fn toggle(r: &mut Value, a: usize, b: usize) {
    let hit = pairs(r).position(|p| p == (a, b));
    for (key, value) in [("from_channels", a), ("to_channels", b)] {
        if let Some(ch) = r[key].as_array_mut() {
            if let Some(i) = hit {
                ch.remove(i);
            } else {
                ch.push(json!(value))
            }
        }
    }
}
pub(super) const PAGE: usize = 6;
const LIMIT: usize = 4096;

// The Luau contract uses ordered, one-based [input,output] pairs. Convert
// only at the boundary so manual routes and parameter forms share the grid.
#[derive(Clone)]
pub(crate) struct Matrix {
    pub(super) route: Value,
    pub(super) sizes: [usize; 2],
    pub(super) start: [usize; 2],
    pub label: String,
}
impl Matrix {
    pub(crate) fn new(f: &Value) -> Option<Self> {
        if f["type"] != "matrix" || f["enabled"] == false || f["locked"] == true {
            return None;
        }
        let channel = |v: &Value| {
            let n = v.as_f64()?;
            (n.fract() == 0. && (1.0..=LIMIT as f64).contains(&n)).then_some(n as usize)
        };
        let dim = |key: &str| {
            if f[key].is_null() {
                Some(LIMIT)
            } else {
                channel(&f[key])
            }
        };
        let sizes = [dim("input_channels")?, dim("output_channels")?];
        let mut from = Vec::new();
        let mut to = Vec::new();
        let values = list(&f["value"]);
        if !(1..=LIMIT).contains(&values.len()) {
            return None;
        }
        for p in values {
            let [a, b] = list(p) else { return None };
            let (a, b) = (channel(a)?, channel(b)?);
            if a > sizes[0] || b > sizes[1] {
                return None;
            }
            from.push(a);
            to.push(b);
        }
        let start = [(from[0] - 1) / PAGE * PAGE, (to[0] - 1) / PAGE * PAGE];
        Some(Self {
            route: json!({"from_channels":from,"to_channels":to}),
            sizes,
            start,
            label: strval(&f["label"]).to_owned(),
        })
    }
    pub(crate) fn change(&mut self, change: Change) -> Result<(), &'static str> {
        let [rows, columns] = self.sizes;
        match change {
            Change::Toggle(a, b) if (1..=rows).contains(&a) && (1..=columns).contains(&b) => {
                if list(&self.route["from_channels"]).len() >= LIMIT
                    && !pairs(&self.route).any(|p| p == (a, b))
                {
                    return Err("割り当ては最大 4096 件です。");
                }
                toggle(&mut self.route, a, b);
            }
            Change::Map(mapping) if Mapping::available(rows, columns).contains(&mapping) => {
                mapping.apply(&mut self.route);
                self.start = [0, 0];
            }
            Change::Page(side, n) if side < 2 && n < self.sizes[side] => self.start[side] = n,
            _ => return Err("割り当て範囲を確認してください。"),
        }
        Ok(())
    }
    pub(crate) fn value(&self) -> Result<Value, &'static str> {
        if pairs(&self.route).next().is_none() {
            return Err("チャンネルを選択してください。");
        }
        Ok(Value::Array(
            pairs(&self.route).map(|(a, b)| json!([a, b])).collect(),
        ))
    }
}
impl Dashboard {
    pub(super) fn counts(&self, r: &Value) -> [usize; 2] {
        let mut counts =
            [("from", "maxInputChannels"), ("to", "maxOutputChannels")].map(|(k, side)| {
                self.device(strval(&r[k]))
                    .and_then(|d| d[side].as_u64())
                    .unwrap_or_default() as usize
            });
        if !r["composite"].is_null() {
            counts[0] = 1;
        }
        counts
    }
    pub(crate) fn connect(&mut self, from: String, to: String) {
        let mut r = route(&from, &to)["route"].take();
        let [a, b] = self.counts(&r);
        Mapping::default_for(a, b).apply(&mut r);
        self.matrix = Some(Editor {
            index: None,
            route: r,
            revision: self.state.status["revision"].clone(),
            selection: self.snapshot()["selection_generation"].clone(),
            inventory: self.data()["inventory_generation"].clone(),
            start: [0, 0],
        });
        self.panel = "new";
    }
    pub(crate) fn open_channels(&mut self) {
        self.matrix = self.current_editor();
    }
    pub(super) fn mapping_stale(&self, edit: &Editor) -> bool {
        edit.revision != self.state.status["revision"]
            || edit.selection != self.snapshot()["selection_generation"]
            || edit.inventory != self.data()["inventory_generation"]
            || edit.index.is_some_and(|i| {
                self.route_access(i).channels.is_some()
                    || self.data()["graph"]["routes"][i]["composite"] != edit.route["composite"]
            })
    }
    pub(super) fn current_editor(&self) -> Option<Editor> {
        let revision = &self.state.status["revision"];
        let fresh = self.panel == "new";
        if let Some(e) = &self.matrix
            && e.index == if fresh { None } else { Some(self.focus) }
        {
            return Some(e.clone());
        }
        if fresh {
            return None;
        }
        let route = &self.data()["graph"]["routes"][self.focus];
        route.is_object().then(|| Editor {
            index: Some(self.focus),
            route: route.clone(),
            revision: revision.clone(),
            selection: self.snapshot()["selection_generation"].clone(),
            inventory: self.data()["inventory_generation"].clone(),
            start: [0, 0],
        })
    }
    pub(crate) fn change_mapping(&mut self, change: Change) {
        let Some(mut edit) = self.current_editor() else {
            return;
        };
        if self.mapping_stale(&edit) {
            return;
        }
        match change {
            Change::Toggle(a, b) => toggle(&mut edit.route, a, b),
            Change::Map(mapping) => {
                mapping.apply(&mut edit.route);
                edit.start = [0, 0];
            }
            Change::Page(side, n) => edit.start[side] = n,
            Change::Submit => {
                if pairs(&edit.route).next().is_none() {
                    return;
                }
                self.matrix = None;
                self.panel = "";
                self.port = None;
                if let Some(i) = edit.index {
                    let mut graph = self.data()["graph"].clone();
                    for side in ["from_channels", "to_channels"] {
                        graph["routes"][i][side] = edit.route[side].take();
                    }
                    let summary = format!(
                        "チャンネル割り当てを変更します。\n{}{}",
                        describe_route(&graph, &graph["routes"][i], &self.state.devices),
                        route_access::manual_warning(self.data(), list(&graph["routes"]).len())
                    );
                    self.send(
                        "graph.apply".into(),
                        json!({"graph":graph,
                        "inventory_generation":edit.inventory,"selection_generation":edit.selection,
                        "_device_edit":{"base":self.data()["graph"],"summary":summary}}),
                        edit.revision,
                    );
                } else {
                    self.send(
                        "route.draft_add".into(),
                        json!({"route":edit.route,"inventory_generation":edit.inventory,"selection_generation":edit.selection}),
                        edit.revision,
                    );
                }
                return;
            }
        }
        self.matrix = Some(edit)
    }
    fn channel_grid(
        &mut self,
        r: &Value,
        start: [usize; 2],
        [a, b]: [usize; 2],
        cx: &Context<Self>,
    ) -> Div {
        let mut root = col();
        let available = Mapping::available(a, b);
        if available.len() > 1 {
            root = root.child(self.segment(
                available.iter().map(|m| {
                    let mut expected = json!({});
                    m.apply(&mut expected);
                    (
                        m.title().to_owned(),
                        pairs(&expected).eq(pairs(r)),
                        ActionSpec::Channels(Change::Map(*m)),
                    )
                }),
                cx,
            ));
        }
        let mut sizes = [a, b];
        for (x, y) in pairs(r) {
            sizes[0] = sizes[0].max(x);
            sizes[1] = sizes[1].max(y)
        }

        for (side, n) in sizes.iter_mut().enumerate() {
            if [a, b][side] == 0 {
                *n = (*n).max(PAGE)
            }
            let first = start[side];
            if *n <= PAGE {
                continue;
            }
            let title = if side == 0 { "入力" } else { "出力" };
            let mut line = row().child(label(format!(
                "{title}  {}–{} / {}",
                first + 1,
                (first + PAGE).min(*n),
                n
            )));
            if first > 0 {
                line = line.child(self.btn(
                    "‹",
                    LINE,
                    ActionSpec::Channels(Change::Page(side, first.saturating_sub(PAGE))),
                    cx,
                ));
            }
            if first + PAGE < *n {
                line = line.child(self.btn(
                    "›",
                    LINE,
                    ActionSpec::Channels(Change::Page(side, first + PAGE)),
                    cx,
                ));
            }
            root = root.child(line);
        }
        let [x, y] = start;
        let mut visible = [[false; PAGE]; PAGE];
        for (a, b) in pairs(r) {
            if (x + 1..=x + PAGE).contains(&a) && (y + 1..=y + PAGE).contains(&b) {
                visible[a - x - 1][b - y - 1] = true;
            }
        }
        let mut columns = row().gap_1().child(label("入力").w(px(32.)));
        for b in (y + 1)..=(y + PAGE).min(sizes[1]) {
            columns = columns.child(label(b.to_string()).w(px(38.)).text_center());
        }
        root = root.child(label("出力チャンネル →")).child(columns);
        for a in (x + 1)..=(x + PAGE).min(sizes[0]) {
            let mut line = row().gap_1().child(label(a.to_string()).w(px(32.)));
            for b in (y + 1)..=(y + PAGE).min(sizes[1]) {
                let active = visible[a - x - 1][b - y - 1];
                line = line.child(
                    self.btn(
                        if active { "●" } else { "·" },
                        if active { ACTIVE } else { LINE },
                        ActionSpec::Channels(Change::Toggle(a, b)),
                        cx,
                    )
                    .debug_selector(|| format!("channel:{a}:{b}"))
                    .px_1()
                    .w(px(38.))
                    .text_center(),
                );
            }
            root = root.child(line);
        }
        root
    }
    pub(crate) fn parameter_grid(&mut self, matrix: &Matrix, cx: &Context<Self>) -> Div {
        self.channel_grid(&matrix.route, matrix.start, matrix.sizes, cx)
    }
    pub(super) fn channel_editor(&mut self, cx: &Context<Self>) -> Div {
        let Some(edit) = self.current_editor() else {
            return label("接続を選択してください");
        };
        if self.mapping_stale(&edit) {
            return label("接続が変更されました。もう一度選択してください。");
        }
        let r = &edit.route;
        let mut root = col().child(format!(
            "{} → {}",
            self.device_label(strval(&r["from"])),
            self.device_label(strval(&r["to"]))
        ));
        let [a, b] = self.counts(r);
        root = root.child(self.channel_grid(r, edit.start, [a, b], cx));
        if pairs(r).next().is_some() {
            root = root.child(self.btn(
                if edit.index.is_some() {
                    "変更を確認…"
                } else {
                    "下書きに追加"
                },
                ACTIVE,
                ActionSpec::Channels(Change::Submit),
                cx,
            ));
        } else {
            root = root.child(label("チャンネルを選択してください"))
        }
        root.child(self.btn("キャンセル", LINE, ActionSpec::Cancel, cx))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn bounded_matrix_preserves_order_and_declared_dimensions() {
        let mut field =
            json!({"type":"matrix","value":[[7,3],[1,4]],"input_channels":7,"output_channels":4});
        let mut m = Matrix::new(&field).unwrap();
        assert_eq!(m.start, [6, 0]);
        assert_eq!(m.value().unwrap(), field["value"]);
        assert!(m.change(Change::Toggle(8, 1)).is_err());
        assert!(m.change(Change::Toggle(7, 5)).is_err());
        m.change(Change::Toggle(7, 3)).unwrap();
        assert_eq!(m.value().unwrap(), json!([[1, 4]]));
        m.change(Change::Toggle(1, 4)).unwrap();
        assert!(m.value().is_err());
        field["enabled"] = json!(false);
        assert!(Matrix::new(&field).is_none());
        field["enabled"] = json!(true);
        field["locked"] = json!(true);
        assert!(Matrix::new(&field).is_none());
        let full = json!({"type":"matrix","value":(1..=4096).map(|n|[n,1]).collect::<Vec<_>>()});
        let mut m = Matrix::new(&full).unwrap();
        assert!(m.change(Change::Toggle(1, 2)).is_err());
        assert!(m.change(Change::Toggle(4096, 1)).is_ok());
        assert!(m.change(Change::Toggle(1, 2)).is_ok());
    }
    #[::core::prelude::v1::test]
    fn defaults_and_large_channels() {
        assert_eq!(Mapping::default_for(0, 2), Mapping::Mono);
        assert_eq!(Mapping::default_for(2, 1), Mapping::Mono);
        assert_eq!(Mapping::default_for(1, 2), Mapping::Dual);
        assert_eq!(Mapping::default_for(2, 8), Mapping::Stereo);
        let mut r = json!({});
        Mapping::Dual.apply(&mut r);
        toggle(&mut r, 13, 21);
        toggle(&mut r, 1, 2);
        assert_eq!(pairs(&r).collect::<Vec<_>>(), vec![(1, 1), (13, 21)]);
    }
}
