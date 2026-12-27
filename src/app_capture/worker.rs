//! Serial service worker. Only the current generation may authorize routing.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Instant;

pub struct Request {
    pub op: String,

    pub declaration: Option<String>,
    pub args: Value,
    pub id: String,
    pub generation: u64,
    pub downstream: Downstream,
    pub demand: BTreeSet<String>,
    pub reply: Option<mpsc::Sender<Result<Value>>>,
    pub epoch: Option<String>,
    pub issued: Instant,
    pub fence: u64,
}
pub struct Update {
    pub declaration: Option<String>,
    pub status: Result<Value>,
    pub generation: u64,
    pub poll: bool,
    pub issued: Instant,
}
pub struct Worker {
    send: mpsc::Sender<Request>,
    receive: mpsc::Receiver<Update>,
    fence: Arc<AtomicU64>,
    thread: std::thread::JoinHandle<()>,
}
impl Worker {
    pub fn start(id: &str) -> Result<Self> {
        #[cfg(target_os = "macos")]
        let policy =
            crate::inline_loader::registration::service_policy(id).context("unverified service")?;
        #[cfg(not(target_os = "macos"))]
        let _ = id;
        let (send, requests) = mpsc::channel::<Request>();
        let (updates, receive) = mpsc::channel();
        let fence = Arc::new(AtomicU64::new(0));
        let stop = fence.clone();
        let thread = std::thread::Builder::new()
            .name("device-service".into())
            .spawn(move || {
                #[cfg(target_os = "macos")]
                let mut owner = Owner {
                    policy,
                    state: Connection::default(),
                };
                #[cfg(not(target_os = "macos"))]
                let mut owner = Owner::default();
                while let Ok(req) = requests.recv() {
                    #[cfg(target_os = "macos")]
                    if matches!(req.op.as_str(), "inspect" | "panel") {
                        let result = if req.op == "panel" {
                            owner.panel(&req, &stop)
                        } else {
                            owner.inspect(&req, &stop)
                        };
                        if let Some(reply) = req.reply {
                            let _ = reply.send(result);
                        }
                        continue;
                    }
                    let (result, status) = owner.perform(&req, &stop);
                    let poll = req.reply.is_none();
                    let _ = updates.send(Update {
                        #[cfg(target_os = "macos")]
                        declaration: owner.state.digest.clone(),
                        #[cfg(not(target_os = "macos"))]
                        declaration: None,
                        status,
                        generation: req.generation,
                        poll,
                        issued: req.issued,
                    });
                    if let Some(reply) = req.reply {
                        let _ = reply.send(result);
                    }
                }
            })?;
        Ok(Self {
            send,
            receive,
            fence,
            thread,
        })
    }
    pub fn submit(&self, mut req: Request) -> Result<()> {
        req.fence = self.fence.load(Ordering::Acquire);
        self.send
            .send(req)
            .map_err(|_| anyhow::anyhow!("unavailable: worker exited"))
    }
    pub fn update(&self) -> Option<Update> {
        self.receive.try_recv().ok()
    }
    pub fn close(self) {
        self.fence.fetch_add(1, Ordering::AcqRel);
        drop(self.send);
        let _ = self.thread.join();
    }
}
#[cfg(not(target_os = "macos"))]
#[derive(Default)]
struct Owner {}
#[cfg(not(target_os = "macos"))]
impl Owner {
    fn perform(&mut self, _: &Request, _: &AtomicU64) -> (Result<Value>, Result<Value>) {
        (
            Err(anyhow::anyhow!("unsupported service")),
            Err(anyhow::anyhow!("unsupported service")),
        )
    }
}
#[cfg(target_os = "macos")]
use crate::daemon::providers;
#[cfg(target_os = "macos")]
struct Owner {
    policy: &'static crate::inline_loader::registration::ServicePolicy,
    state: Connection,
}
#[cfg(target_os = "macos")]
#[derive(Default)]
struct Connection {
    digest: Option<String>,
    image: Option<(Value, &'static service::Api, Option<Selection>)>,
    session: Option<service::Session>,
    host: [u8; 16],
    checked: Option<Instant>,
    outdated: bool,
    protection: Protection,
}
// The provider generation must also advance for emergency withdrawals
// between two requests with the same controller generation.
#[derive(Default)]
struct Protection {
    wire: u64,
    controller: Option<u64>,
    readers: Downstream,
    demanded: bool,
}
impl Protection {
    fn advance(&mut self) -> Result<u64> {
        self.wire = self
            .wire
            .checked_add(1)
            .context("protection generation exhausted")?;
        Ok(self.wire)
    }
    fn issue(
        &mut self,
        generation: u64,
        readers: &Downstream,
        demand: &BTreeSet<String>,
    ) -> Result<Value> {
        if self.controller != Some(generation) {
            self.advance()?;
            self.controller = Some(generation);
        }
        self.readers = readers.clone();
        self.demanded = !demand.is_empty();
        Ok(json!({"generation":self.wire,"downstream":readers,"demand":demand}))
    }
    fn withdraw(&mut self) -> Option<Value> {
        if !self.demanded {
            return None;
        }
        self.controller = None;
        self.demanded = false;
        self.advance().ok()?;
        Some(json!({"generation":self.wire,"downstream":self.readers,"demand":[]}))
    }
}
#[cfg(target_os = "macos")]
impl Owner {
    fn verify(&mut self, req: &Request) -> Result<()> {
        ensure!(
            !self.state.outdated,
            "unavailable: restart AudioRouter after provider update"
        );
        if !self.policy.present() {
            self.state.checked = None;
            anyhow::bail!("offline: service app or driver missing");
        }
        if self.state.image.is_none()
            || (req.reply.is_some() && req.op != "panel")
            || self
                .state
                .checked
                .is_none_or(|t| t.elapsed().as_secs() >= 15)
        {
            self.state.checked = None;
            let provider = self
                .policy
                .discover()
                .context("unverified or unavailable device service")?;
            providers::check(&provider)?;
            ensure!(
                provider["id"] == self.policy.bundle
                    && self.policy.selection == provider["selection"].is_object(),
                "unverified service identity"
            );
            if let Some((p, ..)) = &self.state.image {
                self.state.outdated = p != &provider;
                ensure!(
                    !self.state.outdated,
                    "unavailable: restart AudioRouter after provider update"
                );
            } else {
                ensure!(
                    req.declaration
                        .as_ref()
                        .is_none_or(|h| *h == providers::digest(&provider)),
                    "unverified service declaration"
                );
                let mapping = self
                    .policy
                    .selection
                    .then(|| Selection::read(&provider))
                    .transpose()?;
                self.state.host = random()?;
                let api = service::Api::pin(
                    self.policy
                        .load(&provider)
                        .context("unverified device service image")?,
                    u64::from(self.policy.selection),
                )?;
                self.state.digest = Some(providers::digest(&provider));
                self.state.image = Some((provider, api, mapping));
            }
            self.state.checked = Some(Instant::now());
        }
        ensure!(
            req.declaration.is_none() || req.declaration == self.state.digest,
            "unverified service declaration"
        );
        Ok(())
    }
    fn inspect(&mut self, req: &Request, stop: &AtomicU64) -> Result<Value> {
        self.verify(req)?;
        let (p, api, _) = self.state.image.as_ref().unwrap();
        ensure!(
            p["inspect"] == "inventory"
                && req.fence == stop.load(Ordering::Acquire)
                && req.issued.elapsed().as_secs() < 4,
            "unsupported service inventory"
        );
        providers::inventory(p, &api.inspect()?)
    }
    // A panel read never opens a session or changes the routing ACK.
    fn panel(&mut self, req: &Request, stop: &AtomicU64) -> Result<Value> {
        self.verify(req)?;
        let (p, _, mapping) = self.state.image.as_ref().context("unavailable: no image")?;
        let op = mapping
            .as_ref()
            .context("unsupported panel")?
            .get("panel")?;
        let s = self
            .state
            .session
            .as_mut()
            .context("unavailable: no session")?;
        let uid = req.args["uid"].as_str().context("missing uid")?;
        ensure!(
            req.epoch.as_ref() == Some(&s.epoch)
                && req.fence == stop.load(Ordering::Acquire)
                && req.issued.elapsed().as_secs() < 2
                && owned(self.policy.driver, uid, false),
            "conflict: stale panel"
        );
        let result = s.call(
            op,
            &json!({"uid":uid,"expected_revision":req.args["expected_revision"]}),
            &req.id,
        );
        if s.expired {
            self.state.session = None;
        }
        ensure!(
            req.fence == stop.load(Ordering::Acquire) && req.issued.elapsed().as_secs() < 2,
            "conflict: stale panel"
        );
        providers::panel_response(p, &req.args, req.epoch.as_deref().unwrap(), result?)
    }
    fn connect(&mut self, req: &Request) -> Result<()> {
        self.verify(req)?;
        if self.state.session.is_none() {
            ensure!(
                !crate::daemon::service_inhibited(),
                "unavailable: host stopped"
            );
            for uid in &req.demand {
                ensure!(
                    owned(self.policy.driver, uid, true),
                    "conflict: HAL ownership"
                );
            }
            self.state.session = Some(
                self.state
                    .image
                    .as_ref()
                    .unwrap()
                    .1
                    .connect(self.state.host, true)?,
            );
        }
        Ok(())
    }
    fn perform(&mut self, req: &Request, stop: &AtomicU64) -> (Result<Value>, Result<Value>) {
        if req.fence != stop.load(Ordering::Acquire) || req.issued.elapsed().as_secs() >= 4 {
            return (
                Err(anyhow::anyhow!("conflict: cancelled")),
                Err(anyhow::anyhow!("conflict: cancelled")),
            );
        }
        if let Err(e) = self.connect(req) {
            // Never load new code for cleanup. The previously verified
            // pinned session can only lose demand, never gain a reader.
            if let Some(args) = self.state.protection.withdraw()
                && let Some(s) = self.state.session.as_mut()
                && let Some((_, _, Some(mapping))) = &self.state.image
                && let Ok(op) = mapping.get("protect")
                && let Ok(id) = random()
            {
                let _ = s.call(op, &args, &hex(&id));
                if s.expired {
                    self.state.session = None;
                }
            }
            return (Err(anyhow::anyhow!("{e:#}")), Err(e));
        }
        let (provider, _, selection) = self.state.image.as_ref().unwrap();
        let Some(methods) = selection else {
            let (result, snapshot) =
                device_command(provider, self.state.session.as_mut().unwrap(), req, stop);
            if self.state.session.as_ref().unwrap().expired {
                self.state.session = None;
            }
            return (result, snapshot);
        };
        let s = self.state.session.as_mut().unwrap();
        let status = |s: &mut service::Session| -> Result<Value> {
            let raw = s.call(methods.get("status")?, &json!({}), &hex(&random()?))?;
            let mut v = providers::selection_status(provider, &raw)?;
            v["owner_epoch"] = json!(s.epoch);
            Ok(v)
        };
        let mut protected = false;
        let result = (|| {
            if !matches!(req.op.as_str(), "refresh" | "create" | "poll") {
                ensure!(
                    req.epoch.as_ref() == Some(&s.epoch),
                    "conflict: service owner changed"
                );
            }
            ensure!(
                req.fence == stop.load(Ordering::Acquire),
                "conflict: cancelled"
            );
            for uid in &req.demand {
                ensure!(
                    owned(self.policy.driver, uid, true),
                    "conflict: HAL ownership"
                );
            }
            if let Some(uid) = req.args["uid"].as_str() {
                ensure!(
                    owned(self.policy.driver, uid, false),
                    "conflict: HAL ownership"
                );
            }
            s.call(
                methods.get("protect")?,
                &self
                    .state
                    .protection
                    .issue(req.generation, &req.downstream, &req.demand)?,
                &hex(&random()?),
            )?;
            protected = true;
            // Renewal is host-local. The epoch check above requires the
            // current owner, so the normal inventory poll can fetch status.
            if req.op == "renew" {
                return Ok(Value::Null);
            }
            if matches!(req.op.as_str(), "refresh" | "poll") {
                return status(s);
            }
            ensure!(
                req.issued.elapsed().as_secs() < 4 && req.fence == stop.load(Ordering::Acquire),
                "conflict: expired command"
            );
            let mut wire = req.args.clone();
            let fields = wire.as_object_mut().context("invalid arguments")?;
            let kind = fields.remove("kind").context("missing kind")?;
            let k = provider["kinds"]
                .as_array()
                .unwrap()
                .iter()
                .find(|k| k["id"] == kind)
                .context("unknown kind")?;
            let method = match req.op.as_str() {
                "put" => methods.get("put")?,
                "create" | "rename" | "remove" => {
                    k[&req.op].as_str().context("unsupported action")?
                }
                _ => anyhow::bail!("unsupported action"),
            };
            let result = s.call(method, &wire, &req.id)?;
            if req.op == "create" {
                providers::created(provider, k, &result)?;
            }
            Ok(result)
        })();
        let snapshot = if matches!(req.op.as_str(), "refresh" | "poll" | "renew") {
            result
                .as_ref()
                .cloned()
                .map_err(|e| anyhow::anyhow!("{e:#}"))
        } else if protected {
            status(s)
        } else {
            Err(anyhow::anyhow!(
                "{}",
                result
                    .as_ref()
                    .err()
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "unavailable: protection pending".into())
            ))
        };
        if s.proxy
            && !s.expired
            && snapshot
                .as_ref()
                .is_err_and(|e| e.to_string().starts_with("outcome_unknown:"))
        {
            // A lost IPC response can mean a remote shutdown. Probe status
            // once, never replaying the failed operation.
            let _ = status(s);
        }
        if s.expired {
            self.state.session = None;
            return (
                result,
                Err(anyhow::anyhow!("offline: service owner disconnected")),
            );
        }
        (result, snapshot)
    }
}
// Base profile. Resolve the method again on the pinned image. The caller
// supplies an action and kind, never an arbitrary native operation.
#[cfg(target_os = "macos")]
fn device_command(
    p: &Value,
    s: &mut service::Session,
    req: &Request,
    stop: &AtomicU64,
) -> (Result<Value>, Result<Value>) {
    let status = |s: &mut service::Session| -> Result<Value> {
        let mut v = s.call(
            p["list"].as_str().context("missing list")?,
            &json!({}),
            &hex(&random()?),
        )?;
        providers::rows(p, &v)?;
        v["owner_epoch"] = json!(s.epoch);
        v["state"] = json!("ready");
        Ok(v)
    };
    if matches!(req.op.as_str(), "refresh" | "poll") {
        let v = status(s);
        return (v.as_ref().cloned().map_err(|e| anyhow::anyhow!("{e:#}")), v);
    }
    let result = (|| {
        ensure!(
            req.op == "create" || req.epoch.as_ref() == Some(&s.epoch),
            "conflict: service owner changed"
        );
        let (kind, method) = providers::device_method(p, &req.op, &req.args)?;
        ensure!(
            req.fence == stop.load(Ordering::Acquire) && req.issued.elapsed().as_secs() < 4,
            "conflict: expired command"
        );
        let v = s.call(method, &req.args, &req.id)?;
        if req.op == "create" {
            providers::created(p, kind, &v)?;
        }
        Ok(v)
    })();
    (result, status(s))
}
#[cfg(target_os = "macos")]
fn owned(driver: &str, uid: &str, required: bool) -> bool {
    match crate::direct_monitor::device_id(uid) {
        Some(id) => crate::audio::inline_monitor::provider(id).as_deref() == Some(driver),
        None => !required,
    }
}

// The router's public operation names are aliases, never free-form calls
// into the image. Resolve the selection profile only from signed metadata.
#[cfg(any(target_os = "macos", test))]
struct Selection(BTreeMap<String, String>);
#[cfg(any(target_os = "macos", test))]
impl Selection {
    fn read(provider: &Value) -> Result<Self> {
        ensure!(
            provider["selectionProfile"] == 2,
            "unsupported selection profile"
        );
        let mut aliases = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for (source, key, action) in [
            (provider, "list", "status"),
            (&provider["selection"], "panel", "panel"),
            (&provider["selection"], "protect", "protect"),
            (&provider["selection"], "put", "put"),
        ] {
            let method = source[key]
                .as_str()
                .context("missing selection operation")?;
            ensure!(
                !method.is_empty() && method.len() <= 128 && seen.insert(method),
                "invalid selection operation"
            );
            aliases.insert(action.to_string(), method.to_owned());
        }
        Ok(Self(aliases))
    }
    fn get(&self, alias: &str) -> Result<&str> {
        self.0
            .get(alias)
            .map(String::as_str)
            .context("unsupported service operation")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    #[test]
    fn base_profile_calls_only_the_selected_native_service() {
        let stop = AtomicU64::new(0);
        let mut sessions = vec![];
        for (role, name, key) in [(2, "input", "ports"), (3, "output", "lines")] {
            let mut host = [1; 16];
            host[1] = role;
            let api = service::Api::pin(crate::inline_loader::service_fixture(), 0).unwrap();
            let session = api.connect(host, true).unwrap();
            let id = format!("example.{name}");
            let p = json!({"id":id,"name":name,"transport":"service","service":"AudioDeviceService",
                "version":1,"driver":format!("{id}.driver"),"list":format!("{id}.list"),"rows":key,
                "kinds":[{"id":"port","title":"Signal","inputs":if role==2{1}else{0},"outputs":if role==2{0}else{8},
                    "rate":44100,"uidPrefix":format!("{id}.port."),"update":format!("{id}.edit")}]});
            providers::check(&p).unwrap();
            sessions.push((p, session));
        }
        for (p, s) in &mut sessions {
            let id = p["id"].as_str().unwrap();
            let mut req = Request {
                op: "update".into(),

                declaration: None,
                args: json!({"kind":"port","uid":format!("{id}.port.one"),"expected_revision":7}),
                id: "test".into(),
                generation: 1,
                downstream: Default::default(),
                demand: Default::default(),
                reply: None,
                epoch: Some(s.epoch.clone()),
                issued: Instant::now(),
                fence: 0,
            };
            let (result, snapshot) = device_command(p, s, &req, &stop);
            assert_eq!(result.unwrap()["op"], format!("{id}.edit"));
            assert_eq!(
                snapshot.unwrap()[p["rows"].as_str().unwrap()][0]["uid"],
                req.args["uid"]
            );
            req.args["uid"] = json!(if id == "example.input" {
                "example.output.port.one"
            } else {
                "example.input.port.one"
            });
            assert!(device_command(p, s, &req, &stop).0.is_err());
        }
        let [(p, _), (_, wrong)] = sessions.as_mut_slice() else {
            unreachable!()
        };
        assert!(
            wrong
                .call(p["list"].as_str().unwrap(), &json!({}), "mismatch")
                .is_err()
        );
    }
    #[test]
    fn withdrawal_preserves_readers_and_fresh_retry_advances_wire_generation() {
        let mut p = Protection::default();
        let demand = BTreeSet::from(["music".into()]);
        let readers = Downstream::from([("music".into(), BTreeSet::from(["mix".into()]))]);
        let first = p.issue(7, &readers, &demand).unwrap();
        assert_eq!(p.issue(7, &readers, &demand).unwrap(), first);
        let withdrawn = p.withdraw().unwrap();
        assert_eq!(withdrawn["downstream"], first["downstream"]);
        assert_eq!(withdrawn["demand"], json!([]));
        assert_eq!(withdrawn["generation"], 2);
        assert!(p.withdraw().is_none());
        assert_eq!(p.issue(7, &readers, &demand).unwrap()["generation"], 3);
    }
}
