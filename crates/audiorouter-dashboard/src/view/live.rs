//! Each drag has a one-slot queue. Gestures serialize against the last
//! acknowledged revision. Only verified checklist removals can retry.
use super::*;

#[derive(Clone, Hash, PartialEq, Eq)]
pub(crate) enum Control {
    Route(String),
    Parameter(String),
}
impl Control {
    fn request(&self, value: Value, generation: &Value) -> (&'static str, Value) {
        match self {
            Self::Route(id) => (
                "route.set",
                json!({"id":id,"selection_generation":generation,"set":{"gain_db":value}}),
            ),
            Self::Parameter(id) => (
                "param.set",
                json!({"selection_generation":generation,"set":{(id):value}}),
            ),
        }
    }
}
struct Pending {
    owner: Arc<AtomicBool>,
    value: Value,
    acknowledged: Option<u64>,
    checklist: Option<Value>,
}
// A checklist write can itself add or remove routes. Only carry its returned
// generation forward along the same checklist's serialized write chain.
struct Ack {
    selection: Value,
    generation: Value,
    revision: u64,
    checklist: Option<(Control, Value, u64)>,
}
impl Ack {
    fn follows(&self, key: &Control, preset: &Value, generation: &Value) -> bool {
        self.checklist.as_ref().is_some_and(|(id, source, first)| {
            id == key
                && source == preset
                && generation
                    .as_u64()
                    .is_some_and(|g| *first <= g && Some(g) <= self.generation.as_u64())
        })
    }
}
#[derive(Default)]
pub(crate) struct Live {
    pub(crate) mutes: mutes::Mutes,
    pending: HashMap<Control, Pending>,
    deferred: Option<Request>,
    last_ack: Option<u64>,
    writer: Option<Task<Option<Ack>>>,
}
impl Live {
    pub(crate) fn busy(&self) -> bool {
        !self.pending.is_empty()
    }
    pub(crate) fn defer(&mut self, request: Request) -> bool {
        if self.deferred.is_some() {
            return false;
        }
        self.deferred = Some(request);
        true
    }
    fn take_deferred(&mut self, revision: &Value) -> Option<Request> {
        if self.busy() {
            return None;
        }
        let (op, args, base) = self.deferred.take()?;
        let rev = if revision.as_u64() == self.last_ack {
            revision.clone()
        } else {
            base
        };
        Some((op, args, rev))
    }
    pub(super) fn value(&self, id: &Control) -> Option<&Value> {
        self.pending.get(id).map(|p| &p.value)
    }
    pub(crate) fn sync(&mut self, revision: &Value, changed: bool, preset: &Value) {
        if changed {
            self.last_ack = None;
        }
        self.pending.retain(|_, p| {
            if changed && p.checklist.as_ref() != Some(preset) {
                p.owner.store(true, Ordering::Release);
                return false;
            }
            p.acknowledged
                .is_none_or(|ack| revision.as_u64().is_none_or(|seen| seen < ack))
        })
    }
}
fn removal_revision(
    status: &Value,
    preset: &Value,
    expected: &Value,
    args: &Value,
    old: u64,
) -> Option<u64> {
    let snapshot = &status["data"]["snapshot"];
    let (id, value) = args["set"].as_object()?.iter().next()?;
    let before = expected.as_array()?;
    let after = value.as_array()?;
    let revision = status["revision"].as_u64()?;
    (revision > old
        && preset.is_string()
        && snapshot["key"] == *preset
        && snapshot["selection_generation"] == args["selection_generation"]
        && snapshot["params"][id.as_str()] == *expected
        && after.len() < before.len()
        && after.iter().all(|v| before.contains(v)))
    .then_some(revision)
}
fn next_revision(base: u64, generation: &Value, previous: Option<(Value, u64)>) -> u64 {
    previous
        .filter(|(g, _)| g == generation)
        .map_or(base, |(_, ack)| base.max(ack))
}
impl Dashboard {
    pub(crate) fn flush_deferred(&mut self) {
        if let Some((op, args, rev)) = self.live.take_deferred(&self.state.status["revision"]) {
            self.send(op, args, rev);
        }
    }
    pub(super) fn live_value(&mut self, drag: &mut Gesture, cx: &mut Context<Self>) {
        self.queue_value(drag, false, cx)
    }
    pub(super) fn queue_value(
        &mut self,
        drag: &mut Gesture,
        removal: bool,
        cx: &mut Context<Self>,
    ) {
        let control = match &drag.route {
            Some(id) => Control::Route(id.clone()),
            None => Control::Parameter(strval(&drag.field["id"]).to_owned()),
        };
        let checklist =
            (drag.field["type"] == "multiselect").then(|| self.snapshot()["key"].clone());
        let live = drag.live.get_or_insert_with(|| {
            let (tx, rx) = async_channel::bounded::<Value>(1);
            let cancelled = Arc::new(AtomicBool::new(false));
            let stop = cancelled.clone();
            let mut generation = drag.generation.clone();
            let inventory = self.data()["inventory_generation"].clone();
            let base = drag.revision.as_u64().expect("connected revision");
            let refresh = self.tx.clone();
            let key = control.clone();
            let preset = checklist.clone();
            let mut selection = if removal {
                drag.field["value"].clone()
            } else {
                Value::Null
            };
            let previous = self.live.writer.take();
            self.live.writer = Some(cx.spawn(async move |weak, cx| {
                let previous = if let Some(task) = previous {
                    task.await
                } else {
                    None
                };
                let mut chain = None;
                if let Some(preset) = preset {
                    let latest = weak
                        .update(cx, |this, _| {
                            this.live
                                .pending
                                .get(&key)
                                .is_some_and(|p| Arc::ptr_eq(&p.owner, &stop))
                        })
                        .unwrap_or(false);
                    if !latest {
                        return previous;
                    }
                    let mut first = generation.as_u64().unwrap_or_default();
                    if let Some(ack) = &previous
                        && ack.revision >= base
                        && ack.follows(&key, &preset, &generation)
                    {
                        selection = ack.selection.clone();
                        first = ack.checklist.as_ref().unwrap().2;
                        generation = ack.generation.clone();
                    }
                    chain = Some((key.clone(), preset, first));
                }
                let mut rev = next_revision(
                    base,
                    &generation,
                    previous.map(|a| (a.generation, a.revision)),
                );
                let mut failure = None;
                while let Ok(value) = rx.recv().await {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let (op, mut args) = key.request(value, &generation);
                    if matches!(key, Control::Route(_)) {
                        args["inventory_generation"] = inventory.clone();
                    }
                    let retry = removal.then(|| args.clone());
                    let mut result = cx
                        .background_executor()
                        .spawn(async move { rpc(op, args, json!(rev)) })
                        .await;
                    // Publishing the mix may change default-device flags immediately
                    // after the write. Retry once, only for a still-current removal.
                    if matches!(&result, Err(e) if e == "conflict: stale revision")
                        && let Some(args) = retry
                        && let Some((_, preset, _)) = &chain
                        && let Ok(status) = cx
                            .background_executor()
                            .spawn(async { rpc("status", json!({}), Value::Null) })
                            .await
                        && let Some(fresh) =
                            removal_revision(&status, preset, &selection, &args, rev)
                        && weak
                            .update(cx, |this, _| {
                                this.live
                                    .pending
                                    .get(&key)
                                    .is_some_and(|p| Arc::ptr_eq(&p.owner, &stop))
                            })
                            .unwrap_or(false)
                    {
                        result = cx
                            .background_executor()
                            .spawn(async move { rpc(op, args, json!(fresh)) })
                            .await;
                    }
                    match result {
                        Ok(reply) if reply["revision"].is_u64() => {
                            rev = reply["revision"].as_u64().unwrap();
                            if let Some((_, preset, _)) = &chain
                                && reply["data"]["key"] == *preset
                                && reply["data"]["selection_generation"].is_u64()
                            {
                                if let Control::Parameter(id) = &key {
                                    selection = reply["data"]["params"][id.as_str()].clone();
                                }
                                generation = reply["data"]["selection_generation"].clone();
                            }
                            if let Some(error) = runtime_error(&reply) {
                                failure = Some(error.to_owned());
                                break;
                            }
                        }
                        other => {
                            failure =
                                Some(other.err().unwrap_or_else(|| {
                                    "設定の反映を確認できませんでした。".into()
                                }));
                            break;
                        }
                    }
                    if rx.is_closed() && rx.is_empty() {
                        break;
                    }
                    Timer::after(Duration::from_millis(25)).await;
                }
                let _ = weak.update(cx, |this, cx| {
                    if let Some(p) = this.live.pending.get_mut(&key)
                        && Arc::ptr_eq(&p.owner, &stop)
                    {
                        if failure.is_some()
                            || stop.load(Ordering::Acquire)
                            || this.state.status["revision"]
                                .as_u64()
                                .is_some_and(|v| v >= rev)
                        {
                            this.live.pending.remove(&key);
                        } else {
                            p.acknowledged = Some(rev);
                        }
                    }
                    if let Some(error) = failure {
                        this.live.deferred = None;
                        if this
                            .gesture
                            .as_ref()
                            .and_then(|g| g.live.as_ref())
                            .is_some_and(|g| Arc::ptr_eq(&g.cancelled, &stop))
                        {
                            this.cancel_drag();
                        }
                        crate::failure::report(
                            None,
                            &format!("変更を反映できませんでした。 {error}"),
                        );
                    }
                    if !stop.load(Ordering::Acquire) {
                        this.live.last_ack = Some(rev);
                    }
                    this.flush_deferred();
                    cx.notify();
                });
                let _ = refresh.try_send(("refresh".into(), Value::Null, Value::Null));
                Some(Ack {
                    generation,
                    revision: rev,
                    checklist: chain,
                    selection,
                })
            }));
            LiveGain { tx, cancelled }
        });
        if live.tx.force_send(drag.last.clone()).is_ok() {
            self.live.pending.insert(
                control,
                Pending {
                    owner: live.cancelled.clone(),
                    value: drag.last.clone(),
                    acknowledged: None,
                    checklist,
                },
            );
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn retry_only_removes_from_the_same_acknowledged_selection() {
        let preset = json!("preset:headset");
        let before = json!(["A", "B"]);
        let status = json!({"revision":12,"data":{"snapshot":{"key":preset,"selection_generation":4,"params":{"apps":before}}}});
        let guard = |value: Value| {
            let args = json!({"selection_generation":4,"set":{"apps":value}});
            removal_revision(&status, &preset, &before, &args, 11)
        };
        assert_eq!(guard(json!([])), Some(12));
        assert_eq!(guard(json!(["B"])), Some(12));
        assert_eq!(guard(json!(["C"])), None);
        assert_eq!(guard(before.clone()), None);
        let args = json!({"selection_generation":4,"set":{"apps":[]}});
        assert_eq!(removal_revision(&status, &preset, &before, &args, 12), None);
        assert_eq!(
            removal_revision(&status, &preset, &json!(["A"]), &args, 11),
            None
        );
        assert_eq!(
            removal_revision(&status, &json!("other"), &before, &args, 11),
            None
        );
        let mut stale = status;
        stale["data"]["snapshot"]["selection_generation"] = json!(5);
        assert_eq!(removal_revision(&stale, &preset, &before, &args, 11), None);
    }
    #[::core::prelude::v1::test]
    fn checklist_survives_its_own_topology_change_only() {
        let mut live = Live::default();
        let key = Control::Parameter("apps".into());
        let preset = json!("preset:headset");
        let owner = Arc::new(AtomicBool::new(false));
        live.pending.insert(
            key.clone(),
            Pending {
                owner: owner.clone(),
                value: json!(["A", "B"]),
                acknowledged: None,
                checklist: Some(preset.clone()),
            },
        );
        // The first check made the route appear while B was queued.
        let ack = Ack {
            selection: json!(["A"]),
            generation: json!(4),
            revision: 11,
            checklist: Some((key.clone(), preset.clone(), 3)),
        };
        live.sync(&json!(11), true, &preset);
        assert!(!owner.load(Ordering::Acquire));
        assert!(ack.follows(&key, &preset, &json!(3)));
        assert!(!ack.follows(&key, &json!("preset:another"), &json!(3)));
        assert!(!ack.follows(&key, &preset, &json!(2)));
        assert!(!ack.follows(&key, &preset, &json!(5)));
        let field = json!({"options":[{"id":"A"},{"id":"B"}]});
        let remaining = multi_change(&field, live.value(&key).unwrap(), "A", false).unwrap();
        let cleared = multi_change(&field, &remaining, "B", false).unwrap();
        let (_, args) = key.request(cleared, &ack.generation);
        assert_eq!(args, json!({"selection_generation":4, "set":{"apps":[]}}));
        live.sync(&json!(12), true, &json!("preset:another"));
        assert!(owner.load(Ordering::Acquire));
        assert!(!live.busy());
    }
    #[::core::prelude::v1::test]
    fn live_acks_do_not_rebase_past_external_edits() {
        assert_eq!(runtime_error(&json!({"runtime_error":"top"})), Some("top"));
        assert_eq!(
            runtime_error(&json!({"runtime_error":null,"data":{"runtime_error":"detail"}})),
            Some("detail")
        );
        let mut live = Live {
            last_ack: Some(9),
            ..Default::default()
        };
        assert!(live.defer(("scene.save".into(), json!({}), json!(4))));
        assert_eq!(live.take_deferred(&json!(9)).unwrap().2, 9);
        assert!(live.defer(("route.set".into(), json!({}), json!(4))));
        assert_eq!(live.take_deferred(&json!(10)).unwrap().2, 4);
    }
    #[::core::prelude::v1::test]
    fn numeric_gestures_keep_last_value_and_own_revision() {
        let (tx, rx) = async_channel::bounded(1);
        for n in [0.1, 0.2, 0.5, 0.] {
            tx.force_send(json!(n)).unwrap();
        }
        drop(tx);
        let key = Control::Parameter("formant".into());
        let (op, args) = key.request(rx.try_recv().unwrap(), &json!(9));
        assert_eq!(op, "param.set");
        assert_eq!(args, json!({"set":{"formant":0.},"selection_generation":9}));
        assert!(rx.try_recv().is_err());
        assert_eq!(next_revision(7, &json!(9), Some((json!(9), 11))), 11);
        assert_eq!(next_revision(7, &json!(10), Some((json!(9), 11))), 7);
        let mut live = Live::default();
        live.pending.insert(
            key.clone(),
            Pending {
                owner: Arc::new(AtomicBool::new(false)),
                value: json!(1.),
                acknowledged: Some(11),
                checklist: None,
            },
        );
        live.sync(&json!(10), false, &Value::Null);
        assert_eq!(live.value(&key), Some(&json!(1.)));
        live.sync(&json!(11), false, &Value::Null);
        assert!(live.value(&key).is_none());
    }
}
