//! A process tap is private to this process. Only its raw device UID is
//! exposed to the local graph. Neither HAL process IDs nor UIDs are persisted.
#[cfg(target_os = "macos")]
pub(crate) use mac::{Aggregate, Tap, aggregate, applications, dirty, gate, readers};

#[cfg(not(target_os = "macos"))]
pub(crate) struct Aggregate;
#[cfg(not(target_os = "macos"))]
pub(crate) fn aggregate(_uid: &str) -> Option<std::sync::Arc<Aggregate>> {
    None
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn applications() -> serde_json::Value {
    serde_json::json!([])
}

#[cfg(not(target_os = "macos"))]
pub(crate) struct Tap;

#[cfg(not(target_os = "macos"))]
pub(crate) fn dirty() -> bool {
    false
}
#[cfg(not(target_os = "macos"))]
pub(crate) fn gate(_uid: &str) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
    None
}
#[cfg(not(target_os = "macos"))]
pub(crate) fn readers(_mix_uid: &str) -> Vec<String> {
    vec![]
}

#[cfg(not(target_os = "macos"))]
impl Tap {
    pub(crate) fn new() -> Self {
        Self
    }

    pub(crate) fn inputs(&self) -> Vec<String> {
        vec![]
    }

    pub(crate) fn blocked(&self) -> &[String] {
        &[]
    }

    pub(crate) fn set(
        &mut self,
        apps: &[String],
        _mix_uid: &str,
    ) -> anyhow::Result<Option<String>> {
        anyhow::ensure!(apps.is_empty(), "App capture requires macOS 14.2 or newer");
        Ok(None)
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use anyhow::{Result, ensure};
    use serde_json::Value;
    use std::{
        collections::{BTreeMap, HashSet},
        ffi::{CStr, CString, c_char},
        sync::{
            Arc, Mutex, Weak,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
        time::{Duration, Instant},
    };

    unsafe extern "C" {
        fn ar_applications() -> *mut c_char;
        fn ar_stop_watch();
        fn ar_update_input(tap: u32, objects: *const u32, count: usize) -> bool;
        fn ar_processes(selection: *const c_char, uid: *const c_char) -> *mut c_char;
        fn ar_create_input(
            objects: *const u32,
            count: usize,
            uid: *const c_char,
            tap: *mut u32,
            device: *mut u32,
        ) -> i32;
        fn ar_destroy_input(tap: u32, device: u32);
    }

    // Both native queries return a strdup-owned JSON string or null.
    unsafe fn read_json<T: serde::de::DeserializeOwned>(ptr: *mut c_char) -> Result<T> {
        ensure!(
            !ptr.is_null(),
            "Cannot query app audio processes (requires macOS 14.2+)"
        );
        let result = serde_json::from_slice(unsafe { CStr::from_ptr(ptr) }.to_bytes());
        unsafe { libc::free(ptr.cast()) };
        Ok(result?)
    }

    const REFRESH: Duration = Duration::from_secs(1);

    pub(crate) fn applications() -> Value {
        static CACHE: Mutex<Option<(Instant, Value)>> = Mutex::new(None);
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((when, rows)) = cache.as_ref()
            && when.elapsed() < REFRESH
        {
            return rows.clone();
        }
        let rows = unsafe { read_json::<Value>(ar_applications()) }
            .unwrap_or_else(|_| Value::Array(vec![]));
        *cache = Some((Instant::now(), rows.clone()));
        rows
    }

    // Only the daemon writer and HAL property notifications access the
    // registry. No HAL call is made under this lock. Audio callbacks keep
    // their own Arc, so they only need an atomic load, even after teardown.
    static DIRTY: AtomicBool = AtomicBool::new(false);
    static NEXT_TOKEN: AtomicUsize = AtomicUsize::new(2);
    static SLOTS: Mutex<BTreeMap<String, Slot>> = Mutex::new(BTreeMap::new());

    #[derive(Default)]
    struct Slot {
        token: usize,
        changed: bool,
        active: Option<(String, Arc<AtomicBool>)>,
        // Never run HAL teardown while holding the listener registry lock.
        aggregate: Weak<Aggregate>,
    }

    impl Slot {
        fn notify(&mut self, token: usize) {
            if token == 1 || token == self.token {
                self.close();
            }
        }

        fn close(&mut self) {
            self.changed = true;
            if let Some((_, gate)) = &self.active {
                gate.store(true, Ordering::Release);
            }
        }

        fn attach(&mut self, uid: &str) {
            if self.active.as_ref().is_none_or(|(id, _)| id != uid) {
                self.retire();
                self.active = Some((uid.to_owned(), Arc::new(AtomicBool::new(true))));
            }
            if let Some((_, gate)) = &self.active {
                gate.store(self.changed, Ordering::Release);
            }
        }

        fn retain(&self, uid: &str) -> Option<Arc<Aggregate>> {
            self.active.as_ref().filter(|(id, _)| id == uid)?;
            self.aggregate.upgrade()
        }

        fn retire(&mut self) {
            self.aggregate = Weak::new();
            if let Some((_, gate)) = self.active.take() {
                gate.store(true, Ordering::Release);
            }
        }
    }

    fn slots() -> std::sync::MutexGuard<'static, BTreeMap<String, Slot>> {
        SLOTS.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn aggregate(uid: &str) -> Option<Arc<Aggregate>> {
        slots().values().find_map(|slot| slot.retain(uid))
    }

    pub(crate) fn gate(uid: &str) -> Option<Arc<AtomicBool>> {
        slots()
            .values()
            .filter_map(|s| s.active.as_ref())
            .find(|(id, _)| id == uid)
            .map(|(_, gate)| gate.clone())
    }

    pub(crate) fn dirty() -> bool {
        DIRTY.load(Ordering::Acquire)
    }

    // 0 = process list changed (discovery only), 1 = unknown owner.
    // Late per-app notifications cannot match a retired selection token.
    #[unsafe(no_mangle)]
    extern "C" fn ar_input_changed(token: usize) {
        if token != 0 {
            for slot in slots().values_mut() {
                slot.notify(token);
            }
        }
        DIRTY.store(true, Ordering::Release);
    }

    fn stop_watch() {
        {
            let mut slots = slots();
            for slot in slots.values_mut() {
                slot.retire();
            }
            slots.clear();
        }
        unsafe { ar_stop_watch() };
        DIRTY.store(false, Ordering::Release);
    }

    pub(crate) struct Aggregate {
        tap: u32,
        device: u32,
    }

    struct Input {
        aggregate: Arc<Aggregate>,
        uid: String,
        processes: Vec<u32>,
    }

    impl Drop for Aggregate {
        fn drop(&mut self) {
            unsafe { ar_destroy_input(self.tap, self.device) };
        }
    }

    impl Input {
        fn create(processes: Vec<u32>) -> Result<Self> {
            ensure!(!processes.is_empty(), "Empty app process list");
            let nonce = getrandom::u64().map_err(|e| anyhow::anyhow!("{e}"))?;
            let uid = format!("dev.amas.audiorouter.tap.{nonce:016x}");
            let name = CString::new(uid.as_str())?;
            let mut aggregate = Aggregate { tap: 0, device: 0 };
            let status = unsafe {
                ar_create_input(
                    processes.as_ptr(),
                    processes.len(),
                    name.as_ptr(),
                    &mut aggregate.tap,
                    &mut aggregate.device,
                )
            };
            ensure!(
                status == 0 && aggregate.device != 0 && aggregate.tap != 0,
                "Core Audio app capture failed (OSStatus {status}). Check system audio recording permission."
            );
            Ok(Self {
                aggregate: Arc::new(aggregate),
                uid,
                processes,
            })
        }
    }

    type Row = (String, u32, bool);

    // One helper can read the mix while another plays it back.
    fn partition(mut rows: Vec<Row>) -> (BTreeMap<String, Vec<u32>>, Vec<String>) {
        let mut blocked: Vec<_> = rows.iter().filter(|r| r.2).map(|r| r.0.clone()).collect();
        blocked.sort_unstable();
        blocked.dedup();
        // A nested app may also match its enclosing bundle. Any blocked
        // owner vetoes that object, regardless of discovery order.
        let mut excluded: HashSet<_> = rows
            .iter()
            .filter(|r| blocked.binary_search(&r.0).is_ok())
            .map(|r| r.1)
            .collect();
        rows.sort_unstable();
        let mut allowed = BTreeMap::<String, Vec<u32>>::new();
        for (app, object, _) in rows {
            if excluded.insert(object) {
                allowed.entry(app).or_default().push(object);
            }
        }
        (allowed, blocked)
    }

    // Removal requires a fresh generation so queued frames from the old
    // aggregate cannot escape after the gate reopens.
    fn additions_only(old: &[u32], new: &[u32]) -> bool {
        new.len() > old.len() && old.iter().all(|id| new.binary_search(id).is_ok())
    }

    pub(crate) fn readers(mix_uid: &str) -> Vec<String> {
        let Ok(uid) = CString::new(mix_uid) else {
            return vec![];
        };
        unsafe { read_json(ar_processes(std::ptr::null(), uid.as_ptr())) }
            .map(|rows| partition(rows).1)
            .unwrap_or_default()
    }

    #[derive(Default)]
    pub(crate) struct Tap {
        selection: Vec<String>,
        mix_uid: String,
        blocked: Vec<String>,
        scanned: Option<Instant>,
        inputs: BTreeMap<String, Input>,
    }

    impl Drop for Tap {
        fn drop(&mut self) {
            if !self.selection.is_empty() {
                stop_watch();
            }
        }
    }

    impl Tap {
        pub(crate) fn new() -> Self {
            Self::default()
        }

        pub(crate) fn blocked(&self) -> &[String] {
            &self.blocked
        }

        pub(crate) fn inputs(&self) -> Vec<String> {
            let mut ids: Vec<_> = self.inputs.values().map(|i| i.uid.clone()).collect();
            ids.sort_unstable();
            ids
        }

        pub(crate) fn set(&mut self, apps: &[String], mix_uid: &str) -> Result<Option<String>> {
            let mut selection = apps.to_vec();
            selection.sort_unstable();
            selection.dedup();
            if selection.is_empty() {
                *self = Self::default();
                return Ok(None);
            }
            if selection != self.selection || mix_uid != self.mix_uid {
                for (app, slot) in slots().iter_mut() {
                    if mix_uid != self.mix_uid || selection.binary_search(app).is_err() {
                        slot.close();
                    }
                }
                self.selection = selection;
                self.mix_uid = mix_uid.to_owned();
                self.scanned = None;
            }
            if dirty() || self.scanned.is_none_or(|t| t.elapsed() >= REFRESH) {
                self.scanned = Some(Instant::now());
                if let Err(error) = self.refresh() {
                    stop_watch();
                    self.inputs.clear();
                    self.scanned = None;
                    return Err(error);
                }
            }
            Ok(self.inputs.values().map(|i| &i.uid).min().cloned())
        }

        fn refresh(&mut self) -> Result<()> {
            let tokens: BTreeMap<_, _> = {
                let mut slots = slots();
                DIRTY.store(false, Ordering::Release);
                slots.retain(|app, _| self.selection.binary_search(app).is_ok());
                self.selection
                    .iter()
                    .map(|app| {
                        let slot = slots.entry(app.clone()).or_insert_with(|| Slot {
                            token: NEXT_TOKEN.fetch_add(1, Ordering::Relaxed),
                            ..Slot::default()
                        });
                        // An event during this scan sets changed again and keeps
                        // this app closed through attach until a fresh scan.
                        slot.changed = false;
                        (app, slot.token)
                    })
                    .collect()
            };
            let selection = CString::new(serde_json::to_vec(&tokens)?)?;
            let uid = CString::new(self.mix_uid.as_str())?;
            let rows = unsafe { read_json(ar_processes(selection.as_ptr(), uid.as_ptr())) }?;
            let (allowed, blocked) = partition(rows);
            self.blocked = blocked;
            // Close every unsafe route before potentially slow HAL teardown.
            {
                let mut slots = slots();
                for (app, input) in &self.inputs {
                    if let Some(slot) = slots.get_mut(app)
                        && allowed.get(app).is_none_or(|ids| {
                            *ids != input.processes && !additions_only(&input.processes, ids)
                        })
                    {
                        slot.retire();
                    }
                }
            }
            self.inputs.retain(|app, _| allowed.contains_key(app));
            let mut failure = None;
            for (app, processes) in allowed {
                if let Some(input) = self.inputs.get_mut(&app) {
                    if input.processes == processes {
                        continue;
                    }
                    if additions_only(&input.processes, &processes)
                        && unsafe {
                            ar_update_input(
                                input.aggregate.tap,
                                processes.as_ptr(),
                                processes.len(),
                            )
                        }
                    {
                        input.processes = processes;
                        continue;
                    }
                    if let Some(slot) = slots().get_mut(&app) {
                        slot.retire();
                    }
                    self.inputs.remove(&app);
                }
                // Only the failed bundle is unavailable. The next periodic
                // scan retries it without retiring other private aggregates.
                match Input::create(processes) {
                    Ok(input) => {
                        self.inputs.insert(app, input);
                    }
                    Err(error) => {
                        tracing::warn!("app tap creation failed for {app}: {error:#}");
                        failure = Some(error);
                    }
                }
            }
            if self.inputs.is_empty()
                && let Some(error) = failure
            {
                return Err(error);
            }
            let mut slots = slots();
            for (app, input) in &self.inputs {
                if let Some(slot) = slots.get_mut(app) {
                    slot.attach(&input.uid);
                    slot.aggregate = Arc::downgrade(&input.aggregate);
                }
            }
            Ok(())
        }
    }

    #[test]
    fn retiring_gate_keeps_aggregate_until_stream_release() {
        let owner = Arc::new(Aggregate { tap: 0, device: 0 });
        let weak = Arc::downgrade(&owner);
        let mut slot = Slot::default();
        slot.attach("old");
        slot.aggregate = weak.clone();
        let gate = slot.active.as_ref().unwrap().1.clone();
        let stream = slot.retain("old").unwrap();
        assert!(slot.retain("wrong").is_none());
        slot.retire();
        drop(owner);
        assert!(gate.load(Ordering::Acquire));
        assert!(slot.retain("old").is_none());
        assert!(weak.upgrade().is_some());
        drop(stream);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn input_change_only_closes_its_owner_until_rescan() {
        let mut a = Slot {
            token: 2,
            ..Slot::default()
        };
        let mut b = Slot {
            token: 3,
            ..Slot::default()
        };
        a.attach("a");
        b.attach("b");
        let active = |slot: &Slot| !slot.active.as_ref().unwrap().1.load(Ordering::Acquire);
        for slot in [&mut a, &mut b] {
            slot.notify(2);
        }
        assert!(!active(&a) && active(&b));
        let original = b.active.as_ref().unwrap().1.clone();
        b.attach("b");
        assert!(Arc::ptr_eq(&original, &b.active.as_ref().unwrap().1));
        b.notify(1);
        assert!(!active(&b));
    }

    #[test]
    fn replacing_an_input_never_reopens_old_callbacks() {
        let mut slot = Slot::default();
        slot.attach("old");
        let old = slot.active.as_ref().unwrap().1.clone();
        assert!(!old.load(Ordering::Acquire));
        slot.close();
        slot.attach("old");
        assert!(old.load(Ordering::Acquire));
        slot.changed = false;
        slot.attach("new");
        assert!(old.load(Ordering::Acquire));
        assert!(!slot.active.unwrap().1.load(Ordering::Acquire));
    }

    #[test]
    fn removing_or_replacing_a_source_invalidates_buffered_audio() {
        assert!(additions_only(&[2], &[1, 2]));
        assert!(!additions_only(&[1, 2], &[2]));
        assert!(!additions_only(&[1], &[2, 3]));
        assert!(!additions_only(&[1], &[]));
    }

    #[test]
    fn reader_blocks_sibling_outputs_but_not_other_apps() {
        let rows = vec![
            ("player".into(), 8, false),
            ("nested".into(), 8, false),
            ("player.beta".into(), 7, false),
            ("player".into(), 9, true),
            ("player".into(), 10, true),
        ];
        assert_eq!(
            partition(rows),
            (
                BTreeMap::from([("player.beta".to_owned(), vec![7])]),
                vec!["player".to_owned()]
            )
        );
    }

    #[test]
    fn last_reader_stopping_restores_outputs() {
        let rows = |active| vec![("app".into(), 3, active), ("app".into(), 2, false)];
        assert!(partition(rows(true)).0.is_empty());
        assert_eq!(
            partition(rows(false)),
            (BTreeMap::from([("app".to_owned(), vec![2, 3])]), vec![])
        );
    }
}
