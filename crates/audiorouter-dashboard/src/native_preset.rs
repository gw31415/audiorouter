//! AppKit's preset panel is a projection of the evaluated form. The dashboard
//! owns the single main window and all IPC, validation and gesture queues.
use super::*;
use channels::{Change, Mapping, Matrix, PAGE, pairs};
use std::cell::RefCell;
thread_local! {
    static MATRIX:RefCell<Option<(Value,Matrix)>>=const {RefCell::new(None)};
    static PRESENTATION:std::cell::Cell<u64>=const {std::cell::Cell::new(0)};
    static MANAGER:RefCell<Value>=const {RefCell::new(Value::Null)};
    static DRAG:RefCell<Option<Gesture>>=const {RefCell::new(None)};
}
fn target(s: &Value, revision: &Value, id: &Value) -> Value {
    json!(["parameter_matrix", id, s["selection_generation"], revision])
}
fn entries(s: &Value) -> Vec<Value> {
    let choices = manage::choices(s);
    choices
        .iter()
        .map(|&(mode, item)| {
            let id = &item["id"];
            json!({"key":[mode,id],"label":manage::display_name(s,mode,item,&choices),
        "enabled":manage::allowed(item),
        "remove":!manage::protected(s,mode,id),"reason":item["reason"]})
        })
        .collect()
}
impl Dashboard {
    pub(crate) fn open_presets(&mut self) {
        PRESENTATION.with(|seq| seq.set(seq.get().wrapping_add(1)));
        if self.panel == "manage-presets" {
            return;
        }
        self.panel = "manage-presets";
        self.popup = "";
        MATRIX.with(|m| m.borrow_mut().take());
        MANAGER.with(|m| m.replace(Value::Null));
        self.refresh_presets();
    }
    pub(crate) fn refresh_presets(&mut self) {
        if self.panel != "manage-presets" {
            return;
        }
        let s = self.snapshot();
        let rows = entries(s);
        let selected = MANAGER.with(|m| m.borrow()["target"][0].clone());
        let row = rows
            .iter()
            .find(|r| r["key"] == selected)
            .or_else(|| rows.iter().find(|r| r["key"] == json!(manage::target(s))))
            .or_else(|| rows.first())
            .unwrap_or(&Value::Null);
        let key = &row["key"];
        let rev = &self.state.status["revision"];
        let target = json!([key, rev]);
        MANAGER.with(|m| {
            let mut m = m.borrow_mut();
            if m["target"] == target {
                return;
            }
            *m = json!({"manager":true,"target":target,"rows":rows,"fields":[],"item":row});
            if row.is_null() {
                m["item"] = json!({"label":"","remove":false});
                m["message"] = json!("プリセットがありません。");
            } else if row["enabled"] != true {
                m["message"] = json!(row["reason"].as_str().unwrap_or("現在は使用できません。"));
            } else if self
                .tx
                .try_send((
                    "settings.form".into(),
                    json!({"mode":key[0],"id":key[1]}),
                    rev.clone(),
                ))
                .is_err()
            {
                m["message"] = json!("設定を読み込めませんでした。");
            } else {
                m["message"] = json!("読み込み中…");
            }
        });
    }
    pub(crate) fn receive_preset(&self, key: Value, result: Result<Value, String>) {
        MANAGER.with(|m| {
            let mut m = m.borrow_mut();
            if self.panel != "manage-presets" || m["target"] != key {
                return;
            }
            match result {
                Ok(form) => {
                    m["fields"] = json!(
                        list(&form["fields"])
                            .iter()
                            .filter(|f| f["visible"] != false)
                            .map(Self::project_field)
                            .collect::<Vec<_>>()
                    );
                    m["message"] = json!("調整できる項目がありません。");
                }
                Err(error) => m["message"] = json!(error),
            }
        });
    }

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
        if self.panel == "manage-presets" {
            let mut state = MANAGER.with(|m| m.borrow().clone());
            state["presentation"] = json!(PRESENTATION.with(|seq| seq.get()));
            return state;
        }
        if self.panel != "preset" {
            MATRIX.with(|slot| slot.borrow_mut().take());
            DRAG.with(|slot| slot.borrow_mut().take());
            return Value::Null;
        }
        let s = self.snapshot();
        let fields = compact::preset_fields(s)
            .map(|f| {
                let mut row = Self::project_field(f);
                if let Some(value) = self
                    .live
                    .value(&live::Control::Parameter(strval(&f["id"]).into()))
                {
                    row["value"] = value.clone();
                }
                row["editable"] = json!(
                    row["editable"] == true
                        && self.state.status["ok"] == true
                        && self.edit.is_none()
                );
                row
            })
            .collect::<Vec<_>>();
        json!({"target":[s["selection_generation"],self.state.status["revision"]],"fields":fields})
    }
    pub(crate) fn preset_event(&mut self, e: &Value, w: &mut Window, cx: &mut Context<Self>) {
        let managing = self.panel == "manage-presets";
        if !managing && self.panel != "preset" {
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
        if managing && !matrix {
            if *key != state["target"] || key[1] != self.state.status["revision"] {
                return;
            }
            let row = &state["item"];
            match op {
                "select" => {
                    if list(&state["rows"]).iter().any(|r| r["key"] == e["key"]) {
                        MATRIX.with(|m| m.borrow_mut().take());
                        MANAGER.with(|m| m.replace(json!({"target":[e["key"]]})));
                        self.refresh_presets();
                    }
                    return;
                }
                "delete" if row["remove"] == true => {
                    self.send(
                        if key[0][0] == "scene" {
                            "scene.delete"
                        } else {
                            "settings.delete"
                        }
                        .into(),
                        json!({"id":key[0][1]}),
                        key[1].clone(),
                    );
                    return;
                }
                _ => {}
            }
        }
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
            crate::failure::report(None, "設定が変更されました。もう一度操作してください。");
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
                    crate::failure::report(None, msg);
                    return;
                }
            }
        } else {
            match op {
                "text" if managing => match Self::parameter_text(f, strval(&e["value"])) {
                    Ok(v) => v,
                    Err(msg) => {
                        crate::failure::report(None, msg);
                        return;
                    }
                },
                "multi" if managing && f["type"] == "multiselect" => {
                    let mut items = list(&f["value"]).to_vec();
                    items.retain(|v| v != &e["option"]);
                    if e["value"] == true {
                        items.push(e["option"].clone());
                    }
                    json!(items)
                }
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
                "edit" if managing => return,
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
                    if managing {
                        self.send(
                            "settings.edit".into(),
                            json!({"mode":key[0][0],"id":key[0][1],"set":{(strval(id)):value}}),
                            rev.clone(),
                        );
                        return;
                    }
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
        if managing {
            let selected = &state["target"][0];
            self.send(
                "settings.edit".into(),
                json!({"mode":selected[0],"id":selected[1],"set":{(strval(id)):value}}),
                rev.clone(),
            );
            return;
        }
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
    fn presets_protect_bases_and_distinguish_saved_versions() {
        let s = json!({"scenes":[{"id":"one","preset":"one"}],"presets":[{"id":"one"}],"startup":{"preset":"one"}});
        let rows = entries(&s);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["remove"], true);
        assert_eq!(rows[1]["remove"], false);
        assert_ne!(rows[1]["key"], rows[0]["key"]);
        assert!(rows.iter().all(|r| r.get("default").is_none()));
        assert!(entries(&json!({})).is_empty());
    }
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
