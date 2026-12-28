//! Presentation only. Never feed a projected endpoint or index to the daemon.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Folds {
    pub groups: BTreeMap<u32, BTreeSet<String>>,
    pub open: Option<u32>,
    pub selection: BTreeSet<String>,
}

pub(super) struct Projection {
    pub links: group::Links,
    pub routes: Vec<usize>,
    pub summaries: BTreeMap<String, Summary>,
}
pub(super) struct Summary {
    pub id: u32,
    pub members: String,
    pub internal: usize,
}

impl Projection {
    pub fn action(&self, action: ActionSpec) -> ActionSpec {
        match action {
            ActionSpec::Focus(i) => ActionSpec::Focus(self.routes[i]),
            other => other,
        }
    }
}

fn key(id: u32) -> String {
    format!("fold:{id}")
}

impl Folds {
    pub fn decode(v: &Value) -> Self {
        let mut groups: BTreeMap<u32, BTreeSet<String>> =
            serde_json::from_value(v["groups"].clone()).unwrap_or_default();
        let mut seen = BTreeSet::new();
        groups.retain(|id, members| {
            if *id == 0
                || members.len() < 2
                || members.iter().any(|k| {
                    !(k.starts_with("device:") || k.starts_with("missing:")) || seen.contains(k)
                })
            {
                return false;
            }
            seen.extend(members.iter().cloned());
            true
        });
        let open = v["open"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|id| groups.contains_key(id));
        Self {
            groups,
            open,
            ..Self::default()
        }
    }
    pub fn owner(&self, name: &str) -> Option<u32> {
        self.groups
            .iter()
            .find_map(|(id, names)| names.contains(name).then_some(*id))
    }
    pub fn toggle(&mut self, name: String) {
        if self.owner(&name).is_none() && !self.selection.remove(&name) {
            self.selection.insert(name);
        }
    }
    pub fn bind_pin(&mut self, old: &str, new: &str) {
        let occupied = self.owner(new).is_some();
        if self.selection.remove(old) && !occupied {
            self.selection.insert(new.into());
        }
        if let Some(id) = self.owner(old) {
            let names = self.groups.get_mut(&id).unwrap();
            names.remove(old);
            if !occupied {
                names.insert(new.into());
                self.selection.remove(new);
            }
            if names.len() < 2 {
                self.groups.remove(&id);
                if self.open == Some(id) {
                    self.open = None;
                }
            }
        }
    }
    fn combine(&mut self) -> Option<u32> {
        if self.selection.len() < 2 {
            return None;
        }
        let id = (1..=u32::MAX).find(|i| !self.groups.contains_key(i))?;
        self.groups.insert(id, std::mem::take(&mut self.selection));
        Some(id)
    }
    pub fn project(
        &self,
        cards: &mut BTreeMap<String, group::Card>,
        links: group::Links,
    ) -> Projection {
        let mut summaries = BTreeMap::new();
        let mut replace = HashMap::new();
        for (&id, members) in &self.groups {
            if self.open == Some(id) {
                continue;
            }
            let folded = key(id);
            let mut titles = vec![];
            for name in members {
                if let Some(card) = cards.remove(name) {
                    titles.push(card.title);
                    replace.insert(name, folded.clone());
                }
            }
            if titles.is_empty() {
                continue;
            }
            let title = format!("グループ {id}  ·  {} 台", titles.len());
            cards.insert(
                folded.clone(),
                group::Card {
                    title,
                    ..Default::default()
                },
            );
            summaries.insert(
                folded,
                Summary {
                    id,
                    members: titles.join("・"),
                    internal: 0,
                },
            );
        }
        let mut visible = Vec::with_capacity(links.len());
        let mut routes = Vec::with_capacity(links.len());
        for (i, pair) in links.into_iter().enumerate() {
            let [a, b] = pair.map(|name| replace.get(&name).cloned().unwrap_or(name));
            if a == b
                && let Some(info) = summaries.get_mut(&a)
            {
                info.internal += 1;
                continue;
            }
            visible.push([a, b]);
            routes.push(i);
        }
        Projection {
            links: visible,
            routes,
            summaries,
        }
    }
}

#[derive(Clone, Copy)]
enum Edit {
    Combine,
    Clear,
    Open(u32),
    Close,
    Remove(u32),
}

impl Layout {
    fn edit_fold(&mut self, edit: Edit) {
        match edit {
            Edit::Clear => self.folds.selection.clear(),
            Edit::Combine => {
                if let Some(id) = self.folds.combine() {
                    self.reveal = Some(key(id));
                }
            }
            Edit::Open(id) => {
                if let Some(members) = self.folds.groups.get(&id) {
                    self.folds.open = Some(id);
                    self.reveal = members.iter().next().cloned();
                    self.folds.selection.clear();
                }
            }
            Edit::Close => self.reveal = self.folds.open.take().map(key),
            Edit::Remove(id) => {
                self.folds.groups.remove(&id);
                self.positions.remove(&key(id));
                self.folds.open = None;
            }
        }
        self.hover = None;
        self.changed();
    }
    pub(in crate::view) fn selectable(&self, name: &str) -> Option<bool> {
        self.folds
            .owner(name)
            .is_none()
            .then(|| self.folds.selection.contains(name))
    }
    pub(in crate::view) fn toggle_selection(&mut self, name: String) {
        self.folds.toggle(name);
        self.changed();
    }
}

fn control(title: &'static str, edit: Edit, cx: &Context<Dashboard>) -> Stateful<Div> {
    div()
        .id(title)
        .debug_selector(|| title.to_owned())
        .rounded_md()
        .px_2()
        .py_1()
        .bg(rgb(ACTIVE))
        .text_color(rgb(ACCENT))
        .text_size(px(12.))
        .cursor_pointer()
        .hover(|d| d.bg(rgb(0x325a59)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, _, _, cx| cx.stop_propagation()),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.layout.edit_fold(edit);
            if !matches!(edit, Edit::Clear) {
                this.save_layout();
            }
            cx.notify();
        }))
        .child(title)
}

impl Dashboard {
    pub(super) fn fold_bar(&self, cx: &Context<Self>) -> Option<Div> {
        let folds = &self.layout.folds;
        let bar = row()
            .absolute()
            .top(px(8.))
            .left(px(10.))
            .px_2()
            .py_1()
            .rounded_lg()
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(LINE))
            .block_mouse_except_scroll();
        let n = folds.selection.len();
        if n > 0 {
            Some(
                bar.child(label(format!("{n} 台を選択")))
                    .when(n == 1, |b| b.child(label("⇧クリックで追加")))
                    .when(n >= 2, |b| b.child(control("まとめる", Edit::Combine, cx)))
                    .child(control("選択解除", Edit::Clear, cx)),
            )
        } else {
            folds.open.map(|id| {
                bar.child(control("配線図", Edit::Close, cx))
                    .child(label(format!("›  グループ {id}")))
                    .child(control("折り畳む", Edit::Close, cx))
                    .child(control("グループ解除", Edit::Remove(id), cx))
            })
        }
    }
}

pub(super) fn card(info: &Summary, title: String, cx: &Context<Dashboard>, z: f32) -> Div {
    col()
        .gap_0()
        .justify_between()
        .size_full()
        .child(
            div()
                .truncate()
                .text_size(px(14. * z))
                .text_color(rgb(ACCENT))
                .child(title),
        )
        .child(
            div()
                .truncate()
                .text_size(px(12. * z))
                .child(info.members.clone()),
        )
        .child(label(format!("内部 {} 本", info.internal)).text_size(px(11. * z)))
        .child(row().child(control("内部を開く", Edit::Open(info.id), cx)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::core::prelude::v1::test;

    #[test]
    fn fold_projection_preserves_route_indices_and_bindings_for_1000_cycles() {
        let graph = json!({"routes":[
            {"id":"inside","from":"mic","to":"koe","gain_db":2.5},
            {"id":"send","from":"koe","to":"chat","mute":true,"from_channels":[1],"to_channels":[2]},
            {"id":"monitor","from":"koe","to":"phones","gain_db":-12},
            {"id":"loop","from":"chat","to":"chat"},
            {"id":"return","from":"chat","to":"mic"}
        ]});
        let devices = json!({"all":[
            {"id":"mic","uid":"A","name":"USB"},
            {"id":"koe","uid":"B","name":"Koe"},
            {"id":"phones","uid":"C","name":"USB"},
            {"id":"chat","uid":"D","name":"Call"}
        ]});
        let mut layout = Layout::default();
        let project = |layout: &Layout| {
            let (mut cards, links) =
                group::cards(list(&graph["routes"]), &graph, &Value::Null, &devices);
            let view = layout.folds.project(&mut cards, links);
            assert!(
                view.links
                    .iter()
                    .flatten()
                    .all(|name| cards.contains_key(name))
            );
            view
        };
        let original = project(&layout);
        layout.toggle_selection("device:mic".into());
        layout.toggle_selection("device:koe".into());
        layout.edit_fold(Edit::Combine);
        for _ in 0..1000 {
            let view = project(&layout);
            assert_eq!(view.routes, [1, 2, 3, 4]);
            assert_eq!(view.summaries["fold:1"].internal, 1);
            assert_eq!(view.links[0], ["fold:1", "device:chat"]);
            assert_eq!(view.links[1], ["fold:1", "device:phones"]);
            assert_eq!(view.links[2], ["device:chat", "device:chat"]);
            assert_eq!(view.links[3], ["device:chat", "fold:1"]);
            assert!(matches!(
                view.action(ActionSpec::Focus(0)),
                ActionSpec::Focus(1)
            ));
            layout.edit_fold(Edit::Open(1));
            let expanded = project(&layout);
            assert_eq!(expanded.links, original.links);
            assert_eq!(expanded.routes, original.routes);
            layout.edit_fold(Edit::Close);
        }
        layout.edit_fold(Edit::Remove(1));
        assert_eq!(project(&layout).links, original.links);
    }

    #[test]
    fn persisted_folds_drop_selection_and_ignore_invalid_memberships() {
        let mut layout = Layout::default();
        for name in ["device:mic", "device:koe", "device:mic", "device:mic"] {
            layout.toggle_selection(name.into());
        }
        layout.edit_fold(Edit::Combine);
        layout.edit_fold(Edit::Open(1));
        layout.toggle_selection("device:mic".into());
        assert!(layout.folds.selection.is_empty());
        layout.toggle_selection("device:chat".into());
        let mut saved = layout.encode(1.);
        saved["folds"]["groups"]["2"] = json!(["device:mic", "device:phones"]);
        saved["folds"]["groups"]["3"] = json!(["fold:1", "fold:3"]);
        let restored = Layout::decode(&saved).0;
        assert_eq!(restored.folds.groups, layout.folds.groups);
        assert_eq!(restored.folds.open, Some(1));
        assert!(restored.folds.selection.is_empty());
        assert!(Layout::decode(&Value::Null).0.folds.groups.is_empty());
    }
}
