//! Native confirmations and short-lived, single-owner form windows.
use super::*;
use std::rc::Rc;
use view::virtuals;

pub(crate) struct Edit {
    pub op: String,
    pub args: Value,
    pub key: String,
    pub input: Entity<input::TextInput>,
    pub preview: Option<String>,
    matrix: Option<Rc<view::channels::Matrix>>,
    pub rev: Value,
    owner: AnyWindowHandle,
    form: Option<AnyWindowHandle>,
    error: String,
    confirming: bool,
    watch: Option<Subscription>,
}
impl Edit {
    pub fn new(
        op: String,
        args: Value,
        key: String,
        value: String,
        rev: Value,
        owner: AnyWindowHandle,
        cx: &mut App,
    ) -> Self {
        Self {
            op,
            args,
            key,
            input: input::create(value, cx),
            rev,
            owner,
            preview: None,
            matrix: None,
            form: None,
            error: String::new(),
            confirming: false,
            watch: None,
        }
    }
    fn labels(&self) -> (String, &'static str, u32) {
        let e = self;
        let name = match e.op.as_str() {
            "selection.auto" => "手動配線や未適用の変更を破棄して自動選択に戻しますか？".into(),
            "plan.apply" => "変更を適用しますか？".into(),
            "policy.grant" => {
                format!("この接続を許可しますか？   {}", strval(&e.args["display"]))
            }
            "virtual.create" => "仮想デバイスを作成".into(),
            "virtual.update" => "仮想デバイスを編集".into(),
            "virtual.remove" => virtuals::summary(e),
            "scene.save" if e.args["overwrite"] == true => format!(
                "プリセット「{}」を現在の設定で上書きしますか？",
                strval(&e.args["id"])
            ),
            "scene.save" => "プリセットを保存".to_owned(),
            "live.reset" => "一時的な変更を取り消しますか？".to_owned(),
            "engine.set" if e.key == "set.buffer_size" => "バッファサイズを変更".into(),
            "route.set" if e.key == "set.gain_db" => "接続のゲインを変更".into(),
            "engine.set" => {
                if let Some(rate) = e.args["set"]["sample_rate"].as_u64() {
                    format!("サンプルレートを {rate} Hz に変更しますか？")
                } else if e.args["set"]["buffer_size"] == 15 {
                    "バッファサイズを自動に戻しますか？".to_owned()
                } else {
                    format!(
                        "バッファサイズを {} フレームに変更しますか？",
                        e.args["set"]["buffer_size"]
                    )
                }
            }
            "view.reset" => "カスタム画面定義を削除して標準画面に切り替えますか？".to_owned(),
            "mic.unmute" => "ミュートを解除しますか？".to_owned(),
            "panic.clear" => "緊急停止を解除して許可済みの接続を復帰しますか？".to_owned(),
            "route.draft_add" => "接続する機器とチャンネルを確認してください".to_string(),
            "graph.apply" => "静的配線として適用する内容を確認してください".to_string(),
            "param.set" => {
                if let Some(m) = &e.matrix {
                    format!("{} — チャンネル割り当て", m.label)
                } else {
                    format!("{} の値を入力", e.key.trim_start_matches("set."))
                }
            }
            "route.remove" => format!("接続を削除しますか？\n{}", strval(&e.args["display"])),
            "preset.delete" => {
                format!("プリセット「{}」を削除しますか？", strval(&e.args["id"]))
            }
            "scene.delete" => {
                format!("プリセット「{}」を削除しますか？", strval(&e.args["id"]))
            }
            "preset.create" if e.key == "id" => "プリセットを保存".to_owned(),
            "preset.duplicate" | "scene.duplicate" => {
                format!("「{}」の複製先の名前", strval(&e.args["id"]))
            }
            "scene.rename" => "プリセット名を変更".to_owned(),
            _ => format!("{}    {}", e.op, e.key),
        };
        let (verb, color) = match e.op.as_str() {
            "virtual.create" => ("作成", ACTIVE),
            "virtual.remove" | "scene.delete" | "preset.delete" | "route.remove" => ("削除", RED),
            "virtual.update" | "scene.rename" | "preset.create" => ("保存", ACTIVE),
            "scene.save" if e.args["overwrite"] == true => ("上書き保存", ACTIVE),
            "scene.save" => ("保存", ACTIVE),
            "preset.duplicate" | "scene.duplicate" => ("複製", ACTIVE),
            "selection.auto" => ("自動選択に戻す", ACTIVE),
            "policy.grant" => ("許可", ACTIVE),
            "panic.clear" | "mic.unmute" => ("解除", ACTIVE),
            _ => ("適用", ACTIVE),
        };

        (name, verb, color)
    }
}
struct Form {
    dashboard: WeakEntity<Dashboard>,
}
impl Render for Form {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.dashboard
            .update(cx, |ui, cx| ui.render_form(w, cx))
            .unwrap_or_else(|_| div())
    }
}
impl Dashboard {
    fn render_form(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let Some(e) = self
            .edit
            .as_ref()
            .filter(|e| e.form == Some(w.window_handle()))
        else {
            return div();
        };
        let (_, verb, color) = e.labels();
        let key = e.key.clone();
        let input = e.input.clone();
        let virtual_args = (key == "virtual.name").then(|| e.args.clone());
        let error = e.error.clone();
        let saved_serial = std::mem::take(&mut self.serial);
        let mut edit = col().gap_3().p_4().w_full().bg(rgb(PANEL));
        if let Some(matrix) = e.matrix.clone() {
            edit = edit
                .track_focus(&input.focus_handle(cx))
                .child(self.parameter_grid(&matrix, cx));
        } else if !key.is_empty() {
            let mut field = col().gap_1();
            if key == "virtual.name" {
                field = field.child(label("表示名"));
            } else if matches!(key.as_str(), "id" | "name") {
                field = field.child(label("プリセット名"));
            }
            if key.starts_with("set.") {
                let field_name = match (e.op.as_str(), key.as_str()) {
                    ("engine.set", "set.buffer_size") => "バッファサイズ（フレーム）".into(),
                    ("route.set", "set.gain_db") => "ゲイン（dB）".into(),
                    _ => {
                        let name = key.trim_start_matches("set.");
                        list(&self.snapshot()["form"])
                            .iter()
                            .find(|f| f["id"] == name)
                            .map(Dashboard::field_title)
                            .unwrap_or_else(|| name.to_owned())
                    }
                };
                field = field.child(label(field_name));
                let numeric = &e.args["numeric"];
                if let (Some(min), Some(max), Some(step)) = (
                    numeric["min"].as_f64(),
                    numeric["max"].as_f64(),
                    numeric["step"].as_f64(),
                ) {
                    let auto = if e.op == "engine.set" && key == "set.buffer_size" {
                        "。15 は自動調整"
                    } else {
                        ""
                    };
                    field = field.child(label(format!("{min} 〜 {max}（{step} 刻み）{auto}")));
                }
            }
            edit = edit.child(
                field.child(
                    div()
                        .id("edit-scroll")
                        .w_full()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(ACCENT))
                        .px_2()
                        .bg(rgb(0x181e28))
                        .overflow_x_scroll()
                        .child(input),
                ),
            );
        }
        if let Some(args) = virtual_args {
            edit = edit.child(self.virtual_options(&args, cx));
        }
        if !error.is_empty() {
            edit = edit.child(label(error).text_color(rgb(0xff9eab)));
        }
        let actions = row()
            .justify_end()
            .gap_2()
            .child(
                self.btn("キャンセル", LINE, ActionSpec::Cancel, cx)
                    .px_4()
                    .py_2(),
            )
            .child(self.btn(verb, color, ActionSpec::Confirm, cx).px_4().py_2());

        self.serial = saved_serial;
        div()
            .size_full()
            .bg(rgb(PANEL))
            .text_size(px(14.))
            .text_color(rgb(TEXT))
            .on_key_down(cx.listener(|ui, e: &KeyDownEvent, w, cx| {
                let key = e.keystroke.key.as_str();
                if key == "w" && (e.keystroke.modifiers.platform || e.keystroke.modifiers.control) {
                    ui.act(ActionSpec::Cancel, w, cx);
                } else if ui
                    .edit
                    .as_ref()
                    .is_some_and(|e| !e.input.read(cx).composing())
                {
                    if view::tools::tab(e, w) {
                        return;
                    }
                    match key {
                        "enter"
                            if ui.edit.as_ref().is_some_and(|e| {
                                e.matrix.is_none() && e.input.focus_handle(cx).is_focused(w)
                            }) =>
                        {
                            ui.act(ActionSpec::Confirm, w, cx)
                        }
                        "escape" => ui.act(ActionSpec::Cancel, w, cx),
                        _ => {}
                    }
                }
            }))
            .child(
                div()
                    .size_full()
                    .id("form-content")
                    .overflow_y_scroll()
                    .child(edit.child(actions)),
            )
    }
    pub(super) fn dialog_blocks(
        &self,
        a: &ActionSpec,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(edit) = &self.edit else { return false };
        if edit.form == Some(w.window_handle()) && !edit.confirming {
            return !matches!(
                a,
                ActionSpec::Confirm
                    | ActionSpec::Cancel
                    | ActionSpec::Virtual(..)
                    | ActionSpec::Channels(..)
                    | ActionSpec::Edit(..)
            );
        }
        let target = edit.form.unwrap_or(edit.owner);
        if target != w.window_handle() {
            cx.defer(move |cx| {
                let _ = target.update(cx, |_, w, _| crate::activation::show(w));
            });
        }
        true
    }
    pub(super) fn dismiss_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.edit.take() else { return };
        let owner = edit.owner;
        if let Some(form) = edit.form {
            cx.defer(move |cx| {
                let _ = form.update(cx, |_, w, _| w.remove_window());
                let _ = owner.update(cx, |_, w, _| crate::activation::show(w));
            });
        }
        cx.notify();
    }
    pub(super) fn offer_plan(
        &mut self,
        id: Value,
        label: String,
        rev: Value,
        parent: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        if self.edit.is_some() || self.state.status["revision"] != rev {
            return;
        }
        let mut edit = Edit::new(
            "plan.apply".into(),
            json!({"id":id}),
            String::new(),
            String::new(),
            rev,
            parent,
            cx,
        );
        edit.preview = Some(label);
        self.show_dialog(edit, cx)
    }
    pub(super) fn show_dialog(&mut self, mut edit: Edit, cx: &mut Context<Self>) {
        self.cancel_drag();
        if let Some(active) = self.edit.as_mut() {
            if edit.op == "virtual.remove"
                && active.op == "virtual.update"
                && active.form == Some(edit.owner)
                && !active.confirming
            {
                active.confirming = true;
                let token = active.input.entity_id();
                let (name, verb, _) = edit.labels();
                self.ask_native(token, edit.owner, (name, verb), None, true, cx);
            }
            return;
        }
        if let Some(id) = edit.key.strip_prefix("matrix.") {
            let Some(matrix) = list(&self.snapshot()["form"])
                .iter()
                .find(|f| f["id"] == id)
                .and_then(view::channels::Matrix::new)
            else {
                self.message = "チャンネル設定を編集できません。".into();
                return;
            };
            edit.matrix = Some(Rc::new(matrix));
        }
        self.message.clear();
        let owner = edit.owner;
        let token = edit.input.entity_id();
        let (name, verb, _) = edit.labels();
        let weak = cx.weak_entity();
        edit.watch = Some(cx.on_window_closed(move |cx| {
            let weak = weak.clone();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |ui, cx| {
                    if let Some(e) = &ui.edit
                        && e.input.entity_id() == token
                        && (!cx.windows().contains(&owner)
                            || e.form.is_some_and(|f| !cx.windows().contains(&f)))
                    {
                        ui.dismiss_dialog(cx)
                    }
                });
            });
        }));
        if edit.key.is_empty() {
            edit.confirming = true;
            let detail = edit.preview.clone();
            self.edit = Some(edit);
            self.ask_native(token, owner, (name, verb), detail, false, cx);
            return;
        }
        #[cfg(target_os = "macos")]
        if !cfg!(test) && edit.matrix.is_none() {
            self.edit = Some(edit);
            cx.notify();
            return;
        }
        let height = match edit.op.as_str() {
            _ if edit.matrix.is_some() => 473.,
            "virtual.update" => 305.,
            "virtual.create" => 260.,
            _ if edit.args["numeric"].is_object() => 234.,
            _ => 207.,
        };
        let input = edit.input.clone();
        self.edit = Some(edit);
        let dashboard = cx.weak_entity();
        cx.defer(move |cx| {
            if !dashboard.upgrade().is_some_and(|ui| {
                ui.read(cx)
                    .edit
                    .as_ref()
                    .is_some_and(|e| e.input.entity_id() == token)
            }) {
                return;
            }
            let display_id = owner
                .update(cx, |_, w, cx| w.display(cx).map(|d| d.id()))
                .ok()
                .flatten();
            let sz = size(px(420.), px(height));
            let bounds = Bounds::centered(display_id, sz, cx);
            let result = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    display_id,
                    titlebar: Some(TitlebarOptions {
                        title: Some(name.into()),
                        ..Default::default()
                    }),
                    is_minimizable: false,
                    window_min_size: Some(size(px(340.), px(height))),
                    ..Default::default()
                },
                |w, cx| {
                    let _ = dashboard.update(cx, |ui, _| {
                        if let Some(e) = ui.edit.as_mut() {
                            e.form = Some(w.window_handle());
                        }
                    });
                    let fallback = input.focus_handle(cx);
                    fallback.focus(w);
                    cx.new(|cx| {
                        // Matrix paging can remove the focused navigation button.
                        cx.on_focus_lost(w, move |_, w, _| fallback.focus(w))
                            .detach();
                        Form {
                            dashboard: dashboard.clone(),
                        }
                    })
                },
            );
            if let Err(error) = result {
                let _ = dashboard.update(cx, |ui, cx| {
                    ui.dismiss_dialog(cx);
                    ui.message = format!("編集画面を開けませんでした。{error}");
                });
            }
        });
    }
    // GPUI maps the first button to Return. The cancel role also maps Escape.
    fn ask_native(
        &self,
        token: EntityId,
        owner: AnyWindowHandle,
        (name, verb): (String, &'static str),
        detail: Option<String>,
        remove: bool,
        cx: &mut Context<Self>,
    ) {
        let dashboard = cx.weak_entity();
        cx.defer(move |cx| {
            if !dashboard.upgrade().is_some_and(|ui| {
                ui.read(cx)
                    .edit
                    .as_ref()
                    .is_some_and(|e| e.input.entity_id() == token)
            }) {
                return;
            }
            let prompt = owner.update(cx, |_, w, cx| {
                w.prompt(
                    PromptLevel::Warning,
                    &name,
                    detail.as_deref(),
                    &[PromptButton::cancel("キャンセル"), PromptButton::new(verb)],
                    cx,
                )
            });
            cx.spawn(async move |cx| {
                let yes = match prompt {
                    Ok(rx) => rx.await.ok() == Some(1),
                    Err(_) => false,
                };
                let _ = dashboard.update(cx, |ui, cx| {
                    let Some(e) = ui.edit.as_mut().filter(|e| e.input.entity_id() == token) else {
                        return;
                    };
                    if !yes && remove {
                        e.confirming = false;
                        return;
                    }
                    let ready =
                        yes && cx.windows().contains(&owner) && cx.windows().contains(&e.owner);
                    let mut args = e.args.clone();
                    let op = if remove {
                        args = json!({"id":args["id"]});
                        "virtual.remove".into()
                    } else {
                        e.op.clone()
                    };
                    if matches!(op.as_str(), "policy.grant" | "route.remove") {
                        args.as_object_mut().unwrap().remove("display");
                    }
                    let rev = e.rev.clone();
                    ui.dismiss_dialog(cx);
                    if ready {
                        ui.send(op, args, rev)
                    }
                });
            })
            .detach();
        });
    }
    pub(super) fn edit_matrix(&mut self, change: view::channels::Change, w: &mut Window) {
        if let Some(e) = &mut self.edit
            && let Some(matrix) = &mut e.matrix
        {
            e.error = Rc::make_mut(matrix)
                .change(change)
                .err()
                .unwrap_or_default()
                .to_owned();
            w.refresh();
        }
    }
    pub(super) fn check_matrix(&mut self, cx: &mut Context<Self>) {
        if let Some(e) = &self.edit
            && e.matrix.is_some()
            && (self.state.status["revision"] != e.rev
                || self.snapshot()["selection_generation"] != e.args["selection_generation"])
        {
            self.dismiss_dialog(cx);
            self.message = "設定が変更されたため、チャンネル編集を閉じました。".into();
        }
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn sheet_state(&self, cx: &App) -> Value {
        let Some(e) = self
            .edit
            .as_ref()
            .filter(|e| !e.key.is_empty() && e.matrix.is_none())
        else {
            return json!({});
        };
        let (mut title, verb, _) = e.labels();
        let field = if e.op == "param.set" {
            let id = e.key.trim_start_matches("set.");
            list(&self.snapshot()["form"])
                .iter()
                .find(|f| f["id"] == id)
        } else {
            None
        };
        let field_name = field.map(Dashboard::field_title);
        let label = match e.key.as_str() {
            _ if e.op == "param.set" => field_name.as_deref().unwrap_or("パラメータ"),
            "virtual.name" => "表示名",
            "set.buffer_size" => "バッファサイズ（フレーム）",
            "set.gain_db" => "ゲイン（dB）",
            key if key.starts_with("set.") => {
                let id = key.trim_start_matches("set.");
                list(&self.snapshot()["form"])
                    .iter()
                    .find(|f| f["id"] == id)
                    .and_then(|f| f["label"].as_str())
                    .unwrap_or(id)
            }
            _ => "プリセット名",
        };
        let n = &e.args["numeric"];
        let hint = if n.is_object() {
            format!(
                "{} 〜 {}（{} 刻み）{}",
                n["min"],
                n["max"],
                n["step"],
                if e.op == "engine.set" && e.key == "set.buffer_size" {
                    "　15 は自動調整"
                } else {
                    ""
                }
            )
        } else {
            String::new()
        };
        // Keep the unit visible even when AppKit truncates a long label.
        let unit = field
            .filter(|f| matches!(f["type"].as_str(), Some("number" | "integer")))
            .and_then(|f| f["unit"].as_str())
            .unwrap_or_default()
            .trim();
        let (label, hint) = if unit.is_empty() {
            (label, hint)
        } else {
            let short = [
                format!("（{unit}）"),
                format!("({unit})"),
                format!(" [{unit}]"),
                format!(" {unit}"),
            ]
            .iter()
            .find_map(|suffix| label.strip_suffix(suffix.as_str()))
            .map(str::trim_end)
            .filter(|name| !name.is_empty())
            .unwrap_or(label);
            if short.contains(unit) {
                (short, hint)
            } else {
                (short, format!("単位：{unit}　{hint}"))
            }
        };
        if e.op == "param.set" {
            title = format!("{label} の値を入力");
        }
        json!({"token":e.input.entity_id().to_string(),"title":title,"verb":verb,"label":label,"hint":hint,
            "value":e.input.read(cx).content.to_string(),"error":e.error,"virtual":e.key=="virtual.name",
            "channels":e.args["channels"].as_u64().unwrap_or(2),
            "remove":if e.op=="virtual.update"{virtuals::summary(e)}else{String::new()}})
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn sheet_event(&mut self, event: &Value, w: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.edit.as_mut().filter(|e| {
            event["token"] == e.input.entity_id().to_string()
                && !e.key.is_empty()
                && e.matrix.is_none()
        }) else {
            return;
        };
        match strval(&event["op"]) {
            "cancel" => self.dismiss_dialog(cx),
            "delete" if e.op == "virtual.update" => {
                let args = json!({"id":e.args["id"]});
                let rev = e.rev.clone();
                self.dismiss_dialog(cx);
                self.send("virtual.remove".into(), args, rev);
            }
            "save" => {
                if e.key == "virtual.name" {
                    e.args["channels"] = event["channels"].clone();
                }
                self.submit_text(strval(&event["text"]).to_owned(), w, cx);
            }
            _ => (),
        }
        cx.notify();
    }
    pub(super) fn submit_form(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self
            .edit
            .as_ref()
            .filter(|e| e.form == Some(w.window_handle()))
        else {
            return;
        };
        self.submit_text(e.input.read(cx).content.to_string(), w, cx);
    }
    fn parameter_text(f: &Value, input: &str) -> Result<Value, &'static str> {
        match strval(&f["type"]) {
            "string" => Ok(json!(input)),
            "number" | "integer" => {
                let n = input
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .ok_or("数値を入力してください。")?;
                let min = f["min"].as_f64();
                if min.is_some_and(|v| n < v) || f["max"].as_f64().is_some_and(|v| n > v) {
                    return Err("指定範囲内の数値を入力してください。");
                }
                if let Some(step) = f["step"].as_f64() {
                    let steps = (n - min.unwrap_or(0.)) / step;
                    if step <= 0. || !steps.is_finite() || (steps - steps.round()).abs() >= 1e-5 {
                        return Err("設定できる間隔に合わせて入力してください。");
                    }
                }
                if f["type"] == "integer" {
                    if n.fract() != 0. {
                        return Err("整数を入力してください。");
                    }
                    return Ok(json!(n as i64));
                }
                Ok(json!(n))
            }
            _ => Err("項目を選び直してください。"),
        }
    }
    fn submit_text(&mut self, s: String, w: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.edit.as_mut().filter(|e| !e.confirming) else {
            return;
        };
        let mut args = e.args.clone();
        let names = if e.op.starts_with("scene.") {
            "scenes"
        } else {
            "presets"
        };
        let snapshot = &self.state.status["data"]["snapshot"];
        let field = e
            .key
            .strip_prefix("set.")
            .or_else(|| e.key.strip_prefix("matrix."))
            .and_then(|id| list(&snapshot["form"]).iter().find(|f| f["id"] == id));
        let stale_parameter = e.op == "param.set"
            && (snapshot["selection_generation"] != e.args["selection_generation"]
                || field.is_none_or(|f| {
                    f["visible"] == false || f["locked"] == true || f["enabled"] == false
                }));
        let validation = if self.state.status["revision"] != e.rev || stale_parameter {
            Err("設定が変更されました。いったん閉じてやり直してください。")
        } else if self.live.busy() {
            Err("音量の変更を反映中です。少し待ってから保存してください。")
        } else if let Some(matrix) = &e.matrix {
            matrix
                .value()
                .map(|pairs| args["set"][e.key.trim_start_matches("matrix.")] = pairs)
        } else if e.key == "virtual.name" {
            virtuals::prepare(&mut args, &s, &self.state.devices["virtual"])
        } else if let Some(k) = e.key.strip_prefix("set.") {
            if e.op == "param.set" {
                Self::parameter_text(field.unwrap(), &s).map(|value| {
                    args.as_object_mut().unwrap().remove("numeric");
                    args.as_object_mut().unwrap().remove("text");
                    args["set"][k] = value;
                })
            } else if e.args["numeric"].is_object() {
                view::number_input(&e.args, &s).map(|number| {
                    args.as_object_mut().unwrap().remove("numeric");
                    args["set"][k] = number;
                })
            } else {
                args["set"][k] = if args["text"] == true {
                    json!(s)
                } else {
                    serde_json::from_str(&s).unwrap_or(json!(s))
                };
                args.as_object_mut().unwrap().remove("text");
                Ok(())
            }
        } else if s.trim().is_empty()
            || s.len() > 200
            || s.chars().any(|c| c.is_control() || matches!(c, '/' | '\\'))
        {
            Err("名前を入力し、長さと区切り文字を確認してください。")
        } else if list(&self.state.status["data"]["snapshot"][names])
            .iter()
            .any(|row| row["id"] == s.trim())
        {
            Err("同じ名前のプリセットがあります。別の名前を入力してください。")
        } else {
            args[&e.key] = json!(s.trim());
            Ok(())
        };
        if let Err(error) = validation {
            e.error = error.into();
            if e.form.is_some() {
                e.input.focus_handle(cx).focus(w);
            }
            w.refresh();
            return;
        }
        if self
            .tx
            .try_send((e.op.clone(), args, e.rev.clone()))
            .is_err()
        {
            e.error = "操作が混み合っています。もう一度お試しください。".into();
            w.refresh();
            return;
        }
        self.dismiss_dialog(cx);
    }
}

#[cfg(test)]
mod parameter_tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn preset_text_preserves_string_and_checks_partial_numeric_limits() {
        let input = Dashboard::parameter_text;
        assert_eq!(
            input(&json!({"type":"string"}), " 001 ").unwrap(),
            json!(" 001 ")
        );
        let integer = json!({"type":"integer","max":10});
        assert!(input(&integer, "9.5").is_err());
        assert!(input(&integer, "11").is_err());
        assert_eq!(input(&integer, "-30").unwrap(), json!(-30));
        assert!(input(&json!({"type":"number","step":0.2}), "1.1").is_err());
        assert!(input(&json!({"type":"number"}), "NaN").is_err());
    }
}
