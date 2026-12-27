//! Fixed device control is a resident responsibility. Routing can borrow the
//! same serialized AC01 writer. Only the signed provider interprets its file.
use super::*;
use crate::provider::{self, Manifest};

type Load = mpsc::Receiver<Result<(Manifest, Value)>>;
type Reply = (mpsc::SyncSender<Value>, Value);

#[derive(Default)]
pub(super) struct Resident {
    uid: String,
    declaration: Value,
    manifest: Option<Manifest>,
    loading: Option<Load>,
    saving: Option<mpsc::Receiver<Result<Value>>>,
    pub(super) reply: Option<Reply>,
    retry: Option<Instant>,
    error: Option<String>,
    saved: Value,
    live: Value,
    epoch: String,
    binding: Value,
    owned: bool,
    busy: bool,
    handoff: Option<Instant>,
    imported: bool,
    generation: Option<provider::RouteControl>,
}

fn assignment(rows: &Value, uid: &str) -> Result<Option<Value>> {
    let mut matching = rows
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["uid"] == uid);
    let first = matching.next().cloned();
    ensure!(
        matching.next().is_none(),
        "conflict: ambiguous processor assignment"
    );
    Ok(first)
}

impl Resident {
    pub(super) fn occupied(&self, uid: &str) -> bool {
        self.uid == uid && self.busy
    }
    pub(super) fn needs_reply(&self) -> bool {
        self.saving.is_some() && self.reply.is_none()
    }
    fn delegated(&self) -> bool {
        self.busy
            && self
                .handoff
                .is_some_and(|at| at.elapsed() < Duration::from_secs(5))
    }
    fn transition(&mut self, owned: bool, busy: bool, binding: Value) {
        if self.binding != binding
            || (self.owned, self.busy) != (owned, busy)
            || self.epoch.is_empty()
        {
            self.epoch = format!("{:013x}{:013x}", counter(), counter());
            self.binding = binding;
            self.owned = owned;
            if self.busy != busy {
                self.imported = false;
            }
            self.busy = busy;
            self.handoff = None;
        }
    }
    fn load(&mut self, uid: String, p: Value) {
        let (tx, rx) = mpsc::channel();
        self.uid = uid.clone();
        self.declaration = p.clone();
        self.loading = Some(rx);
        thread::spawn(move || {
            let result = (|| {
                let schema = provider::descriptor(&uid).map_err(anyhow::Error::msg)?;
                ensure!(schema.uid == uid, "unverified control UID");
                let data = providers::standalone_call(&p, &uid, None)?;
                schema
                    .validate(&data["params"])
                    .map_err(anyhow::Error::msg)?;
                Ok((schema, data))
            })();
            let _ = tx.send(result);
        });
    }
    fn update(&mut self, a: &Value, op: &str) -> Result<Value> {
        ensure!(
            a["owner_epoch"] == self.epoch && !self.epoch.is_empty(),
            "conflict: control owner changed"
        );
        let schema = self
            .manifest
            .as_ref()
            .context("unavailable: control pending")?;
        if op == "provider.control_handoff" {
            ensure!(self.busy, "conflict: no prior controller");
            schema.validate(&a["params"]).map_err(anyhow::Error::msg)?;
            // A later probe may carry preset values we ourselves sent.
            // Import only the original standalone snapshot for this bridge.
            if !self.imported {
                self.imported = true;
                self.live = a["params"].clone();
            }
            self.handoff = Some(Instant::now());
            return Ok(self.live.clone());
        }
        ensure!(self.binding.is_null(), "conflict: use assigned processor");
        ensure!(
            self.owned || self.delegated(),
            "busy: device controlled elsewhere"
        );
        ensure!(self.saving.is_none(), "busy: save pending");
        if op == "provider.control_set" {
            let mut next = self.live.clone();
            let patch = a["set"]
                .as_object()
                .context("invalid_request: expected parameters")?;
            ensure!(!patch.is_empty(), "invalid_request: missing parameters");
            for (k, v) in patch {
                next[k] = v.clone();
            }
            schema.validate(&next).map_err(anyhow::Error::msg)?;
            return Ok(next);
        }
        ensure!(
            a["revision"].is_string() && a["revision"] == self.saved["revision"],
            "conflict: standalone settings changed"
        );
        if op == "provider.control_reset" {
            return Ok(self.saved["params"].clone());
        }
        ensure!(op == "provider.control_save", "unsupported operation");
        let (tx, rx) = mpsc::channel();
        let p = self.declaration.clone();
        let uid = self.uid.clone();
        let revision = a["revision"].as_str().unwrap().to_owned();
        let params = self.live.clone();
        self.saving = Some(rx);
        thread::spawn(move || {
            let _ = tx.send(providers::standalone_call(
                &p,
                &uid,
                Some((&revision, &params)),
            ));
        });
        Ok(self.live.clone())
    }
}

impl Controller {
    fn control_assignment(&self, uid: &str) -> Result<Option<Value>> {
        if !self.uses_policy() {
            return Ok(None);
        }
        assignment(&self.policy.processors(), uid)
    }
    fn control_status(&self, uid: &str) -> Value {
        let Some(c) = self.control.get(uid) else {
            return json!({"uid":uid,"mode":"pending","owner_epoch":"","owned":false,"delegated":false,"params":{},"revision":""});
        };
        let selected = self.control_assignment(uid);
        let ready = c.uid == uid
            && c.manifest.is_some()
            && !service_inhibited()
            && selected.is_ok()
            && providers::standalone(uid)
                .is_some_and(|p| p["declarationHash"] == c.declaration["declarationHash"]);
        let p = selected.ok().flatten().unwrap_or(Value::Null);
        let owned = ready
            && c.owned
            && c.generation.is_some()
            && c.generation == self.provider.route(uid, false);
        let busy = ready && c.busy;
        let mode = if busy {
            "busy"
        } else if !owned {
            "pending"
        } else if p.is_null() {
            "standalone"
        } else {
            "preset"
        };
        json!({"uid":uid,"mode":mode,"owner_epoch":c.epoch,"owned":owned,"delegated":busy&&c.delegated(),
        "revision":c.saved["revision"].as_str().unwrap_or(""),"processor_id":p["id"],
        "params":if !ready {json!({})}else if p.is_null(){c.live.clone()}else{p["params"].clone()},
        "error":c.error})
    }
    pub(super) fn control_command(&mut self, op: &str, a: &Value) -> Result<Value> {
        let uid = a["uid"]
            .as_str()
            .filter(|id| !id.is_empty())
            .context("invalid_request: missing UID")?;
        let status = self.control_status(uid);
        if op == "provider.control_status" {
            return Ok(status);
        }
        ensure!(status["mode"] != "pending", "unavailable: control pending");
        ensure!(
            status["processor_id"].is_null() || op == "provider.control_handoff",
            "conflict: use assigned processor"
        );
        let control = self
            .control
            .get_mut(uid)
            .context("unavailable: control expired")?;
        let next = control.update(a, op)?;
        if op == "provider.control_save" {
            return Ok(status);
        }
        if control.owned && next != control.live {
            self.provider
                .apply(uid, &next)
                .map_err(anyhow::Error::msg)?;
        }
        if control.live != next {
            control.live = next;
            self.change("provider.control_set");
        }
        Ok(self.control_status(uid))
    }
    pub(super) fn pump_control(&mut self) {
        for uid in self.control.keys().cloned().collect::<Vec<_>>() {
            self.pump_one(&uid);
        }
    }
    fn pump_one(&mut self, uid: &str) {
        let Some(control) = self.control.get_mut(uid) else {
            return;
        };
        let mut loaded = false;
        if let Some(rx) = &control.loading {
            let result = match rx.try_recv() {
                Ok(r) => r,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => Err(anyhow::anyhow!("standalone helper exited")),
            };
            control.loading = None;
            match result {
                Ok((schema, data)) => {
                    control.manifest = Some(schema);
                    control.live = data["params"].clone();
                    control.saved = data;
                    control.error = None;
                    loaded = true;
                }
                Err(e) => {
                    control.error = Some(e.to_string());
                    control.retry = Some(Instant::now() + Duration::from_secs(15));
                }
            }
        }
        if loaded {
            if let Some(p) = providers::standalone(uid)
                && !service_inhibited()
            {
                self.sync_one(uid.into(), p, false);
            }
            return;
        }
        if let Some(rx) = &control.saving {
            let result = match rx.try_recv() {
                Ok(r) => r,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => Err(anyhow::anyhow!("outcome_unknown: standalone helper exited")),
            };
            control.saving = None;
            let Some((reply, mut response)) = control.reply.take() else {
                return;
            };
            let result = result.and_then(|data| {
                control
                    .manifest
                    .as_ref()
                    .context("control expired")?
                    .validate(&data["params"])
                    .map_err(anyhow::Error::msg)?;
                ensure!(
                    control.epoch == response["data"]["owner_epoch"]
                        && providers::standalone(uid).is_some_and(
                            |p| p["declarationHash"] == control.declaration["declarationHash"]
                        ),
                    "conflict: stale save completion"
                );
                control.saved = data;

                Ok(())
            });
            if result.is_ok() {
                self.change("provider.control_save");
            }
            response["revision"] = json!(self.revision);
            match result {
                Ok(()) => response["data"] = self.control_status(uid),
                Err(e) => {
                    response["ok"] = json!(false);
                    response["data"] = Value::Null;
                    response["error"] = json!({"code":if e.to_string().contains("conflict"){"conflict"}else{"operation_failed"},"message":e.to_string()});
                }
            }
            if let Some(id) = response["request_id"].as_str()
                && let Some(entry) = self.requests.iter_mut().find(|r| r.0 == id)
            {
                entry.2 = response.clone();
            }
            let _ = reply.send(response);
        }
    }
    pub(super) fn sync_control(&mut self, slow: bool) {
        if cfg!(test) {
            return;
        }
        let verified = if service_inhibited() {
            Default::default()
        } else {
            providers::standalone_all()
        };
        self.control
            .retain(|uid, c| verified.contains_key(uid) || c.saving.is_some());
        self.provider
            .retain(|uid| self.processors.contains_key(uid) || verified.contains_key(uid));
        for (uid, p) in verified {
            self.sync_one(uid, p, slow);
        }
    }
    fn sync_one(&mut self, uid: String, p: Value, slow: bool) {
        let selected = self.control_assignment(&uid);
        let c = self.control.entry(uid.clone()).or_default();
        if c.uid != uid || c.declaration["declarationHash"] != p["declarationHash"] {
            if c.saving.is_some() {
                return;
            }
            *c = Resident::default();
        }
        if c.manifest.is_none() {
            if c.loading.is_none() && c.retry.is_none_or(|t| Instant::now() >= t) {
                c.load(uid, p);
            }
            return;
        }

        let Ok(selected) = selected else {
            c.error = Some("ambiguous processor assignment".into());
            c.transition(false, false, Value::Null);
            return;
        };
        let binding = selected.as_ref().map_or(Value::Null, |v| {
            json!([v["id"], self.policy.snapshot()["selection_generation"]])
        });
        let generation = self.provider.route(&uid, false);
        let held = generation.is_some();
        if c.generation != generation && c.owned {
            // Even a successful same-tick reacquisition is a new session.
            c.transition(false, false, binding.clone());
        }
        // A fresh lease must never open a retiring callback. Active sends
        // acquire in start_routes; detached control waits for that edit.
        if !held && self.processors.contains_key(&uid) {
            c.transition(false, false, binding);
            return;
        }
        if !held && c.busy && !slow && c.binding == binding {
            return;
        }
        let Some(schema) = c.manifest.clone() else {
            return;
        };
        c.drive(selected.as_ref(), binding, |target| {
            self.provider.apply_verified(&schema, target)
        });
        c.generation = self.provider.route(&uid, false);
    }
}

impl Resident {
    fn drive(
        &mut self,
        selected: Option<&Value>,
        binding: Value,
        apply: impl FnOnce(&Value) -> Result<(), String>,
    ) {
        let c = self;
        let target = selected.map_or(&c.live, |v| &v["params"]);
        let Some(schema) = c.manifest.as_ref() else {
            return;
        };
        if let Err(e) = schema.validate(target) {
            c.error = Some(e);
            c.transition(false, false, binding);
            return;
        }
        match apply(target) {
            Ok(()) => {
                c.error = None;
                c.transition(true, false, binding);
            }
            // Only the worker's occupied AC01 readback confirms an existing
            // writer. Timeouts and failed writes cannot authorize handoff.
            Err(e) if e == "controller_busy" => {
                c.error = None;
                c.transition(false, true, binding);
            }
            Err(e) => {
                c.error = Some(e);
                c.transition(false, false, binding);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn device() -> Resident {
        let data = json!({"a":1,"b":2});
        Resident {
            uid: "unit".into(),
            live: data.clone(),
            saved: json!({"revision":"initial","params":data}),
            manifest: Some(
                serde_json::from_value(json!({"uid":"unit","transport":"AC01","parameters":[
                {"id":"a","min":-12,"max":12},{"id":"b","min":-12,"max":12}]}))
                .unwrap(),
            ),
            ..Default::default()
        }
    }
    #[test]
    fn settings_live_and_expiry_across_two_ac01_devices_and_a_three_value_fixture() {
        let mut pool = Provider::default();
        let mut devices = std::collections::BTreeMap::new();
        for uid in ["one", "two", "three"] {
            let mut c = device();
            c.uid = uid.into();
            let mut data = json!({"uid":uid,"transport":"AC01","parameters":[
                {"id":"a","min":-12,"max":12},{"id":"b","min":-12,"max":12}]});
            let field = if uid == "three" {
                data["transport"] = json!("fixture-f32");
                data["parameters"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"id":"mix","min":0,"max":1}));
                c.saved["params"]["mix"] = json!(0.25);
                "mix"
            } else {
                "b"
            };
            c.manifest = Some(serde_json::from_value(data).unwrap());
            c.live = c.saved["params"].clone();
            let rx = pool.attach_fixture(c.manifest.clone().unwrap());
            c.drive(None, Value::Null, |v| pool.apply(uid, v));
            assert!(c.owned);
            let initial = rx.try_recv().unwrap();
            assert_eq!(initial.len(), if uid == "three" { 12 } else { 8 });
            let patch = json!({"owner_epoch":c.epoch,"set":{(field):0.5}});
            let next = c.update(&patch, "provider.control_set").unwrap();
            pool.apply(uid, &next).unwrap();
            c.live = next;
            let edited = rx.try_recv().unwrap();
            assert_eq!(&edited[edited.len() - 4..], &0.5f32.to_le_bytes());
            assert_ne!(c.live, c.saved["params"]);
            devices.insert(uid, pool.route(uid, false).unwrap());
        }
        pool.retain(|uid| uid != "three");
        assert!(!provider::lease_valid(&devices["three"].clock));
        assert!(pool.owns("one") && pool.owns("two"));
        pool.retain(|uid| uid == "two");
        assert!(!provider::lease_valid(&devices["one"].clock));
        assert!(provider::lease_valid(&devices["two"].clock));
        pool.release();
    }
    #[test]
    fn pending_load_cannot_delay_another_uid_and_late_save_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let mut host = Controller::new(tmp.path().to_path_buf()).unwrap();
        let (_loading, wait) = mpsc::channel();
        let mut first = device();
        first.loading = Some(wait);
        host.control.insert("first".into(), first);
        let mut second = device();
        second.transition(true, false, Value::Null);
        let old = second.epoch.clone();
        let (result, rx) = mpsc::channel();
        let (reply, done) = mpsc::sync_channel(1);
        second.reply = Some((reply, json!({"ok":true,"data":{"owner_epoch":old}})));
        second.saving = Some(rx);
        second.transition(true, false, json!(["fx", 8]));
        result
            .send(Ok(json!({"params":{"a":7,"b":8},"revision":"new"})))
            .unwrap();
        host.control.insert("unit".into(), second);
        host.pump_control();
        assert_eq!(done.try_recv().unwrap()["ok"], false);
        assert_eq!(host.control["unit"].saved["revision"], "initial");
        assert!(host.control["first"].loading.is_some());
    }
    #[test]
    fn idle_control_survives_route_removal_and_does_not_save_preset_values() {
        let mut c = device();
        let p = json!({"uid":"unit","id":"fx","params":{"a":7,"b":8}});
        let mut writes = Vec::new();
        for selected in [None, Some(&p), None] {
            c.drive(
                selected,
                selected.map_or(Value::Null, |p| p["id"].clone()),
                |v| {
                    writes.push(v.clone());
                    Ok(())
                },
            );
            assert!(c.owned);
        }
        assert_eq!(
            writes,
            [
                c.live.clone(),
                p["params"].clone(),
                c.saved["params"].clone()
            ]
        );
        assert!(assignment(&json!([p, p]), "unit").is_err());
        assert!(assignment(&json!([p]), "other").unwrap().is_none());
    }
    #[test]
    fn previous_owner_bridges_once_then_readback_is_required() {
        let mut c = device();
        c.drive(None, Value::Null, |_| Err("controller_busy".into()));
        let prior = c.epoch.clone();
        let handoff = |epoch: &str, n: i32| json!({"owner_epoch":epoch,"params":{"a":n,"b":0}});
        assert!(
            c.update(
                &json!({"owner_epoch":prior,"set":{"a":2}}),
                "provider.control_set"
            )
            .is_err()
        );
        c.update(&handoff(&prior, 3), "provider.control_handoff")
            .unwrap();
        assert!(c.delegated());
        let p = json!({"params":{"a":8,"b":0}});
        c.drive(Some(&p), json!("fx"), |_| Err("controller_busy".into()));
        assert!(!c.delegated());
        assert!(
            c.update(&handoff(&prior, 8), "provider.control_handoff")
                .is_err()
        );
        c.update(&handoff(&c.epoch, 8), "provider.control_handoff")
            .unwrap();
        assert_eq!(c.live["a"], 3);
        assert!(
            c.update(
                &json!({"owner_epoch":c.epoch,"revision":"initial"}),
                "provider.control_save"
            )
            .is_err()
        );
        c.drive(None, Value::Null, |_| Err("control_readback_failed".into()));
        assert!(!c.owned && !c.delegated());
        c.drive(None, Value::Null, |v| {
            assert_eq!(v["a"], 3);
            Ok(())
        });
        assert!(c.owned && !c.busy);
    }
    #[test]
    fn standalone_edits_check_epoch_schema_and_saved_revision() {
        let mut c = device();
        c.transition(true, false, Value::Null);
        for patch in [json!({"a":13}), json!({"other":0}), json!({"a":"1"})] {
            assert!(
                c.update(
                    &json!({"owner_epoch":c.epoch,"set":patch}),
                    "provider.control_set"
                )
                .is_err()
            );
        }
        let next = c
            .update(
                &json!({"owner_epoch":c.epoch,"set":{"a":5}}),
                "provider.control_set",
            )
            .unwrap();
        assert_eq!(next, json!({"a":5,"b":2}));
        c.live = next;
        assert!(
            c.update(
                &json!({"owner_epoch":c.epoch,"revision":"stale"}),
                "provider.control_save"
            )
            .is_err()
        );
        let reset = c
            .update(
                &json!({"owner_epoch":c.epoch,"revision":"initial"}),
                "provider.control_reset",
            )
            .unwrap();
        assert_eq!(reset, json!({"a":1,"b":2}));
        assert!(c.saving.is_none());
    }
}
