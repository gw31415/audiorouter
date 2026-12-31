//! Control-only service hosts. Only the selection profile participates in
//! reader protection. Providers own their PCM, devices and permissions.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub type Downstream = BTreeMap<String, BTreeSet<String>>;

pub fn valid_uid(uid: &str) -> bool {
    crate::distribution::selection_owner(uid).is_some()
}

use std::{sync::mpsc, time::Instant};
#[cfg(target_os = "macos")]
mod service;
mod worker;

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn verify_staged_api(library: crate::inline_loader::Library) -> Result<()> {
    service::Api::pin(library, 1).map(|_| ())
}

fn random() -> Result<[u8; 16]> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("random source unavailable"))?;
    ensure!(bytes != [0; 16], "invalid random source");
    Ok(bytes)
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
#[derive(Default)]
pub struct ServiceHost {
    provider_id: String,
    pub selection: bool,
    pub declaration: Option<String>,
    pub inventory: Option<Result<Value, String>>,
    pub last_devices: Option<Value>,
    inspecting: bool,
    pub panel_reads: usize,
    worker: Option<worker::Worker>,
    pub job: Option<mpsc::Receiver<Result<Value>>>,
    pub request_id: Option<String>,
    pub pending: bool,
    managed: bool,
    awaiting_publication: bool,
    demand: BTreeSet<String>,
    suspended: bool,

    retry_after: Option<Instant>,
    polling: bool,
    acknowledged: u64,
    last_ack: Option<Instant>,
    pub status: Value,
    generation: u64,
    protected: Downstream,
    pub active: Downstream,
    pub failed: bool,
    desired: Downstream,
    drained: bool,
    #[cfg(test)]
    pub mock: Option<fn(&str, &Value) -> Result<Value>>,
}

impl ServiceHost {
    pub fn device(id: &str, selection: bool) -> Self {
        Self {
            provider_id: id.into(),
            selection,
            ..Default::default()
        }
    }
    pub fn id(&self) -> &str {
        &self.provider_id
    }
    pub fn bind(&mut self, hash: &str) -> Result<()> {
        ensure!(
            self.declaration.as_deref().is_none_or(|d| d == hash),
            "unavailable: restart AudioRouter after provider update"
        );
        self.declaration = Some(hash.into());
        Ok(())
    }
    pub fn finish(&mut self, result: &Result<Value>) {
        self.pending = false;

        if self.inspecting {
            self.inspecting = false;
            self.inventory = Some(result.as_ref().cloned().map_err(ToString::to_string));
        }
    }
    fn request(
        &mut self,
        op: &str,
        args: &Value,
        reply: Option<mpsc::Sender<Result<Value>>>,
    ) -> Result<()> {
        ensure!(
            std::env::var_os("AUDIOROUTER_HOME").is_none()
                && cfg!(target_os = "macos")
                && !cfg!(test),
            "unavailable: isolated or unsupported host"
        );
        let id = match self
            .request_id
            .take()
            .or_else(|| args["request_id"].as_str().map(str::to_owned))
        {
            Some(k) => k,
            None => hex(&random()?),
        };
        ensure!((1..=128).contains(&id.len()), "invalid_request: request_id");
        let mut args = args.clone();
        let fields = args
            .as_object_mut()
            .context("invalid_request: expected object")?;
        fields.remove("request_id");
        let epoch = fields
            .remove("owner_epoch")
            .and_then(|v| v.as_str().map(str::to_owned));
        if self.worker.is_none() {
            self.worker = Some(worker::Worker::start(self.id())?);
        }
        self.worker.as_ref().unwrap().submit(worker::Request {
            op: op.into(),
            declaration: self.declaration.clone(),
            args,
            id,
            reply,
            epoch,
            downstream: self.protected.clone(),
            demand: self.demand.clone(),
            generation: self.generation,
            issued: Instant::now(),
            fence: 0,
        })
    }
    pub fn submit(&mut self, op: &str, args: &Value) -> Result<Value> {
        #[cfg(test)]
        if let Some(mock) = self.mock {
            return mock(op, args);
        }
        ensure!(!self.pending, "busy: service operation pending");
        if op == "panel" {
            ensure!(self.panel_reads < 2, "busy: panel read pending");
            let (tx, rx) = mpsc::channel();
            self.request(op, args, Some(tx))?;
            self.panel_reads += 1;
            self.job = Some(rx);
            return Ok(Value::Null);
        }
        if op != "inspect" {
            self.generation = self.generation.max(1);
        }
        let (tx, rx) = mpsc::channel();
        self.request(op, args, Some(tx))?;
        self.inspecting = op == "inspect";

        if !self.inspecting {
            self.managed = true;
            self.retry_after = None;
        }
        self.pending = true;
        self.job = Some(rx);
        Ok(Value::Null)
    }
    #[cfg(target_os = "macos")]
    pub fn manage(&mut self) {
        if self.managed || self.pending || self.polling || crate::daemon::service_inhibited() {
            return;
        }
        self.managed = true;
        self.generation = self.generation.max(1);
        self.polling = self.request("poll", &json!({}), None).is_ok();
    }
    pub fn close(&mut self) {
        if let Some(w) = self.worker.take() {
            w.close();
        }
    }
    pub fn pump(&mut self) -> bool {
        let before = (self.acknowledged, self.failed);
        let mut changed = false;
        while let Some(update) = self.worker.as_ref().and_then(worker::Worker::update) {
            changed |= self.observe(update);
        }
        if self.acknowledged != 0 && self.last_ack.is_some_and(|t| t.elapsed().as_secs() >= 3) {
            self.acknowledged = 0;
            self.failed = true;
        }
        changed || before != (self.acknowledged, self.failed)
    }
    fn observe(&mut self, update: worker::Update) -> bool {
        let changed;
        if let Some(hash) = update.declaration {
            self.declaration = Some(hash);
        }
        if update.poll {
            self.polling = false;
        }
        match update.status {
            Ok(Value::Null) => {
                // A renewal carries no status payload. A stale completion
                // cannot authorize a new graph or resurrect an expired ack.
                if self.acknowledged != 0
                    && self.acknowledged == update.generation
                    && self.generation == update.generation
                {
                    self.last_ack = Some(update.issued);
                }
                changed = false;
            }
            Ok(v) => {
                self.retry_after = None;
                self.suspended = false;
                if self.status["owner_epoch"] != v["owner_epoch"] {
                    self.acknowledged = 0;
                }
                changed = self.status != v;
                self.last_devices = None;
                self.inventory = None;
                self.status = v;
                if (self.selection || self.provider_id.is_empty())
                    && update.generation != 0
                    && update.generation == self.generation
                {
                    self.acknowledged = update.generation;
                    self.last_ack = Some(update.issued);
                    self.failed = false;
                }
            }
            Err(e) => {
                self.retry_after = Some(Instant::now() + std::time::Duration::from_secs(2));
                let error = e.to_string();
                if error.starts_with("unverified") {
                    self.retry_after = Some(Instant::now() + std::time::Duration::from_secs(15));
                }
                self.suspended = error.starts_with("denied:")
                    || error.starts_with("unsupported")
                    || error.contains("restart AudioRouter");
                let state = if error.starts_with("offline:") {
                    "offline"
                } else {
                    "unavailable"
                };
                let v = json!({"state":state,"message":error});
                changed = self.status != v;
                if self.status["state"] == "ready" {
                    self.last_devices = Some(self.status.take());
                }

                self.status = v;
                self.acknowledged = 0;
                self.failed = !self.active.is_empty();
            }
        }
        changed
    }
    // The provider expires host demand after 3s. Renew on the 40ms
    // controller tick independently of slow inventory work. Only the slow
    // heartbeat may narrow protection after callback retirement.
    pub fn renew_due(&mut self) {
        if !self.demand.is_empty()
            && !self.pending
            && !self.polling
            && !self.suspended
            && self.retry_after.is_none_or(|t| Instant::now() >= t)
            && self
                .last_ack
                .is_some_and(|t| t.elapsed() >= std::time::Duration::from_millis(500))
        {
            if self.acknowledged == self.generation
                && self.acknowledged != 0
                && self.status["owner_epoch"].is_string()
            {
                self.polling = self
                    .request(
                        "renew",
                        &json!({"owner_epoch":self.status["owner_epoch"]}),
                        None,
                    )
                    .is_ok();
            } else {
                let _ = self.protect(self.active.clone());
            }
        }
    }
    // Keep old readers blocked through the callback handoff and one more
    // slow inventory cycle, after the engine collected every retired edit.
    pub fn await_publication(&mut self, waiting: bool) {
        self.awaiting_publication = waiting;
        if waiting && self.status["revision"].is_null() && self.active.is_empty() {
            let _ = self.protect(Downstream::new());
        }
    }
    pub fn heartbeat(&mut self, applied: bool) {
        if !self.selection && !self.provider_id.is_empty() {
            if self.managed
                && !self.pending
                && !self.polling
                && !self.suspended
                && self
                    .retry_after
                    .is_none_or(|deadline| Instant::now() >= deadline)
            {
                self.polling = self.request("poll", &json!({}), None).is_ok();
            }
            return;
        }
        let pending = self.desired != self.active;
        let release = pending && applied && self.drained;
        self.drained = applied && pending;
        if !self.active.is_empty()
            || self.awaiting_publication
            || self.managed
            || self.status["revision"].is_u64()
        {
            if release {
                // All retired callbacks have drained. The previous union
                // remains safe until the narrower generation is confirmed.
                self.active = self.desired.clone();
            }
            let _ = self.protect(self.active.clone());
        }
    }
    pub fn target(&mut self, next: Downstream) {
        if next != self.desired {
            self.drained = false;
        }
        let release = next.is_empty() && !self.demand.is_empty();
        self.desired = next;
        if release {
            // Withdraw demand without losing old downstream protection.
            let _ = self.protect(self.active.clone());
        }
    }
    pub fn readable(&self, uid: &str) -> bool {
        self.status["devices"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|r| r["uid"] == uid))
    }
    pub fn prepare(&mut self, next: Downstream) -> Result<()> {
        let mut union = self.active.clone();
        for (group, targets) in &next {
            union
                .entry(group.clone())
                .or_default()
                .extend(targets.iter().cloned());
        }
        // Never open a branch without an acknowledgement for the exact
        // union, including when an older request is still in flight.
        self.target(next);
        if self.demand.iter().eq(self.desired.keys())
            && self.protected == union
            && self.acknowledged == self.generation
            && self.generation != 0
            && !self.failed
        {
            self.active = union;
            return Ok(());
        }
        let result = self.protect(union.clone());
        if result.is_ok() || self.worker.is_some() {
            self.active = union;
        }
        result
    }
    pub fn protect(&mut self, downstream: Downstream) -> Result<()> {
        let demand: BTreeSet<_> = self.desired.keys().cloned().collect();
        if self.generation == 0 || self.protected != downstream || self.demand != demand {
            self.demand = demand;
            self.generation = self
                .generation
                .checked_add(1)
                .context("capture generation exhausted")?;
            self.protected = downstream;
        }
        #[cfg(test)]
        if let Some(mock) = self.mock {
            let result = mock(
                "protect",
                &json!({"generation":self.generation,"downstream":self.protected,"demand":self.demand}),
            );
            self.failed = result.is_err();
            return result.map(|_| ());
        }
        if !self.suspended
            && !self.polling
            && !self.pending
            && self
                .retry_after
                .is_none_or(|deadline| Instant::now() >= deadline)
        {
            self.request("poll", &json!({}), None)?;
            self.polling = true;
        }
        ensure!(
            self.acknowledged == self.generation && !self.failed,
            "unavailable: protection pending"
        );
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_recovery_requires_fresh_epoch_and_matching_demand_generation() {
        let mut c = ServiceHost {
            generation: 3,
            acknowledged: 3,
            status: json!({"owner_epoch":"old"}),
            ..Default::default()
        };
        let update = |generation, status| worker::Update {
            declaration: None,
            generation,
            status,
            issued: Instant::now(),
            poll: true,
        };
        c.observe(update(
            3,
            Err(anyhow::anyhow!("offline: service owner disconnected")),
        ));
        assert_eq!(c.acknowledged, 0);
        assert!(!c.suspended);
        assert!(c.status["owner_epoch"].is_null());
        c.generation = 4;
        c.observe(update(3, Ok(json!({"owner_epoch":"new"}))));
        assert_eq!(c.acknowledged, 0);
        c.observe(update(4, Ok(json!({"owner_epoch":"new"}))));
        assert_eq!(c.acknowledged, 4);
        c.last_ack = None;
        assert!(!c.observe(update(4, Ok(Value::Null))));
        assert!(c.last_ack.is_some());
        assert_eq!(c.status["owner_epoch"], "new");
        c.last_ack = None;
        c.observe(update(3, Ok(Value::Null)));
        assert!(c.last_ack.is_none());
        c.observe(update(4, Err(anyhow::anyhow!("unverified device service"))));
        assert!(!c.suspended);
        assert!(
            c.retry_after.is_some_and(
                |deadline| deadline > Instant::now() + std::time::Duration::from_secs(10)
            )
        );
        assert_eq!(c.acknowledged, 0);
    }
    #[test]
    fn renewal_is_due_well_before_expiry() {
        let mut c = ServiceHost {
            mock: Some(|_, _| panic!("premature renewal")),
            ..Default::default()
        };
        c.demand.insert("group".into());
        c.last_ack = Some(Instant::now());
        c.renew_due();
        c.last_ack = Some(Instant::now() - std::time::Duration::from_millis(550));
        c.mock = Some(|_, _| anyhow::bail!("renewal issued"));
        c.renew_due();
        assert!(c.failed);
    }
    #[test]
    fn idle_no_work_and_demand_revoked_before_reader_drain() {
        let mut c = ServiceHost::default();
        c.heartbeat(true);
        assert!(c.worker.is_none());
        c.mock = Some(|_, _| Ok(json!({})));
        c.prepare(Downstream::from([("input".into(), BTreeSet::new())]))
            .unwrap();
        assert!(c.demand.contains("input"));
        c.target(Downstream::new());
        assert!(c.demand.is_empty() && c.protected.contains_key("input"));
        assert_eq!(c.generation, 2);
        c.heartbeat(true);
        c.heartbeat(true);
        assert!(c.protected.is_empty());
        assert_eq!(c.generation, 3);
    }
    #[test]
    fn generation_tracks_handoff_and_drains_old_readers() {
        let mut capture = ServiceHost {
            mock: Some(|op, _| {
                assert_eq!(op, "protect");
                Ok(json!({}))
            }),
            ..ServiceHost::default()
        };
        let map = |a: &str, b: &str| {
            Downstream::from([
                ("first".into(), BTreeSet::from([a.into()])),
                ("second".into(), BTreeSet::from([b.into()])),
            ])
        };
        capture.prepare(map("old", "independent")).unwrap();
        assert_eq!(capture.generation, 1);
        capture.prepare(map("new", "independent")).unwrap();
        capture.heartbeat(false);
        assert_eq!(capture.generation, 2);
        capture.heartbeat(true);
        assert_eq!(
            capture.active["first"],
            BTreeSet::from(["old".into(), "new".into()])
        );
        assert_eq!(
            capture.active["second"],
            BTreeSet::from(["independent".into()])
        );
        capture.heartbeat(true);
        assert_eq!(capture.active, map("new", "independent"));
        assert_eq!(capture.generation, 3);
        capture.mock = Some(|_, _| anyhow::bail!("unavailable"));
        assert!(capture.prepare(map("other", "independent")).is_err());
        assert_eq!(capture.active, map("new", "independent"));
        capture.mock = Some(|_, args| {
            assert!(args.get("uids").is_none());
            Ok(json!({}))
        });
        capture.target(Downstream::new());
        capture.heartbeat(true);
        assert!(!capture.active.is_empty());
        capture.heartbeat(true);
        assert!(capture.active.is_empty());
        assert_eq!(capture.protected, Downstream::new());
    }
}
