//! AudioControl v1. All HAL writes including renewal and release are serialized
//! per UID on its control worker. Managed callbacks read just the clock and deadline.
use serde_json::Value;
pub(crate) fn ac01_supported(count: usize) -> bool {
    count == 2
}
use std::sync::{Arc, atomic::AtomicU64};
pub(crate) type RouteControls = std::collections::BTreeMap<String, RouteControl>;
#[derive(Clone)]
pub(crate) struct RouteControl {
    pub shared: bool,
    pub clock: Arc<AtomicU64>,
}
impl PartialEq for RouteControl {
    fn eq(&self, other: &Self) -> bool {
        self.shared == other.shared && Arc::ptr_eq(&self.clock, &other.clock)
    }
}

#[cfg(target_os = "macos")]
pub(crate) use mac::{Manifest, control_device, descriptor};
#[cfg(target_os = "macos")]
pub use mac::{Provider, lease_valid, open_ui};

#[cfg(not(target_os = "macos"))]
#[derive(Default)]
pub struct Provider;
#[cfg(not(target_os = "macos"))]
impl Provider {
    pub fn apply(&mut self, _: &str, _: &Value) -> Result<(), String> {
        Err("AudioControl requires macOS".into())
    }
    pub fn healthy(&self) -> bool {
        false
    }
    pub fn release(&mut self) {}
    pub fn begin_cycle(&mut self) {}
    pub fn retain(&mut self, _: impl Fn(&str) -> bool) {}
    pub fn owns(&self, _: &str) -> bool {
        false
    }
    pub fn route(&self, _: &str, _: bool) -> Option<RouteControl> {
        None
    }
}
#[cfg(not(target_os = "macos"))]
pub fn open_ui(_: &str, _: &str) -> Result<(), String> {
    Err("no processor UI available".into())
}

#[cfg(target_os = "macos")]
mod mac {
    use super::{Arc, RouteControl, Value};
    use crate::direct_monitor::{address, advertises, data_property, device_id};
    use objc2_core_audio::AudioObjectSetPropertyData;
    use objc2_core_foundation::{CFData, CFRetained, CFType};
    use std::{
        ptr::{NonNull, null},
        sync::{
            atomic::{AtomicU64, Ordering},
            mpsc,
        },
        thread,
        time::{Duration, Instant},
    };
    const SELECTOR: u32 = u32::from_be_bytes(*b"ac01");
    // Wire layout belongs exclusively to the AC01 adapter.
    type Ac01 = [u8; 8];
    // Bounded control frames are created and dropped only off the audio thread.
    type Frame = Box<[u8]>;
    const WIDTH: usize = std::mem::size_of::<Ac01>();

    #[derive(Clone, serde::Deserialize)]
    struct Parameter {
        id: String,
        min: f64,
        max: f64,
    }
    #[derive(Clone, serde::Deserialize)]
    pub(crate) struct Manifest {
        pub(crate) uid: String,
        parameters: Vec<Parameter>,
        transport: String,
    }

    // Only the installed, signed driver declares the wire parameter order.
    // Keep this verification entirely outside renewals and live adjustments.
    pub(crate) fn descriptor(uid: &str) -> Result<Manifest, String> {
        let fields = crate::inline_loader::registration::control_manifest(uid)
            .ok_or("untrusted or missing AudioControl manifest")?;
        let manifest: Manifest =
            serde_json::from_value(fields).map_err(|_| "invalid AudioControl schema")?;
        if manifest.uid != uid || manifest.transport != "AC01" {
            return Err("unsupported AudioControl transport".into());
        }
        manifest.check_schema()?;
        Ok(manifest)
    }

    pub(crate) fn control_device(uid: &str) -> Option<u32> {
        let id = device_id(uid)?;
        let owner = crate::audio::inline_monitor::provider(id)?;
        (crate::distribution::mac::fixed_effect(uid, &owner) && advertises(id, SELECTOR))
            .then_some(id)
    }

    fn ac01(schema: &[Parameter], value: &Value) -> Result<Ac01, String> {
        if !super::ac01_supported(schema.len()) {
            return Err("AC01 requires two parameters".into());
        }
        let mut out = [0; WIDTH];
        for (index, field) in schema.iter().enumerate() {
            let key = &field.id;
            let n = value
                .get(key)
                .and_then(Value::as_f64)
                .filter(|n| (field.min..=field.max).contains(n))
                .ok_or_else(|| format!("invalid {key}"))?;
            out[index * 4..index * 4 + 4].copy_from_slice(&(n as f32).to_le_bytes());
        }
        Ok(out)
    }
    impl Manifest {
        fn check_schema(&self) -> Result<(), String> {
            let mut ids = std::collections::BTreeSet::new();
            if self.parameters.is_empty()
                || self.parameters.len() > 64
                || !self.parameters.iter().all(|p| {
                    !p.id.is_empty()
                        && ids.insert(&p.id)
                        && p.min.is_finite()
                        && p.max.is_finite()
                        && p.min <= p.max
                })
            {
                return Err("invalid parameter schema".into());
            }
            Ok(())
        }
        fn encode(&self, value: &Value) -> Result<Frame, String> {
            self.validate(value)?;
            match self.transport.as_str() {
                "AC01" => Ok(Box::new(ac01(&self.parameters, value)?)),
                #[cfg(test)]
                "fixture-f32" if self.parameters.len() <= 64 => Ok(self
                    .parameters
                    .iter()
                    .flat_map(|p| (value[&p.id].as_f64().unwrap() as f32).to_le_bytes())
                    .collect::<Vec<_>>()
                    .into_boxed_slice()),
                _ => Err("unsupported control transport".into()),
            }
        }
        pub(crate) fn validate(&self, value: &Value) -> Result<(), String> {
            if value.as_object().map(|m| m.len()) != Some(self.parameters.len()) {
                return Err("invalid control parameters".into());
            }
            for field in &self.parameters {
                if !value[&field.id]
                    .as_f64()
                    .is_some_and(|n| (field.min..=field.max).contains(&n))
                {
                    return Err(format!("invalid {}", field.id));
                }
            }
            Ok(())
        }
    }
    // The HAL can recycle object IDs on restart. The resolver checks UID,
    // plug-in ownership and AC01 advertisement on every operation.
    fn current(
        uid: &str,
        device: u32,
        resolve: impl FnOnce(&str) -> Option<u32>,
    ) -> Result<(), String> {
        if resolve(uid) == Some(device) {
            Ok(())
        } else {
            Err("lease_lost: control endpoint changed".into())
        }
    }
    struct Lease {
        uid: String,
        device: u32,
        session: u64,
        seq: u64,
    }
    impl Lease {
        fn write(&mut self, op: u32, values: &[u8]) -> Result<(), String> {
            if values.len() != WIDTH {
                return Err("invalid AC01 payload".into());
            }
            self.seq += 1;
            let mut packet = [0u8; 32];
            packet[..4].copy_from_slice(b"AC01");
            packet[4..8].copy_from_slice(&op.to_le_bytes());
            packet[8..16].copy_from_slice(&self.session.to_le_bytes());
            packet[16..24].copy_from_slice(&self.seq.to_le_bytes());
            packet[24..].copy_from_slice(values);
            let data = CFData::from_bytes(&packet);
            let ptr = CFRetained::as_ptr(&data);
            current(&self.uid, self.device, control_device)?;
            // SAFETY: the device advertises a CFPropertyList. data stays retained through the call.
            let status = unsafe {
                AudioObjectSetPropertyData(
                    self.device,
                    NonNull::from(&address(SELECTOR)),
                    0,
                    null(),
                    size_of::<*const CFType>() as u32,
                    NonNull::from(&ptr).cast(),
                )
            };
            if status != 0 {
                return Err(format!(
                    "{} (HAL {status})",
                    if op == 1 {
                        "controller_busy"
                    } else {
                        "lease_lost"
                    }
                ));
            }
            if op != 3 {
                current(&self.uid, self.device, control_device)?;
            }
            if op != 3 && data_property(self.device, SELECTOR, WIDTH).as_deref() != Some(values) {
                return Err("control_readback_failed".into());
            }
            Ok(())
        }
    }
    impl Drop for Lease {
        fn drop(&mut self) {
            let _ = self.write(3, &[0; WIDTH]);
        }
    }
    // Darwin CLOCK_MONOTONIC includes time asleep, unlike UPTIME_RAW or
    // Instant. The driver expires after 5s; reserve 1s for scheduling and HAL.
    unsafe extern "C" {
        fn clock_gettime_nsec_np(clock: libc::clockid_t) -> u64;
    }
    #[inline]
    fn now() -> u64 {
        // SAFETY: constant Darwin clock ID, no pointers or allocation.
        unsafe { clock_gettime_nsec_np(libc::CLOCK_MONOTONIC) }
    }
    const VALID_NS: u64 = 4_000_000_000;
    const STARTING: u64 = u64::MAX;

    #[inline]
    fn valid(deadline: u64, at: u64) -> bool {
        deadline != STARTING && at < deadline
    }
    #[inline]
    pub fn lease_valid(clock: &AtomicU64) -> bool {
        valid(clock.load(Ordering::Acquire), now())
    }

    // Base the local deadline on request start, never on the return of a
    // potentially stalled HAL call. A timeout/release invalidates its CAS.
    fn publish(clock: &AtomicU64, prior: u64, start: u64, end: u64) -> Result<(), String> {
        let next = start.saturating_add(VALID_NS);
        if (prior != STARTING && !valid(prior, end))
            || !valid(next, end)
            || clock
                .compare_exchange(prior, next, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return Err("lease_lost".into());
        }
        Ok(())
    }
    // Shared across every controller action in a turn, including retries.
    // A timed out HAL worker remains pinned until release acknowledges.
    struct Budget(Duration);
    impl Default for Budget {
        fn default() -> Self {
            Self(Duration::from_millis(400))
        }
    }
    impl Budget {
        fn wait<T>(&mut self, rx: &mpsc::Receiver<T>) -> Result<T, mpsc::RecvTimeoutError> {
            let start = Instant::now();
            let result = rx.recv_timeout(self.0.min(Duration::from_millis(125)));
            self.0 = self.0.saturating_sub(start.elapsed());
            result
        }
    }
    type Verification = mpsc::Receiver<(Instant, Result<Manifest, String>)>;
    fn verify(
        uid: &str,
        jobs: &mut std::collections::BTreeMap<String, Verification>,
        budget: &mut Budget,
    ) -> Result<Manifest, String> {
        let result = budget.wait(jobs.entry(uid.into()).or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            let name = uid.to_owned();
            thread::spawn(move || {
                let result = descriptor(&name);
                let _ = tx.send((Instant::now(), result));
            });
            rx
        }));
        if matches!(result, Err(mpsc::RecvTimeoutError::Timeout)) {
            return Err("control verification pending".into());
        }
        jobs.remove(uid);
        let (at, manifest) = result.map_err(|_| "control verification failed")?;
        if at.elapsed() > Duration::from_secs(3) {
            return Err("control verification expired".into());
        }
        manifest
    }
    type Ack = mpsc::SyncSender<Result<(), String>>;
    struct Worker {
        clock: Arc<AtomicU64>,
        applied: Option<Frame>,
        manifest: Manifest,
        tx: Option<mpsc::Sender<(Frame, Ack)>>,
        done: mpsc::Receiver<()>,
        join: thread::JoinHandle<()>,
    }
    #[derive(Default)]
    pub struct Session(Option<Worker>);
    impl Session {
        fn apply(
            &mut self,
            uid: &str,
            value: &Value,
            budget: &mut Budget,
            lookup: impl FnOnce(&mut Budget) -> Result<Manifest, String>,
        ) -> Result<(), String> {
            let (ack, result) = mpsc::sync_channel(1);
            let requested;
            if let Some(w) = &self.0
                && w.manifest.uid == uid
                && self.healthy()
            {
                let values = w.manifest.encode(value)?;
                if w.applied.as_ref() == Some(&values) {
                    return Ok(());
                }
                if budget.0.is_zero() {
                    return Err("control update pending".into());
                }
                requested = values.clone();
                w.tx.as_ref()
                    .ok_or("lease_lost")?
                    .send((values, ack))
                    .map_err(|_| "lease_lost")?;
            } else {
                self.release();
                if self.0.is_some() {
                    return Err("controller_busy: previous HAL worker pending".into());
                }
                let manifest = lookup(budget)?;
                if budget.0.is_zero() {
                    return Err("control acquisition pending".into());
                }
                if uid != manifest.uid {
                    return Err("AudioControl device mismatch".into());
                }
                let mut values = manifest.encode(value)?;
                requested = values.clone();
                let uid = uid.to_owned();
                let (tx, rx) = mpsc::channel::<(Frame, Ack)>();
                let (done_tx, done) = mpsc::sync_channel(1);
                let clock = Arc::new(AtomicU64::new(STARTING));
                let deadline = clock.clone();
                let join = thread::Builder::new()
                    .name("audio-control".into())
                    .spawn(move || {
                        let mut lease = None;
                        let mut step = || -> Result<(), String> {
                            let device = control_device(&uid)
                                .ok_or("AudioControl v1 unavailable or unexpected HAL owner")?;
                            if deadline.load(Ordering::Acquire) != STARTING {
                                return Err("control_timeout".into());
                            }
                            // A routed send can reach this worker before the
                            // resident's first scan. Respect a live controller
                            // here too. AC01 remains authoritative across races.
                            match data_property(device, SELECTOR, WIDTH) {
                                Some(v) if v.is_empty() => (),
                                Some(v) if v.len() == WIDTH => return Err("controller_busy".into()),
                                _ => return Err("control_readback_failed".into()),
                            }
                            if deadline.load(Ordering::Acquire) != STARTING {
                                return Err("control_timeout".into());
                            }
                            let controller = lease.insert(Lease {
                                uid: uid.clone(),
                                device,
                                session: getrandom::u64().map_err(|e| e.to_string())?.max(1),
                                seq: 0,
                            });
                            let start = now();
                            controller.write(1, &values)?;
                            publish(&deadline, STARTING, start, now())
                        };
                        let mut response = step();
                        let mut reply = Some(ack);
                        loop {
                            let failed = response.is_err();
                            if failed {
                                deadline.store(0, Ordering::Release);
                            }
                            if let Some(ack) = reply {
                                let _ = ack.send(response);
                            }
                            if failed {
                                break;
                            }
                            reply = match rx.recv_timeout(Duration::from_secs(1)) {
                                Ok((new, ack)) => {
                                    values = new;
                                    Some(ack)
                                }
                                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                                Err(mpsc::RecvTimeoutError::Timeout) => None,
                            };
                            let prior = deadline.load(Ordering::Acquire);
                            let start = now();
                            if !valid(prior, start) {
                                break;
                            }
                            response = lease
                                .as_mut()
                                .expect("acquired lease")
                                .write(2, &values)
                                .and_then(|_| publish(&deadline, prior, start, now()));
                        }
                        deadline.store(0, Ordering::Release);
                        drop(lease);
                        let _ = done_tx.send(());
                    })
                    .map_err(|e| e.to_string())?;
                self.0 = Some(Worker {
                    clock,
                    applied: None,
                    manifest,
                    tx: Some(tx),
                    done,
                    join,
                });
            }
            match budget.wait(&result) {
                Ok(Ok(())) if self.healthy() => {
                    self.0.as_mut().unwrap().applied = Some(requested);
                    Ok(())
                }
                reply => {
                    self.0.as_ref().unwrap().clock.store(0, Ordering::Release);
                    Err(match reply {
                        Ok(Err(e)) => e,
                        Err(mpsc::RecvTimeoutError::Timeout) => "control_timeout".into(),
                        _ => "lease_lost".into(),
                    })
                }
            }
        }
        pub(crate) fn owns(&self, uid: &str) -> bool {
            self.healthy() && self.0.as_ref().is_some_and(|w| w.manifest.uid == uid)
        }
        pub fn healthy(&self) -> bool {
            self.0
                .as_ref()
                .is_some_and(|w| w.tx.is_some() && lease_valid(&w.clock) && !w.join.is_finished())
        }
        pub fn release(&mut self) {
            if let Some(w) = &mut self.0 {
                w.clock.store(0, Ordering::Release);
                // Retain a timed-out worker, preventing a second acquisition
                // until the old session has actually finished releasing.
                w.tx.take();
                if w.done.try_recv().is_ok() || w.join.is_finished() {
                    self.0 = None;
                }
            }
        }
    }
    impl Drop for Session {
        fn drop(&mut self) {
            self.release();
        }
    }

    #[derive(Default)]
    pub struct Provider {
        sessions: std::collections::BTreeMap<String, Session>,
        verification: std::collections::BTreeMap<String, Verification>,
        budget: Budget,
    }
    impl Provider {
        pub fn apply(&mut self, uid: &str, value: &Value) -> Result<(), String> {
            self.sessions.entry(uid.to_owned()).or_default().apply(
                uid,
                value,
                &mut self.budget,
                |b| verify(uid, &mut self.verification, b),
            )
        }
        // Automatic management already verified this descriptor on its
        // settings worker. Keep HAL reads and writer contention off the
        // controller as well, without re-signing on each occupied probe.
        pub(crate) fn apply_verified(
            &mut self,
            manifest: &Manifest,
            value: &Value,
        ) -> Result<(), String> {
            let uid = &manifest.uid;
            self.sessions.entry(uid.clone()).or_default().apply(
                uid,
                value,
                &mut self.budget,
                |_| Ok(manifest.clone()),
            )
        }
        pub fn begin_cycle(&mut self) {
            self.budget = Budget::default();
        }
        pub fn owns(&self, uid: &str) -> bool {
            self.sessions.get(uid).is_some_and(|s| s.owns(uid))
        }
        pub fn healthy(&self) -> bool {
            self.sessions.values().any(Session::healthy)
        }
        pub fn route(&self, uid: &str, shared: bool) -> Option<RouteControl> {
            let session = self.sessions.get(uid)?;
            session.healthy().then(|| RouteControl {
                shared,
                clock: session.0.as_ref().unwrap().clock.clone(),
            })
        }
        pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
            self.sessions.retain(|uid, s| {
                if !keep(uid) {
                    s.release();
                }
                s.0.is_some()
            })
        }
        pub fn release(&mut self) {
            self.retain(|_| false);
            self.verification.clear();
            // Shutdown only: allow releases to finish concurrently within
            // one shared grace period before the process exits.
            let mut grace = Budget(Duration::from_millis(125));
            for s in self.sessions.values() {
                if let Some(w) = &s.0 {
                    let _ = grace.wait(&w.done);
                }
            }
        }
    }

    #[cfg(test)]
    impl Provider {
        // Replace only the HAL endpoint. The schema, update queue, ACK
        // validation and per-session deadlines use the production path.
        pub(crate) fn attach_fixture(&mut self, manifest: Manifest) -> mpsc::Receiver<Box<[u8]>> {
            manifest.check_schema().unwrap();
            let (frames, seen) = mpsc::channel();
            let (tx, rx) = mpsc::channel::<(Frame, Ack)>();
            let (done_tx, done) = mpsc::channel();
            let clock = Arc::new(AtomicU64::new(now() + VALID_NS));
            let lease = clock.clone();
            let join = thread::spawn(move || {
                while let Ok((bytes, reply)) = rx.recv() {
                    let _ = frames.send(bytes);
                    let _ =
                        reply.send(publish(&lease, lease.load(Ordering::Acquire), now(), now()));
                }
                let _ = done_tx.send(());
            });
            self.sessions.insert(
                manifest.uid.clone(),
                Session(Some(Worker {
                    clock,
                    manifest,
                    applied: None,
                    tx: Some(tx),
                    done,
                    join,
                })),
            );
            seen
        }
    }

    pub fn open_ui(id: &str, uid: &str) -> Result<(), String> {
        if descriptor(uid)?.uid != uid || control_device(uid).is_none() {
            return Err("unsupported processor UI".into());
        }
        crate::dashboard::launch(Some(id))
            .map_err(|e| format!("cannot open AudioRouter dashboard: {e}"))
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn recycled_hal_ids_fail_before_update_or_release() {
            assert!(current("one", 5, |uid| (uid == "one").then_some(5)).is_ok());
            // A new ID for the same UID, wrong driver or absent AC01 all
            // invalidate the old lease. No fallback to the stored object ID.
            for result in [Some(7), None] {
                assert!(current("one", 5, |_| result).is_err());
            }
        }
        #[test]
        fn stalled_controls_share_one_turn_budget() {
            let mut budget = Budget(Duration::from_millis(12));
            let (_tx, rx) = mpsc::channel::<()>();
            // First delayed reply exhausts the budget. Subsequent UIDs
            // may consume ready messages but never spend another timeout.
            assert!(budget.wait(&rx).is_err());
            assert!(budget.0.is_zero());
            for _ in 0..32 {
                assert!(budget.wait(&rx).is_err());
            }
            _tx.send(()).unwrap();
            assert!(budget.wait(&rx).is_ok());
            let mut pool = Provider {
                budget,
                ..Default::default()
            };
            pool.begin_cycle();
            assert_eq!(pool.budget.0, Duration::from_millis(400));
        }
        #[test]
        fn deadline_fails_closed_after_sleep_or_cancelled_write() {
            let clock = AtomicU64::new(STARTING);
            assert!(!valid(STARTING, 1));
            publish(&clock, STARTING, 10, 20).unwrap();
            let deadline = clock.load(Ordering::Acquire);
            assert!(valid(deadline, deadline - 1));
            assert!(!valid(deadline, deadline));
            assert!(publish(&clock, deadline, 20, deadline + 1).is_err());
            clock.store(0, Ordering::Release);
            assert!(publish(&clock, deadline, 20, 21).is_err());
            assert_eq!(clock.load(Ordering::Acquire), 0);
            assert!(publish(&clock, 0, 20, 21).is_err());
            assert!(now() > 0);
        }
        #[test]
        fn stalled_worker_is_retained_without_waiting_for_hal() {
            let (tx, _rx) = mpsc::channel();
            let (done_tx, done) = mpsc::sync_channel(1);
            let (resume, pause) = mpsc::channel();
            let join = thread::spawn(move || {
                let _ = pause.recv();
                let _ = done_tx.send(());
            });
            let manifest = Manifest {
                uid: "test".into(),
                transport: "AC01".into(),
                parameters: ["a", "b"]
                    .map(|k| Parameter {
                        id: k.into(),
                        min: 0.,
                        max: 1.,
                    })
                    .into(),
            };
            let mut provider = Session(Some(Worker {
                clock: Arc::new(AtomicU64::new(0)),
                applied: None,
                manifest,
                tx: Some(tx),
                done,
                join,
            }));
            provider.release();
            assert!(!provider.healthy());
            assert!(provider.0.is_some());
            assert!(
                provider
                    .apply("test", &Value::Null, &mut Budget::default(), |_| panic!())
                    .unwrap_err()
                    .contains("controller_busy")
            );
            resume.send(()).unwrap();
            let worker = provider.0.take().unwrap();
            worker.join.join().unwrap();
        }
        #[test]
        fn schema_is_independent_of_codec() {
            let mut m: Manifest = serde_json::from_value(
                serde_json::json!({"uid":"fx3","transport":"unknown","parameters":[
                {"id":"x","min":0,"max":1},{"id":"y","min":0,"max":1},{"id":"z","min":0,"max":1}]}),
            )
            .unwrap();
            let v = serde_json::json!({"x":0.5,"y":0,"z":1});
            m.check_schema().unwrap();
            m.validate(&v).unwrap();
            assert!(m.encode(&v).is_err());
            m.transport = "AC01".into();
            assert!(m.encode(&v).is_err());
            m.parameters[2].id = "x".into();
            assert!(m.check_schema().is_err());
        }
        #[test]
        fn two_uid_workers_have_independent_deadlines_and_generations() {
            let mut pool = Provider::default();
            let fixture = |uid: &str| {
                serde_json::from_value(
                    serde_json::json!({"uid":uid,"transport":"AC01","parameters":[
                {"id":"a","min":0,"max":1},{"id":"b","min":0,"max":1}]}),
                )
                .unwrap()
            };
            for uid in ["one", "two"] {
                let frames = pool.attach_fixture(fixture(uid));
                pool.apply(uid, &serde_json::json!({"a":0.25,"b":1}))
                    .unwrap();
                assert_eq!(frames.try_recv().unwrap().len(), WIDTH);
            }
            let first = pool.route("one", true).unwrap();
            let second = pool.route("two", false).unwrap();
            let prior = first.clock.load(Ordering::Acquire);
            pool.retain(|uid| uid == "two");
            assert!(!lease_valid(&first.clock));
            assert!(pool.owns("two") && !second.shared);
            let _ = pool.attach_fixture(fixture("one"));
            assert!(publish(&first.clock, prior, now(), now()).is_err());
            assert!(pool.owns("one") && pool.owns("two"));
            assert!(pool.route("one", true).unwrap() != first);
            pool.release();
            assert!(!lease_valid(&second.clock));
        }
        #[test]
        fn values() {
            let fields = ["pitch", "formant"].map(|key| Parameter {
                id: key.into(),
                min: -12.,
                max: 12.,
            });
            assert!(ac01(&fields, &serde_json::json!({"pitch":12.01,"formant":0})).is_err());
            assert_eq!(
                ac01(&fields, &serde_json::json!({"pitch":-12,"formant":1.5})).unwrap()[4..],
                1.5f32.to_le_bytes()
            );
        }
    }
}
