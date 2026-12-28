//! Switch the content of the main window, keeping audio and its live layout
//! separate from the draft. Only the library worker may persist a definition.
use super::*;
use crate::composite_edit::Editor;
use audiorouter::composite::Definition;
use std::ffi::{CString, c_char};

unsafe extern "C" {
    fn ARDraftSettings(data: *const c_char);
}

pub(crate) struct Session {
    pub(super) edit: Editor,
    pub(super) layout: patchbay::Layout,
    pub(super) zoom: f32,
    layouts: HashMap<String, Value>,
    catalog: Value,
    menu: Option<Value>,
    message: String,
    confirm: bool,
    settings: Option<String>,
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
    fn menu(&self, e: &Value) -> Value {
        let mut items = vec![];
        let item = |title: &str, op: &str| json!({"title":title,"op":op,"enabled":true});
        if e["op"] == "picker" {
            if let Some(c) = self.catalog.as_object() {
                for k in c.keys() {
                    items.push(item(k, &format!("nested:{k}")));
                }
            }
        } else if e["edge"].is_string() {
            items.push(item("接続を解除", "disconnect"));
        } else if e["id"].is_string() {
            items.push(item("設定を開く", "edit"));
            items.push(item("デバイスを削除", "delete"));
        } else {
            for (title, op) in [
                ("ゲインを追加", "gain"),
                ("Koe を追加", "koe"),
                ("Mix を追加", "mix"),
                ("複合デバイスを追加…", "picker"),
                ("機器を整列", "align"),
            ] {
                items.push(item(title, op));
            }
        }
        json!({"items":items,"target":{"internal":true,"id":e["id"],"edge":e["edge"],"path":self.edit.path()}})
    }
}

impl Dashboard {
    pub(super) fn begin_internal(&mut self, e: &Value, w: &mut Window, cx: &mut Context<Self>) {
        let Ok(d) = serde_json::from_value::<Definition>(e["graph"].clone()) else {
            native_library::finish_internal(None);
            return;
        };
        self.cancel_drag();
        self.panel = "";
        self.popup = "";
        self.layout.clear_card();
        self.sync_inspector(w, cx);
        if !cfg!(test) {
            self.native_sync(w, cx);
        }
        let layouts = layout_file(&d)
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or_default();
        let mut session = Session {
            edit: Editor::new(d),
            layout: Default::default(),
            zoom: 0.,
            layouts,
            catalog: e["catalog"].clone(),
            menu: None,
            message: if e["skipped"].as_u64().unwrap_or(0) > 0 {
                "読み込めない定義を候補から除外しました".into()
            } else {
                String::new()
            },
            confirm: false,
            settings: None,
        };
        session.navigate();
        self.internal = Some(session);
        w.activate_window();
        self.keyboard.focus(w);
        cx.notify();
    }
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
            "gain" | "koe" | "mix" => json!({"op":"add","kind":op}),
            "disconnect" => json!({"op":op,"id":t["edge"]}),
            "edit" | "delete" => json!({"op":op,"id":t["id"]}),
            name if name.starts_with("nested:") => {
                json!({"op":"add","kind":"nested","graph":s.catalog[&name[7..]]})
            }
            "align" | "picker" => json!({"op":op}),
            _ => return,
        };
        self.internal_action(a, cx);
    }
    pub(super) fn internal_settings_reply(&mut self, e: &Value, cx: &mut Context<Self>) {
        if let Some(s) = self.internal.as_mut()
            && let Some(id) = s.settings.take()
            && e["id"] == id
        {
            for row in list(&e["values"]) {
                if let Err(msg) = s
                    .edit
                    .action(&json!({"op":"set","id":id,"key":row["key"],"value":row["value"]}))
                {
                    s.message = msg;
                    break;
                }
            }
        }
        cx.notify();
    }
    pub(crate) fn internal_action(&mut self, mut e: Value, cx: &mut Context<Self>) {
        let Some(s) = self.internal.as_mut() else {
            return;
        };
        if s.settings.is_some() {
            return;
        }
        cx.notify();
        let op = strval(&e["op"]).to_owned();
        let confirmed = std::mem::take(&mut s.confirm);
        s.message.clear();
        match op.as_str() {
            "menu" | "picker" => {
                let menu = s.menu(&e);
                if list(&menu["items"]).is_empty() {
                    s.message = "先にライブラリに複合デバイスを保存してください。".into();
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
                s.message = "未保存の変更を破棄しますか？".into();
                return;
            }
            "stay" => return,
            "exit" | "save" => {
                let graph = if op == "save" {
                    if let Err(msg) = s.edit.validate() {
                        s.message = msg;
                        return;
                    }
                    s.store();
                    Some(json!(s.edit.root()))
                } else {
                    None
                };
                self.internal = None;
                native_library::finish_internal(graph.as_ref());
                return;
            }
            "edit" => {
                let id = strval(&e["id"]);
                if s.edit
                    .current()
                    .nodes
                    .iter()
                    .any(|n| n.id == id && n.composite.is_some())
                {
                    e["op"] = json!("enter");
                } else {
                    let rows = s.edit.settings(id);
                    if rows.is_empty() {
                        s.message = "Mix は接続した入力を合算します。".into();
                        return;
                    }
                    s.settings = Some(id.into());
                    let data = CString::new(json!({"id":id,"rows":rows}).to_string()).unwrap();
                    // AppKit copies the JSON before returning to the event loop.
                    unsafe { ARDraftSettings(data.as_ptr()) };
                    return;
                }
            }
            _ => (),
        }
        let old = s.edit.path().join("/");
        match s.edit.action(&e) {
            Err(msg) => s.message = msg,
            Ok(()) if old != s.edit.path().join("/") => {
                s.remember(old);
                s.navigate();
            }
            Ok(()) => {}
        }
    }
    fn draft_button(
        title: &str,
        a: Value,
        enabled: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let save = a["op"] == "save";
        div()
            .flex_none()
            .rounded_md()
            .px_2()
            .py_1()
            .text_size(px(13.))
            .bg(rgb(if save { ACTIVE } else { LINE }))
            .text_color(rgb(if save { ACCENT } else { TEXT }))
            .child(title.to_owned())
            .when(!enabled, |d| d.opacity(0.4))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|d| d.bg(rgb(ACTIVE)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.internal_action(a.clone(), cx)
                        }),
                    )
            })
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
        let button = |title: &str, op: &str, enabled: bool| {
            Self::draft_button(title, json!({"op":op}), enabled, cx)
        };
        let root = s.edit.path().is_empty();
        let title = std::iter::once(s.edit.root().id.as_str())
            .chain(s.edit.path().iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join("  ›  ");
        let head = row()
            .h(px(40.))
            .px_3()
            .bg(rgb(PANEL))
            .child(button(
                if root {
                    "‹ ライブラリ"
                } else {
                    "‹ 戻る"
                },
                if root { "exit" } else { "back" },
                true,
            ))
            .child(div().flex_1().min_w_0().truncate().child(format!(
                "{}{}",
                title,
                if s.edit.dirty() { "  •" } else { "" }
            )))
            .child(button("取り消す", "undo", s.edit.can_undo()))
            .child(button("やり直す", "redo", s.edit.can_redo()));
        let mut tools = row().h(px(42.)).px_3().bg(rgb(PANEL));
        for (k, t) in [("gain", "＋ Gain"), ("koe", "＋ Koe"), ("mix", "＋ Mix")] {
            tools = tools.child(Self::draft_button(
                t,
                json!({"op":"add","kind":k}),
                true,
                cx,
            ));
        }
        tools = tools
            .child(button("＋ 複合…", "picker", true))
            .child(div().flex_1())
            .child(button("整列", "align", true));
        let hint = if !s.message.is_empty() {
            s.message.clone()
        } else {
            "端子をつないで配線  ·  ダブルクリックで設定  ·  右クリックで追加・削除".into()
        };
        let mut bottom = row().h(px(54.)).px_3().bg(rgb(PANEL)).flex_none().child(
            label(hint)
                .flex_1()
                .min_w_0()
                .truncate()
                .when(!s.message.is_empty(), |v| v.text_color(rgb(0xffbc83))),
        );
        bottom = if s.confirm {
            bottom
                .child(button("編集を続ける", "stay", true))
                .child(button("破棄", "exit", true))
        } else {
            bottom.child(button("保存して戻る", "save", true))
        };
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
            .child(head.flex_none())
            .child(tools.flex_none())
            .child(self.internal_patchbay(cx))
            .child(bottom)
    }
}
