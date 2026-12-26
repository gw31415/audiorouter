//! Single writer for routing, policy and device state. IPC workers own no audio
//! handles. The emergency gate can close while the writer evaluates a policy.
use crate::app_capture::{self, Capture, SOURCE};
use crate::preset_virtuals::{Layout, Publication};
use crate::validate::{system_endpoint, validate_pinned_config};
use crate::{audio::AudioEngine, config::Config, provider::Provider, validate::validate_config};
use anyhow::{Context, Result, ensure};
use audiorouter::policy::{self, Policy};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
// Bit zero is the durable latch. Each incoming emergency holds two units
// until the writer has latched it. Either condition blocks audio in one load.
struct PanicLatch(AtomicUsize);
impl PanicLatch {
    const fn new() -> Self {
        Self(AtomicUsize::new(0))
    }
    #[inline]
    fn blocked(&self) -> bool {
        self.0.load(Ordering::Acquire) != 0
    }
    fn begin(&self) {
        self.0.fetch_add(2, Ordering::AcqRel);
    }
    fn latch(&self) {
        self.0.fetch_or(1, Ordering::Release);
    }
    fn finish(&self) {
        self.0.fetch_sub(2, Ordering::AcqRel);
    }
    fn clear(&self, remove_marker: impl FnOnce() -> Result<()>) -> Result<()> {
        let state = self.0.load(Ordering::Acquire);
        ensure!(state <= 1, "conflict: emergency stop pending");
        remove_marker()?;
        // A listener may have received panic while the filesystem blocked.
        // Only the writer can finish processing that request after this call.
        ensure!(
            self.0
                .compare_exchange(state, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok(),
            "conflict: emergency stop pending"
        );
        Ok(())
    }
}
static PANIC: PanicLatch = PanicLatch::new();
static SHUTDOWN: AtomicBool = AtomicBool::new(false);
// The controller alone opens this gate. A provider can only inhibit audio
// through its independent lease deadline, never clear panic or resume routing.
const OPEN: usize = 0;
const CLOSED: usize = 1;
const MANAGED: usize = 2;
static GATE: AtomicUsize = AtomicUsize::new(OPEN);
pub static SHARED_ONLY: AtomicBool = AtomicBool::new(false);
#[inline]
pub fn blocked() -> bool {
    PANIC.blocked()
        || match GATE.load(Ordering::Acquire) {
            OPEN => false,
            #[cfg(target_os = "macos")]
            MANAGED => !crate::provider::lease_valid(),
            _ => true,
        }
}
const METHODS: &[&str] = &[
    "status",
    "startup.get",
    "doctor",
    "capabilities",
    "schema",
    "service.status",
    "service.stop",
    "engine.pause",
    "engine.resume",
    "engine.show",
    "engine.set",
    "panic",
    "panic.clear",
    "mic.mute",
    "mic.unmute",
    "policy.grant",
    "policy.list",
    "policy.revoke",
    "device.list",
    "device.show",
    "graph.get",
    "graph.show",
    "graph.export",
    "graph.validate",
    "graph.apply",
    "route.list",
    "route.show",
    "route.explain",
    "route.set",
    "route.add",
    "route.remove",
    "draft.show",
    "draft.discard",
    "draft.apply",
    "route.draft_add",
    "meter.get",
    "meter.reset",
    "metrics",
    "logs",
    "events",
    "processor.get",
    "processor.open_ui",
    "provider.status",
    "provider.list",
    "driver.status",
    "virtual.show",
    "virtual.publish",
    "virtual.list",
    "virtual.create",
    "virtual.remove",
    "virtual.update",
    "plan.show",
    "plan.apply",
    "batch",
    "operation.wait",
    "operation.get",
    "config.use",
    "permission.list",
];
pub fn operations() -> Vec<&'static str> {
    METHODS.iter().chain(policy::OPS).copied().collect()
}
fn describe(op: &str) -> Value {
    let args = match op {
        "batch" => "operations:array selection_generation?:integer",
        "operation.wait" => "id:string stage?:accepted|applied|flowing",
        "config.use" => "id:path",
        "config.test" => "inventory?:object set?:object expect?:object",
        "config.plan" | "config.diff" | "config.check" => "inventory?:object set?:object",
        "role.bind" => "id:role value:endpoint_id",
        "policy.grant" | "policy.revoke" => "id?:route_id from?:endpoint_id to?:endpoint_id",
        "processor.set" | "route.set" => "id:string set:object selection_generation?:integer",
        "engine.set" | "param.set" => "set:object selection_generation?:integer",
        "param.reset" => "id?:string",
        "selection.auto" => "resume?:boolean",
        "preset.apply" | "scene.apply" => "id:string set?:object resume?:boolean",
        "preset.describe" | "preset.form" => "id:string set?:object",
        "scene.save" => "id:string overwrite?:boolean",
        "scene.rename" | "scene.duplicate" | "preset.duplicate" => "id:string name:string",
        "graph.validate" | "graph.apply" => "graph:object",
        "route.add" => "route:object",
        "route.draft_add" => {
            "route:object inventory_generation?:integer selection_generation?:integer"
        }
        "draft.apply" | "draft.discard" => {
            "inventory_generation?:integer selection_generation?:integer"
        }
        "virtual.create" | "virtual.update" => {
            "id:string name?:string channels?:integer low_latency?:boolean"
        }
        "source.put" => "id:string source:string hash?:string",
        "source.delete" => "id:string hash:string",
        "preset.create" | "preset.update" => "id:string source:string",
        "view.validate" | "view.preview" | "view.set" => "source:string",
        "startup.set" => "mode?:scene|preset id:string",
        "events" | "logs" => "since?:integer",
        "meter.get" => "detail?:boolean",
        "operation.get" | "plan.show" | "plan.apply" | "source.read" | "role.unbind"
        | "role.explain" | "device.show" | "preset.delete" | "scene.show" | "scene.delete"
        | "processor.get" | "processor.open_ui" | "processor.save" | "processor.reset"
        | "processor.show" | "param.get" | "route.remove" | "route.show" | "route.explain"
        | "virtual.remove" | "virtual.show" => "id:string",
        _ => "",
    };
    let read = matches!(
        op.split('.').next_back().unwrap(),
        "status"
            | "show"
            | "get"
            | "list"
            | "describe"
            | "explain"
            | "read"
            | "tree"
            | "preview"
            | "form"
            | "check"
            | "test"
            | "plan"
            | "diff"
            | "export"
            | "validate"
            | "history"
            | "paths"
            | "events"
            | "logs"
            | "metrics"
            | "schema"
            | "doctor"
            | "capabilities"
    );
    let dry_run = matches!(
        op,
        "preset.apply"
            | "scene.apply"
            | "config.reload"
            | "param.set"
            | "processor.set"
            | "graph.apply"
    );
    let fields = args
        .split_whitespace()
        .map(|s| {
            let (key, ty) = s.split_once(':').unwrap();
            (
                key.trim_end_matches('?').to_owned(),
                json!({"type":ty,"required":!key.ends_with('?')}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    json!({"args":fields,"read_only":read,"dry_run":dry_run,"permission":"same_os_user","response":"data","errors":["busy","invalid_request","operation_failed","conflict","stale_form","unsupported"]})
}
pub fn schema() -> Value {
    let methods = operations()
        .iter()
        .map(|op| (op.to_string(), describe(op)))
        .collect::<serde_json::Map<_, _>>();
    json!({"api_version":1,"methods":methods,"operations":operations(),"local":["service.start","service.stop","service.enable","service.disable","service.restart","dashboard","tui","completions","device.watch","meter.watch","preset.watch","view.watch"],"transport":"one newline-delimited JSON object per connection","max_bytes":audiorouter::LIMIT,"request":{"op":"string","args":"object","if_revision":"optional integer","request_id":"optional string"},"response":{"ok":"boolean","data":"operation result","error":"{code,message}","revision":"integer"},"args":{"id":"resource id","set":"object of parameter values","selection_generation":"optional integer","dry_run":"preview preset.apply or scene.apply","policy.grant":"id: route id or from/to: endpoint ids","graph.apply":"graph: config","route.add":"route: route config","role.bind":"id: role, value: endpoint id"},"audio_control":cfg!(target_os="macos"),"virtual_devices":cfg!(target_os="macos")})
}
pub(crate) fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let dir = path.parent().unwrap();
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    f.write_all(bytes)?;
    f.as_file().sync_all()?;
    f.persist(path)?;
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}
fn counter() -> u64 {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).expect("OS randomness");
    u64::from_le_bytes(bytes) & ((1 << 50) - 1)
}
#[derive(Default, Clone, Serialize, Deserialize)]
struct Safety {
    paused: bool,
    muted: bool,
    grants: BTreeSet<(String, String)>,
    // Legacy grants have no verified port. Never infer speaker consent.
    #[serde(default)]
    headphones: BTreeSet<(String, String)>,
    #[serde(default)]
    speakers: BTreeSet<(String, String)>,
}
impl Safety {
    fn approve(&mut self, pair: (String, String), device: &Value) {
        self.headphones.remove(&pair);
        self.speakers.remove(&pair);
        if device["monitorReason"] == "headphones" && device["safeMonitor"] == true {
            self.headphones.insert(pair.clone());
        } else if device["monitorReason"] == "built_in_speaker_or_unknown" {
            self.speakers.insert(pair.clone());
        }
        self.grants.insert(pair);
    }
    fn permits(&self, pair: &(String, String), device: &Value) -> bool {
        if !self.grants.contains(pair) {
            return false;
        }
        if self.headphones.contains(pair) {
            return device["monitorReason"] == "headphones" && device["safeMonitor"] == true;
        }
        device["monitorReason"] != "built_in_speaker_or_unknown" || self.speakers.contains(pair)
    }
    fn revoke(&mut self, pair: &(String, String)) -> bool {
        self.headphones.remove(pair);
        self.speakers.remove(pair);
        self.grants.remove(pair)
    }
    fn clear_grants(&mut self) {
        self.headphones.clear();
        self.speakers.clear();
        self.grants.clear();
    }
}
struct Controller {
    capture: Capture,
    publication: Publication,
    #[cfg(target_os = "macos")]
    jack: crate::headphones::Jack,
    reasons: Vec<Value>,
    dir: PathBuf,
    root: PathBuf,
    policy: Policy,
    devices: Value,
    inventory_generation: u64,
    revision: u64,
    engine: Option<AudioEngine>,
    error: Option<String>,
    provider: Provider,
    processor: Value,
    safety: Safety,
    active: Value,
    draft: Option<Value>,
    manual: Option<Value>,
    overlay: Option<Value>,
    events: VecDeque<Value>,
    cursor: u64,
    plans: VecDeque<(String, u64, Instant, Value)>,
    requests: VecDeque<(String, Value, Value)>,
    last_meter: Option<Instant>,
    stats: Value,
    missing: bool,
}
fn binding<'a>(config: &'a Config, alias: &'a str) -> &'a str {
    config
        .devices
        .iter()
        .find(|d| d.name == alias)
        .map_or(alias, |d| d.device.as_str())
}

// Keep public indices stable when retrying a failed stream negotiation.
// A system endpoint can be bound indirectly through a policy role.
fn without_system_routes(
    config: &Config,
    reasons: &[Value],
    input: bool,
    output: bool,
) -> (Config, Vec<usize>) {
    let mut reduced = config.clone();
    let mut excluded = vec![];
    reduced.routes.clear();
    for (index, (route, reason)) in config.routes.iter().zip(reasons).enumerate() {
        if !reason.is_null() {
            continue;
        }
        if (input && system_endpoint(binding(config, &route.from)))
            || (output && system_endpoint(binding(config, &route.to)))
        {
            excluded.push(index);
        } else {
            reduced.routes.push(route.clone());
        }
    }
    (reduced, excluded)
}

fn endpoint<'a>(inventory: &'a Value, name: &str, input: bool) -> Result<&'a Value> {
    let exact = name.starts_with("id:");
    let name = name.strip_prefix("id:").unwrap_or(name);
    let items = inventory[if input { "inputs" } else { "outputs" }]
        .as_array()
        .context("missing inventory")?;
    if system_endpoint(name) {
        ensure!(
            name == if input {
                "system:input"
            } else {
                "system:output"
            },
            "wrong direction: {name}"
        );
        let id = items
            .iter()
            .find(|d| d["id"] == name && d["unavailable"] != true)
            .and_then(|d| d["resolvedId"].as_str())
            .with_context(|| format!("device_missing: {name}"))?;
        return items
            .iter()
            .find(|d| d["id"] == id && !system_endpoint(id) && d["unavailable"] != true)
            .with_context(|| format!("device_missing: {name}"));
    }
    if let Some(d) = items.iter().find(|d| d["id"] == name) {
        return Ok(d);
    }
    ensure!(!exact, "device_missing: {name}");
    let mut matches = items
        .iter()
        .filter(|d| d["name"] == name && !system_endpoint(d["id"].as_str().unwrap_or("")));
    let d = matches
        .next()
        .with_context(|| format!("device_missing: {name}"))?;
    ensure!(matches.next().is_none(), "ambiguous_device: {name}");
    Ok(d)
}
// Treat only known loopback endpoints as internal playback -> capture
// connections. A duplex physical headset has no such digital edge.
fn check_feedback(inv: &Value, pairs: &[(String, String)]) -> Result<()> {
    let digital: BTreeSet<&str> = inv["all"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| {
            let uid = d["uid"].as_str().unwrap_or("");
            uid.starts_with("dev.amas.audiorouter.") || uid == "Koe_UID"
        })
        .filter_map(|d| d["id"].as_str())
        .collect();
    let mut remaining = digital;
    while !remaining.is_empty() {
        let source = remaining
            .iter()
            .copied()
            .find(|id| {
                !pairs
                    .iter()
                    .any(|(from, to)| to == id && remaining.contains(from.as_str()))
            })
            .context("digital_feedback: loopback cycle")?;
        remaining.remove(source);
    }
    Ok(())
}
fn pinned(
    config: &Config,
    inv: &Value,
    publication: &Publication,
) -> Result<(Config, Vec<(String, String)>)> {
    let mut c = config.clone();
    let mut pairs = vec![];
    let mut aliases = std::collections::BTreeMap::new();
    let mut loopbacks = std::collections::BTreeMap::new();
    for route in &c.routes {
        let mut resolve = |alias: &str, input| -> Result<String> {
            let device = binding(&c, alias);
            if alias.starts_with("app:") || device.starts_with("app:") {
                ensure!(
                    input && alias == SOURCE && device == SOURCE,
                    "invalid application endpoint"
                );
                return Ok(SOURCE.to_owned());
            }
            ensure!(!publication.unavailable(device), "device_missing: {device}");
            let matched = if system_endpoint(device) {
                endpoint(inv, device, input)?
            } else if let Some(uid) = publication.ids.get(device) {
                inv[if input { "inputs" } else { "outputs" }]
                    .as_array()
                    .and_then(|items| items.iter().find(|d| d["uid"] == *uid))
                    .with_context(|| format!("device_missing: {device}"))?
            } else {
                endpoint(inv, device, input)?
            };
            let (channels, field) = if input {
                (&route.from_channels, "maxInputChannels")
            } else {
                (&route.to_channels, "maxOutputChannels")
            };
            if let Some(max) = matched[field].as_u64() {
                ensure!(
                    channels.iter().all(|&ch| ch > 0 && ch as u64 <= max),
                    "channel unavailable: {device}"
                );
            }
            let id = matched["id"].as_str().context("missing id")?.to_owned();
            if c.virtual_devices.iter().any(|v| v.name == device) {
                ensure!(
                    matched["uid"]
                        .as_str()
                        .is_some_and(|s| s.starts_with(crate::virtual_devices::UID_PREFIX)),
                    "device_missing: {device}"
                );
                loopbacks.insert(device.to_owned(), format!("id:{id}"));
            }
            if let Some(old) = aliases.insert(alias.to_string(), id.clone()) {
                ensure!(
                    old == id,
                    "ambiguous_device: separate input/output roles required"
                );
            }
            Ok(id)
        };
        pairs.push((resolve(&route.from, true)?, resolve(&route.to, false)?));
    }
    for (name, id) in aliases {
        let device = format!("id:{id}");
        if let Some(d) = c.devices.iter_mut().find(|d| d.name == name) {
            d.device = device
        } else {
            c.devices.push(crate::config::DeviceConfig {
                name,
                device,
                limiter: false,
            })
        }
    }
    // The engine matches loopbacks by resolved device string. Pin the
    // declaration too, preserving channel validation and digital priming.
    c.virtual_devices.retain_mut(|v| {
        if let Some(id) = loopbacks.remove(&v.name) {
            v.name = id;
            true
        } else {
            false
        }
    });
    Ok((c, pairs))
}
impl Controller {
    fn new(dir: PathBuf) -> Result<Self> {
        let registration = dir.join("root");
        let root = if registration.try_exists()? {
            PathBuf::from(fs::read_to_string(registration)?)
        } else {
            audiorouter::config_dir()?
        };
        let flags = dir.join("safety.json");
        let safety = if flags.try_exists()? {
            serde_json::from_slice(&fs::read(flags)?)?
        } else {
            Safety::default()
        };
        let marker = dir.join("unclean");
        if marker.try_exists()? || dir.join("panic").try_exists()? {
            atomic(&dir.join("panic"), b"stop")?;
            PANIC.latch()
        }
        atomic(&marker, b"running")?;
        let policy = Policy::new(root.clone(), dir.clone());
        let c = Self {
            capture: Capture::new(),
            publication: Publication::startup(&dir),
            #[cfg(target_os = "macos")]
            jack: Default::default(),
            reasons: vec![],
            dir,
            root,
            policy,
            safety,
            devices: Value::Null,
            inventory_generation: 0,
            revision: counter(),
            engine: None,
            error: None,
            provider: Provider::default(),
            processor: Value::Null,
            active: Value::Null,
            draft: None,
            manual: None,
            overlay: None,
            events: VecDeque::new(),
            cursor: counter(),
            plans: VecDeque::new(),
            requests: VecDeque::new(),
            last_meter: None,
            stats: json!({}),
            missing: false,
        };
        Ok(c)
    }
    fn change(&mut self, op: &str) {
        self.revision += 1;
        self.cursor += 1;
        if self.events.len() >= 256 {
            self.events.pop_front();
        }
        self.events.push_back(
            json!({"op":op,"cursor":self.cursor,"revision":self.revision,"error":self.error}),
        );
    }
    fn deactivate(&mut self) {
        self.stop_audio();
        if !self.publication.matches(&Layout::default())
            && let Err(e) = self.publication.publish(&self.dir, Layout::default())
        {
            self.error = Some(format!("unpublish preset devices: {e:#}"));
        }
    }
    fn stop_audio(&mut self) {
        self.stop_engine();
        self.capture.stop();
    }
    fn stop_engine(&mut self) {
        GATE.store(CLOSED, Ordering::Release);
        if let Some(e) = self.engine.take() {
            e.stop();
            drop(e)
        }
        self.provider.release();
        #[cfg(target_os = "macos")]
        {
            let _ = self.jack.watch(None);
        }
        self.active = Value::Null;
        self.processor = Value::Null;
    }
    fn update_inventory(&mut self, inventory: Value, invalid: bool) {
        // A device change may also select a different scene. Even a failed
        // evaluation invalidates routes based on the previous endpoints.
        let apps_only = !invalid
            && self.devices["all"] == inventory["all"]
            && self.devices["applications"] != inventory["applications"]
            && self.devices["inputs"] == inventory["inputs"]
            && self.devices["outputs"] == inventory["outputs"];
        let before = apps_only.then(|| self.topology());
        if !apps_only {
            self.draft = None;
            self.inventory_generation += 1;
        }
        self.devices = inventory;
        if let Err(e) = self.policy.inventory(&self.devices) {
            self.devices = Value::Null;
            self.deactivate();
            self.error = Some(e);
            self.change("inventory.error");
            return;
        }
        self.refresh_overlay();
        if before.is_some_and(|old| old != self.topology()) {
            self.draft = None;
            self.inventory_generation += 1;
        }
        if invalid {
            self.stop_engine()
        }
        self.reconcile();
        self.change("device.change");
    }
    fn mix_uid(&self) -> Option<&str> {
        let config = self.config().ok()?;
        if config.routes.iter().any(|r| r.from == SOURCE) {
            return app_capture::mix_uid(&config, &self.publication).ok();
        }
        // The preset may publish a single mic even while its source and
        // processor are disconnected. Keep readers hidden during that gap.
        if self.publication.ids.len() == 1 {
            let (name, uid) = self.publication.ids.first_key_value()?;
            return (!self.publication.unavailable(name)
                && config.virtual_devices.iter().any(|v| &v.name == name))
            .then_some(uid);
        }
        // Hide readers before the first app is selected, too.
        let mut sinks = self.publication.ids.iter().filter(|(name, _)| {
            !self.publication.unavailable(name) && config.routes.iter().any(|r| &r.to == *name)
        });
        let (_, uid) = sinks.next()?;
        sinks.next().is_none().then_some(uid)
    }
    fn inventory(&self) -> Result<Value> {
        let devices = audiorouter_core::list_audio_devices()?;
        #[cfg(target_os = "macos")]
        let devices = {
            let mut devices = devices;
            crate::headphones::enrich(&mut devices);
            devices
        };
        let mut inventory = serde_json::to_value(devices)?;
        for key in ["all", "inputs", "outputs"] {
            if let Some(rows) = inventory[key].as_array_mut() {
                rows.retain(|d| {
                    !d["uid"]
                        .as_str()
                        .is_some_and(|uid| uid.starts_with(app_capture::PRIVATE_PREFIX))
                });
            }
        }
        inventory["applications"] = crate::app_tap::applications();
        if let Some(uid) = self.mix_uid() {
            app_capture::filter_options(
                &mut inventory["applications"],
                &crate::app_tap::readers(uid),
            );
        }
        Ok(policy::with_system_devices(&inventory))
    }
    fn refresh(&mut self) {
        let inventory = match self.inventory() {
            Ok(d) => d,
            Err(e) => {
                self.stop_audio();
                self.error = Some(e.to_string());
                return;
            }
        };
        let missing =
            self.dir.join("accepted.json").exists() && !self.root.join("main.luau").is_file();
        if missing && !self.missing {
            self.missing = true;
            return;
        }
        if !missing {
            self.missing = false;
        }
        let invalid = self
            .engine
            .as_ref()
            .is_some_and(|e| e.meter_bank().take_invalidation());
        #[cfg(target_os = "macos")]
        let source_changed = crate::headphones::pending();
        #[cfg(not(target_os = "macos"))]
        let source_changed = false;
        let tap_changed = !missing
            && !self.safety.paused
            && !self.safety.muted
            && !blocked_panic()
            && !SHUTDOWN.load(Ordering::Acquire)
            && self.capture.poll();
        if self.devices != inventory || invalid || source_changed {
            self.update_inventory(inventory, invalid);
        } else if missing && (self.engine.is_some() || !self.publication.ids.is_empty()) {
            self.deactivate();
            self.error = Some("config_missing".into());
            self.change("config.missing")
        } else if !missing
            && (self.error.is_some()
                || tap_changed
                || self
                    .reasons
                    .iter()
                    .any(|r| r["code"] == "stream_unavailable"))
            && !self.safety.paused
            && !self.safety.muted
            && !blocked_panic()
        {
            let old = self.error.clone();
            let reasons = self.reasons.clone();
            self.reconcile();
            if old != self.error || reasons != self.reasons || tap_changed {
                self.change("engine.retry")
            }
        }
    }
    fn graph(&self) -> &Value {
        self.manual
            .as_ref()
            .unwrap_or(&self.policy.snapshot()["graph"])
    }
    fn config(&self) -> Result<Config> {
        Ok(serde_json::from_value(self.graph().clone())?)
    }
    fn reconcile(&mut self) {
        self.reasons.clear();
        self.error = None;
        if self.devices.is_null() {
            self.stop_audio();
            self.error = Some("inventory_unavailable".into());
            return;
        }
        if let Err(e) = self.apply_guarded() {
            self.stop_audio();
            self.error = Some(format!("{e:#}"))
        }
    }
    fn apply_guarded(&mut self) -> Result<()> {
        self.apply()?;
        // A reader can start after inventory discovery, including immediately
        // after publication. The native tap already excludes such readers.
        // Re-evaluate once to remove their checkmarks and retire an empty mix.
        let blocked = self.capture.blocked();
        if blocked.is_empty() || !self.uses_policy() {
            return Ok(());
        }
        let key = self.policy.snapshot()["key"].clone();
        let capture = self.policy.snapshot()["app_capture"].clone();
        app_capture::filter_options(&mut self.devices["applications"], blocked);
        self.policy
            .inventory(&self.devices)
            .map_err(anyhow::Error::msg)?;
        // The policy may select a different scene based on running apps.
        // Never forward an edit to a different binding or selection.
        let snapshot = self.policy.snapshot();
        if snapshot["key"] == key
            && snapshot["app_capture"] == capture
            && let Some(edit) = app_capture::removal(snapshot, blocked)
            && let Err(e) = self.policy.call("param.set", &edit)
        {
            // Custom locked fields may refuse an edit. Keep the HAL exclusion
            // and leave their unavailable option removable when unlocked.
            tracing::warn!("cannot remove mix reader from application selection: {e}");
        }
        self.draft = None;
        self.refresh_overlay();
        self.apply()
    }
    fn apply(&mut self) -> Result<()> {
        if blocked_panic() || self.safety.paused || self.safety.muted {
            self.stop_audio();
            return Ok(());
        }
        if self.uses_policy() && self.dir.join("accepted.json").exists() {
            ensure!(self.root.join("main.luau").is_file(), "config_missing")
        }
        self.reasons.clear();
        let config = self.config()?;
        let layout = if self.uses_policy() {
            Layout::selected(self.policy.snapshot(), &config)?
        } else {
            Layout::default()
        };
        if layout == Layout::default() && !self.publication.matches(&layout) {
            // Switch directly to the approved native endpoints while the old
            // loopbacks still exist, then retire them even if routing failed.
            let result = self.apply_routes(&config);
            if let Err(e) = self.publication.publish(&self.dir, layout) {
                self.error = Some(format!("unpublish preset devices: {e:#}"));
            }
            return result;
        }
        if !self.publication.matches(&layout) {
            // HAL defers retirement of running devices. Let apply_plan keep
            // unaffected streams and the processor lease through a toggle.
            if let Err(e) = self.publication.publish(&self.dir, layout) {
                self.error = Some(format!("preset publication failed: {e:#}"));
            } else {
                self.devices = self.inventory()?;
                self.inventory_generation += 1;
                self.draft = None;
                self.policy
                    .inventory(&self.devices)
                    .map_err(anyhow::Error::msg)?;
                self.refresh_overlay();
            }
        }
        let config = self.config()?;
        if self.uses_policy() && self.error.is_none() {
            ensure!(
                self.publication
                    .matches(&Layout::selected(self.policy.snapshot(), &config)?),
                "preset devices changed during publication"
            );
        }
        self.apply_routes(&config)
    }
    fn apply_routes(&mut self, config: &Config) -> Result<()> {
        // The logical grant applies only to this owned virtual destination.
        // A private aggregate is created only for a live, validated selection.
        let requested = self.error.is_none()
            && self.uses_policy()
            && !self.policy.snapshot()["app_capture"].is_null()
            && !blocked_panic()
            && !SHUTDOWN.load(Ordering::Acquire);
        if requested {
            let selection =
                app_capture::selection(self.policy.snapshot(), config, &self.publication);
            let approved = selection.and_then(|ids| {
                let mut source = config.clone();
                source.routes.retain(|r| r.from == SOURCE);
                let pair = pinned(&source, &self.devices, &self.publication)?
                    .1
                    .remove(0);
                let sink = endpoint(&self.devices, &format!("id:{}", pair.1), false)?;
                ensure!(
                    sink["uid"] == app_capture::mix_uid(config, &self.publication)?,
                    "application endpoint mismatch"
                );
                ensure!(self.safety.permits(&pair, sink), "approval_required");
                Ok(ids)
            });
            match approved {
                Ok(ids) => {
                    let mix_uid = app_capture::mix_uid(config, &self.publication)?.to_owned();
                    self.capture.select(ids, &mix_uid);
                }
                Err(e) => {
                    self.capture.stop();
                    self.capture.status = json!({"code":"app_disabled","message":e.to_string()});
                }
            }
        } else {
            self.capture.stop();
        }
        let result = self.apply_available(config);
        if let Err(e) = &result
            && !self.capture.inputs.is_empty()
        {
            // A new HAL aggregate can be absent or not yet negotiable. Keep
            // the independently approved voice and monitor routes running.
            self.capture.failed(e);
            self.reasons.clear();
            return self.apply_available(config);
        }
        result
    }
    fn apply_available(&mut self, config: &Config) -> Result<()> {
        if config.routes.is_empty() {
            self.stop_audio();
            return Ok(());
        }
        let (available, app_pending) = self.available_routes(config)?;
        if available.routes.is_empty() {
            // A selected player may be the only approved source. Retire its
            // streams while it is closed, but keep polling its allowlist.
            if app_pending {
                self.stop_engine();
            } else {
                self.stop_audio();
            }
            return Ok(());
        }
        let Err(error) = self.start_routes(&available) else {
            return Ok(());
        };
        // Some Bluetooth profiles report enough channels but cannot open at
        // this rate. Try dropping the monitor first, before dropping any
        // capture. Retry on the next inventory poll even if IDs are unchanged.
        let mut attempted = vec![];
        for (input, output) in [(false, true), (true, false), (true, true)] {
            let (reduced, excluded) = without_system_routes(config, &self.reasons, input, output);
            if reduced.routes.is_empty() || excluded.is_empty() || attempted.contains(&excluded) {
                continue;
            }
            if self.start_routes(&reduced).is_ok() {
                for i in excluded {
                    self.reasons[i] =
                        json!({"code":"stream_unavailable","message":error.to_string()});
                }
                return Ok(());
            }
            attempted.push(excluded);
        }
        Err(error)
    }
    fn available_routes(&mut self, config: &Config) -> Result<(Config, bool)> {
        let mut available = config.clone();
        self.reasons.clear();
        let mut app_pending = false;
        available.routes.clear();
        let mut approved = Vec::new();
        for (index, r) in config.routes.iter().enumerate() {
            let single = Config {
                engine: config.engine.clone(),
                devices: config.devices.clone(),
                virtual_devices: config.virtual_devices.clone(),
                routes: vec![r.clone()],
            };
            let reason = match pinned(&single, &self.devices, &self.publication) {
                Ok((_, pairs))
                    if self.safety.permits(
                        &pairs[0],
                        endpoint(&self.devices, &format!("id:{}", pairs[0].1), false)?,
                    ) =>
                {
                    if r.from == SOURCE && self.capture.inputs.is_empty() {
                        app_pending = self.capture.waiting();
                        if self.capture.status.is_null() {
                            json!({"code":"app_disabled"})
                        } else {
                            self.capture.status.clone()
                        }
                    } else {
                        approved.push((index, pairs[0].clone()));
                        Value::Null
                    }
                }
                Ok((_, pairs)) => {
                    json!({"code":"approval_required","from":pairs[0].0,"to":pairs[0].1})
                }
                Err(e) => json!({"code":"device_unavailable","message":e.to_string()}),
            };
            self.reasons.push(reason)
        }
        // Give fixed routes priority if a new default closes a digital loop.
        // Preserve route order and reason indices for the public graph.
        let pairs = approved
            .iter()
            .map(|(_, pair)| pair.clone())
            .collect::<Vec<_>>();
        if check_feedback(&self.devices, &pairs).is_err() {
            approved.sort_by_key(|(i, _)| {
                let r = &config.routes[*i];
                [r.from.as_str(), r.to.as_str()]
                    .into_iter()
                    .any(|name| system_endpoint(binding(config, name)))
            });
            let mut accepted = vec![];
            for (i, pair) in approved {
                accepted.push(pair);
                if let Err(e) = check_feedback(&self.devices, &accepted) {
                    accepted.pop();
                    self.reasons[i] = json!({"code":"digital_feedback","message":e.to_string()});
                }
            }
        }
        available.routes.extend(
            config
                .routes
                .iter()
                .zip(&self.reasons)
                .filter(|(_, reason)| reason.is_null())
                .map(|(route, _)| route.clone()),
        );
        Ok((available, app_pending))
    }
    fn start_routes(&mut self, available: &Config) -> Result<()> {
        let (mut c, pairs) = pinned(available, &self.devices, &self.publication)?;
        if pairs.iter().any(|(from, _)| from == SOURCE) {
            app_capture::expand(&mut c, &self.capture.inputs)?;
        }
        check_feedback(&self.devices, &pairs)?;
        let ps = if self.uses_policy() {
            self.policy.processors()
        } else {
            json!([])
        };
        let processors = ps.as_array().context("invalid processors")?;
        // A processor can lose its only input to a hotplug or pending grant.
        // Release its lease without taking down independent playback routes.
        let processors: Vec<_> = processors
            .iter()
            .filter(|p| {
                p["device"]
                    .as_str()
                    .and_then(|id| endpoint(&self.devices, id, false).ok())
                    .is_some_and(|d| pairs.iter().any(|(_, to)| d["id"] == *to))
            })
            .collect();
        ensure!(
            processors.len() <= 1,
            "only one controlled processor supported"
        );
        let shared = processors.iter().any(|p| p["monitor"] == "shared");
        #[cfg(target_os = "macos")]
        let watch = {
            let mut outputs = BTreeSet::new();
            for (_, to) in &pairs {
                let device = endpoint(&self.devices, &format!("id:{to}"), false)?;
                if device["safeMonitor"] == true && device["monitorReason"] == "headphones" {
                    outputs.insert(
                        device["uid"]
                            .as_str()
                            .context("missing built-in output UID")?
                            .to_owned(),
                    );
                }
            }
            ensure!(outputs.len() <= 1, "cannot watch multiple built-in jacks");
            let uid = outputs.pop_first();
            // A plan swap can leave retiring streams alive. Drain the old
            // engine before detaching its jack listener and clearing the gate.
            if self.jack.switches_away(uid.as_deref()) {
                self.stop_engine();
            }
            uid
        };
        let key = json!([c, shared, processors.first().map(|p| &p["uid"])]);
        let changed = self.active != key;
        #[cfg(target_os = "macos")]
        if changed || self.stats["inventory"].as_u64() != Some(self.inventory_generation) {
            use crate::direct_monitor::advertises;
            for (_, to) in &pairs {
                let uid = endpoint(&self.devices, to, false)?["uid"]
                    .as_str()
                    .context("endpoint missing uid")?;
                let id = crate::headphones::output_id(uid)?;
                if advertises(id, u32::from_be_bytes(*b"ac01")) {
                    ensure!(
                        processors.iter().any(|p| p["uid"] == uid),
                        "processor_required: use a preset that acquires this endpoint"
                    );
                }
            }
        }
        let plan = validate_pinned_config(c).map_err(|e| anyhow::anyhow!(e.join("; ")))?;
        if let Some(&p) = processors.first() {
            let uid = p["uid"].as_str().context("processor missing uid")?;
            let device = p["device"].as_str().context("processor missing endpoint")?;
            let actual = endpoint(&self.devices, device, false)?;
            ensure!(
                actual["uid"] == uid && pairs.iter().any(|(_, to)| actual["id"] == *to),
                "processor endpoint mismatch"
            );
            if self.processor["uid"] != p["uid"] || !self.provider.healthy() {
                self.stop_engine()
            }
            if &self.processor != p || !self.provider.healthy() {
                self.provider
                    .apply(uid, &p["params"])
                    .map_err(anyhow::Error::msg)?;
            }
            self.processor = p.clone();
        } else if !self.processor.is_null() {
            self.stop_engine()
        }
        #[cfg(target_os = "macos")]
        if watch.is_some() {
            self.jack.watch(watch.as_deref())?;
        }
        SHARED_ONLY.store(shared, Ordering::Release);
        if let Some(engine) = self.engine.as_mut() {
            if changed {
                engine.apply_plan(plan)?
            } else if self.inventory_generation != self.stats["inventory"].as_u64().unwrap_or(0) {
                engine.refresh_devices(false)?;
            }
        } else {
            let resolved = crate::devices::resolve_devices(&plan)?;
            self.engine = Some(AudioEngine::new(plan, resolved)?);
        }
        #[cfg(target_os = "macos")]
        if watch.is_none() {
            self.jack.watch(None)?;
        }
        self.stats["inventory"] = json!(self.inventory_generation);
        self.active = key;
        let gate = if self.processor.is_null() {
            OPEN
        } else {
            ensure!(self.provider.healthy(), "lease_lost");
            MANAGED
        };
        GATE.store(gate, Ordering::Release);
        Ok(())
    }
    fn tick(&mut self, slow: bool) {
        if self
            .engine
            .as_ref()
            .is_some_and(|e| matches!(e.state(), crate::audio::EngineState::FatalError))
        {
            self.stop_audio();
            self.error = Some("audio engine failed".into());
            self.change("engine.failed");
        }
        if !self.processor.is_null() && !self.provider.healthy() {
            self.stop_audio();
            self.error = Some("lease_lost".into());
            self.change("provider.lost");
        }
        if let Some(engine) = &mut self.engine {
            engine.collect_retired();
            #[cfg(target_os = "macos")]
            engine.refresh_inline();
            if slow {
                #[cfg(target_os = "macos")]
                engine.poll_monitors();
                let bank = engine.meter_bank();
                let (input, output) = bank.take_xruns();
                let (dropped, starved, trimmed) = bank.take_route_counts();
                for (key, value) in [
                    ("input_xruns", input),
                    ("output_xruns", output),
                    ("dropped", dropped),
                    ("starved", starved),
                    ("trimmed", trimmed),
                ] {
                    self.stats["total"][key] = json!(
                        self.stats["total"][key]
                            .as_u64()
                            .unwrap_or_default()
                            .saturating_add(value as u64)
                    );
                }
                self.stats["interval"] = json!({"input_xruns":input,"output_xruns":output,"dropped":dropped,"starved":starved,"trimmed":trimmed,"callbacks":bank.callback_stats()});
                if self
                    .last_meter
                    .is_some_and(|t| t.elapsed() > Duration::from_secs(2))
                {
                    bank.disable();
                    self.last_meter = None;
                }
            }
        }
        #[cfg(target_os = "macos")]
        let slow = slow || crate::headphones::pending();
        if slow {
            self.refresh();
            if let Some(engine) = &mut self.engine {
                engine.retry_app_inputs();
            }
        } else if crate::app_tap::dirty()
            && !self.missing
            && !self.safety.paused
            && !self.safety.muted
            && !blocked_panic()
            && !SHUTDOWN.load(Ordering::Acquire)
            && self.capture.poll()
        {
            self.reconcile();
            self.change("application.change");
        }
    }
    fn effective_snapshot(&self) -> Value {
        let mut snap = self.policy.snapshot().clone();
        if self.manual.is_some() {
            snap["routes"] = json!(self.routes());
            snap["graph"] = self.graph().clone();
            snap["override"] = json!(true);
            if !self.uses_policy() {
                snap["form"] = json!([]);
                snap["params"] = json!({});
                snap["preset"] = Value::Null;
                snap["scene"] = Value::Null;
                snap["key"] = Value::Null;
                snap["selection"] = json!({"manual":true});
                snap["reason"] = json!("manual_graph");
                snap["processors"] = json!([]);
                snap["inactive"] = json!([]);
                snap["preset_virtuals"] = json!([]);
                snap["app_capture"] = Value::Null;
            }
        }
        snap
    }
    fn status(&self) -> Value {
        json!({"running":true,"app_capture":self.capture.status,"snapshot":self.effective_snapshot(),"has_draft":self.draft.is_some(),"graph":self.graph(),"error":self.error,"runtime":self.engine.as_ref().map(|e|e.runtime_snapshot()).unwrap_or_else(||crate::RuntimeSnapshot{state:crate::RuntimeState::Stopped,..Default::default()}),"monitor":self.engine.as_ref().map(|e|e.meter_bank().monitor_label().trim()),"panic":blocked_panic(),"paused":self.safety.paused,"muted":self.safety.muted,"grants":self.safety.grants,"route_reasons":self.reasons,"cursor":self.cursor,"inventory_generation":self.inventory_generation,"provider_healthy":self.provider.healthy()})
    }
    fn routes(&self) -> Vec<Value> {
        let routes = if self.manual.is_none() {
            &self.policy.snapshot()["routes"]
        } else {
            &self.graph()["routes"]
        };
        routes
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(i, mut r)| {
                if self.manual.is_some() && (self.overlay.is_none() || r.get("bindings").is_none())
                {
                    r["manual"] = json!(true);
                }
                if r.get("id").is_none() {
                    r["id"] = json!(i.to_string())
                }
                r
            })
            .collect()
    }
    fn route(&self, a: &Value) -> Result<(usize, Value)> {
        let id = a["id"].as_str().context("expected route id")?;
        ensure!(!id.trim().is_empty(), "empty route id");
        let mut found = self
            .routes()
            .into_iter()
            .enumerate()
            .filter(|(_, r)| r["id"] == id);
        let result = found.next().context("unknown route")?;
        ensure!(found.next().is_none(), "ambiguous route id");
        Ok(result)
    }
    fn grant(&self, a: &Value) -> Result<(String, String)> {
        if let (Some(f), Some(t)) = (a["from"].as_str(), a["to"].as_str()) {
            let resolve = |name: &str, input| -> Result<String> {
                if system_endpoint(name) {
                    Ok(endpoint(&self.devices, name, input)?["id"]
                        .as_str()
                        .context("missing id")?
                        .to_owned())
                } else {
                    Ok(name.strip_prefix("id:").unwrap_or(name).to_owned())
                }
            };
            return Ok((resolve(f, true)?, resolve(t, false)?));
        }
        let (i, _) = self.route(a)?;
        let mut c = self.config()?;
        c.routes = vec![c.routes[i].clone()];
        Ok(pinned(&c, &self.devices, &self.publication)?.1.remove(0))
    }
    fn processor(&self, a: &Value) -> Result<Value> {
        let mut p = self
            .policy
            .processors()
            .as_array()
            .and_then(|v| v.iter().find(|p| p["id"] == a["id"]))
            .context("unknown processor")?
            .clone();
        for key in ["scene", "selection_generation"] {
            p[key] = self.policy.snapshot()[key].clone()
        }
        p["healthy"] = json!(
            !blocked()
                && self.provider.healthy()
                && self.processor["id"] == p["id"]
                && self.engine.as_ref().is_some_and(|e| e.sending_to(
                    p["device"]
                        .as_str()
                        .map(|id| id.strip_prefix("id:").unwrap_or(id))
                        .unwrap_or("")
                ))
        );
        p["active"] = p["healthy"].clone();
        p["reason"] = if p["active"] == true {
            Value::Null
        } else {
            json!(if blocked_panic() {
                "panic"
            } else if self.safety.paused {
                "paused"
            } else if self.safety.muted {
                "muted"
            } else {
                self.error.as_deref().unwrap_or("not_sending")
            })
        };
        Ok(p)
    }
    fn restore_virtuals(
        &self,
        publish: impl FnOnce(
            &crate::virtual_devices::Registry,
            &crate::validate::ValidatedConfig,
        ) -> Result<()>,
    ) -> Result<()> {
        let path = self.dir.join("virtual-registry.json");
        if !path.try_exists()? {
            return Ok(());
        }
        let saved: Value = serde_json::from_slice(&fs::read(path)?)?;
        let Some(published) = saved.get("published") else {
            return Ok(());
        };
        if published["root"] != json!(self.root.canonicalize()?) {
            return Ok(());
        }
        let config: Config = serde_json::from_value(published["config"].clone())?;
        let registry = serde_json::from_value(saved)?;
        let plan = validate_config(config).map_err(|e| anyhow::anyhow!(e.join("; ")))?;
        publish(&registry, &plan)
    }
    fn virtuals(&mut self, op: &str, a: &Value) -> Result<Value> {
        self.edit_virtuals(op, a, |registry, plan| {
            let change = crate::virtual_devices::begin(registry, plan)?;
            Ok(move || change.commit())
        })
    }
    fn edit_virtuals<F: FnOnce()>(
        &mut self,
        op: &str,
        a: &Value,
        publish: impl FnOnce(
            &crate::virtual_devices::Registry,
            &crate::validate::ValidatedConfig,
        ) -> Result<F>,
    ) -> Result<Value> {
        #[derive(Serialize, Deserialize, Default)]
        #[serde(deny_unknown_fields)]
        struct File {
            #[serde(default)]
            engine: crate::config::EngineConfig,
            #[serde(default)]
            virtual_devices: Vec<Entry>,
        }
        #[derive(Serialize, Deserialize)]
        struct Entry {
            id: String,
            #[serde(flatten)]
            device: crate::config::VirtualDeviceConfig,
        }
        let path = self.root.join("virtual.toml");
        let regpath = self.dir.join("virtual-registry.json");
        let original = if path.try_exists()? {
            Some(fs::read_to_string(&path)?)
        } else {
            None
        };
        let mut file: File = toml::from_str(original.as_deref().unwrap_or(""))?;
        let mut registry: crate::virtual_devices::Registry = if regpath.try_exists()? {
            serde_json::from_slice(&fs::read(&regpath)?)?
        } else {
            Default::default()
        };
        let id = a["id"].as_str().unwrap_or("");
        let devices = &mut file.virtual_devices;
        let index = devices.iter().position(|d| d.id == id);
        let describe = |reg: &crate::virtual_devices::Registry, entries: &[Entry]| {
            json!(
                entries
                    .iter()
                    .map(|d| reg.describe(&d.id, &d.device))
                    .collect::<Vec<_>>()
            )
        };
        if op == "virtual.list" {
            return Ok(describe(&registry, devices));
        }
        if op == "virtual.show" {
            let d = &devices[index.context("device missing")?];
            return Ok(registry.describe(&d.id, &d.device));
        }
        if op != "virtual.publish" {
            ensure!(!id.is_empty(), "expected logical id");
            if op == "virtual.create" {
                ensure!(index.is_none(), "already exists");
                devices.push(Entry {
                    id: id.into(),
                    device: crate::config::VirtualDeviceConfig {
                        name: id.into(),
                        channels: 2,
                        low_latency: true,
                    },
                })
            }
            let i = if op == "virtual.create" {
                devices.len() - 1
            } else {
                index.context("device missing")?
            };
            if op == "virtual.remove" {
                devices.remove(i);
            } else {
                let d = &mut devices[i].device;
                if let Some(v) = a.get("channels") {
                    d.channels = v.as_u64().context("expected channels")?.try_into()?
                }
                if let Some(v) = a.get("name") {
                    d.name = v.as_str().context("expected name")?.into()
                }
                if let Some(v) = a.get("low_latency") {
                    d.low_latency = v.as_bool().context("expected low_latency")?
                }
            }
        }
        let previous_registry = registry.clone();
        registry.reconcile(
            &devices
                .iter()
                .map(|d| (d.id.clone(), d.device.name.clone()))
                .collect::<Vec<_>>(),
        )?;
        if self.engine.is_some() {
            let removed = previous_registry.removed_uids(&registry);
            if !removed.is_empty() {
                let active: Config = serde_json::from_value(self.active[0].clone())?;
                let (_, pairs) = pinned(&active, &self.devices, &self.publication)?;
                for (from, to) in pairs {
                    for endpoint in [
                        endpoint(&self.devices, &from, true)?,
                        endpoint(&self.devices, &to, false)?,
                    ] {
                        ensure!(
                            !removed.iter().any(|uid| endpoint["uid"] == *uid),
                            "conflict: virtual device is in use; disconnect its routes before removing it"
                        );
                    }
                }
            }
        }
        let plan = validate_config(Config {
            engine: file.engine.clone(),
            devices: vec![],
            routes: vec![],
            virtual_devices: devices.iter().map(|d| d.device.clone()).collect(),
        })
        .map_err(|e| anyhow::anyhow!(e.join("; ")))?;
        let next = toml::to_string(&file)?;
        // Commit the exact accepted publication together with the UUIDs.
        // Pending edits to virtual.toml are never auto-published on restart.
        let mut saved = json!(registry);
        saved["published"] = json!({"root": self.root.canonicalize()?, "config":plan.config});
        let persisted = serde_json::to_vec(&saved)?;
        // The driver's change guard restores the previous table on any error.
        let commit = publish(&registry, &plan)?;
        ensure!(
            if path.try_exists()? {
                Some(fs::read_to_string(&path)?)
            } else {
                None
            } == original,
            "conflict: virtual.toml changed"
        );
        if op != "virtual.publish" {
            atomic(&path, next.as_bytes())?;
        }
        if let Err(e) = atomic(&regpath, &persisted) {
            if op != "virtual.publish" {
                if let Some(s) = original {
                    atomic(&path, s.as_bytes())?
                } else {
                    fs::remove_file(&path)?
                }
            }
            return Err(e);
        }
        commit();
        self.refresh();
        self.change(op);
        Ok(describe(&registry, &file.virtual_devices))
    }
    fn observe(&mut self, id: &str, a: &Value) -> Result<Value> {
        let stored = &self
            .requests
            .iter()
            .find(|(k, ..)| k == id)
            .context("outcome_unknown")?
            .2;
        ensure!(
            stored["ok"] == true,
            "operation_failed: {}",
            stored["error"]
        );
        let stage = a["stage"].as_str().unwrap_or("applied");
        ensure!(
            matches!(stage, "accepted" | "applied" | "flowing"),
            "invalid_request: unknown wait stage"
        );
        if stage == "accepted" {
            return Ok(json!({"stage":"accepted","ready":true,"revision":stored["revision"]}));
        }
        ensure!(
            stored["revision"] == self.revision,
            "conflict: operation superseded"
        );
        ensure!(
            stored["runtime_error"].is_null() && self.error.is_none(),
            "operation_failed: engine unavailable"
        );
        let mut applied = true;
        if let Some(engine) = self.engine.as_mut() {
            engine.collect_retired();
            applied = engine.edits_applied();
        }
        if !applied || stage == "applied" {
            return Ok(
                json!({"stage":if applied{"applied"}else{"accepted"},"ready":applied,"revision":self.revision,"route_reasons":self.reasons}),
            );
        }
        ensure!(
            !blocked() && self.reasons.iter().all(Value::is_null),
            "unverified: one or more routes unavailable"
        );
        let engine = self
            .engine
            .as_ref()
            .context("unverified: no active stream")?;
        let bank = engine.meter_bank();
        bank.enable();
        self.last_meter = Some(Instant::now());
        let expected = engine
            .flow_stream_count()
            .context("unverified: muted or disabled route")?;
        let current = bank.flow_cursors();
        ensure!(
            current.len() == expected,
            "unverified: missing stream progress"
        );
        let ready = a["baseline"].as_array().is_some_and(|first| {
            !first.is_empty()
                && first.len() == current.len()
                && first
                    .iter()
                    .zip(&current)
                    .all(|(old, n)| old.as_u64().is_some_and(|v| (*n as u64) > v))
        });
        Ok(
            json!({"stage":if ready{"flowing"}else{"applied"},"ready":ready,"revision":self.revision,"cursors":current,"scope":"all_routes_full_blocks"}),
        )
    }

    fn uses_policy(&self) -> bool {
        self.manual.is_none() || self.overlay.is_some()
    }
    // Only retain structural edits while every endpoint and policy binding
    // still has the same identity. Parameter-only edits can then be rebased.
    fn topology(&self) -> Value {
        let s = self.policy.snapshot();
        let routes: Vec<_> = s["routes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| {
                json!([
                    r["id"],
                    r["from"],
                    r["to"],
                    r["from_channels"],
                    r["to_channels"],
                    r["bindings"]
                ])
            })
            .collect();
        let processors: Vec<_> = s["processors"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| json!([p["id"], p["device"], p["uid"]]))
            .collect();
        json!([
            s["key"],
            s["roles"],
            s["graph"]["devices"],
            s["preset_virtuals"],
            s["app_capture"],
            routes,
            processors
        ])
    }
    fn refresh_overlay(&mut self) {
        let Some(base) = &self.overlay else { return };
        if *base != self.topology() {
            self.overlay = None;
            self.manual = None;
            return;
        }
        let s = self.policy.snapshot();
        for r in self.manual.as_mut().unwrap()["routes"]
            .as_array_mut()
            .unwrap()
        {
            if let Some(original) = s["routes"]
                .as_array()
                .and_then(|list| list.iter().find(|v| v["id"] == r["id"]))
            {
                for key in ["mute", "gain_db"] {
                    if original["bindings"][key].is_string() {
                        r[key] = original[key].clone();
                    }
                }
            }
        }
    }
    // Drafts only append routes. On a non-structural edit, rebuild the live
    // prefix and revalidate the appended routes against the new settings.
    fn refresh_draft(&mut self) {
        let Some(draft) = self.draft.take() else {
            return;
        };
        let mut graph = self.graph().clone();
        let Some(routes) = graph["routes"].as_array_mut() else {
            return;
        };
        let Some(extra) = draft["routes"]
            .as_array()
            .and_then(|rs| rs.get(routes.len()..))
        else {
            return;
        };
        routes.extend_from_slice(extra);
        if let Ok(mut checked) = graph_checked(&graph)
            && self.prepare_edit(&mut checked).is_ok()
        {
            self.draft = Some(checked);
        }
    }
    fn prepare_edit(&self, graph: &mut Value) -> Result<Option<Value>> {
        let snap = self.policy.snapshot();
        let managed =
            self.uses_policy() && snap["processors"].as_array().is_some_and(|p| !p.is_empty());
        let g: Config = serde_json::from_value(graph.clone())?;
        let mut pairs = Vec::new();
        for r in &g.routes {
            let mut single = g.clone();
            single.routes = vec![r.clone()];
            if let Ok((_, mut pair)) = pinned(&single, &self.devices, &self.publication) {
                pairs.append(&mut pair);
            }
        }
        check_feedback(&self.devices, &pairs)?;
        #[cfg(target_os = "macos")]
        for (_, to) in &pairs {
            let uid = endpoint(&self.devices, to, false)?["uid"]
                .as_str()
                .context("output UID unavailable")?;
            let hal = crate::headphones::output_id(uid)?;
            ensure!(
                !crate::direct_monitor::advertises(hal, u32::from_be_bytes(*b"ac01"))
                    || (managed
                        && snap["processors"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|p| p["uid"] == uid)),
                "processor_required: use a preset that acquires this endpoint"
            );
        }
        // A preset can own its mic while waiting for the processor to
        // reconnect. Cable edits, including removing the last cable, must
        // keep that publication and the policy which will restore the send.
        let owns_virtual = self.uses_policy()
            && snap["preset_virtuals"]
                .as_array()
                .is_some_and(|v| !v.is_empty());
        if (!managed && !owns_virtual)
            || (g.routes.is_empty() && (managed || g.virtual_devices.is_empty()))
        {
            return Ok(None);
        }
        if owns_virtual {
            Layout::selected(snap, &g)
                .context("conflict: retain preset virtual devices or explicitly clear the graph")?;
        }
        let base = snap["routes"].as_array().context("missing base routes")?;
        let mut matched = BTreeSet::new();
        let routes = graph["routes"].as_array_mut().unwrap();
        for (i, r) in routes.iter_mut().enumerate() {
            if let Some((n, orig)) = base
                .iter()
                .enumerate()
                .find(|(n, o)| !matched.contains(n) && o["from"] == r["from"] && o["to"] == r["to"])
            {
                matched.insert(n);
                for field in ["mute", "gain_db"] {
                    ensure!(
                        !orig["bindings"][field].is_string()
                            || snap["graph"]["routes"][n][field] == r[field],
                        "conflict: use route.set for bound {field} on {}",
                        orig["id"]
                    );
                }
                r["id"] = orig["id"].clone();
                r["bindings"] = orig["bindings"].clone();
            } else {
                let mut id = format!("edit:{i}");
                while base.iter().any(|r| r["id"] == id) {
                    id.push('_');
                }
                r["id"] = json!(id);
            }
        }
        for p in snap["processors"].as_array().unwrap() {
            let alias = &p["device"];
            ensure!(
                matched.iter().any(|n| base[*n]["to"] == *alias),
                "conflict: removing the managed send requires a preset change or explicit graph clear"
            );
            let target = |graph: &Value| {
                graph["devices"]
                    .as_array()
                    .and_then(|d| d.iter().find(|d| d["name"] == *alias))
                    .map(|d| d["device"].clone())
            };
            ensure!(
                target(graph) == target(&snap["graph"]),
                "conflict: cannot rebind a managed endpoint"
            );
        }
        Ok(Some(self.topology()))
    }
    fn command(&mut self, op: &str, a: &Value) -> Result<Value> {
        self.command_checked(op, a, None)
    }
    fn command_checked(&mut self, op: &str, a: &Value, expected: Option<&Value>) -> Result<Value> {
        ensure!(
            a.get("overlay").is_none(),
            "invalid_request: overlay is daemon-managed"
        );
        if !self.uses_policy() {
            match op {
                "selection.show" => {
                    return Ok(
                        json!({"selection":{"manual":true},"preset":null,"scene":null,"reason":"manual_graph"}),
                    );
                }
                "param.list" => return Ok(json!([])),
                "live.diff" => return Ok(json!({})),
                "param.get" | "param.set" | "param.reset" | "live.reset" | "scene.save" => {
                    anyhow::bail!("conflict: manual graph active; select a preset or scene first")
                }
                _ => (),
            }
        }
        let id = a["id"].as_str().unwrap_or("");
        if a["dry_run"] == true {
            ensure!(
                matches!(
                    op,
                    "preset.apply"
                        | "scene.apply"
                        | "config.reload"
                        | "param.set"
                        | "processor.set"
                        | "graph.apply"
                ),
                "unsupported dry run"
            );
            let mut args = a.clone();
            args["dry_run"] = json!(false);
            let preview = if op == "graph.apply" {
                let mut graph = graph_checked(&a["graph"])?;
                self.prepare_edit(&mut graph)?;
                graph
            } else {
                self.policy.call(op, a).map_err(anyhow::Error::msg)?
            };
            let key = counter().to_string();
            if self.plans.len() >= 16 {
                self.plans.pop_front();
            }
            self.plans.push_back((
                key.clone(),
                self.revision,
                Instant::now(),
                json!({"op":op,"args":args,"preview":preview}),
            ));
            return Ok(json!({"plan_id":key,"preview":preview}));
        }
        match op {
            "service.status" => return Ok(json!({"running":true})),
            "service.stop" => {
                self.stop_audio();
                SHUTDOWN.store(true, Ordering::Release);
                return Ok(json!({"running":false}));
            }
            "status" | "doctor" => return Ok(self.status()),
            "schema" | "capabilities" => return Ok(schema()),
            "operation.wait" => return self.observe(id, a),
            "batch" => {
                let ops = a["operations"]
                    .as_array()
                    .context("invalid_request: expected operations array")?;
                ensure!(
                    !ops.is_empty() && ops.len() <= 128,
                    "invalid_request: expected 1..128 updates"
                );
                let mut set = json!({});
                for item in ops {
                    ensure!(
                        item["op"] == "param.set"
                            && item.as_object().is_some_and(|o| o
                                .keys()
                                .all(|k| matches!(k.as_str(), "op" | "args"))),
                        "unsupported mixed batch"
                    );
                    let args = item["args"]
                        .as_object()
                        .context("invalid_request: missing arguments")?;
                    ensure!(
                        args.len() == 1,
                        "invalid_request: batch entries accept only set"
                    );
                    let patch = item["args"]["set"]
                        .as_object()
                        .context("invalid_request: expected set")?;
                    ensure!(!patch.is_empty(), "invalid_request: empty patch");
                    for (k, v) in patch {
                        ensure!(set.get(k).is_none(), "conflict: duplicate assignment");
                        set[k] = v.clone()
                    }
                }
                let mut args = json!({"set":set});
                if let Some(g) = a.get("selection_generation") {
                    args["selection_generation"] = g.clone()
                }
                return self.command("param.set", &args);
            }
            "operation.get" => {
                return Ok(self
                    .requests
                    .iter()
                    .find(|(k, _, _)| k == id)
                    .context("outcome_unknown")?
                    .2
                    .clone());
            }
            "plan.show" | "plan.apply" => {
                let (_, rev, at, plan) = self
                    .plans
                    .iter()
                    .find(|(key, ..)| key == id)
                    .context("plan missing")?;
                ensure!(
                    *rev == self.revision && at.elapsed() < Duration::from_secs(60),
                    "conflict: stale plan"
                );
                if op == "plan.show" {
                    return Ok(plan.clone());
                }
                let plan = plan.clone();
                let next = plan["op"].as_str().unwrap();
                if next == "config.reload" {
                    return self.command_checked(next, &plan["args"], Some(&plan["preview"]));
                }
                if next != "graph.apply" {
                    let mut args = plan["args"].clone();
                    args["dry_run"] = json!(true);
                    let current = self.policy.call(next, &args).map_err(anyhow::Error::msg)?;
                    ensure!(current == plan["preview"], "conflict: source changed")
                }
                return self.command(next, &plan["args"]);
            }
            "panic" => {
                PANIC.latch();
                self.stop_audio();
                atomic(&self.dir.join("panic"), b"stop")?;
            }
            "panic.clear" => PANIC.clear(|| {
                let p = self.dir.join("panic");
                if p.try_exists()? {
                    fs::remove_file(p)?
                }
                Ok(())
            })?,
            "policy.list" | "permission.list" => return Ok(json!(self.safety)),
            "engine.pause" | "engine.resume" | "mic.mute" | "mic.unmute" | "policy.grant"
            | "policy.revoke" => {
                let mut next = self.safety.clone();
                match op {
                    "engine.pause" => next.paused = true,
                    "engine.resume" => next.paused = false,
                    "mic.mute" => next.muted = true,
                    "mic.unmute" => next.muted = false,
                    "policy.grant" => {
                        let pair = self.grant(a)?;
                        let output = endpoint(&self.devices, &format!("id:{}", pair.1), false).ok();
                        next.approve(pair, output.unwrap_or(&Value::Null));
                    }
                    _ => {
                        if a["all"] == true {
                            next.clear_grants()
                        } else {
                            ensure!(next.revoke(&self.grant(a)?), "grant not found")
                        }
                    }
                }
                atomic(&self.dir.join("safety.json"), &serde_json::to_vec(&next)?)?;
                self.safety = next;
            }
            "config.use" => {
                let dir = PathBuf::from(id);
                ensure!(
                    dir.is_absolute() && dir.is_dir(),
                    "expected absolute config directory"
                );
                let dir = dir.canonicalize()?;
                if self.root.canonicalize().ok().as_ref() == Some(&dir) {
                    return Ok(json!({"root":dir}));
                }
                self.deactivate();
                self.manual = None;
                self.overlay = None;
                self.draft = None;
                self.safety.paused = true;
                self.safety.clear_grants();
                atomic(
                    &self.dir.join("safety.json"),
                    &serde_json::to_vec(&self.safety)?,
                )?;
                // Archive rather than carry authorizations or executable policy across roots.
                let archive = self.dir.join(format!("retired-{}", counter()));
                fs::create_dir(&archive)?;
                for name in ["accepted.json", "previous.json"] {
                    let old = self.dir.join(name);
                    if old.try_exists()? {
                        fs::rename(old, archive.join(name))?;
                    }
                }
                atomic(
                    &self.dir.join("root"),
                    dir.to_str().context("invalid config path")?.as_bytes(),
                )?;
                self.root = dir;
                self.policy = Policy::new(self.root.clone(), self.dir.clone());
                self.policy
                    .inventory(&self.devices)
                    .map_err(anyhow::Error::msg)?;
                self.stop_audio();
                self.safety.paused = true;
            }
            "device.list" => return Ok(self.devices.clone()),
            "device.show" => {
                return Ok(self.devices["all"]
                    .as_array()
                    .and_then(|v| v.iter().find(|d| d["id"] == id))
                    .context("unknown device")?
                    .clone());
            }
            "provider.list" | "provider.status" => {
                return Ok(
                    json!({"healthy":self.provider.healthy(),"processor":self.processor,"supported":cfg!(target_os="macos")}),
                );
            }
            "processor.list" if !self.uses_policy() => return Ok(json!([])),
            "driver.status" => {
                #[cfg(target_os = "macos")]
                let available = crate::virtual_devices::installed();
                #[cfg(not(target_os = "macos"))]
                let available = false;
                return Ok(
                    json!({"supported":cfg!(target_os="macos"),"available":available,"protocol":"arv2","install_requires_admin":true,"install_command":"scripts/install-driver.sh"}),
                );
            }
            "processor.get" => return self.processor(a),
            "processor.open_ui" => {
                let processor = self.processor(a)?;
                ensure!(processor["uid"] == "Koe_UID", "unsupported processor UI");
                crate::provider::open_ui(id).map_err(anyhow::Error::msg)?;
                return Ok(json!({"opened":id}));
            }
            "metrics" => return Ok(self.stats.clone()),
            "logs" => return crate::log_buffer::read(a["since"].as_u64()),
            "startup.get" => return self.command("startup.show", a),
            "events" => {
                let since = a["since"]
                    .as_u64()
                    .unwrap_or_else(|| self.cursor - self.events.len() as u64);
                ensure!(
                    since <= self.cursor && since >= self.cursor - self.events.len() as u64,
                    "resync_required"
                );
                return Ok(
                    json!({"cursor":self.cursor,"events":self.events.iter().filter(|v|v["cursor"].as_u64().unwrap()>since).collect::<Vec<_>>()}),
                );
            }
            "meter.get" | "meter.reset" => {
                let mut meters = vec![];
                if let Some(engine) = &self.engine {
                    let bank = engine.meter_bank();
                    if op == "meter.reset" {
                        bank.reset_all_peaks()
                    } else {
                        self.last_meter = Some(Instant::now());
                        bank.enable();
                        for (key, s) in bank.logical_levels(a["detail"] == true) {
                            meters.push(json!({"id":format!("{}:{}",key.alias,key.channel),"alias":key.alias,"channel":key.channel,"side":if key.input {"input"}else{"output"},"peak":s.peak,"rms":s.rms,"clipped":s.clipped,"peak_hold":s.peak_hold}))
                        }
                    }
                }
                return Ok(json!({"meters":meters}));
            }
            "virtual.show" | "virtual.publish" | "virtual.list" | "virtual.create"
            | "virtual.update" | "virtual.remove" => {
                return self.virtuals(op, a);
            }
            "config.show" => return Ok(self.effective_snapshot()),
            "graph.get" | "graph.export" | "graph.show" => return Ok(self.graph().clone()),
            "engine.show" => return Ok(self.graph()["engine"].clone()),
            "route.list" => return Ok(json!(self.routes())),
            "route.show" | "route.explain" => {
                if self.uses_policy()
                    && let Some(inactive) = self.policy.snapshot()["inactive"]
                        .as_array()
                        .and_then(|rs| rs.iter().find(|r| r["id"] == id))
                {
                    return Ok(json!({"id":id,"reason":inactive["reason"],"active":false}));
                }
                let (i, mut r) = self.route(a)?;
                r["reason"] = self.reasons.get(i).cloned().unwrap_or(Value::Null);
                r["runtime_error"] = json!(self.error);
                r["active"] = json!(self.engine.is_some() && r["reason"].is_null() && !blocked());
                return Ok(r);
            }
            "draft.show" => return Ok(self.draft.clone().unwrap_or_else(|| self.graph().clone())),
            "draft.discard" => {
                self.draft = None;
                self.change(op);
                return Ok(Value::Null);
            }
            "route.set"
                if self.uses_policy()
                    && self.policy.snapshot()["preset"].is_string()
                    && self.route(a).is_ok_and(|(_, r)| {
                        a["set"].as_object().is_some_and(|fields| {
                            fields.keys().any(|k| r["bindings"][k].is_string())
                        })
                    }) =>
            {
                let (_, route) = self.route(a)?;
                let mut set = json!({});
                for (key, v) in a["set"].as_object().context("expected set")? {
                    let name = route["bindings"][key].as_str().context(
                        "read-only route field; edit a bound parameter or export a static preset",
                    )?;
                    set[name] = v.clone();
                }
                let mut args = json!({"set":set});
                if let Some(g) = a.get("selection_generation") {
                    args["selection_generation"] = g.clone()
                }
                return self.command("param.set", &args);
            }
            "graph.validate" | "graph.apply" | "route.add" | "route.draft_add" | "route.remove"
            | "route.set" | "draft.apply" | "engine.set" => {
                let mut g = match op {
                    "graph.apply" | "graph.validate" => {
                        a.get("graph").context("missing graph")?.clone()
                    }
                    "draft.apply" => self
                        .draft
                        .clone()
                        .context("conflict: missing or invalidated draft")?,
                    "route.draft_add" => self.draft.clone().unwrap_or_else(|| self.graph().clone()),
                    _ => self.graph().clone(),
                };
                ensure!(g.is_object(), "invalid_request: expected graph object");
                if g["routes"].is_null() {
                    g["routes"] = json!([])
                }
                match op {
                    "route.add" | "route.draft_add" => g["routes"]
                        .as_array_mut()
                        .context("expected routes")?
                        .push(a.get("route").context("missing route")?.clone()),
                    "route.remove" => {
                        let (i, _) = self.route(a)?;
                        g["routes"].as_array_mut().unwrap().remove(i);
                    }
                    "route.set" | "engine.set" => {
                        let target = if op == "route.set" {
                            let (i, _) = self.route(a)?;
                            &mut g["routes"][i]
                        } else {
                            &mut g["engine"]
                        };
                        for (k, v) in a["set"].as_object().context("missing set")? {
                            ensure!(
                                matches!(
                                    (op, k.as_str()),
                                    ("route.set", "gain_db" | "mute")
                                        | ("engine.set", "buffer_size" | "sample_rate")
                                ),
                                "unknown field"
                            );
                            target[k] = v.clone();
                        }
                    }
                    _ => (),
                }
                let mut graph = graph_checked(&g)?;
                let overlay = self.prepare_edit(&mut graph)?;
                if op == "graph.validate" {
                    return Ok(graph);
                }
                if op == "route.draft_add" {
                    self.draft = Some(graph.clone());
                    self.change(op);
                    return Ok(graph);
                }
                self.overlay = overlay;
                self.manual = Some(graph);
                if matches!(op, "route.set" | "engine.set") {
                    self.refresh_draft();
                } else {
                    self.draft = None;
                }
            }
            _ => {
                ensure!(policy::OPS.contains(&op), "unsupported operation {op}");
                let old = self.policy.revision();
                // These commands edit the catalog, view, or future selection. A
                // policy can nevertheless select dynamically from the catalog.
                // Compare the evaluated audio state, not its storage revision.
                let audio_state = |s: &Value| {
                    json!([
                        s["key"],
                        s["roles"],
                        s["graph"],
                        s["preset_virtuals"],
                        s["app_capture"],
                        s["routes"],
                        s["processors"]
                    ])
                };
                let before = matches!(
                    op,
                    "startup.set"
                        | "scene.save"
                        | "processor.save"
                        | "scene.duplicate"
                        | "scene.rename"
                        | "scene.delete"
                        | "view.set"
                        | "view.reset"
                )
                .then(|| audio_state(self.policy.snapshot()));
                let draft_base = (self.draft.is_some()
                    && matches!(
                        op,
                        "param.set"
                            | "param.reset"
                            | "live.reset"
                            | "processor.set"
                            | "processor.reset"
                    ))
                .then(|| self.topology());
                // Only save the validated, applied edit. Pending draft routes
                // and arbitrary caller-provided graphs must never enter a scene.
                let mut scene_args;
                let args = if op == "scene.save" && self.overlay.is_some() {
                    ensure!(
                        self.overlay.as_ref() == Some(&self.topology()),
                        "conflict: stale overlay"
                    );
                    scene_args = a.clone();
                    scene_args["overlay"] = self.graph().clone();
                    &scene_args
                } else {
                    a
                };
                let response = if let Some(preview) = expected {
                    self.policy.reload_checked(args, preview)
                } else {
                    self.policy.call(op, args)
                }
                .map_err(anyhow::Error::msg)?;
                if op == "config.init" {
                    atomic(
                        &self.dir.join("root"),
                        self.root
                            .to_str()
                            .context("invalid config path")?
                            .as_bytes(),
                    )?;
                }
                // Only an explicit selection may leave Off. Previews and
                // rejected selections return before touching persisted safety.
                let resume = self.safety.paused
                    && a["resume"] == true
                    && matches!(op, "preset.apply" | "scene.apply" | "selection.auto");
                if resume {
                    let mut next = self.safety.clone();
                    next.paused = false;
                    atomic(&self.dir.join("safety.json"), &serde_json::to_vec(&next)?)?;
                    self.safety = next;
                }
                if resume || old != self.policy.revision() {
                    // A detached graph can only be replaced by an explicit selection
                    // or configuration activation, never by a background policy edit.
                    let activate = matches!(
                        op,
                        "preset.apply"
                            | "scene.apply"
                            | "selection.auto"
                            | "config.reload"
                            | "config.rollback"
                    );
                    // Coming back from Off needs streams even when the
                    // explicit selection matches the automatic graph.
                    if resume
                        || ((self.uses_policy() || activate)
                            && before.is_none_or(|old| old != audio_state(self.policy.snapshot())))
                    {
                        if self.overlay.is_some()
                            && !matches!(
                                op,
                                "preset.apply"
                                    | "scene.apply"
                                    | "selection.auto"
                                    | "config.reload"
                                    | "config.rollback"
                            )
                        {
                            self.refresh_overlay();
                        } else {
                            self.manual = None;
                            self.overlay = None;
                        }
                        if draft_base.is_some_and(|base| base == self.topology()) {
                            self.refresh_draft();
                        } else {
                            self.draft = None;
                        }
                        self.reconcile();
                    }
                    self.change(op);
                } else if matches!(
                    op,
                    "config.init"
                        | "source.put"
                        | "source.delete"
                        | "preset.create"
                        | "preset.update"
                        | "preset.delete"
                        | "preset.duplicate"
                ) {
                    self.change(op)
                }
                if matches!(
                    op,
                    "processor.show" | "processor.set" | "processor.save" | "processor.reset"
                ) {
                    return self.processor(a);
                }
                return Ok(self.policy_reply(old, response));
            }
        }
        self.reconcile();
        self.change(op);
        Ok(self.status())
    }
    fn policy_reply(&self, previous_revision: u64, response: Value) -> Value {
        // Reconciliation can change both the selection and its generation.
        // Preserve previews, reads, and the payloads of non-snapshot commands.
        if previous_revision != self.policy.revision()
            && response["selection_generation"].is_u64()
            && response["graph"].is_object()
        {
            self.effective_snapshot()
        } else {
            response
        }
    }
    fn respond(&mut self, request: Value) -> Value {
        let op = request["op"].as_str().unwrap_or("");
        let key = request["request_id"].as_str();
        let result = (|| -> Result<Value> {
            ensure!(
                request.get("api_version").is_none() || request["api_version"] == 1,
                "unsupported protocol version"
            );
            ensure!(!op.is_empty(), "invalid_request: missing operation");
            if let Some(k) = key {
                ensure!(
                    !k.is_empty() && k.len() <= 128,
                    "invalid_request: request_id"
                );
                if let Some((_, prev, result)) = self.requests.iter().find(|(id, ..)| id == k) {
                    ensure!(prev == &request, "conflict: reused request_id");
                    return Ok(result.clone());
                }
            }
            if let Some(rev) = request.get("if_revision") {
                ensure!(
                    rev.as_u64() == Some(self.revision),
                    "conflict: stale revision"
                )
            }
            let empty = json!({});
            let args = request.get("args").unwrap_or(&empty);
            ensure!(args.is_object(), "invalid_request: expected object");
            ensure!(
                request.get("request_id").is_none_or(Value::is_string),
                "invalid_request: expected request id string"
            );
            ensure!(
                request.as_object().unwrap().keys().all(|k| matches!(
                    k.as_str(),
                    "api_version" | "op" | "args" | "request_id" | "if_revision"
                )),
                "invalid_request: unexpected request field"
            );
            if matches!(
                op,
                "panic"
                    | "panic.clear"
                    | "service.stop"
                    | "engine.pause"
                    | "engine.resume"
                    | "mic.mute"
                    | "mic.unmute"
            ) {
                ensure!(
                    args.as_object().unwrap().is_empty(),
                    "invalid_request: operation takes no arguments"
                );
            }
            if op.starts_with("processor.") && op != "processor.list" {
                ensure!(self.uses_policy(), "no processor active in manual graph");
            }
            ensure!(
                args.get("dry_run").is_none_or(Value::is_boolean),
                "invalid_request: expected dry_run boolean"
            );
            if matches!(op, "draft.apply" | "draft.discard" | "route.draft_add") {
                ensure!(
                    args.get("inventory_generation")
                        .is_none_or(|g| g.as_u64() == Some(self.inventory_generation)),
                    "conflict: stale inventory"
                );
                ensure!(
                    args.get("selection_generation").is_none_or(|g| {
                        g.is_u64() && g == &self.policy.snapshot()["selection_generation"]
                    }),
                    "conflict: stale selection"
                );
            }
            let result = self.command(op, args)?;
            Ok(
                json!({"api_version":1,"ok":true,"revision":self.revision,"inventory_generation":self.inventory_generation,"request_id":key,"data":result,"runtime_error":self.error}),
            )
        })();
        let response=result.unwrap_or_else(|e|{
 let message=format!("{e:#}");let code=["conflict","approval_required","stale_form","resync_required","unsupported","invalid_request","outcome_unknown","unverified"].into_iter().find(|s|message.contains(s)).unwrap_or("operation_failed");
 json!({"ok":false,"api_version":1,"revision":self.revision,"error":{"code":code,"message":message}})
 });
        if let Some(k) = key
            && !self.requests.iter().any(|(id, ..)| id == k)
        {
            if self.requests.len() >= 64 {
                self.requests.pop_front();
            }
            self.requests
                .push_back((k.into(), request.clone(), response.clone()))
        }
        response
    }
}
fn graph_checked(g: &Value) -> Result<Value> {
    ensure!(g.is_object(), "expected graph object");
    let c: Config = serde_json::from_value(g.clone())?;
    let p = validate_config(c).map_err(|e| anyhow::anyhow!(e.join("; ")))?;
    Ok(json!(p.config))
}
fn blocked_panic() -> bool {
    PANIC.blocked()
}
// Keep one listener available for the panic gate even when HAL blocks the writer.
const LISTENERS: usize = 4;
static WAITING: AtomicUsize = AtomicUsize::new(0);
struct ReplySlot<'a>(&'a AtomicUsize);
impl<'a> ReplySlot<'a> {
    fn reserve(count: &'a AtomicUsize) -> Option<Self> {
        // then_some eagerly creates the guard, returning the slot on rejection.
        (count.fetch_add(1, Ordering::Relaxed) < LISTENERS - 1).then_some(Self(count))
    }
}
impl Drop for ReplySlot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}
type Job = (Value, mpsc::SyncSender<Value>, mpsc::Receiver<()>);
fn handle(
    mut stream: impl std::io::Read + std::io::Write,
    tx: &mpsc::SyncSender<Job>,
) -> Result<()> {
    let req = match audiorouter::read_frame(&mut stream) {
        Ok(req) => req,
        Err(e) => {
            audiorouter::write_frame(
                &mut stream,
                &json!({"api_version":1,"ok":false,"error":{"code":"invalid_request","message":e.to_string()}}),
            )?;
            return Ok(());
        }
    };
    // This gate is independent from the single writer and policy VM. Even a
    // blocked device open cannot keep a live output callback sending audio.
    // Quit also gates immediately, but never persists a panic marker.
    let urgent = matches!(req["op"].as_str(), Some("panic" | "service.stop"))
        && req.as_object().is_some_and(|o| {
            o.keys()
                .all(|k| matches!(k.as_str(), "op" | "api_version" | "args"))
        })
        && req.get("if_revision").is_none()
        && req.get("request_id").is_none()
        && req.get("api_version").is_none_or(|v| v == 1)
        && req
            .get("args")
            .is_none_or(|args| args.as_object().is_some_and(|o| o.is_empty()));
    if urgent {
        PANIC.begin();
    }
    let _slot = if urgent {
        None
    } else if let Some(slot) = ReplySlot::reserve(&WAITING) {
        Some(slot)
    } else {
        audiorouter::write_frame(
            &mut stream,
            &json!({"api_version":1,"ok":false,"error":{"code":"busy","message":"controller busy; retry later"}}),
        )?;
        return Ok(());
    };
    let (respond, reply) = mpsc::sync_channel(1);
    let (ack, sent) = mpsc::sync_channel(1);
    tx.send((req, respond, sent))
        .map_err(|_| anyhow::anyhow!("service stopped"))?;
    let result = reply.recv()?;
    if urgent {
        PANIC.finish();
    }
    audiorouter::write_frame(&mut stream, &result)?;
    let _ = ack.send(());
    Ok(())
}
#[cfg(unix)]
fn listen(tx: mpsc::SyncSender<Job>) -> Result<()> {
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};
    let path = audiorouter::socket_path()?;
    if path.try_exists()? {
        fs::remove_file(&path)?
    }
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    let listener = std::sync::Arc::new(listener);
    for _ in 0..LISTENERS {
        let listener = listener.clone();
        let tx = tx.clone();
        thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                if audiorouter::configure(&stream).is_ok() {
                    let _ = handle(stream, &tx);
                }
            }
        });
    }
    Ok(())
}
#[cfg(windows)]
fn listen(tx: mpsc::SyncSender<Job>) -> Result<()> {
    use std::os::windows::{ffi::OsStrExt, io::FromRawHandle};
    use windows_sys::Win32::{
        Foundation::*,
        Security::{
            Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::*,
        System::Pipes::*,
    };
    let path: Vec<_> = audiorouter::socket_path()?
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let descriptor: Vec<_> = "D:P(A;;GA;;;OW)\0".encode_utf16().collect();
    // SAFETY: pipe handles transfer to File once, ACL memory freed after CreateNamedPipe.
    thread::spawn(move || unsafe {
        loop {
            let mut acl = std::ptr::null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                descriptor.as_ptr(),
                1,
                &mut acl,
                std::ptr::null_mut(),
            ) == 0
            {
                break;
            }
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: acl,
                bInheritHandle: 0,
            };
            let pipe = CreateNamedPipeW(
                path.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
                LISTENERS as u32,
                65536,
                65536,
                1000,
                &sa,
            );
            LocalFree(acl);
            if pipe == INVALID_HANDLE_VALUE {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            let stream = fs::File::from_raw_handle(pipe);
            if ConnectNamedPipe(pipe, std::ptr::null_mut()) != 0
                || GetLastError() == ERROR_PIPE_CONNECTED
            {
                let tx = tx.clone();
                thread::spawn(move || {
                    let _ = handle(stream, &tx);
                });
            }
        }
    });
    Ok(())
}
pub fn shutdown() {
    GATE.store(CLOSED, Ordering::Release);
    SHUTDOWN.store(true, Ordering::Release);
}
pub fn serve() -> Result<()> {
    let dir = audiorouter::state_dir()?;
    fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let meta = dir.symlink_metadata()?;
        ensure!(
            meta.is_dir() && meta.uid() == unsafe { libc::geteuid() },
            "unsafe state directory"
        );
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("service.lock"))?;
    lock.try_lock().context("service already running")?;
    let (tx, rx) = mpsc::sync_channel(32);
    ctrlc::set_handler(shutdown)?;
    listen(tx)?;
    let mut c = Controller::new(dir.clone())?;
    if let Err(e) = c.restore_virtuals(|registry, plan| {
        crate::virtual_devices::begin(registry, plan)?.commit();
        Ok(())
    }) {
        tracing::warn!("virtual device restore failed: {e:#}");
        c.stats["virtual_restore_error"] = json!(e.to_string());
    }
    c.refresh();
    let mut tick = Instant::now();
    let mut slow = tick;
    while !SHUTDOWN.load(Ordering::Acquire) {
        let interval = if c.engine.is_some() {
            Duration::from_millis(40)
        } else {
            Duration::from_millis(500)
        };
        if let Ok((req, reply, ack)) = rx.recv_timeout(interval.saturating_sub(tick.elapsed())) {
            let r = c.respond(req);
            let _ = reply.send(r);
            if SHUTDOWN.load(Ordering::Acquire) {
                let _ = ack.recv_timeout(Duration::from_millis(500));
                break;
            }
        }
        if tick.elapsed() >= interval {
            let due = slow.elapsed() >= Duration::from_secs(1);
            c.tick(due);
            tick = Instant::now();
            if due {
                crate::dashboard::reap();
                slow = tick;
            }
        }
    }
    c.stop_audio();
    #[cfg(unix)]
    let _ = fs::remove_file(audiorouter::socket_path()?);
    fs::remove_file(dir.join("unclean"))?;
    Ok(())
}
#[cfg(test)]
mod safety_tests {
    use super::*;
    #[test]
    fn system_routes_pin_current_ids_and_require_new_grants() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        let graph = json!({
            "devices":[{"name":"mic","device":"id:system:input"}],
            "routes":[{"from":"mic","to":"system:output","from_channels":[1],"to_channels":[1]}]
        });
        c.manual = Some(graph.clone());
        let config = c.config().unwrap();
        let inv = |id: &str| {
            policy::with_system_devices(&json!({"all":[
                {"id":id,"maxInputChannels":1,"isDefaultInput":true},
                {"id":"phones","maxOutputChannels":2,"isDefaultOutput":true,"monitorReason":"headphones","safeMonitor":true}
            ]}))
        };
        c.devices = inv("a");
        let pair = c.grant(&json!({"id":"0"})).unwrap();
        assert_eq!(pair, ("a".to_owned(), "phones".to_owned()));
        assert_eq!(
            c.grant(&json!({"from":"system:input","to":"id:system:output"}))
                .unwrap(),
            pair
        );
        c.safety
            .approve(pair, endpoint(&c.devices, "system:output", false).unwrap());
        let (engine, _) = pinned(&config, &c.devices, &c.publication).unwrap();
        assert_eq!(engine.devices[0].device, "id:a");
        assert_eq!(engine.routes[0].to, "system:output");
        validate_pinned_config(engine).unwrap();
        assert_eq!(c.graph(), &graph);
        assert_eq!(c.available_routes(&config).unwrap().0.routes.len(), 1);
        c.devices = inv("b");
        assert!(c.available_routes(&config).unwrap().0.routes.is_empty());
        assert_eq!(
            c.reasons[0],
            json!({"code":"approval_required","from":"b","to":"phones"})
        );
        assert!(endpoint(&c.devices, "id:system:output", true).is_err());
        c.devices = policy::with_system_devices(&json!({"all":[]}));
        assert!(c.grant(&json!({"id":"0"})).is_err());
        assert!(endpoint(&c.devices, "system:input", true).is_err());
        // Physical pairs remain revocable after both devices disconnect.
        c.safety.paused = true;
        c.command("policy.revoke", &json!({"from":"a","to":"phones"}))
            .unwrap();
        assert!(c.safety.grants.is_empty());
        assert!(c.safety.headphones.is_empty());
    }
    #[test]
    fn failed_monitor_retry_preserves_capture_mix_and_reason_indices() {
        let config: Config = serde_json::from_value(json!({
            "devices":[{"name":"listen","device":"id:system:output"}],
            "routes":[
                {"from":"system:input","to":"koe","from_channels":[1],"to_channels":[1]},
                {"from":"unapproved","to":"mix","from_channels":[1],"to_channels":[1]},
                {"from":"koe","to":"listen","from_channels":[1],"to_channels":[1]},
                {"from":"koe","to":"mix","from_channels":[1],"to_channels":[1]},
                {"from":"app:selected","to":"mix","from_channels":[1],"to_channels":[1]}
            ]
        }))
        .unwrap();
        let reasons = [
            Value::Null,
            json!({"code":"approval_required"}),
            Value::Null,
            Value::Null,
            Value::Null,
        ];
        let (reduced, excluded) = without_system_routes(&config, &reasons, false, true);
        assert_eq!(excluded, vec![2]);
        assert_eq!(
            reduced
                .routes
                .iter()
                .map(|r| r.from.as_str())
                .collect::<Vec<_>>(),
            ["system:input", "koe", "app:selected"]
        );
        let (reduced, excluded) = without_system_routes(&config, &reasons, true, false);
        assert_eq!(excluded, vec![0]);
        assert_eq!(
            reduced
                .routes
                .iter()
                .map(|r| r.to.as_str())
                .collect::<Vec<_>>(),
            ["listen", "mix", "mix"]
        );
    }
    #[test]
    fn changed_default_only_disables_feedback_and_unsupported_channels() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.devices = policy::with_system_devices(&json!({"all":[
            {"id":"a","uid":"Koe_UID","maxInputChannels":1,"maxOutputChannels":2,"isDefaultInput":true},
            {"id":"b","uid":"dev.amas.audiorouter.mix","maxInputChannels":2,"maxOutputChannels":2}
        ]}));
        let graph = json!({"routes":[
            {"from":"id:system:input","to":"b","from_channels":[1],"to_channels":[1]},
            {"from":"b","to":"a","from_channels":[1],"to_channels":[1]},
            {"from":"system:input","to":"b","from_channels":[2],"to_channels":[1]}
        ]});
        for (from, to) in [("a", "b"), ("b", "a")] {
            c.safety.approve((from.into(), to.into()), &Value::Null);
        }
        let config = serde_json::from_value(graph).unwrap();
        let (available, _) = c.available_routes(&config).unwrap();
        assert_eq!(available.routes.len(), 1);
        assert_eq!(available.routes[0].from, "b");
        assert_eq!(c.reasons[0]["code"], "digital_feedback");
        assert!(c.reasons[1].is_null());
        assert_eq!(c.reasons[2]["code"], "device_unavailable");
    }
    #[test]
    fn preset_pinning_uses_only_owned_routed_uids() {
        let config:Config=serde_json::from_value(json!({
            "virtual_devices":[{"name":"player","channels":2},{"name":"mix","channels":2}],
            "routes":[{"from":"player","to":"mix","from_channels":[1,2],"to_channels":[1,2],"mute":true}]
        })).unwrap();
        let config = validate_config(config).unwrap().config;
        let mut published = Publication::default();
        published
            .ids
            .insert("player".into(), "dev.amas.audiorouter.read".into());
        published
            .ids
            .insert("mix".into(), "dev.amas.audiorouter.write".into());
        let mut inv = json!({
            "inputs":[{"id":"other","name":"player","uid":"unowned"},{"id":"a","name":"player","uid":"dev.amas.audiorouter.read"}],
            "outputs":[{"id":"b","name":"mix","uid":"dev.amas.audiorouter.write"}]
        });
        let (engine, pairs) = pinned(&config, &inv, &published).unwrap();
        assert_eq!(pairs, vec![("a".to_string(), "b".to_string())]);
        assert_eq!(engine.virtual_devices[0].name, "id:a");
        validate_config(engine).unwrap();
        inv["inputs"].as_array_mut().unwrap().pop();
        assert!(pinned(&config, &inv, &published).is_err());
    }
    #[test]
    fn preset_registry_remembers_inactive_names_across_restart() {
        use crate::virtual_devices::Registry;
        let mut registry = Registry::default();
        registry.reserve(["a".to_owned()].into_iter()).unwrap();
        let first = registry.device_uid("a").unwrap();
        registry.reserve(["b".to_owned()].into_iter()).unwrap();
        let mut restored: Registry = serde_json::from_value(json!(registry)).unwrap();
        restored.reserve(["a".to_owned()].into_iter()).unwrap();
        assert_eq!(first, restored.device_uid("a").unwrap());
        assert_ne!(first, restored.device_uid("b").unwrap());
    }
    #[test]
    fn jack_permissions_survive_restart_without_authorizing_speakers() {
        let pair = ("mic".into(), "built-in".into());
        let phones = json!({"monitorReason":"headphones","safeMonitor":true});
        let speaker = json!({"monitorReason":"built_in_speaker_or_unknown","safeMonitor":false});
        let mut safety = Safety::default();
        safety.approve(pair.clone(), &phones);
        let mut restored: Safety = serde_json::from_value(json!(safety)).unwrap();
        assert!(!restored.permits(&pair, &speaker));
        assert!(!restored.permits(&pair, &Value::Null));
        assert!(restored.permits(&pair, &phones));
        restored.approve(pair.clone(), &speaker);
        assert!(restored.permits(&pair, &speaker));
        restored.revoke(&pair);
        assert!(!restored.permits(&pair, &speaker));
    }
    #[test]
    fn emergency_during_marker_removal_cannot_be_cleared() {
        let gate = PanicLatch::new();
        gate.latch();
        let result = gate.clear(|| {
            gate.begin();
            Ok(())
        });
        assert!(result.is_err());
        assert!(gate.blocked());
        assert!(gate.clear(|| unreachable!()).is_err());
        gate.latch();
        gate.finish();
        assert!(gate.blocked());
        gate.clear(|| Ok(())).unwrap();
        assert!(!gate.blocked());
        gate.begin();
        assert!(gate.blocked());
        gate.latch();
        gate.finish();
        assert!(gate.blocked());
    }
    #[test]
    fn stalled_replies_leave_a_listener_for_panic() {
        let count = AtomicUsize::new(0);
        let mut held = (1..LISTENERS)
            .map(|_| ReplySlot::reserve(&count).unwrap())
            .collect::<Vec<_>>();
        assert!(ReplySlot::reserve(&count).is_none());
        assert_eq!(count.load(Ordering::Relaxed), LISTENERS - 1);
        held.pop();
        assert!(ReplySlot::reserve(&count).is_some());
    }
    #[test]
    fn virtual_identity_survives_rename_and_restart_without_publishing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        fs::create_dir(&root).unwrap();
        fs::write(dir.path().join("root"), root.to_str().unwrap()).unwrap();
        let edit = |c: &mut Controller, op: &str, args: Value| {
            c.edit_virtuals(op, &args, |_, _| Ok(|| {}))
        };
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        let entry = edit(
            &mut c,
            "virtual.create",
            json!({"id":"bus","name":"Old","channels":16}),
        )
        .unwrap();
        let uid = entry[0]["uid"].clone();
        assert!(uid.is_string());
        assert!(edit(&mut c, "virtual.update", json!({"id":"bus","channels":17})).is_err());
        assert!(
            edit(
                &mut c,
                "virtual.update",
                json!({"id":"bus","name":"A".repeat(128)})
            )
            .is_err()
        );
        edit(
            &mut c,
            "virtual.update",
            json!({"id":"bus","name":"New","channels":1,"low_latency":false}),
        )
        .unwrap();
        drop(c);
        fs::remove_file(dir.path().join("unclean")).unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.restore_virtuals(|registry, plan| {
            let original = &plan.config.virtual_devices[0];
            assert_eq!(original.name, "New");
            assert_eq!(registry.describe("bus", original)["uid"], uid);
            Ok(())
        })
        .unwrap();
        let current = edit(&mut c, "virtual.show", json!({"id":"bus"})).unwrap();
        assert_eq!(current["uid"], uid);
        assert_eq!(current["name"], "New");
        assert_eq!(current["channels"], 1);
        assert_eq!(current["low_latency"], false);
        edit(&mut c, "virtual.remove", json!({"id":"bus"})).unwrap();
        let replacement = edit(&mut c, "virtual.create", json!({"id":"bus","name":"New"})).unwrap();
        assert_ne!(replacement[0]["uid"], uid);
    }
    #[test]
    fn catalog_changes_preserve_manual_routes_and_drafts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        fs::create_dir(&root).unwrap();
        fs::write(dir.path().join("root"), root.to_str().unwrap()).unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.safety.paused = true;
        c.update_inventory(json!({"all":[],"inputs":[],"outputs":[]}), false);
        c.command("config.init", &json!({})).unwrap();
        c.command("config.reload", &json!({})).unwrap();
        c.command("preset.apply", &json!({"id":"voice"})).unwrap();
        c.command("scene.save", &json!({"id":"one"})).unwrap();
        let route = |to: &str| json!({"route":{"from":"no-input","to":to,"from_channels":[1],"to_channels":[1]}});
        c.command("route.add", &route("one")).unwrap();
        assert_eq!(c.routes()[0]["manual"], true);
        c.command(
            "route.set",
            &json!({"id":"0","set":{"gain_db":-6,"mute":true}}),
        )
        .unwrap();
        assert_eq!(c.routes()[0]["gain_db"].as_f64(), Some(-6.));
        assert_eq!(c.routes()[0]["mute"], true);
        c.command("route.draft_add", &route("two")).unwrap();
        let draft = c.draft.clone();
        let live = c.manual.clone();
        let snapshot = c.effective_snapshot();
        assert_eq!(snapshot["form"], json!([]));
        assert_eq!(snapshot["params"], json!({}));
        assert!(snapshot["preset"].is_null());
        for op in ["param.set", "param.reset", "live.reset", "scene.save"] {
            let response = c.respond(json!({"op":op,"args":{"id":"unused","set":{"pitch":4}}}));
            assert_eq!(response["error"]["code"], "conflict", "{op}");
            assert_eq!(c.manual, live);
            assert_eq!(c.draft, draft);
        }
        c.error = Some("preserve".into());
        for (op, args) in [
            ("startup.set", json!({"id":"auto"})),
            ("role.bind", json!({"id":"headset_mic","value":"absent"})),
            (
                "scene.duplicate",
                json!({"id":"one","value":"two","name":"two"}),
            ),
            ("view.reset", json!({})),
        ] {
            c.command(op, &args).unwrap();
            assert_eq!(c.manual, live, "{op}");
            assert_eq!(c.draft, draft, "{op}");
            assert_eq!(c.error.as_deref(), Some("preserve"), "{op}");
        }
    }
    #[test]
    fn disconnected_preset_keeps_virtual_and_reader_filter_across_cable_edits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        fs::create_dir(&root).unwrap();
        fs::write(dir.path().join("root"), root.to_str().unwrap()).unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.safety.paused = true;
        c.update_inventory(json!({"all":[],"inputs":[],"outputs":[]}), false);
        c.command("config.init", &json!({})).unwrap();
        fs::write(
            root.join("presets/voice.luau"),
            r#"
            return {build=function(ctx,p)
                local g=ctx:graph()
                g:virtual("AU WET",2)
                return g
            end}
        "#,
        )
        .unwrap();
        c.command("config.reload", &json!({})).unwrap();
        c.command("preset.apply", &json!({"id":"voice"})).unwrap();
        c.publication
            .ids
            .insert("AU WET".into(), "owned-uid".into());
        assert!(c.routes().is_empty());
        assert_eq!(c.mix_uid(), Some("owned-uid"));
        c.command(
            "route.add",
            &json!({"route":{"from":"id:mic","to":"AU WET","from_channels":[1],"to_channels":[1]}}),
        )
        .unwrap();
        assert!(c.uses_policy());
        assert!(c.overlay.is_some());
        let id = c.routes()[0]["id"].clone();
        c.command("route.remove", &json!({"id":id})).unwrap();
        assert!(c.uses_policy());
        assert_eq!(c.mix_uid(), Some("owned-uid"));
        assert_eq!(
            c.effective_snapshot()["preset_virtuals"][0]["name"],
            "AU WET"
        );
        c.command("graph.apply", &json!({"graph":{}})).unwrap();
        assert!(!c.uses_policy());
    }
    #[test]
    fn managed_scene_saves_only_applied_routes_and_preserves_bindings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        fs::create_dir(&root).unwrap();
        fs::write(dir.path().join("root"), root.to_str().unwrap()).unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.safety.paused = true;
        let mic = json!({"id":"mic","uid":"test-mic","maxInputChannels":1,"maxOutputChannels":0});
        c.update_inventory(json!({"all":[mic],"inputs":[mic],"outputs":[]}), false);
        c.command("config.init", &json!({})).unwrap();
        c.command("config.reload", &json!({})).unwrap();
        c.command("role.bind", &json!({"id":"headset_mic","value":"mic"}))
            .unwrap();
        c.command("preset.apply", &json!({"id":"voice"})).unwrap();
        let route = |to: &str| json!({"route":{"from":"id:mic","to":to,"from_channels":[1],"to_channels":[1]}});
        c.command("route.add", &route("id:extra")).unwrap();
        c.command("route.draft_add", &route("id:pending")).unwrap();
        c.command("route.set", &json!({"id":"send","set":{"mute":true}}))
            .unwrap();
        assert_eq!(c.draft.as_ref().unwrap()["routes"][0]["mute"], true);
        assert!(
            c.command("scene.save", &json!({"id":"test","overlay":{}}))
                .is_err()
        );
        c.command("scene.save", &json!({"id":"test"})).unwrap();
        c.command("preset.apply", &json!({"id":"voice"})).unwrap();
        assert!(c.draft.is_none());
        assert_eq!(c.routes().len(), 1);
        c.command("scene.apply", &json!({"id":"test"})).unwrap();
        assert_eq!(c.routes().len(), 2);
        assert_eq!(c.routes()[1]["to"], "id:extra");
        assert_eq!(c.routes()[0]["mute"], true);
        c.command("route.set", &json!({"id":"send","set":{"mute":false}}))
            .unwrap();
        assert_eq!(c.routes()[0]["mute"], false);
        c.command("scene.save", &json!({"id":"saved"})).unwrap();
        c.command("scene.apply", &json!({"id":"saved"})).unwrap();
        assert_eq!(c.routes().len(), 2);
        c.update_inventory(json!({"all":[],"inputs":[],"outputs":[]}), false);
        assert!(c.engine.is_none());
        assert!(c.devices.is_null() || c.routes().is_empty());
    }
    #[test]
    fn draft_tracks_live_settings_until_structure_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        fs::create_dir(&root).unwrap();
        fs::write(dir.path().join("root"), root.to_str().unwrap()).unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.safety.paused = true;
        c.update_inventory(json!({"all":[],"inputs":[],"outputs":[]}), false);
        c.command("config.init", &json!({})).unwrap();
        c.command("config.reload", &json!({})).unwrap();
        c.command("preset.apply", &json!({"id":"voice"})).unwrap();
        let route = |to: &str| json!({"route":{"from":"no-input","to":to,"from_channels":[1],"to_channels":[1]}});
        c.command("route.draft_add", &route("first")).unwrap();
        c.command("param.set", &json!({"set":{"pitch":2}})).unwrap();
        assert_eq!(c.draft.as_ref().unwrap()["routes"][0]["to"], "first");
        c.command("preset.apply", &json!({"id":"record"})).unwrap();
        assert!(c.draft.is_none());
        c.command("route.add", &route("first")).unwrap();
        c.command("route.draft_add", &route("second")).unwrap();
        c.command(
            "route.set",
            &json!({"id":"0","set":{"gain_db":-4,"mute":true}}),
        )
        .unwrap();
        c.command("engine.set", &json!({"set":{"buffer_size":256}}))
            .unwrap();
        c.command("draft.apply", &json!({})).unwrap();
        assert_eq!(c.routes()[0]["gain_db"].as_f64(), Some(-4.));
        assert_eq!(c.routes()[0]["mute"], true);
        assert_eq!(c.routes()[1]["to"], "second");
        assert_eq!(c.graph()["engine"]["buffer_size"], 256);
        c.command("route.draft_add", &route("third")).unwrap();
        c.command("route.remove", &json!({"id":"0"})).unwrap();
        assert!(c.draft.is_none());
    }
    #[test]
    fn off_survives_failed_and_preview_selections_and_requires_explicit_resume() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        fs::create_dir(&root).unwrap();
        fs::write(dir.path().join("root"), root.to_str().unwrap()).unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.safety.muted = true;
        c.update_inventory(json!({"all":[],"inputs":[],"outputs":[]}), false);
        c.command("config.init", &json!({})).unwrap();
        c.command("config.reload", &json!({})).unwrap();
        c.command("engine.pause", &json!({})).unwrap();
        assert!(
            c.command("preset.apply", &json!({"id":"missing","resume":true}))
                .is_err()
        );
        assert!(c.safety.paused);
        c.command("preset.apply", &json!({"id":"voice"})).unwrap();
        assert!(c.safety.paused);
        let preview = c
            .command(
                "preset.apply",
                &json!({"id":"record","resume":true,"dry_run":true}),
            )
            .unwrap();
        assert!(c.safety.paused);
        c.command("plan.apply", &json!({"id":preview["plan_id"]}))
            .unwrap();
        assert!(!c.safety.paused && c.safety.muted);
        c.command("scene.save", &json!({"id":"saved"})).unwrap();
        for (op, args) in [
            ("scene.apply", json!({"id":"saved","resume":true})),
            ("selection.auto", json!({"resume":true})),
        ] {
            c.command("engine.pause", &json!({})).unwrap();
            c.command(op, &args).unwrap();
            assert!(!c.safety.paused && c.safety.muted);
        }
        let auto = c.graph().clone();
        assert_eq!(c.policy.snapshot()["scene"], "desk");
        c.command("engine.pause", &json!({})).unwrap();
        c.error = Some("stale error".into());
        c.command("scene.apply", &json!({"id":"desk","resume":true}))
            .unwrap();
        assert_eq!(c.graph(), &auto);
        assert!(!c.safety.paused && c.safety.muted);
        assert!(c.error.is_none(), "reconcile must clear the stale error");
        drop(c);
        fs::remove_file(dir.path().join("unclean")).unwrap();
        let restored = Controller::new(dir.path().to_owned()).unwrap();
        assert!(!restored.safety.paused && restored.safety.muted);
    }
    #[test]
    fn device_change_discards_draft_and_rejects_stale_edits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        fs::create_dir(&root).unwrap();
        fs::write(dir.path().join("root"), root.to_str().unwrap()).unwrap();
        let safety = Safety {
            paused: true,
            ..Default::default()
        };
        fs::write(
            dir.path().join("safety.json"),
            serde_json::to_vec(&safety).unwrap(),
        )
        .unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.update_inventory(json!({"all":[],"inputs":[],"outputs":[]}), false);
        let mut edit = json!({"op":"route.draft_add","args":{"route":{
            "from":"test-A","to":"test-B","from_channels":[1],"to_channels":[1]
        }}});
        let reply = c.respond(edit.clone());
        assert_eq!(reply["ok"], true, "{reply}");
        assert!(c.draft.is_some());
        let revision = c.revision;
        let generation = c.inventory_generation;
        c.update_inventory(json!({"all":[],"inputs":[],"outputs":[]}), false);
        assert!(c.draft.is_none());
        let apply = json!({"op":"draft.apply","if_revision":c.revision});
        assert_eq!(c.respond(apply)["error"]["code"], "conflict");
        edit["if_revision"] = json!(revision);
        assert_eq!(c.respond(edit.clone())["error"]["code"], "conflict");
        edit["if_revision"] = json!(c.revision);
        edit["args"]["inventory_generation"] = json!(generation);
        assert_eq!(c.respond(edit.clone())["error"]["code"], "conflict");
        edit["args"]["inventory_generation"] = json!(c.inventory_generation);
        edit["args"]["selection_generation"] = json!(u64::MAX);
        assert_eq!(c.respond(edit)["error"]["code"], "conflict");
        assert!(c.draft.is_none() && c.manual.is_none() && c.engine.is_none());
    }
    #[test]
    fn require_exact_and_unambiguous_identity() {
        let inputs =
            json!([{"name":"mic","id":"a"},{"name":"mic","id":"b"},{"name":"missing","id":"c"}]);
        let inventory = json!({"inputs":inputs});
        assert!(endpoint(&inventory, "mic", true).is_err());
        assert!(endpoint(&inventory, "id:missing", true).is_err());
        assert_eq!(endpoint(&inventory, "id:a", true).unwrap()["name"], "mic");
    }
    #[test]
    fn reject_virtual_cycles_without_rejecting_duplex_headsets() {
        let inventory = json!({"all":[{"id":"a","uid":"Koe_UID"},{"id":"b","uid":"dev.amas.audiorouter.123"},{"id":"h","uid":"headset"}]});
        let edge = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert!(check_feedback(&inventory, &[edge("a", "a")]).is_err());
        assert!(check_feedback(&inventory, &[edge("a", "b"), edge("b", "a")]).is_err());
        assert!(check_feedback(&inventory, &[edge("a", "h"), edge("h", "a")]).is_ok());
    }
    #[test]
    fn mutation_reply_observes_selection_after_reconciliation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        fs::create_dir(&root).unwrap();
        fs::write(dir.path().join("root"), root.to_str().unwrap()).unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.policy.call("config.init", &json!({})).unwrap();
        c.policy.call("config.reload", &json!({})).unwrap();
        let old = c.policy.revision();
        let original = c
            .policy
            .call("preset.apply", &json!({"id":"voice","set":{"pitch":4}}))
            .unwrap();
        // Model a guard correcting a live parameter before returning to the caller.
        c.policy
            .call("param.set", &json!({"set":{"pitch":0}}))
            .unwrap();
        let corrected = c.policy_reply(old, original.clone());
        assert_eq!(corrected["params"]["pitch"], 0);
        assert_ne!(corrected["params"], original["params"]);
        c.policy
            .call("preset.apply", &json!({"id":"record"}))
            .unwrap();
        let reply = c.policy_reply(old, original.clone());
        assert_eq!(reply, c.effective_snapshot());
        assert_ne!(
            reply["selection_generation"],
            original["selection_generation"]
        );
        assert_eq!(
            c.policy_reply(c.policy.revision(), original.clone()),
            original
        );
        let pending = json!({"pending":true});
        assert_eq!(c.policy_reply(old, pending.clone()), pending);
    }
}
