//! The provider renders the controls. AudioRouter owns the IPC and scope of each view.
use super::*;

fn scope(p: &Value, uid: &str) -> Option<Value> {
    let mut rows = list(&p["devices"]).iter().filter(|d| d["uid"] == uid);
    let d = rows.next()?;
    if uid.is_empty()
        || rows.next().is_some()
        || p["transport"] != "service"
        || p["selectionProfile"] != 2
        || !p["selection"]["panel"].is_string()
        || p["pending"] == true
        || p["error"].is_string()
        || d["readonly"] == true
        || d["halOnly"] == true
        || ["id", "owner_epoch", "declarationHash"]
            .iter()
            .any(|k| strval(&p[*k]).is_empty())
    {
        return None;
    }
    Some(
        json!({"uid":uid,"provider":p["id"],"owner_epoch":p["owner_epoch"],"declarationHash":p["declarationHash"],"revision":d["revision"].as_u64()?}),
    )
}
fn matches_panel(scope: &Value, id: &str, response: &Value) -> bool {
    !id.is_empty()
        && response["display_id"] == id
        && response["panel"].is_object()
        && scope.as_object().is_some_and(|obj| {
            !obj.is_empty() && obj.iter().all(|(k, v)| response[k.as_str()] == *v)
        })
}
fn request(p: &Value, response: &Value, uid: &str, event: &Value) -> Option<(String, Value)> {
    let mut args = scope(p, uid)?;
    if !matches_panel(&args, event["display_id"].as_str()?, response)
        || event["uid"] != uid
        || event["owner_epoch"] != args["owner_epoch"]
        || event["expected_revision"] != args["revision"]
    {
        return None;
    }
    let op = event["op"].as_str()?;
    let field = match op {
        "provider.put" if p["selection"]["put"].is_string() && event["payload"].is_object() => {
            args["payload"] = event["payload"].clone();
            "payload"
        }
        "provider.rename" => {
            let d = list(&p["devices"]).iter().find(|d| d["uid"] == uid)?;
            if !list(&p["kinds"])
                .iter()
                .any(|k| k["id"] == d["kind"] && k["rename"].is_string())
            {
                return None;
            }
            let name = event["name"].as_str()?.trim();
            if name.is_empty() || name.len() > 127 || name.chars().any(char::is_control) {
                return None;
            }
            args.as_object_mut()?.remove("declarationHash");
            args["values"] = json!({"name":name});
            "name"
        }
        _ => return None,
    };
    event
        .as_object()?
        .keys()
        .all(|k| {
            matches!(
                k.as_str(),
                "uid" | "display_id" | "expected_revision" | "owner_epoch" | "op"
            ) || k == field
        })
        .then_some((op.into(), args))
}

fn device_request(p: &Value, uid: &str, event: &Value) -> Option<(String, Value)> {
    let d = list(&p["devices"]).iter().find(|d| d["uid"] == uid)?;
    let k = list(&p["kinds"]).iter().find(|k| k["id"] == d["kind"])?;
    if !k["update"].is_string()
        || !event["values"]
            .as_object()?
            .keys()
            .all(|key| list(&k["settings"]).iter().any(|f| f["key"] == *key))
        || event["op"] != "provider.update"
        || event["uid"] != uid
        || event["provider"] != p["id"]
        || !d["revision"].is_u64()
        || event["revision"] != d["revision"]
        || event["values"].as_object()?.is_empty()
    {
        return None;
    }
    Some((
        "provider.update".into(),
        json!({"provider":p["id"],"uid":uid,"revision":d["revision"],"values":event["values"]}),
    ))
}

impl device_ui::Host {
    fn selection_state(
        &mut self,
        p: &Value,
        uid: &str,
        slot: usize,
        cx: &mut Context<Dashboard>,
    ) -> Value {
        let current = scope(p, uid).unwrap_or_default();
        let visible = self.visible();
        if self.scope != current || !visible {
            self.scope = current;
            self.response = Value::Null;
            self.query.clear();
            self.polled = false;
        }
        if self.scope.is_null() || !visible {
            let reason = strval(&p["error"]);
            if visible && !reason.is_empty() && p["pending"] != true {
                let error = group::provider_error(reason);
                return json!({"error":error,"provider_error":error});
            }
            return json!({"pending":true});
        }
        if self.presented && self.query.is_empty() && self.pending == 0 && !self.polled {
            static SERIAL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
            let token = self.token;
            let id = format!("{token}-{}", SERIAL.fetch_add(1, Ordering::Relaxed));
            self.query = id.clone();
            self.polled = true;
            let mut args = self.scope.clone();
            args["display_id"] = json!(id);
            let task = cx.background_executor().spawn(async move {
                rpc("provider.panel", args, Value::Null).map(|mut r| r["data"].take())
            });
            cx.spawn(async move |weak, cx| {
                let result = task.await;
                let _ = weak.update(cx, |d, cx| {
                    let h = &mut d.form_hosts[slot];
                    if h.token != token || h.query != id {
                        return;
                    }
                    h.query.clear();
                    if !h.visible()
                        || h.pending != 0
                        || group::provider(&d.state.devices, &h.uid)
                            .and_then(|p| scope(p, &h.uid))
                            .as_ref()
                            != Some(&h.scope)
                    {
                        h.response = Value::Null;
                        return;
                    }
                    h.response = match result {
                        Ok(value) if matches_panel(&h.scope, &id, &value) => value,
                        Ok(_) => Value::Null,
                        Err(e) if e.contains("stale") || e.contains("conflict") => Value::Null,
                        Err(e) => json!({"error":group::provider_error(&e)}),
                    };
                    cx.notify();
                });
            })
            .detach();
        }
        if let Some(error) = self.response["error"].as_str() {
            return json!({"error":error,"provider_error":error});
        }
        if self.response.is_null() {
            return json!({"pending":true});
        }
        json!({"panel":self.response["panel"],"revision":self.scope["revision"],"owner_epoch":self.scope["owner_epoch"],"display_id":self.response["display_id"]})
    }
}

impl Dashboard {
    #[cfg(native_forms)]
    pub(super) fn sync_manager_panel(&mut self, w: &Window, cx: &mut Context<Self>) {
        for slot in 0..self.form_hosts.len() {
            self.sync_form_panel(slot, w, cx);
        }
    }

    #[cfg(native_forms)]
    fn sync_form_panel(&mut self, slot: usize, w: &Window, cx: &mut Context<Self>) {
        unsafe extern "C" {
            fn ARManagerPanel(
                uid: *mut *const std::ffi::c_char,
                individual: i32,
            ) -> *mut std::ffi::c_void;
        }
        let mut uid = std::ptr::null();
        // SAFETY: ARManagerPanel borrows the selected view and its UTF-8 UID
        // on AppKit's main thread. Copy the UID before calling any provider.
        let parent = unsafe { ARManagerPanel(&mut uid, slot as i32) };
        let Some(parent) = std::ptr::NonNull::new(parent) else {
            if self.form_hosts[slot].token != 0 {
                self.form_hosts[slot] = Default::default();
            }
            return;
        };
        let uid = unsafe { std::ffi::CStr::from_ptr(uid) }
            .to_string_lossy()
            .into_owned();
        let uid = uid.as_str();
        let Some(p) =
            group::provider(&self.state.devices, uid).filter(|p| crate::signed_ui::allowed(p))
        else {
            self.form_hosts[slot] = Default::default();
            return;
        };
        let mut state = json!({});
        state["uid"] = json!(uid);
        state["provider_id"] = p["id"].clone();
        if crate::signed_ui::manager_size(p).is_some() {
            state["presentation"] = json!("manager");
        }
        if p["transport"] == "builtin" {
            state["routing_has_draft"] = self.data()["has_draft"].clone();
            state["provider_error"] = p["error"].clone();
        }
        state["device"] = list(&p["devices"])
            .iter()
            .find(|d| d["uid"] == uid)
            .cloned()
            .unwrap_or_default();
        if p["transport"] != "service" {
            state["revision"] = state["device"]["revision"].clone();
            if p["error"].is_string() {
                state["error"] = p["error"].clone();
            }
        }
        let mut bindings = list(&self.snapshot()["processors"])
            .iter()
            .filter(|q| q["uid"] == uid);
        let first = bindings.next().map(|q| q["id"].clone()).unwrap_or_default();
        let multiple = bindings.next().is_some();
        let host = &mut self.form_hosts[slot];
        if multiple {
            if host.token != 0 {
                *host = Default::default();
            }
            host.incident(
                w,
                "複数の処理に割り当てられています。ルーティングを確認してください。",
            );
            return;
        }
        state["processor_id"] = first;
        host.sync(uid, p, parent, slot, cx);
        if host.failed() {
            let error = host.failure();
            host.incident(w, error);
            return;
        }
        if p["transport"] == "service" && p["selection"].is_object() {
            let extra = host.selection_state(p, uid, slot, cx);
            state
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
        }
        if state["pending"] != true {
            host.incident(w, strval(&state["error"]));
        }
        host.update(state);
        host.place();
    }
    pub(super) fn device_event(&mut self, token: usize, event: &Value) {
        if token == 0 || self.edit.is_some() {
            return;
        }
        let Some(slot) = self.form_hosts.iter().position(|host| host.token == token) else {
            return;
        };
        let host = &mut self.form_hosts[slot];
        let uid = host.uid.clone();
        let p = group::provider(&self.state.devices, &uid);
        let Some(p) = p else {
            return;
        };
        if p["id"] != host.declaration[0] || p["declarationHash"] != host.declaration[6] {
            return;
        }
        if p["transport"] == "service"
            && p["selection"].is_object()
            && (!host.visible()
                || host.pending != 0
                || !scope(p, &uid).is_some_and(|key| {
                    matches_panel(&key, strval(&event["display_id"]), &host.response)
                }))
        {
            return;
        }
        if event["op"] == "error" && event["uid"] == uid {
            if let Some(msg) = event["message"].as_str().filter(|s| s.len() <= 4096) {
                failure::report(None, msg);
            }
            return;
        }
        let Some((op, mut args)) =
            (if p["transport"] == "service" && event["op"] != "provider.update" {
                request(p, &host.response, &uid, event)
            } else {
                device_request(p, &uid, event)
            })
        else {
            host.message = "デバイスの状態が変わりました。もう一度操作してください。".into();
            failure::report(None, &host.message);
            return;
        };
        if host.pending > 0 {
            return;
        }
        args["_host"] = json!(token);
        args["_target_name"] = list(&p["devices"])
            .iter()
            .find(|d| d["uid"] == uid)
            .map(|d| d["name"].clone())
            .unwrap_or_else(|| json!(uid));
        host.message.clear();
        if self.tx.try_send((op, args, Value::Null)).is_err() {
            host.message = "操作が混み合っています。もう一度操作してください。".into();
            failure::report(None, &host.message);
        } else {
            #[cfg(native_forms)]
            crate::native_forms::track_manager_update(slot, token, uid, p);
            host.pending += 1;
            host.query.clear();
            host.polled = false;
        }
    }
    pub(crate) fn device_reply(&mut self, token: usize, name: &str, result: Result<(), String>) {
        #[cfg(native_forms)]
        let manager_update = crate::native_forms::finish_manager_update(token, &self.state.devices);
        let host = if let Some(host) = self
            .form_hosts
            .iter_mut()
            .find(|h| token != 0 && h.token == token)
        {
            host
        } else {
            #[cfg(native_forms)]
            if manager_update && let Err(err) = &result {
                failure::report(None, &format!("「{name}」　{}", failure::summary(err)));
            }
            return;
        };
        if let Err(err) = &result
            && (host.window.is_none() || host.visible())
        {
            failure::report(None, &format!("「{name}」　{}", failure::summary(err)));
        }
        host.response = Value::Null;
        host.pending = host.pending.saturating_sub(1);
        match result {
            Ok(_) => host.message.clear(),
            Err(err) => host.message = err,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn provider_update_is_scoped_to_one_declared_device() {
        let p = json!({"id":"net.example.input","kinds":[{"id":"line","update":"edit","settings":[{"key":"name"}]}],"devices":[{"kind":"line","uid":"fixture","revision":8}]});
        let e = json!({"op":"provider.update","provider":p["id"],"uid":"fixture","revision":8,"values":{"name":"new"},"extra":true});
        assert_eq!(
            device_request(&p, "fixture", &e).unwrap().1,
            json!({"provider":p["id"],"uid":"fixture","revision":8,"values":{"name":"new"}})
        );
        for key in ["uid", "provider", "revision", "values", "op"] {
            let mut stale = e.clone();
            stale[key] = Value::Null;
            assert!(device_request(&p, "fixture", &stale).is_none());
        }
    }
    #[::core::prelude::v1::test]
    fn selection_binds_provider_window_and_exact_snapshot() {
        for (owner, uid, method) in [
            ("org.alpha", "a/port", "alpha.change"),
            ("org.beta", "b/port", "beta.edit"),
        ] {
            let p = json!({"transport":"service","id":owner,"selectionProfile":2,"selection":{"panel":"read","put":method},"owner_epoch":"boot","declarationHash":"hash","devices":[{"id":"same","uid":uid,"revision":3}]});
            let mut reply = scope(&p, uid).unwrap();
            reply["display_id"] = json!("one");
            reply["panel"] = json!({"provider":"other","op":"x"});
            let event = json!({"op":"provider.put","uid":uid,"expected_revision":3,"owner_epoch":"boot","display_id":"one","payload":{"op":"untrusted","uid":"other","local":"same"}});
            let (_, args) = request(&p, &reply, uid, &event).unwrap();
            assert_eq!(args["uid"], uid);
            assert_eq!(args["provider"], owner);
            assert_eq!(args["payload"], event["payload"]);
            for key in [
                "uid",
                "provider",
                "revision",
                "owner_epoch",
                "declarationHash",
                "display_id",
                "panel",
            ] {
                let mut stale = reply.clone();
                stale[key] = Value::Null;
                assert!(request(&p, &stale, uid, &event).is_none());
            }
            for key in [
                "op",
                "display_id",
                "expected_revision",
                "owner_epoch",
                "uid",
                "payload",
            ] {
                let mut stale = event.clone();
                stale[key] = Value::Null;
                assert!(request(&p, &reply, uid, &stale).is_none());
            }
            let mut switched = reply.clone();
            switched["display_id"] = json!("two");
            assert!(request(&p, &switched, uid, &event).is_none());
            for k in ["id", "owner_epoch", "declarationHash"] {
                let mut replacement = p.clone();
                replacement[k] = json!("replaced");
                assert!(request(&replacement, &reply, uid, &event).is_none());
            }
            let mut busy = p.clone();
            busy["pending"] = json!(true);
            assert!(request(&busy, &reply, uid, &event).is_none());
        }
    }
}
