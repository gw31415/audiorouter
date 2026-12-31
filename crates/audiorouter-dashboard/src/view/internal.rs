//! Patchbay navigation and editing for nested devices.
use super::*;
use crate::composite_edit::Editor;
use audiorouter::composite::Definition;
use std::ffi::{CString, c_char};

unsafe extern "C" {
    fn ARRegisterPatch(data: *const c_char);
    fn ARDiscardPatch();

}

mod nodes;
pub(super) use nodes::LivePatch;
pub(crate) use nodes::publish;
pub(crate) struct Session {
    pub(super) live: Option<LivePatch>,
    pub(crate) edit: Editor,
    pub(crate) layout: patchbay::Layout,
    pub(super) zoom: f32,
    layouts: HashMap<String, Value>,
    catalog: Value,
    pub(super) menu: Option<Value>,
    message: String,
    confirm: bool,
}
fn layout_file(d: &Definition) -> Option<std::path::PathBuf> {
    // The library chooses the new revision only after validation.
    let mut normalized = d.clone();
    normalized.revision = 1;
    let digest = audiorouter::library::digest(&serde_json::to_string(&normalized).ok()?);
    Some(
        audiorouter::state_dir()
            .ok()?
            .join("composite-layouts")
            .join(format!("{}.json", digest.trim_start_matches("sha256:"))),
    )
}
impl Session {
    pub(crate) fn on_patchbay(&self) -> bool {
        self.live.as_ref().is_some_and(|p| p.snapshot.is_object())
    }
    pub(crate) fn inline(&self) -> bool {
        self.on_patchbay() && self.edit.path().is_empty()
    }

    fn remember(&mut self, path: String) {
        self.layouts.insert(path, self.layout.encode(self.zoom));
    }
    fn navigate(&mut self) {
        (self.layout, self.zoom) = self
            .layouts
            .get(&self.edit.path().join("/"))
            .map(patchbay::Layout::decode)
            .unwrap_or_default();
    }
    fn store(&mut self) {
        self.remember(self.edit.path().join("/"));
        if let Some(path) = layout_file(self.edit.root())
            && let Some(dir) = path.parent()
            && std::fs::create_dir_all(dir).is_ok()
            && let Ok(bytes) = serde_json::to_vec(&self.layouts)
        {
            let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(tmp, path);
            }
        }
    }
    pub(crate) fn node_class(
        &self,
        n: &audiorouter::composite::Node,
    ) -> audiorouter::device::Device {
        let published = self.inline()
            && self.live.as_ref().is_some_and(|p| {
                self.edit.root().edges.iter().any(|e| {
                    e.from[0] == n.id
                        && e.to[0] == "$out"
                        && p.outlets
                            .get(&format!("$out:{}", e.to[1]))
                            .is_some_and(|v| v["published"] != false)
                })
            });
        audiorouter::device::Device::node(n).visibility(published)
    }
    fn insertions(&self, edge: &str) -> Vec<(String, Value)> {
        let mut options = self.edit.insertion_candidates(edge, &self.catalog);
        if self.inline()
            && let Some(p) = &self.live
        {
            let d = self.edit.current();
            for b in &p.bridges {
                if d.inputs.iter().any(|v| v.id == b["output"]["id"])
                    || d.outputs.iter().any(|v| v.id == b["input"]["id"])
                {
                    continue;
                }
                options.push((
                    format!("既存　{}", strval(&b["title"])),
                    json!({"op":"insert","edge":edge,"bridge":b}),
                ));
            }
        }
        options
    }
    pub(in crate::view) fn menu(&self, e: &Value) -> Value {
        let mut items = vec![];
        let item = |title: &str, op: &str| json!({"title":title,"op":op,"enabled":true});
        if e["op"] == "insert-picker" {
            for (title, spec) in self.insertions(strval(&e["edge"])) {
                let op = format!("splice:{spec}");
                items.push(item(&title, &op));
            }
        } else if e["op"] == "devices" {
            if let Some(p) = &self.live {
                for (i, dev) in p.devices.iter().enumerate() {
                    let d = self.edit.root();
                    let ports = if dev["side"] == "$in" {
                        &d.inputs
                    } else {
                        &d.outputs
                    };
                    if !ports.iter().any(|p| p.id == dev["port"]["id"]) {
                        items.push(item(strval(&dev["title"]), &format!("device:{i}")));
                    }
                }
            }
        } else if e["op"] == "picker" {
            if let Some(c) = self.catalog.as_object() {
                for k in c.keys() {
                    items.push(item(k, &format!("nested:{k}")));
                }
            }
        } else if e["edge"].is_string() {
            if let Some(edge) = self.edit.current().edges.iter().find(|x| x.id == e["edge"]) {
                let label = |pin: &[String; 2]| {
                    if pin[0].starts_with('$') {
                        pin[1].clone()
                    } else {
                        pin[0].clone()
                    }
                };
                let heading = format!("{} → {}", label(&edge.from), label(&edge.to));
                items = super::context_menu::path_items(&heading, false, true, false, None);
            }
        } else if e["id"].is_string() {
            let composite = self
                .edit
                .current()
                .nodes
                .iter()
                .any(|n| n.id == e["id"] && n.composite.is_some());
            items.push(item(
                if composite {
                    "内部を開く"
                } else {
                    "設定を開く"
                },
                "edit",
            ));
            if composite && self.inline() {
                items.push(item("デバイスの設定…", "options"));
            }
            if !self.inline() && self.layout.draft_selection.len() >= 2 {
                items.push(item("複合デバイスにまとめる", "group"));
            }
            if self
                .edit
                .current()
                .nodes
                .iter()
                .any(|n| n.id == e["id"] && n.composite.is_some())
            {
                if self.inline() {
                    items.push(item("複合デバイスとして登録…", "register"));
                }
                items.push(item("複合デバイスを展開", "expand"));
            }
            if !self.inline() && !self.layout.draft_selection.is_empty() {
                items.push(item("選択解除", "deselect"));
            }
            items.push(item("デバイスを削除", "delete"));
        } else {
            if !self.edit.path().is_empty() {
                items.push(item("上の階層に戻る", "back"));
            }
            if self.edit.can_undo() {
                items.push(item("取り消す", "undo"));
            }
            if self.edit.can_redo() {
                items.push(item("やり直す", "redo"));
            }
            for (title, op) in [
                ("ゲインを追加", "gain"),
                ("ノイズ除去を追加", "denoise"),
                ("Koe を追加", "koe"),
                ("仮想ミキサーを追加", "mix"),
                ("複合デバイスを追加…", "picker"),
                ("デバイスを整列", "align"),
            ] {
                items.push(item(title, op));
            }
        }
        let digest = if e["edge"].is_string() {
            json!(audiorouter::library::digest(
                &json!(self.edit.current()).to_string()
            ))
        } else {
            Value::Null
        };
        json!({"items":items,"target":{"internal":true,"display_name":e["display_name"],"digest":digest,"id":e["id"],"edge":e["edge"],"path":self.edit.path()}})
    }
}

impl Dashboard {
    pub(super) fn internal_menu_choice(&mut self, e: &Value, cx: &mut Context<Self>) {
        let Some(s) = self.internal.as_ref() else {
            return;
        };
        let t = &e["target"];
        if t["path"] != json!(s.edit.path()) {
            return;
        }
        let op = strval(&e["op"]);
        let a = match op {
            name if name.starts_with("publish:") && s.inline() => {
                let Some((i, channels)) = name[8..]
                    .split_once(':')
                    .and_then(|(i, n)| Some((i.parse::<usize>().ok()?, n.parse::<u16>().ok()?)))
                else {
                    return;
                };
                let catalog = self.device_inventory();
                let Some(row) = list(&catalog["rows"])
                    .iter()
                    .find(|r| r["node"] == t["id"] && r["publication"].is_object())
                else {
                    return;
                };
                let state = &row["publication"];
                if state != &t["publication"] || t["revision"] != self.state.status["revision"] {
                    return;
                }
                if let Err(msg) = self.request_publication(
                    row,
                    &json!({"published":state["published"]!=true,"port":state["ports"][i],"channels":channels}),
                    0,
                ) {
                    crate::failure::report(None, &msg);
                }
                return;
            }
            "toggle-selection" if s.inline() => {
                self.layout
                    .toggle_selection(format!("node:{}", strval(&t["id"])));
                cx.notify();
                return;
            }
            "group" if s.inline() => {
                self.combine_selection(cx);
                return;
            }
            "deselect" => {
                if s.inline() {
                    self.clear_nodes()
                } else {
                    self.internal
                        .as_mut()
                        .unwrap()
                        .layout
                        .draft_selection
                        .clear();
                }
                cx.notify();
                return;
            }
            "register" if s.inline() => {
                let id = strval(&t["id"]);
                let name = s
                    .edit
                    .root()
                    .nodes
                    .iter()
                    .find(|n| n.id == id)
                    .and_then(|n| n.composite.as_ref())
                    .map(|d| d.id.as_str())
                    .unwrap_or("");
                let request = json!({"id":id,"name":name,"revision":self.state.status["revision"],"digest":audiorouter::library::digest(&json!(s.edit.root()).to_string())});
                let data = CString::new(request.to_string()).unwrap();
                // The main-thread sheet copies the JSON before returning.
                unsafe { ARRegisterPatch(data.as_ptr()) };
                return;
            }
            "gain" | "koe" | "denoise" | "mix" => json!({"op":"add","kind":op}),
            "insert-device" => {
                self.choose_insert(strval(&t["edge"]), cx);
                return;
            }
            name if name.starts_with("splice:") => {
                if t["digest"] != audiorouter::library::digest(&json!(s.edit.current()).to_string())
                {
                    return;
                }
                let Some((_, mut spec)) = s
                    .insertions(strval(&t["edge"]))
                    .into_iter()
                    .find(|(_, v)| format!("splice:{v}") == name)
                else {
                    return;
                };
                if let Some(k) = spec["library"].as_str() {
                    spec["graph"] = s.catalog[k].clone();
                }
                spec
            }
            "disconnect" => {
                if t["digest"] != audiorouter::library::digest(&json!(s.edit.current()).to_string())
                {
                    return;
                }
                json!({"op":op,"id":t["edge"]})
            }
            "options" | "edit" | "delete" | "expand" | "group" => json!({"op":op,"id":t["id"]}),
            name if name.starts_with("device:") => {
                let Some(dev) = s
                    .live
                    .as_ref()
                    .and_then(|p| p.devices.get(name[7..].parse::<usize>().ok()?))
                else {
                    return;
                };
                dev.clone()
            }
            name if name.starts_with("nested:") => {
                json!({"op":"add","kind":"nested","display_name":t["display_name"],"graph":s.catalog[&name[7..]]})
            }
            "align" | "picker" | "back" | "undo" | "redo" | "save" | "exit" | "stay" => {
                json!({"op":op})
            }
            _ => return,
        };
        self.internal_action(a, cx);
    }
    pub(in crate::view) fn choose_insert(&mut self, edge: &str, cx: &mut Context<Self>) {
        let Some(s) = self.internal.as_mut() else {
            return;
        };
        let request = json!({"op":"insert-picker","edge":edge,"digest":audiorouter::library::digest(&json!(s.edit.current()).to_string())});
        if s.inline() {
            if self
                .tx
                .try_send(("local.patch_catalog".into(), request, Value::Null))
                .is_err()
            {
                crate::failure::report(None, "操作が混み合っています。");
            }
        } else {
            s.menu = Some(s.menu(&request));
            cx.notify();
        }
    }
    pub(in crate::view) fn combine_selection(&mut self, cx: &mut Context<Self>) {
        let selected = self.layout.selected();
        if selected.len() < 2 {
            return;
        }
        if let Some(ids) = selected
            .iter()
            .map(|key| key.strip_prefix("node:").map(str::to_owned))
            .collect::<Option<Vec<_>>>()
        {
            self.internal_action(json!({"op":"group","ids":ids}), cx);
        } else {
            self.layout.apply_fold("", "fold-combine");
            self.save_layout();
        }
        self.clear_nodes();
        cx.notify();
    }
    pub(in crate::view) fn register_members(&self, id: u32) {
        let Some(members) = self.layout.members(id) else {
            return;
        };
        let Some(s) = self.internal.as_ref().filter(|s| s.inline()) else {
            return;
        };
        let request = json!({"members":members,"revision":self.state.status["revision"],"digest":audiorouter::library::digest(&json!(s.edit.root()).to_string())});
        let data = CString::new(request.to_string()).unwrap();
        unsafe { ARRegisterPatch(data.as_ptr()) };
    }
    pub(crate) fn node_scope(&self, id: &str) -> String {
        let s = self.internal.as_ref().unwrap();
        json!([
            self.snapshot()["preset"],
            self.snapshot()["scene"],
            s.edit.root().id,
            s.edit.path(),
            id
        ])
        .to_string()
    }
    pub(crate) fn node_title(&self, n: &audiorouter::composite::Node) -> String {
        if let Some(name) = self.layout.names.get(&self.node_scope(&n.id)) {
            return name.clone();
        }
        if let Some(c) = &n.composite {
            return c.id.clone();
        }
        let class = audiorouter::device::Device::node(n);
        let nodes = &self.internal.as_ref().unwrap().edit.current().nodes;
        let mut same = nodes
            .iter()
            .filter(|other| audiorouter::device::Device::node(other).kind == class.kind);
        if same.clone().nth(1).is_some() {
            format!(
                "{} {}",
                class.title,
                same.position(|x| x.id == n.id).unwrap_or_default() + 1
            )
        } else {
            class.title.into()
        }
    }
    pub(crate) fn update_node(&mut self, id: &str, values: &Value) -> Result<(), String> {
        if let Some(f) = self
            .node_fields(id)
            .iter()
            .find(|f| f["parameter"].is_string())
        {
            let value = values[strval(&f["key"])]
                .as_f64()
                .ok_or("数値を入力してください。")?;
            let step = f["step"].as_f64().unwrap_or(0.5);
            let lo = f["min"].as_f64().unwrap();
            let ticks = (value - lo) / step;
            if f["locked"] == true
                || value < lo
                || value > f["max"].as_f64().unwrap()
                || (ticks - ticks.round()).abs() > 1e-5
            {
                return Err(format!(
                    "{lo} から {} dB の範囲で {step} dB 刻みで指定してください。",
                    f["max"]
                ));
            }
            self.send("param.set".into(),json!({"set":{(strval(&f["parameter"])):value},"selection_generation":self.snapshot()["selection_generation"]}),self.state.status["revision"].clone());
            return Ok(());
        }
        let s = self.internal.as_mut().ok_or("デバイスが見つかりません。")?;
        if s.live.as_ref().is_some_and(|p| p.pending) {
            return Err("適用中です。".into());
        }
        s.edit
            .action(&json!({"op":"parameters","id":id,"values":values}))?;
        s.message.clear();
        self.tool_epoch = self.tool_epoch.wrapping_add(1);
        if s.inline() {
            self.apply_nodes();
        }
        Ok(())
    }
    pub(crate) fn internal_action(&mut self, e: Value, cx: &mut Context<Self>) {
        let op = strval(&e["op"]).to_owned();
        self.tool_epoch = self.tool_epoch.wrapping_add(1);
        let removed = if op == "delete" && self.internal.is_some() {
            Some(self.node_scope(strval(&e["id"])))
        } else {
            None
        };
        let bridge = e["bridge"]["uid"].as_str().map(str::to_owned);
        let inserted = e["existing"].as_str().map(str::to_owned);
        self.perform_node_action(e, cx);
        if let Some(key) = removed
            && self.internal.as_ref().is_some_and(|s| s.message.is_empty())
            && self.layout.names.remove(&key).is_some()
        {
            self.save_layout();
        }
        if let Some(uid) = bridge {
            self.layout.locate(format!("device:coreaudio:{uid}"));
        } else if matches!(op.as_str(), "add" | "insert" | "group")
            && let Some(s) = self
                .internal
                .as_ref()
                .filter(|s| s.inline() && s.message.is_empty())
            && let Some(n) = s.edit.root().nodes.last()
        {
            self.layout
                .locate(format!("node:{}", inserted.as_ref().unwrap_or(&n.id)));
        }
        if let Some(s) = self
            .internal
            .as_ref()
            .filter(|s| !s.inline() && !s.message.is_empty())
        {
            crate::failure::report(None, &s.message);
        }
        if let Some(s) = self.internal.as_ref().filter(|s| s.inline()) {
            if !s.message.is_empty() && op != "exit" {
                crate::failure::report(None, &s.message);
            } else if s.edit.dirty()
                && matches!(
                    op.as_str(),
                    "add"
                        | "group"
                        | "expand"
                        | "connect"
                        | "disconnect"
                        | "delete"
                        | "undo"
                        | "redo"
                        | "back"
                        | "insert"
                        | "set"
                )
            {
                self.apply_nodes();
            }
        }
    }
    fn perform_node_action(&mut self, mut e: Value, cx: &mut Context<Self>) {
        let Some(s) = self.internal.as_mut() else {
            return;
        };
        if s.live.as_ref().is_some_and(|p| p.pending) {
            return;
        }
        cx.notify();
        let op = strval(&e["op"]).to_owned();
        let confirmed = std::mem::take(&mut s.confirm);
        s.message.clear();
        match op.as_str() {
            "menu" | "picker" | "devices" => {
                let menu = s.menu(&e);
                if list(&menu["items"]).is_empty() {
                    s.message = if op == "devices" {
                        "追加できるデバイスがありません。"
                    } else {
                        "先に複合デバイスを登録してください。"
                    }
                    .into();
                } else {
                    s.menu = Some(menu);
                }
                return;
            }
            "align" => {
                s.layout = Default::default();
                s.zoom = 0.;
                return;
            }
            "exit" if s.edit.dirty() && !confirmed => {
                s.confirm = true;
                if !cfg!(test) {
                    unsafe { ARDiscardPatch() }
                }
                return;
            }
            "stay" => return,
            "exit" => {
                self.internal = None;
                return;
            }
            "save" => {
                self.apply_nodes();
                return;
            }
            "group" if !s.inline() => e["ids"] = json!(s.layout.draft_selection),
            "expand" if !e["id"].is_string() => e["id"] = json!(s.layout.draft_selection.first()),
            "edit" | "options" => {
                let id = strval(&e["id"]);
                if op == "edit"
                    && s.edit
                        .current()
                        .nodes
                        .iter()
                        .any(|n| n.id == id && n.composite.is_some())
                {
                    e["op"] = json!("enter");
                } else {
                    let uid = format!(
                        "node:{}",
                        s.edit
                            .path()
                            .iter()
                            .map(String::as_str)
                            .chain([id])
                            .collect::<Vec<_>>()
                            .join("/")
                    );
                    self.open_device_settings(uid.clone(), uid, cx);
                    return;
                }
            }
            _ => (),
        }
        let old = s.edit.path().join("/");
        match s.edit.action(&e) {
            Err(msg) => s.message = msg,
            Ok(()) if op == "add" && s.inline() => {
                // The editor allocates the ID only on a successful add. Reused IDs
                // must not inherit the label of a previously undone addition.
                if let Some(node) = s.edit.current().nodes.last() {
                    let id = node.id.clone();
                    let key = self.node_scope(&id);
                    let name = strval(&e["display_name"]).trim();
                    if !name.is_empty() {
                        self.layout.names.insert(key, name.to_owned());
                        self.save_layout();
                    } else if self.layout.names.remove(&key).is_some() {
                        self.save_layout();
                    }
                }
            }
            Ok(()) if old != s.edit.path().join("/") => {
                s.remember(old);
                s.navigate();
            }
            Ok(()) if matches!(op.as_str(), "group" | "expand" | "undo" | "redo" | "delete") => {
                s.layout.draft_selection.clear();
                if !s.inline()
                    && op == "group"
                    && let Some(n) = s.edit.current().nodes.last()
                {
                    s.layout.draft_selection.insert(n.id.clone());
                }
            }
            Ok(()) => {}
        }
    }
    pub(super) fn internal_view(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let s = self.internal.as_mut().unwrap();
        if let Some(menu) = s.menu.take() {
            Self::draft_menu(w, menu);
        }
        col()
            .size_full()
            .gap_0()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .text_size(px(14.))
            .track_focus(&self.keyboard)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                let Some(s) = this.internal.as_mut() else {
                    return;
                };
                let a = match e.keystroke.key.as_str() {
                    "z" if tools::command(e) => {
                        json!({"op":if e.keystroke.modifiers.shift{"redo"}else{"undo"}})
                    }
                    "escape" | "w" | "s"
                        if s.on_patchbay()
                            && (e.keystroke.key.as_str() == "escape" || tools::command(e)) =>
                    {
                        json!({"op":"back"})
                    }
                    "w" if tools::command(e) => json!({"op":"exit"}),
                    "s" if tools::command(e) => json!({"op":"save"}),
                    "escape" => {
                        s.layout.cancel_drag();
                        s.confirm = false;
                        s.message.clear();
                        cx.notify();
                        return;
                    }
                    "delete" | "backspace" => {
                        let Some(a) = s.layout.draft_delete() else {
                            return;
                        };
                        a
                    }
                    _ => return,
                };
                this.internal_action(a, cx);
                cx.stop_propagation();
            }))
            .child(self.internal_patchbay(cx))
    }
}
