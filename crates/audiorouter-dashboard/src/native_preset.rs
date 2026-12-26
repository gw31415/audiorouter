//! AppKit's preset panel is a projection of the evaluated form. The dashboard
//! owns the single main window and all IPC, validation and gesture queues.
use super::*;
use channels::{Change, Mapping, Matrix, PAGE, pairs};
use std::cell::RefCell;
thread_local! {
    static MATRIX:RefCell<Option<(Value,Matrix)>>=const {RefCell::new(None)};
    static DRAG:RefCell<Option<Gesture>>=const {RefCell::new(None)};
}
fn target(s: &Value, revision: &Value, id: &Value) -> Value {
    json!(["parameter_matrix", id, s["selection_generation"], revision])
}
impl Dashboard {
    pub(crate) fn parameter_matrix(&self) -> Value {
        MATRIX.with(|slot|{
            let state=slot.borrow();
            let Some((key,m))=state.as_ref() else{return json!({})};
            let maps=Mapping::available(m.sizes[0],m.sizes[1]);
            let current=maps.iter().position(|item|{let mut r=json!({});item.apply(&mut r);pairs(&r).eq(pairs(&m.route))});
            let cells=pairs(&m.route).filter(|&(a,b)|a>m.start[0]&&a<=m.start[0]+PAGE&&b>m.start[1]&&b<=m.start[1]+PAGE).map(|(a,b)|[a,b]).collect::<Vec<_>>();
            json!({"parameter":true,"target":key,"title":m.label,"stale":key!=&target(self.snapshot(),&self.state.status["revision"],&key[1]),
                "start":m.start,"sizes":m.sizes,"page":PAGE,"cells":cells,"maps":maps.iter().map(|m|m.title()).collect::<Vec<_>>(),"current":current.map_or(-1,|n|n as i64),"enabled":pairs(&m.route).next().is_some(),"existing":false})
        })
    }
    pub(crate) fn preset_state(&self) -> Value {
        if self.panel != "preset" {
            MATRIX.with(|slot| slot.borrow_mut().take());
            DRAG.with(|slot| slot.borrow_mut().take());
            return Value::Null;
        }
        let s = self.snapshot();
        let fields = list(&s["form"])
            .iter()
            .filter(|f| compact::preset_field(s, f))
            .map(|f| {
                let mut row = Self::project_field(f);
                if let Some(value) = self
                    .live
                    .value(&live::Control::Parameter(strval(&f["id"]).into()))
                {
                    row["value"] = value.clone();
                }
                if f["type"] == "multiselect" && s["app_capture"]["binding"] == f["id"] {
                    row["applications"] = json!(true);
                    let status = &self.data()["app_capture"];
                    let note = match strval(&status["code"]) {
                        "app_pending" => "選択したアプリの再生を待っています。",
                        "app_unavailable" => {
                            "音声を取得できません。Macの録音権限を確認してください。"
                        }
                        "app_disabled" if status["message"] == "approval_required" => {
                            "配線を選び「この接続を許可…」を押してください。"
                        }
                        "app_disabled" => "アプリ音声は無効です。配線を確認してください。",
                        _ => "",
                    };
                    if !note.is_empty() {
                        row["note"] = json!(note);
                    }
                }
                row["editable"] = json!(
                    row["editable"] == true
                        && self.state.status["ok"] == true
                        && self.edit.is_none()
                );
                row
            })
            .collect::<Vec<_>>();
        json!({"target":[s["selection_generation"],self.state.status["revision"]],"fields":fields,"message":self.message})
    }
    pub(crate) fn preset_event(&mut self, e: &Value, w: &mut Window, cx: &mut Context<Self>) {
        if self.panel != "preset" {
            return;
        }
        let op = strval(&e["op"]);
        let key = &e["target"];
        let matrix = key[0] == "parameter_matrix";
        if op == "close" {
            if matrix {
                MATRIX.with(|slot| slot.borrow_mut().take());
            } else {
                self.panel = "";
            }
            return;
        }
        if op == "end" {
            DRAG.with(|slot| slot.borrow_mut().take());
            return;
        }
        let id = if matrix { &key[1] } else { &e["id"] };
        let state = self.preset_state();
        let Some(f) = list(&state["fields"])
            .iter()
            .find(|f| f["id"] == *id && f["editable"] == true)
        else {
            return;
        };
        let rev = &self.state.status["revision"];
        let generation = &self.snapshot()["selection_generation"];
        if (matrix && key != &target(self.snapshot(), rev, id))
            || (!matrix && *key != state["target"])
        {
            self.message = "設定が変更されました。もう一度操作してください。".into();
            return;
        }
        let value = if matrix {
            let index = e["index"].as_u64().unwrap_or_default() as usize;
            let result: Result<Option<Value>, &'static str> = MATRIX.with(|slot| {
                let mut slot = slot.borrow_mut();
                let Some((_, m)) = slot.as_mut().filter(|(k, _)| k == key) else {
                    return Ok(None);
                };
                let change = match op {
                    "map" if index < 3 => {
                        Change::Map([Mapping::Mono, Mapping::Dual, Mapping::Stereo][index])
                    }
                    "page" => Change::Page(index, e["start"].as_u64().unwrap_or_default() as usize),
                    "cell" => {
                        Change::Toggle(index, e["column"].as_u64().unwrap_or_default() as usize)
                    }
                    "apply" => {
                        let value = m.value()?;
                        slot.take();
                        return Ok(Some(value));
                    }
                    _ => return Ok(None),
                };
                m.change(change)?;
                Ok(None)
            });
            match result {
                Ok(Some(value)) => value,
                Ok(None) => return,
                Err(msg) => {
                    self.message = String::from(msg);
                    return;
                }
            }
        } else {
            match op {
                "multi" if f["type"] == "multiselect" => {
                    if let Some(on) = e["value"].as_bool() {
                        self.multi_toggle(strval(id), strval(&e["option"]), on, cx);
                    }
                    return;
                }
                "matrix" => {
                    if let Some(m) = Matrix::new(f) {
                        MATRIX
                            .with(|slot| slot.replace(Some((target(self.snapshot(), rev, id), m))));
                    }
                    return;
                }
                "edit" if matches!(strval(&f["type"]), "string" | "number" | "integer") => {
                    self.act(Self::parameter_edit(f, generation), w, cx);
                    return;
                }
                "boolean" if f["type"] == "boolean" && e["value"].is_boolean() => {
                    e["value"].clone()
                }
                "option" if matches!(strval(&f["type"]), "device" | "enum") => {
                    let Some(option) = e["index"]
                        .as_u64()
                        .and_then(|i| list(&f["options"]).get(i as usize))
                    else {
                        return;
                    };
                    if e["option"] != option["id"] {
                        return;
                    }
                    option["id"].clone()
                }
                "reset"
                    if f["default"].is_number()
                        && matches!(strval(&f["type"]), "integer" | "number") =>
                {
                    f["default"].clone()
                }
                "slide" if matches!(strval(&f["type"]), "integer" | "number") => {
                    let Some(n) = e["value"].as_f64() else { return };
                    let value = if f["type"] == "integer" {
                        json!(n.round() as i64)
                    } else {
                        json!(n)
                    };
                    let generation = generation.clone();
                    let revision = rev.clone();
                    DRAG.with(|slot| {
                        let mut slot = slot.borrow_mut();
                        if slot
                            .as_ref()
                            .is_some_and(|g| g.field["id"] != *id || g.generation != generation)
                        {
                            slot.take();
                        }
                        let g = slot.get_or_insert_with(|| Gesture {
                            origin: point(px(0.), px(0.)),
                            moved: true,
                            field: f.clone(),
                            route: None,
                            generation,
                            revision,
                            last: Value::Null,
                            live: None,
                            track: None,
                        });
                        if value != g.last {
                            g.last = value;
                            self.live_value(g, cx);
                        }
                        if e["tracking"] != true {
                            slot.take();
                        }
                    });
                    return;
                }
                _ => return,
            }
        };
        self.act(
            call(
                "param.set",
                json!({"selection_generation":generation,"set":{(strval(id)):value}}),
            ),
            w,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn native_preset_titles_preserve_custom_labels() {
        assert_eq!(
            Dashboard::field_title(&json!({"id":"some_property","label":"マイクを切る"})),
            "マイクを切る"
        );
        assert_eq!(
            Dashboard::field_title(&json!({"id":"low_cut_Hz"})),
            "Low cut Hz"
        );
    }
    #[::core::prelude::v1::test]
    fn native_preset_options_only_follow_declared_fields() {
        for options in [Value::Null, json!([]), json!({})] {
            let f = Dashboard::project_field(
                &json!({"type":"device","options":options,"value":"absent"}),
            );
            assert_eq!(f["options"], json!([]));
            assert_eq!(f["placeholder"], "未接続");
            assert_eq!(f["editable"], false);
        }
        let f = Dashboard::project_field(
            &json!({"type":"enum","options":["default",{"id":"a","label":"one"},{"id":"b","label":"one"}]}),
        );
        assert_eq!(f["placeholder"], "未選択");
        assert_ne!(f["options"][1]["label"], f["options"][2]["label"]);
        assert_eq!(f["options"][1]["id"], "a");
    }
}
