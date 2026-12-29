//! Single writer for routing, policy and device state. IPC workers own no audio
//! handles. The emergency gate can close while the writer evaluates a policy.
mod builtin;
#[cfg(target_os = "macos")]
mod control;
mod effects;
mod groups;
pub(crate) mod providers;
mod services;
use crate::app_capture::{self, ServiceHost};
use crate::virtual_devices::{self, Entry, File, publication};
pub(crate) type Publication = std::collections::BTreeMap<String, String>;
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
// Only emergency and graph-wide stops inhibit all outputs. Lease checks
// belong to the controlled send/return consumers, including inline returns.
const OPEN: usize = 0;
const CLOSED: usize = 1;
static GATE: AtomicUsize = AtomicUsize::new(OPEN);

#[inline]
pub fn blocked() -> bool {
    PANIC.blocked() || GATE.load(Ordering::Acquire) != OPEN
}
const METHODS: &[&str] = &[
    "status",
    "startup.get",
    "doctor",
    "capabilities",
    "composite.inspect",
    "composite.validate",
    "instance.set",
    "instance.reset",
    "publication.bind",
    "schema",
    "service.status",
    "provider.ui_status",
    "provider.open_ui",
    "service.stop",
    "engine.pause",
    "engine.resume",
    "engine.show",
    "engine.set",
    "panic",
    "panic.clear",
    "mic.mute",
    "mic.unmute",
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
    "provider.control_status",
    "provider.control_set",
    "provider.control_handoff",
    "provider.control_reset",
    "provider.control_save",
    "provider.list",
    "provider.refresh",
    "provider.inspect",
    "provider.panel",
    "provider.put",
    "provider.create",
    "provider.update",
    "provider.remove",
    "provider.rename",
    "provider.stop",
    "driver.status",
    "virtual.show",
    "virtual.publish",
    "virtual.plan",
    "virtual.rate",
    "virtual.list",
    "virtual.create",
    "virtual.remove",
    "virtual.disconnect",
    "device.publish",
    "virtual.update",
    "plan.show",
    "plan.apply",
    "batch",
    "operation.wait",
    "operation.get",
    "config.use",
];
pub fn operations() -> Vec<&'static str> {
    METHODS.iter().chain(policy::OPS).copied().collect()
}
fn describe(op: &str) -> Value {
    let args = match op {
        "composite.inspect" => "id:string revision:integer",
        "composite.validate" => "source:string values?:object",
        "instance.set" => "id:string set:object",
        "live.reset" => "reset_fx?:boolean",
        "instance.reset" => "id:string",
        "publication.bind" => "id:string uid:string index:integer from:string to:string",
        "composite.apply" => {
            "position:input|output index:integer from:string to:string instance?:string id?:string revision?:integer digest?:string values?:object load_definition?:boolean remove?:boolean reset?:boolean inventory_generation?:integer selection_generation?:integer"
        }
        "batch" => "operations:array selection_generation?:integer",
        "operation.wait" => "id:string stage?:accepted|applied|flowing",
        "config.use" => "id:path",
        "config.test" => "inventory?:object set?:object expect?:object",
        "config.plan" | "config.diff" | "config.check" => "inventory?:object set?:object",
        "role.bind" => "id:role value:endpoint_id",
        "processor.set" => "id:string set:object selection_generation?:integer",
        "route.set" => {
            "id:string set:object selection_generation?:integer inventory_generation?:integer"
        }
        "engine.set" | "param.set" => "set:object selection_generation?:integer",
        "param.reset" => "id?:string",
        "selection.auto" => "resume?:boolean",
        "preset.apply" | "scene.apply" => "id:string set?:object resume?:boolean",
        "preset.describe" | "preset.form" => "id:string set?:object",
        "settings.delete" => "id:string",
        "settings.form" => "mode:scene|preset id:string",
        "settings.edit" => "mode:scene|preset id:string set:object",
        "scene.save" => "id:string overwrite?:boolean",
        "scene.rename" | "scene.duplicate" | "preset.duplicate" => "id:string name:string",
        "graph.validate" => "graph:object",
        "graph.apply" => {
            "graph:object node_patch?:boolean inventory_generation?:integer selection_generation?:integer"
        }
        "route.remove" => "id:string inventory_generation?:integer selection_generation?:integer",
        "route.add" | "route.draft_add" => {
            "route:object inventory_generation?:integer selection_generation?:integer"
        }
        "draft.apply" | "draft.discard" => {
            "inventory_generation?:integer selection_generation?:integer"
        }
        "provider.ui_status" | "provider.open_ui" => "provider:string uid:string",
        "provider.refresh" => "provider:string",
        "provider.control_status" => "uid:string",
        "provider.control_set" => "uid:string owner_epoch:string set:object",
        "provider.control_handoff" => "uid:string owner_epoch:string params:object",
        "provider.control_reset" | "provider.control_save" => {
            "uid:string owner_epoch:string revision:string"
        }
        "provider.inspect" => "provider:string",
        "provider.panel" => {
            "provider:string uid:string revision:integer owner_epoch:string declarationHash:string display_id:string"
        }
        "provider.put" => {
            "provider:string uid:string revision:integer owner_epoch:string declarationHash:string payload:object"
        }
        "provider.create" => "provider:string kind:string values:object request_id:string",
        "provider.update" | "provider.rename" => {
            "provider:string uid:string revision:integer values:object owner_epoch?:string"
        }
        "provider.remove" => "provider:string uid:string revision:integer owner_epoch?:string",
        "provider.stop" => "provider:string uid:string",
        "device.publish" => "uid:string published:boolean",
        "virtual.rate" => "sample_rate:integer",
        "virtual.publish" => "hash?:string",
        "scene.param_clear" => "id:string scene:string selection_generation:integer",
        "virtual.create" | "virtual.update" => {
            "id:string name?:string channels?:integer input_only?:boolean published?:boolean low_latency?:boolean limiter?:boolean uid?:string"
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
        | "processor.get" | "processor.open_ui" | "processor.reset" | "processor.show"
        | "param.get" | "route.show" | "route.explain" | "virtual.show" => "id:string",
        "virtual.remove" => "id:string uid?:string",
        "virtual.disconnect" => {
            "id:string uid:string inventory_generation?:integer selection_generation?:integer"
        }
        _ => "",
    };
    let read = matches!(
        op.split('.').next_back().unwrap(),
        "status"
            | "control_status"
            | "show"
            | "get"
            | "list"
            | "panel"
            | "inspect"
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
    json!({"api_version":1,"methods":methods,"operations":operations(),"local":["service.start","service.stop","service.enable","service.disable","service.restart","dashboard","tui","completions","device.watch","meter.watch","preset.watch","view.watch"],"transport":"one newline-delimited JSON object per connection","max_bytes":audiorouter::LIMIT,"request":{"op":"string","args":"object","if_revision":"optional integer","request_id":"optional string"},"response":{"ok":"boolean","data":"operation result","error":"{code,message}","revision":"integer"},"args":{"id":"resource id","set":"object of parameter values","selection_generation":"optional integer","dry_run":"preview preset.apply or scene.apply","graph.apply":"graph: config","route.add":"route: route config","role.bind":"id: role, value: endpoint id"},"audio_control":cfg!(target_os="macos"),"virtual_devices":cfg!(target_os="macos")})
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
}
#[derive(Debug)]
struct FailedControl(String, String);
impl std::fmt::Display for FailedControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "processor_unavailable: {}: {}", self.0, self.1)
    }
}
impl std::error::Error for FailedControl {}
struct Controller {
    services: services::Hosts,
    publication: Publication,
    publication_request: Option<String>,
    virtual_devices: Vec<Value>,
    virtual_sample_rate: u32,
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
    #[cfg(target_os = "macos")]
    control: std::collections::BTreeMap<String, control::Resident>,
    processors: std::collections::BTreeMap<String, Value>,
    safety: Safety,
    active: Value,
    draft: Option<Value>,
    manual: Option<Value>,
    overlay: Option<Value>,
    events: VecDeque<Value>,
    cursor: u64,
    plans: VecDeque<(String, u64, Instant, Value)>,
    provider_job: Option<providers::Job>,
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

// Prefer the exact failed stream when the backend identifies it. Unknown
// errors use bounded retries, preserving the mix before sacrificing inputs.
fn retry_exclusions(
    config: &Config,
    reasons: &[Value],
    groups: &BTreeSet<usize>,
    message: &str,
) -> Vec<BTreeSet<usize>> {
    let mut failed = BTreeSet::new();
    for (i, r) in config
        .routes
        .iter()
        .enumerate()
        .filter(|(i, _)| reasons[*i].is_null())
    {
        for (side, alias) in [("input", &r.from), ("output", &r.to)] {
            if message.contains(&format!("failed to open {side} stream for {alias} with "))
                || message.contains(&format!("failed to start {side} stream for {alias}: "))
            {
                failed.insert(i);
            }
        }
    }
    let system = |input, output| {
        without_system_routes(config, reasons, input, output)
            .1
            .into_iter()
            .collect::<BTreeSet<_>>()
    };
    let monitor = system(false, true);
    let input = system(true, false);
    let apps: BTreeSet<_> = groups
        .iter()
        .copied()
        .filter(|&i| reasons[i].is_null())
        .collect();
    let mut choices = vec![];
    if !failed.is_empty() {
        choices.push(failed.clone());
        choices.push(failed.union(&monitor).copied().collect());
        choices.push(failed.union(&apps).copied().collect());
        choices.push(failed.union(&input).copied().collect());
        choices.push(failed.union(&monitor).chain(&apps).copied().collect());
        return choices;
    }
    let both = system(true, true);
    for branch in [&monitor, &apps, &input, &both] {
        choices.push(branch.clone());
    }
    for branch in [&monitor, &input, &both] {
        choices.push(branch.union(&apps).copied().collect());
    }
    choices
}

fn exclude_orphan_returns(
    excluded: &mut BTreeSet<usize>,
    indices: &[usize],
    pairs: &[(String, String)],
    controlled: &[&str],
) {
    loop {
        let before = excluded.len();
        for &id in controlled {
            if !indices
                .iter()
                .zip(pairs)
                .any(|(i, (_, to))| to == id && !excluded.contains(i))
            {
                excluded.extend(
                    indices
                        .iter()
                        .zip(pairs)
                        .filter_map(|(i, (from, _))| (from == id).then_some(*i)),
                );
            }
        }
        if excluded.len() == before {
            break;
        }
    }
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
    ensure!(
        !d["uid"].as_str().is_some_and(app_capture::valid_uid),
        "protected inputs require a stable device id"
    );
    Ok(d)
}
// Treat only known loopback endpoints as internal playback -> capture
// connections. A duplex physical headset has no such digital edge.
fn check_feedback(inv: &Value, pairs: &[(String, String)]) -> Result<()> {
    let digital: BTreeSet<&str> = inv["all"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| crate::distribution::possible_loopback(d))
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
            let declared = c.virtual_devices.iter().any(|v| v.name == device);
            let matched = if declared {
                let uid = publication
                    .get(device)
                    .with_context(|| format!("device_missing: unpublished virtual {device}"))?;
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
            if declared {
                ensure!(
                    matched["uid"]
                        .as_str()
                        .is_some_and(crate::devices::mix_namespace),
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
            services: services::Hosts::default(),
            publication: Publication::default(),
            publication_request: None,
            virtual_devices: Vec::new(),
            virtual_sample_rate: crate::config::DEFAULT_SAMPLE_RATE,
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
            #[cfg(target_os = "macos")]
            control: Default::default(),
            processors: Default::default(),
            active: Value::Null,
            draft: None,
            manual: None,
            overlay: None,
            events: VecDeque::new(),
            cursor: counter(),
            plans: VecDeque::new(),
            provider_job: None,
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
    fn stop_audio(&mut self) {
        for host in self.services.selections() {
            host.await_publication(false);
            host.target(app_capture::Downstream::new());
        }
        self.stop_engine();
    }
    fn retain_control(&mut self) {
        #[cfg(target_os = "macos")]
        let idle = if service_inhibited() {
            Default::default()
        } else {
            providers::standalone_all()
        };
        #[cfg(not(target_os = "macos"))]
        let idle = std::collections::BTreeMap::<String, Value>::new();
        self.provider
            .retain(|uid| self.processors.contains_key(uid) || idle.contains_key(uid));
    }
    fn collect_route_stats(stats: &mut Value, bank: &crate::meter::MeterBank, running: bool) {
        let (input, output) = bank.take_xruns();
        let [saved, used, discarded] = bank.take_zero_counts();
        if saved | used | discarded != 0 {
            for (key, value) in [("saved", saved), ("used", used), ("discarded", discarded)] {
                stats["zero_run"][key] = json!(
                    stats["zero_run"][key]
                        .as_u64()
                        .unwrap_or_default()
                        .saturating_add(value as u64)
                );
            }
        }
        let (dropped, starved, trimmed) = bank.take_route_counts();
        for (key, value) in [
            ("input_xruns", input),
            ("output_xruns", output),
            ("dropped", dropped),
            ("starved", starved),
            ("trimmed", trimmed),
        ] {
            stats["total"][key] = json!(
                stats["total"][key]
                    .as_u64()
                    .unwrap_or_default()
                    .saturating_add(value as u64)
            );
        }
        if running {
            stats["interval"] = json!({"input_xruns":input,"output_xruns":output,"dropped":dropped,"starved":starved,"trimmed":trimmed,"callbacks":bank.callback_stats()});
        }
    }
    fn stop_engine(&mut self) {
        GATE.store(CLOSED, Ordering::Release);
        if let Some(e) = self.engine.take() {
            let bank = e.meter_bank().clone();
            e.stop();
            drop(e);
            Self::collect_route_stats(&mut self.stats, &bank, false);
        }
        self.processors.clear();
        self.retain_control();
        #[cfg(target_os = "macos")]
        {
            let _ = self.jack.watch(None);
        }
        self.active = Value::Null;
    }
    fn update_inventory(&mut self, inventory: Value, invalid: bool) {
        // A device change may also select a different scene. Even a failed
        // evaluation invalidates routes based on the previous endpoints.
        let apps_only = !invalid
            && self.devices["all"] == inventory["all"]
            && (self.devices["applications"] != inventory["applications"]
                || self.devices["service_states"] != inventory["service_states"])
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
            self.stop_audio();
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
    fn inventory(&mut self) -> Result<Value> {
        let devices = {
            #[cfg(feature = "route-profile")]
            let _timer = crate::audio::route_profile::timer("inventory");
            audiorouter_core::list_audio_devices()?
        };
        #[cfg(target_os = "macos")]
        let devices = {
            let mut devices = devices;
            {
                #[cfg(feature = "route-profile")]
                let _timer = crate::audio::route_profile::timer("headphones");
                crate::headphones::enrich(&mut devices)
            };
            devices
        };
        let mut inventory = serde_json::to_value(devices)?;
        #[cfg(target_os = "macos")]
        if let Some(ds) = inventory["all"].as_array_mut() {
            for d in ds {
                if let Some((_, visible)) = d["uid"]
                    .as_str()
                    .and_then(crate::direct_monitor::publication)
                {
                    d["published"] = json!(visible);
                    d["managed"] = json!(true);
                }
            }
        }

        self.services
            .heartbeat(self.engine.as_ref().is_none_or(AudioEngine::edits_applied));
        inventory["applications"] = json!([]);
        inventory["service_states"] = self.services.states();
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
        if self.devices != inventory || invalid || source_changed {
            self.update_inventory(inventory, invalid);
        } else if missing && self.error.as_deref() != Some("config_missing") {
            self.stop_audio();
            self.error = Some("config_missing".into());
            self.change("config.missing")
        } else if !missing
            && (self.error.is_some()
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
            if old != self.error || reasons != self.reasons {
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
        self.reconcile_routes();
        #[cfg(target_os = "macos")]
        self.sync_control(false);
    }
    fn reconcile_routes(&mut self) {
        self.reasons.clear();
        self.error = None;
        if self.devices.is_null() {
            self.stop_audio();
            self.error = Some("inventory_unavailable".into());
            return;
        }
        if let Err(e) = self.apply() {
            self.stop_audio();
            self.error = Some(format!("{e:#}"))
        }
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
        let (mut available, groups) = self.available_routes(&config)?;
        let error = loop {
            if available.routes.is_empty() {
                self.stop_engine();
                return Ok(());
            }
            let Err(error) = self.start_routes(&available) else {
                return Ok(());
            };
            let Some(failure) = error.downcast_ref::<FailedControl>() else {
                break error;
            };
            available = self.without_processor(&config, &failure.0, &error.to_string())?;
        };
        // Every attempt starts with the same protected graph. Never change
        // demand, public reasons or endpoint bindings on a failed attempt.
        let (_, pairs) = pinned(&available, &self.devices, &self.publication)?;
        let indices: Vec<_> = self
            .reasons
            .iter()
            .enumerate()
            .filter_map(|(i, r)| r.is_null().then_some(i))
            .collect();
        let managed = if self.uses_policy() {
            self.policy.processors()
        } else {
            json!([])
        };
        let controlled: Vec<_> = managed
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| {
                endpoint(&self.devices, p["device"].as_str()?, false).ok()?["id"]
                    .as_str()
                    .map(str::to_owned)
            })
            .collect();
        let controlled: Vec<_> = controlled.iter().map(String::as_str).collect();
        let message = error.to_string();
        let mut attempted = BTreeSet::new();
        for mut excluded in retry_exclusions(&config, &self.reasons, &groups, &message) {
            exclude_orphan_returns(&mut excluded, &indices, &pairs, &controlled);
            if excluded.is_empty()
                || excluded.len() == indices.len()
                || !attempted.insert(excluded.clone())
            {
                continue;
            }
            let mut reduced = available.clone();
            reduced.routes = indices
                .iter()
                .filter(|i| !excluded.contains(i))
                .map(|&i| config.routes[i].clone())
                .collect();
            if self.start_routes(&reduced).is_err() {
                continue;
            }
            if !groups.is_disjoint(&excluded) {
                // Keep the acknowledged downstream union through retirement.
                let retained: BTreeSet<_> = indices
                    .iter()
                    .zip(&pairs)
                    .filter(|(i, _)| groups.contains(i) && !excluded.contains(i))
                    .filter_map(|(_, (from, _))| {
                        endpoint(&self.devices, &format!("id:{from}"), true).ok()?["uid"].as_str()
                    })
                    .collect();
                for host in self.services.selections() {
                    let mut next = host.active.clone();
                    next.retain(|uid, _| retained.contains(uid.as_str()));
                    host.target(next);
                }
            }
            for i in excluded {
                self.reasons[i] = json!({"code":"stream_unavailable","message":message});
            }
            return Ok(());
        }
        Err(error)
    }
    fn available_routes(&mut self, config: &Config) -> Result<(Config, BTreeSet<usize>)> {
        let mut available = config.clone();
        self.reasons.clear();
        available.routes.clear();
        let mut candidates = Vec::new();
        for (index, r) in config.routes.iter().enumerate() {
            let single = Config {
                engine: config.engine.clone(),
                devices: config.devices.clone(),
                virtual_devices: config.virtual_devices.clone(),
                routes: vec![r.clone()],
                output_fx: config
                    .output_fx
                    .get(&r.to)
                    .map(|fx| (r.to.clone(), fx.clone()))
                    .into_iter()
                    .collect(),
            };
            let reason = match self
                .check_virtual_rate(&single)
                .and_then(|_| pinned(&single, &self.devices, &self.publication))
            {
                Ok((_, pairs)) => {
                    candidates.push((index, pairs[0].clone()));
                    Value::Null
                }
                Err(e) => json!({"code":"device_unavailable","message":e.to_string()}),
            };
            self.reasons.push(reason)
        }
        // Give fixed routes priority if a new default closes a digital loop.
        // Preserve route order and reason indices for the public graph.
        let pairs = candidates
            .iter()
            .map(|(_, pair)| pair.clone())
            .collect::<Vec<_>>();
        if check_feedback(&self.devices, &pairs).is_err() {
            candidates.sort_by_key(|(i, _)| {
                let r = &config.routes[*i];
                [r.from.as_str(), r.to.as_str()]
                    .into_iter()
                    .any(|name| system_endpoint(binding(config, name)))
            });
            let mut accepted = vec![];
            for (i, pair) in candidates.iter().cloned() {
                accepted.push(pair);
                if let Err(e) = check_feedback(&self.devices, &accepted) {
                    accepted.pop();
                    self.reasons[i] = json!({"code":"digital_feedback","message":e.to_string()});
                }
            }
        }
        candidates.retain(|(i, _)| self.reasons[*i].is_null());
        // If the sending device disappears, never open a policy processor
        // return as an independent, uncontrolled reader.
        if self.uses_policy() {
            let processors = self.policy.processors();
            loop {
                let before = candidates.len();
                let sinks: BTreeSet<_> = candidates.iter().map(|(_, (_, to))| to.clone()).collect();
                candidates.retain(|(i, (from, _))| {
                    if !sinks.contains(from)
                        && endpoint(&self.devices, &format!("id:{from}"), true).is_ok_and(|d| {
                            processors
                                .as_array()
                                .is_some_and(|ps| ps.iter().any(|p| p["uid"] == d["uid"]))
                        })
                    {
                        self.reasons[*i] =
                            json!({"code":"device_unavailable","message":"処理元の入力待ち"});
                        return false;
                    }
                    true
                });
                if candidates.len() == before {
                    break;
                }
            }
        }
        let groups = self.protect_routes(&candidates, config);
        // A preset can reference a stable input ID before its owner has
        // restored the HAL registration. Prepare only on a live application,
        // with no demand until the input and downstream have been pinned.
        for host in self.services.selections() {
            let waiting = config.routes.iter().enumerate().any(|(i, r)| {
                !r.mute
                    && self.reasons[i]["code"] == "device_unavailable"
                    && binding(config, &r.from)
                        .strip_prefix("id:coreaudio:")
                        .and_then(crate::distribution::selection_owner)
                        == Some(host.id())
                    && endpoint(&self.devices, binding(config, &r.from), true).is_err()
            });
            host.await_publication(waiting);
        }
        available.routes.extend(
            config
                .routes
                .iter()
                .zip(&self.reasons)
                .filter(|(_, reason)| reason.is_null())
                .map(|(route, _)| route.clone()),
        );
        available
            .output_fx
            .retain(|alias, _| available.routes.iter().any(|r| &r.to == alias));
        Ok((available, groups))
    }
    fn check_virtual_rate(&self, config: &Config) -> Result<()> {
        if !self.stats["virtual_restore_error"].is_null() && publication::pending(&self.dir)? {
            for route in &config.routes {
                let name = binding(config, &route.to);
                ensure!(
                    !config.virtual_devices.iter().any(|d| d.name == name)
                        && endpoint(&self.devices, name, false)
                            .is_ok_and(|d| !crate::distribution::possible_loopback(d)),
                    "conflict: unresolved virtual publication"
                );
            }
        }
        if config.engine.sample_rate == self.virtual_sample_rate {
            return Ok(());
        }
        for r in &config.routes {
            for (alias, input) in [(&r.from, true), (&r.to, false)] {
                let name = binding(config, alias);
                let registered = if config.virtual_devices.iter().any(|d| d.name == name) {
                    self.publication.contains_key(name)
                } else {
                    endpoint(&self.devices, name, input)
                        .is_ok_and(|e| self.publication.values().any(|u| e["uid"] == *u))
                };
                ensure!(
                    !registered,
                    "conflict: 仮想デバイス {alias} のサンプルレートは {} Hz です。音声設定を同じ値にしてください。",
                    self.virtual_sample_rate
                );
            }
        }
        Ok(())
    }

    fn virtual_outputs(&self, config: &Config) -> std::collections::BTreeMap<String, String> {
        config
            .routes
            .iter()
            .filter_map(|r| {
                let name = binding(config, &r.to);
                if config.virtual_devices.iter().any(|v| v.name == name) {
                    // Keep unresolved references visible but non-editable.
                    // pinned() separately requires their published UID.
                    return Some((r.to.clone(), name.to_owned()));
                }
                let uid = endpoint(&self.devices, name, false).ok()?["uid"].as_str()?;
                let id = self.publication.iter().find(|(_, u)| *u == uid)?.0;
                Some((r.to.clone(), id.clone()))
            })
            .collect()
    }

    // AudioEngine creates one mixer per output alias. Collapse aliases of a
    // registered UID only in the engine copy, leaving UI, meters and route
    // indices in graph order and physical output settings untouched.
    fn engine_config(&self, available: &Config) -> Result<(Config, Vec<(String, String)>)> {
        let (mut c, pairs) = pinned(available, &self.devices, &self.publication)?;
        let ids = self.virtual_outputs(available);
        let mut destinations = std::collections::BTreeMap::new();
        for route in &mut c.routes {
            let Some(id) = ids.get(&route.to) else {
                continue;
            };
            let output = destinations.entry(id).or_insert_with(|| route.to.clone());
            ensure!(
                route.to == *output
                    || (!c.output_fx.contains_key(output) && !c.output_fx.contains_key(&route.to)),
                "ambiguous output FX: use one alias for a published device"
            );
            route.to.clone_from(output);
        }
        for (id, alias) in destinations {
            let entry = self
                .virtual_devices
                .iter()
                .find(|v| v["id"] == *id)
                .context("missing registered virtual output")?;
            let d = c
                .devices
                .iter_mut()
                .find(|d| d.name == alias)
                .context("missing output alias")?;
            d.limiter = entry["limiter"] == true;
        }
        Ok((c, pairs))
    }

    fn start_routes(&mut self, available: &Config) -> Result<()> {
        let (c, pairs) = self.engine_config(available)?;
        check_feedback(&self.devices, &pairs)?;
        let ps = if self.uses_policy() {
            self.policy.processors()
        } else {
            json!([])
        };
        let processors = ps.as_array().context("invalid processors")?;
        // A processor can lose its only input to a device change.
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
        let mut controls = crate::provider::RouteControls::new();
        let mut next = std::collections::BTreeMap::new();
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
        let key = json!([
            c,
            processors
                .iter()
                .map(|p| json!([p["uid"], p["monitor"]]))
                .collect::<Vec<_>>()
        ]);
        let changed = self.active != key;
        #[cfg(target_os = "macos")]
        if changed || self.stats["inventory"].as_u64() != Some(self.inventory_generation) {
            use crate::direct_monitor::advertises;
            for (_, to) in &pairs {
                let uid = endpoint(&self.devices, to, false)?["uid"]
                    .as_str()
                    .context("endpoint missing uid")?;
                let id = crate::headphones::output_id(uid).map_err(|e| {
                    if processors.iter().any(|p| p["uid"] == uid) {
                        anyhow::Error::new(FailedControl(uid.into(), e.to_string()))
                    } else {
                        anyhow::anyhow!("{e}")
                    }
                })?;
                if crate::distribution::requires_control(uid)
                    || advertises(id, u32::from_be_bytes(*b"ac01"))
                {
                    if !processors.iter().any(|p| p["uid"] == uid)
                        || crate::provider::control_device(uid) != Some(id)
                    {
                        return Err(FailedControl(
                            uid.into(),
                            "processor_required: missing assignment or unexpected HAL owner".into(),
                        )
                        .into());
                    }
                }
            }
        }
        let plan = validate_pinned_config(c).map_err(|e| anyhow::anyhow!(e.join("; ")))?;
        for p in processors {
            let uid = p["uid"].as_str().context("missing processor UID")?;
            let device = p["device"].as_str().context("missing processor endpoint")?;
            let actual = endpoint(&self.devices, device, false)?;
            let id = actual["id"].as_str().context("missing device ID")?;
            let failure =
                |msg: &str| FailedControl(actual["uid"].as_str().unwrap_or(uid).into(), msg.into());
            if actual["uid"] != uid || next.contains_key(uid) {
                return Err(failure("processor endpoint mismatch").into());
            }
            #[cfg(target_os = "macos")]
            if self.control.get(uid).is_some_and(|c| c.occupied(uid)) && !self.provider.owns(uid) {
                return Err(failure("controller_busy").into());
            }
            self.provider
                .apply(uid, &p["params"])
                .map_err(|e| failure(&e))?;
            let binding = self
                .provider
                .route(uid, p["monitor"] == "shared")
                .ok_or_else(|| failure("lease_lost"))?;
            controls.insert(format!("id:{id}"), binding);
            next.insert(uid.to_owned(), p.clone());
        }
        #[cfg(target_os = "macos")]
        if watch.is_some() {
            self.jack.watch(watch.as_deref())?;
        }

        if let Some(engine) = self.engine.as_mut() {
            if changed || engine.lease_endpoint != controls {
                engine.apply_plan(plan, controls)?
            } else if self.inventory_generation != self.stats["inventory"].as_u64().unwrap_or(0) {
                engine.refresh_devices(false)?;
            }
        } else {
            let resolved = crate::audio::resolve_plan(&plan)?;
            self.engine = Some(AudioEngine::new(plan, resolved, controls)?);
        }
        #[cfg(target_os = "macos")]
        if watch.is_none() {
            self.jack.watch(None)?;
        }
        self.stats["inventory"] = json!(self.inventory_generation);
        self.active = key;
        self.processors = next;
        self.retain_control();
        if let Some(uid) = self.processors.keys().find(|uid| !self.provider.owns(uid)) {
            return Err(FailedControl(uid.clone(), "lease_lost".into()).into());
        }
        GATE.store(OPEN, Ordering::Release);
        Ok(())
    }
    // Drop both directions of a failed processor. Never patch its source
    // straight into a destination, or remove an unrelated route to that mix.
    fn without_processor(&mut self, config: &Config, failed: &str, reason: &str) -> Result<Config> {
        let mut reduced = config.clone();
        reduced.routes.clear();
        let mut excluded = BTreeSet::new();
        let mut pairs = Vec::new();
        let mut indices = Vec::new();
        let mut controls = BTreeSet::new();
        let processors = self.policy.processors();
        for (i, r) in config.routes.iter().enumerate() {
            if !self.reasons[i].is_null() {
                continue;
            }
            let mut single = config.clone();
            single.routes = vec![r.clone()];
            let (_, mut one) = pinned(&single, &self.devices, &self.publication)?;
            let pair = one.pop().context("missing processor endpoints")?;
            for (id, input) in [(&pair.0, true), (&pair.1, false)] {
                let uid = &endpoint(&self.devices, &format!("id:{id}"), input)?["uid"];
                if uid == failed {
                    excluded.insert(i);
                }
                if self.uses_policy()
                    && processors
                        .as_array()
                        .is_some_and(|ps| ps.iter().any(|p| p["uid"] == *uid))
                {
                    controls.insert(id.clone());
                }
            }
            indices.push(i);
            pairs.push(pair);
        }
        ensure!(!excluded.is_empty(), "{reason}");
        let controls = controls.iter().map(String::as_str).collect::<Vec<_>>();
        exclude_orphan_returns(&mut excluded, &indices, &pairs, &controls);
        for i in indices {
            if excluded.contains(&i) {
                self.reasons[i] = json!({"code":"stream_unavailable","message":reason});
            } else {
                reduced.routes.push(config.routes[i].clone());
            }
        }
        Ok(reduced)
    }
    fn tick(&mut self, slow: bool) {
        #[cfg(feature = "route-profile")]
        let _timer = crate::audio::route_profile::timer("tick");
        for host in self.services.selections() {
            host.renew_due();
        }
        if self
            .engine
            .as_ref()
            .is_some_and(|e| matches!(e.state(), crate::audio::EngineState::FatalError))
        {
            self.stop_audio();
            self.error = Some("audio engine failed".into());
            self.change("engine.failed");
        }
        if self.processors.keys().any(|uid| !self.provider.owns(uid)) {
            self.reconcile();
            self.change("provider.lost");
        }
        #[cfg(target_os = "macos")]
        let mut refreshed = Instant::now();
        if let Some(engine) = &mut self.engine {
            engine.collect_retired();
            #[cfg(target_os = "macos")]
            {
                engine.refresh_inline();
                refreshed = Instant::now();
            }
            if slow {
                engine.retry_failed_fx();
                #[cfg(target_os = "macos")]
                {
                    #[cfg(feature = "route-profile")]
                    let _timer = crate::audio::route_profile::timer("monitors");
                    engine.poll_monitors()
                };
                let bank = engine.meter_bank();
                Self::collect_route_stats(&mut self.stats, bank, true);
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
            // HAL inventory and service polling can each take hundreds of
            // milliseconds under contention. Re-query *both* ownership and
            // parameters between long steps instead of extending the 400ms
            // lease or letting a slow poll force repeated HAL handovers.
            #[cfg(target_os = "macos")]
            let mut check = |c: &mut Self| {
                if refreshed.elapsed() >= Duration::from_millis(100)
                    && let Some(engine) = &mut c.engine
                {
                    engine.refresh_inline();
                    refreshed = Instant::now();
                }
            };
            #[cfg(target_os = "macos")]
            check(self);
            {
                #[cfg(feature = "route-profile")]
                let _timer = crate::audio::route_profile::timer("services");
                services::reconcile(self)
            };
            #[cfg(target_os = "macos")]
            check(self);
            self.refresh();
            #[cfg(target_os = "macos")]
            {
                check(self);
                {
                    #[cfg(feature = "route-profile")]
                    let _timer = crate::audio::route_profile::timer("sync");
                    self.sync_control(true)
                };
                check(self);
            }
        }
    }
    fn effective_snapshot(&self) -> Value {
        let mut snap = self.policy.snapshot().clone();
        snap["static_graph"] = json!(self.policy.static_graph());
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
            }
        }
        let refs = snap["graph"]["virtual_devices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v["name"].as_str())
            .map(|id| {
                let mut entry = self
                    .virtual_devices
                    .iter()
                    .find(|d| d["id"] == id)
                    .cloned()
                    .unwrap_or_else(|| json!({"id":id, "missing":true}));
                entry["uid"] = json!(self.publication.get(id));
                entry
            })
            .collect::<Vec<_>>();
        snap["virtual_refs"] = json!(refs);
        snap
    }
    // Runtime indices omit unresolved graph routes. Project once for all clients.
    fn displayed_reasons(&self, disabled: &[usize]) -> Vec<Value> {
        let mut reasons = self.reasons.clone();
        for (index, reason) in reasons.iter_mut().filter(|r| r.is_null()).enumerate() {
            if disabled.contains(&index) {
                *reason = json!({"code":"stream_unavailable"});
            }
        }
        reasons
    }
    fn status(&self) -> Value {
        let runtime = self
            .engine
            .as_ref()
            .map(|e| e.runtime_snapshot())
            .unwrap_or_else(|| crate::RuntimeSnapshot {
                state: crate::RuntimeState::Stopped,
                ..Default::default()
            });
        let reasons = self.displayed_reasons(&runtime.disabled_route_indices);
        let outputs = self
            .config()
            .map(|c| self.virtual_outputs(&c))
            .unwrap_or_default();
        json!({"running":true,"virtual_outputs":outputs,"virtual_sample_rate":self.virtual_sample_rate,"virtual_devices":self.virtual_devices,"virtual_restore_error":self.stats["virtual_restore_error"],"snapshot":self.effective_snapshot(),"has_draft":self.draft.is_some(),"graph":self.graph(),"error":self.error,"runtime":runtime,"monitor":self.engine.as_ref().map(|e|e.meter_bank().monitor_label().trim()),"panic":blocked_panic(),"paused":self.safety.paused,"muted":self.safety.muted,"route_reasons":reasons,"cursor":self.cursor,"inventory_generation":self.inventory_generation,"provider_healthy":self.provider.healthy()})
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
                && p["uid"].as_str().is_some_and(|uid| self.provider.owns(uid)
                    && self
                        .processors
                        .get(uid)
                        .is_some_and(|row| row["id"] == p["id"]))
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
    fn check_registry_root(&self, saved: &Value) -> Result<()> {
        if saved["entries"]
            .as_object()
            .is_some_and(|entries| !entries.is_empty())
        {
            let owner = saved["published"]["root"]
                .as_str()
                .context("missing virtual registry root")?;
            ensure!(
                Path::new(owner) == self.root.canonicalize()?,
                "conflict: 仮想デバイスは別の設定フォルダ（{owner}）に登録されています。編集するにはそのフォルダに切り替えてください。"
            );
        }
        Ok(())
    }
    fn sync_private_buses(&self) {
        #[cfg(target_os = "macos")]
        crate::devices::private_buses(
            self.virtual_devices
                .iter()
                .filter(|d| d["published"] == false)
                .filter_map(|d| d["uid"].as_str().map(str::to_owned))
                .chain(crate::direct_monitor::managed_uids())
                .collect(),
            crate::direct_monitor::device_id,
        );
    }
    fn restore_virtuals(
        &mut self,
        publish: impl FnOnce(
            &crate::virtual_devices::Registry,
            &crate::validate::ValidatedConfig,
        ) -> Result<()>,
    ) -> Result<()> {
        self.publication.clear();
        self.virtual_devices.clear();
        self.sync_private_buses();
        self.virtual_sample_rate = crate::config::DEFAULT_SAMPLE_RATE;
        // A pending intent must win over automatic restoration. Never publish
        // a stale registry between a HAL commit and file reconciliation.
        if let Some(mut journal) = publication::Journal::load(&self.dir, &self.root)? {
            let (registry, plan) = journal.plan(&self.dir)?;
            let (before, after) = journal.policy();
            let current = publication::read(&self.dir.join("accepted.json"))?;
            ensure!(
                current.as_deref() == before || current.as_deref() == after,
                "conflict: accepted policy changed"
            );
            let base = current.as_deref();
            let (prepared, bytes) = self.policy.prepare_virtuals(journal.source()?, base)?;
            ensure!(
                bytes.as_deref() == after,
                "conflict: recovered policy differs from intent"
            );
            let entries = registry.published_entries(&plan.config)?;
            publish(&registry, &plan)?;
            journal.finish(&self.dir, &self.root)?;
            self.policy = prepared;
            self.publication = virtual_devices::published_ids(&self.dir, &self.root)?;
            self.virtual_devices = entries;
            self.sync_private_buses();
            self.virtual_sample_rate = plan.config.engine.sample_rate;
            return Ok(());
        }
        let path = self.dir.join("virtual-registry.json");
        if !path.try_exists()? {
            return Ok(());
        }
        let saved: Value = serde_json::from_slice(&fs::read(path)?)?;
        self.check_registry_root(&saved)?;
        let Some(published) = saved.get("published") else {
            return Ok(());
        };
        if published["root"] != json!(self.root.canonicalize()?) {
            return Ok(());
        }
        let config: Config = serde_json::from_value(published["config"].clone())?;
        let registry = virtual_devices::Registry::read(&self.dir, saved)?;
        let plan = validate_config(config).map_err(|e| anyhow::anyhow!(e.join("; ")))?;
        self.virtual_devices = registry.published_entries(&plan.config)?;
        self.sync_private_buses();
        self.virtual_sample_rate = plan.config.engine.sample_rate;
        let ids = virtual_devices::published_ids(&self.dir, &self.root)?;
        // Restore only accepted channel counts and IDs. The on-disk source
        // may contain drafts that have never been published.
        let file = File {
            engine: plan.config.engine.clone(),
            virtual_devices: serde_json::from_value(json!(self.virtual_devices))?,
        };
        self.policy
            .accept_virtuals(&toml::to_string(&file)?)
            .map_err(anyhow::Error::msg)?;
        publish(&registry, &plan)?;
        self.publication = ids;
        Ok(())
    }
    fn restore_registered_devices(&mut self) {
        self.stats["virtual_restore_error"] = Value::Null;
        if let Err(e) = self.restore_virtuals(|registry, plan| {
            virtual_devices::begin(registry, plan)?.commit();
            Ok(())
        }) {
            tracing::warn!("virtual device restore failed: {e:#}");
            self.stats["virtual_restore_error"] = json!(e.to_string());
        }
    }
    fn virtuals(&mut self, op: &str, a: &Value) -> Result<Value> {
        let result = self.edit_virtuals(op, a, |registry, plan| {
            let change = virtual_devices::begin(registry, plan)?;
            Ok(move || change.commit())
        });
        if let Err(error) = &result
            && publication::pending(&self.dir).unwrap_or(true)
        {
            self.stats["virtual_restore_error"] = json!(error.to_string());
            self.publication.clear();
            self.stop_audio();
        }
        let result = result?;
        if !matches!(op, "virtual.list" | "virtual.show" | "virtual.plan") {
            self.refresh();
        }
        Ok(result)
    }
    // Detach only this router's sends. The normal graph transition drains
    // retired engine callbacks; no registration or driver table is removed.
    fn disconnect_virtual(&mut self, a: &Value) -> Result<Value> {
        let id = a["id"].as_str().context("expected virtual id")?;
        let uid = a["uid"].as_str().context("expected virtual UID")?;
        ensure!(
            self.publication.get(id).is_some_and(|u| u == uid)
                && virtual_devices::published_ids(&self.dir, &self.root)?
                    .get(id)
                    .is_some_and(|u| u == uid),
            "conflict: virtual device was replaced"
        );
        let config = self.config()?;
        let outputs = self.virtual_outputs(&config);
        let mut graph = self.graph().clone();
        let routes = graph["routes"].as_array_mut().context("expected routes")?;
        let before = routes.len();
        routes.retain(|route| {
            !route["to"]
                .as_str()
                .and_then(|alias| outputs.get(alias))
                .is_some_and(|target| target == id)
        });
        let removed = before - routes.len();
        if removed > 0 {
            let mut args = json!({"graph":graph});
            for field in ["inventory_generation", "selection_generation"] {
                if let Some(value) = a.get(field) {
                    args[field] = value.clone();
                }
            }
            self.execute_edit("graph.apply", &args, None, true)?;
        }
        Ok(json!({"id":id,"uid":uid,"disconnected":removed,"registered":true}))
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
        let id = a["id"].as_str().unwrap_or("");
        if op == "virtual.list" {
            return Ok(json!(self.virtual_devices));
        }
        if op == "virtual.show" {
            return self
                .virtual_devices
                .iter()
                .find(|d| d["id"] == id)
                .cloned()
                .context("device missing");
        }
        ensure!(
            !publication::pending(&self.dir)?,
            "conflict: unfinished virtual publication; resolve conflicts and restart"
        );
        let path = self.root.join("virtual.toml");
        let regpath = self.dir.join("virtual-registry.json");
        let original = if path.try_exists()? {
            Some(fs::read_to_string(&path)?)
        } else {
            None
        };
        let mut file: File = toml::from_str(original.as_deref().unwrap_or(""))?;
        let old_registry = match fs::read(&regpath) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let mut published_engine = crate::config::EngineConfig::default();
        let mut registry: virtual_devices::Registry = if let Some(bytes) = &old_registry {
            let saved: Value = serde_json::from_slice(bytes)?;
            self.check_registry_root(&saved)?;
            if saved["published"]["root"] == json!(self.root.canonicalize()?) {
                published_engine =
                    serde_json::from_value(saved["published"]["config"]["engine"].clone())?;
            }
            virtual_devices::Registry::read(&self.dir, saved)?
        } else {
            ensure!(
                self.virtual_devices.is_empty(),
                "conflict: virtual registry missing"
            );
            Default::default()
        };
        let devices = &mut file.virtual_devices;
        let index = devices.iter().position(|d| d.id == id);
        if !matches!(op, "virtual.publish" | "virtual.plan") {
            let current: Vec<_> = devices
                .iter()
                .map(|d| {
                    let mut row = registry.describe(&d.id, &d.device);
                    row["limiter"] = json!(d.limiter);
                    row
                })
                .collect();
            ensure!(
                file.engine == published_engine && current == self.virtual_devices,
                "conflict: unpublished virtual.toml edits. Review and run virtual publish first"
            );
        }
        let hash = {
            use sha2::{Digest, Sha256};
            format!(
                "sha256:{:x}",
                Sha256::digest(original.as_deref().unwrap_or_default().as_bytes())
            )
        };
        if op == "virtual.publish"
            && let Some(expected) = a.get("hash")
        {
            ensure!(
                *expected == hash,
                "conflict: virtual.toml changed since preview"
            );
        }
        if op == "virtual.rate" {
            file.engine.sample_rate = a["sample_rate"]
                .as_u64()
                .context("expected sample_rate")?
                .try_into()?;
        }
        ensure!(
            matches!(file.engine.sample_rate, 44100 | 48000),
            "expected virtual sample rate 44100 or 48000"
        );
        if matches!(op, "virtual.create" | "virtual.update" | "virtual.remove") {
            ensure!(!id.is_empty(), "expected logical id");
            if op == "virtual.create" {
                ensure!(index.is_none(), "already exists");
                devices.push(Entry {
                    id: id.into(),
                    limiter: false,
                    device: crate::config::VirtualDeviceConfig {
                        name: id.into(),
                        channels: 2,
                        low_latency: true,
                        input_only: false,
                        published: true,
                    },
                })
            }
            let i = if op == "virtual.create" {
                devices.len() - 1
            } else {
                index.context("device missing")?
            };
            if let Some(expected) = a.get("uid") {
                ensure!(
                    expected.is_string()
                        && self
                            .virtual_devices
                            .iter()
                            .any(|d| d["id"] == id && d["uid"] == *expected),
                    "conflict: virtual device was replaced"
                );
            }
            if op == "virtual.remove" {
                devices.remove(i);
            } else {
                if let Some(v) = a.get("limiter") {
                    devices[i].limiter = v.as_bool().context("expected limiter")?;
                }
                let d = &mut devices[i].device;
                if let Some(v) = a.get("channels") {
                    d.channels = v.as_u64().context("expected channels")?.try_into()?
                }
                if let Some(v) = a.get("name") {
                    d.name = v.as_str().context("expected name")?.into()
                }
                if let Some(v) = a.get("published") {
                    d.published = v.as_bool().context("expected published")?;
                }
                if let Some(v) = a.get("input_only") {
                    d.input_only = v.as_bool().context("expected input_only")?
                }
                if let Some(v) = a.get("low_latency") {
                    d.low_latency = v.as_bool().context("expected low_latency")?
                }
            }
        }
        let previous_registry = registry.clone();
        registry.reconcile_file(devices)?;
        let mut affected = previous_registry.removed_uids(&registry);
        for old in &self.virtual_devices {
            if file.engine.sample_rate != published_engine.sample_rate
                || devices.iter().any(|d| {
                    old["id"] == d.id
                        && (old["channels"] != d.device.channels
                            || (old["input_only"] == true) != d.device.input_only)
                })
            {
                affected.push(old["uid"].as_str().context("missing UID")?.to_owned());
            }
        }
        let allowed = providers::check_removal(self, affected.iter().map(String::as_str));
        let plan = validate_config(Config {
            engine: file.engine.clone(),
            devices: vec![],
            routes: vec![],
            output_fx: Default::default(),
            virtual_devices: devices.iter().map(|d| d.device.clone()).collect(),
        })
        .map_err(|e| anyhow::anyhow!(e.join("; ")))?;
        let entries = registry.published_entries(&plan.config)?;
        // A limiter is host DSP. Keep running HAL devices and live drafts
        // intact when the accepted hardware configuration did not change.
        let dsp_only = self.stats["virtual_restore_error"].is_null()
            && (op == "virtual.update" || entries != self.virtual_devices)
            && file.engine == published_engine
            && entries.len() == self.virtual_devices.len()
            && entries
                .iter()
                .zip(&self.virtual_devices)
                .all(|(next, old)| {
                    [
                        "id",
                        "uid",
                        "name",
                        "channels",
                        "low_latency",
                        "input_only",
                        "published",
                    ]
                    .iter()
                    .all(|&k| next[k] == old[k])
                });
        // Republishing HAL can invalidate endpoint identities through an inventory
        // change. Refuse before writing files, including when previewing a plan.
        let allowed = allowed.and_then(|_| {
            ensure!(
                dsp_only || self.draft.is_none(),
                "conflict: apply or discard the pending routing draft first"
            );
            Ok(())
        });
        if op == "virtual.plan" {
            // A preview does not reserve UUIDs for newly added entries.
            let mut preview = entries.clone();
            for entry in &mut preview {
                if !self.virtual_devices.iter().any(|v| v["id"] == entry["id"]) {
                    entry["uid"] = Value::Null;
                }
            }
            return Ok(
                json!({"sample_rate":file.engine.sample_rate,"virtual_devices":preview,
                "hash":hash,"changed":entries!=self.virtual_devices || file.engine!=published_engine,
                "blocked_reason":allowed.err().map(|e|e.to_string())}),
            );
        }
        allowed?;
        let next = if op == "virtual.publish" {
            original.clone().context("virtual.toml is missing")?
        } else {
            toml::to_string(&file)?
        };
        // Commit the exact accepted publication together with the UUIDs.
        // Pending edits to virtual.toml are never auto-published on restart.
        let mut saved = json!(registry);
        saved["published"] = json!({"root": self.root.canonicalize()?, "config":plan.config});
        let accepted = publication::read(&self.dir.join("accepted.json"))?;
        let (prepared, proposed) = self.policy.prepare_virtuals(&next, accepted.as_deref())?;
        let mut journal = publication::Journal::prepare(
            &self.dir,
            &self.root,
            self.publication_request.as_deref(),
            dsp_only,
            (original, next),
            (old_registry, serde_json::to_string(&saved)?),
            (accepted, proposed),
        )?;
        let (guarded, checked) = journal.plan(&self.dir)?;
        if journal.hardware() {
            match publish(&guarded, &checked) {
                Ok(commit) => commit(),
                Err(error) => {
                    if !guarded.write_attempted.get() {
                        journal.cancel_before_hal(&self.dir, &self.root)?;
                    }
                    return Err(error);
                }
            }
        }
        // After HAL accepted the UUIDs, roll forward only. A rollback here
        // would race external edits and could erase another writer's changes.
        journal.finish(&self.dir, &self.root)?;
        let ids = virtual_devices::published_ids(&self.dir, &self.root)?;
        self.policy = prepared;
        self.publication = ids;
        self.virtual_devices = entries;
        self.sync_private_buses();
        self.virtual_sample_rate = file.engine.sample_rate;
        self.stats["virtual_restore_error"] = Value::Null;
        if !dsp_only {
            self.refresh_overlay();
        }
        self.reconcile();
        self.change(op);
        Ok(json!(self.virtual_devices))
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
        Self::snapshot_topology(self.policy.snapshot())
    }
    fn snapshot_topology(s: &Value) -> Value {
        let routes: Vec<_> = s["routes"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(n, r)| {
                json!([
                    r["id"],
                    r["from"],
                    r["to"],
                    r["from_channels"],
                    r["to_channels"],
                    r["bindings"],
                    s["graph"]["routes"][n]["composite"]["id"],
                    s["graph"]["routes"][n]["composite"]["definition"]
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
            s["graph"]["devices"],
            s["graph"]["virtual_devices"],
            s["graph"]["output_fx"].as_object().map(|map| map
                .iter()
                .map(|(alias, fx)| json!([alias, fx["id"], fx["definition"]]))
                .collect::<Vec<_>>()),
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
        Self::refresh_bindings(self.manual.as_mut().unwrap(), self.policy.snapshot());
    }
    fn refresh_bindings(manual: &mut Value, s: &Value) {
        let nodes = manual["node_patch"] == true;
        if !nodes {
            if let Some(outputs) = s["graph"].get("output_fx") {
                manual["output_fx"] = outputs.clone();
            } else {
                manual.as_object_mut().unwrap().remove("output_fx");
            }
        }
        for r in manual["routes"].as_array_mut().unwrap() {
            if !nodes && let Some(shared) = r["shared_from"].as_str() {
                if let Some(i) = s["routes"].as_array().and_then(|rows| {
                    rows.iter()
                        .position(|row| row["id"] == shared && row["from"] == r["from"])
                }) && let Some(fx) = s["graph"]["routes"][i].get("composite")
                {
                    r["composite"] = fx.clone();
                } else {
                    // Detaching a shared processor must never expose the dry microphone.
                    r["mute"] = json!(true);
                }
                continue;
            }
            if let Some((n, original)) = s["routes"]
                .as_array()
                .and_then(|list| list.iter().enumerate().find(|(_, v)| v["id"] == r["id"]))
            {
                if !nodes {
                    if let Some(fx) = s["graph"]["routes"][n].get("composite") {
                        r["composite"] = fx.clone();
                    } else {
                        r.as_object_mut().unwrap().remove("composite");
                    }
                }
                if original["bindings"]["mute"].is_string() {
                    r["mute"] = original["mute"].clone();
                }
                if let Some(nodes) = r.get_mut("nodes").and_then(Value::as_array_mut) {
                    for node in nodes {
                        if let Some(k) = original["bindings"]["nodes"]
                            .get(node["id"].as_str().unwrap_or(""))
                            .and_then(Value::as_str)
                        {
                            node["gain_db"] = s["params"][k].clone();
                        }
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
        self.prepare_wiring(graph, false)
    }
    fn prepare_wiring(&self, graph: &mut Value, editing_nodes: bool) -> Result<Option<Value>> {
        let snap = self.policy.snapshot();
        let nodes = editing_nodes
            || self.graph()["node_patch"] == true
            || (self.uses_policy() && snap["node_patch"] == true);
        if nodes {
            graph["node_patch"] = json!(true);
        }
        if !editing_nodes
            && (self.graph()["output_fx"].is_object()
                || self.uses_policy() && snap["preset"].is_string())
        {
            ensure!(
                graph["output_fx"] == self.graph()["output_fx"],
                "conflict: use composite.apply for output FX"
            );
        }
        // A declared processor can own the menu with no live send.
        // Only a send present in the preset graph constrains cable edits.
        let has_send = |p: &Value| {
            snap["routes"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|r| r["to"] == p["device"]))
        };
        let managed = self.uses_policy()
            && snap["processors"]
                .as_array()
                .is_some_and(|p| p.iter().any(has_send));
        let g: Config = serde_json::from_value(graph.clone())?;
        self.check_virtual_rate(&g)?;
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
        // Keep the policy binding through cable edits, including when a
        // referenced mix is waiting for its processor to reconnect.
        let references_virtual = self.uses_policy()
            && snap["graph"]["virtual_devices"]
                .as_array()
                .is_some_and(|v| !v.is_empty());
        let has_composite = self.uses_policy()
            && (snap["graph"]["output_fx"].is_object()
                || snap["fx"].is_object()
                || snap["graph"]["routes"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|r| r["composite"].is_object())));
        if (!managed
            && !references_virtual
            && !has_composite
            && !(nodes && self.uses_policy() && snap["preset"].is_string()))
            || (g.routes.is_empty() && (managed || g.virtual_devices.is_empty()))
        {
            return Ok(None);
        }
        if references_virtual {
            let original: Config = serde_json::from_value(snap["graph"].clone())?;
            ensure!(
                original
                    .virtual_devices
                    .iter()
                    .all(|v| g.virtual_devices.contains(v)),
                "conflict: retain virtual references or explicitly clear the graph"
            );
        }
        let base = snap["routes"].as_array().context("missing base routes")?;
        let mut matched = BTreeSet::new();
        let routes = graph["routes"].as_array_mut().unwrap();
        for (i, r) in routes.iter_mut().enumerate() {
            if let Some((n, orig)) = base.iter().enumerate().find(|(n, o)| {
                !matched.contains(n)
                    && o["from"] == r["from"]
                    && o["to"] == r["to"]
                    && (nodes || r["composite"] == snap["graph"]["routes"][*n]["composite"])
            }) {
                matched.insert(n);
                ensure!(
                    !orig["bindings"]["mute"].is_string()
                        || snap["graph"]["routes"][n]["mute"] == r["mute"],
                    "conflict: use route.set for bound mute"
                );
                ensure!(
                    editing_nodes
                        || !orig["bindings"]["nodes"].is_object()
                        || snap["graph"]["routes"][n]["nodes"] == r["nodes"],
                    "conflict: edit bound devices in the patchbay"
                );
                r["id"] = orig["id"].clone();
                r["bindings"] = orig["bindings"].clone();
                if !nodes && let Some(origin) = orig.get("shared_from") {
                    r["shared_from"] = origin.clone();
                }
            } else {
                ensure!(
                    !base.iter().enumerate().any(|(n, o)| !matched.contains(&n)
                        && o["from"] == r["from"]
                        && o["to"] == r["to"]
                        && snap["graph"]["routes"][n]["composite"].is_object()),
                    "conflict: composite mismatch"
                );
                if !nodes && let Some(fx) = r.get("composite") {
                    let origin = base
                        .iter()
                        .enumerate()
                        .find(|(n, orig)| {
                            orig["from"] == r["from"]
                                && snap["graph"]["routes"][*n].get("composite") == Some(fx)
                        })
                        .context("conflict: unknown shared input FX")?;
                    r["shared_from"] = origin.1["id"].clone();
                }
                let mut id = format!("edit:{i}");
                while base.iter().any(|r| r["id"] == id) {
                    id.push('_');
                }
                r["id"] = json!(id);
            }
        }
        for p in snap["processors"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| has_send(p))
        {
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
    // Change bound route levels on an isolated policy copy. Reject any preset
    // that re-routes audio as a side effect of changing a gain parameter.
    fn node_policy(&self, graph: &Value) -> Result<Option<Policy>> {
        let mut changes = json!({});
        let rows = graph["routes"].as_array().context("missing node routes")?;
        for r in rows {
            for node in r["nodes"].as_array().into_iter().flatten() {
                if let Some(k) = r["bindings"]["nodes"]
                    .get(node["id"].as_str().context("missing device id")?)
                    .and_then(Value::as_str)
                {
                    if let Some(value) = changes.get(k) {
                        ensure!(value == &node["gain_db"], "conflict: shared gain {k}");
                    }
                    changes[k] = node["gain_db"].clone();
                }
            }
        }
        let old = self.policy.snapshot();
        changes
            .as_object_mut()
            .unwrap()
            .retain(|k, v| v.as_f64() != old["params"][k].as_f64());
        if changes == json!({}) {
            return Ok(None);
        }
        let mut policy = self.policy.clone();
        policy
            .call("param.set", &json!({"set":changes}))
            .map_err(anyhow::Error::msg)?;
        let next = policy.snapshot();
        ensure!(
            Self::snapshot_topology(next) == self.topology(),
            "conflict: gain changed preset topology"
        );
        for (k, value) in changes.as_object().unwrap() {
            ensure!(
                next["params"][k].as_f64() == value.as_f64(),
                "conflict: unsupported level for {k}"
            );
        }
        Ok(Some(policy))
    }
    fn command(&mut self, op: &str, a: &Value) -> Result<Value> {
        self.command_checked(op, a, None)
    }
    fn command_checked(&mut self, op: &str, a: &Value, expected: Option<&Value>) -> Result<Value> {
        self.execute_edit(op, a, expected, false)
    }
    // Only disconnect_virtual may drop sends to an explicitly verified UID.
    // An IPC argument must never be able to set this flag.
    fn execute_edit(
        &mut self,
        op: &str,
        a: &Value,
        expected: Option<&Value>,
        disconnecting: bool,
    ) -> Result<Value> {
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
                "param.get" | "param.set" | "param.reset" | "live.reset" | "scene.save"
                | "scene.param_clear" => {
                    anyhow::bail!("conflict: manual graph active; select a preset or scene first")
                }
                _ => (),
            }
        }
        let id = a["id"].as_str().unwrap_or("");
        // Check again when executing a plan. Device hotplug need not change revision.
        if matches!(
            op,
            "route.add" | "route.remove" | "graph.apply" | "composite.apply"
        ) {
            ensure!(
                self.draft.is_none(),
                "conflict: apply or discard the pending routing draft first"
            );
        }
        if matches!(
            op,
            "composite.apply"
                | "graph.apply"
                | "route.add"
                | "route.remove"
                | "route.set"
                | "route.draft_add"
        ) {
            ensure!(
                a.get("inventory_generation")
                    .is_none_or(|g| g.as_u64() == Some(self.inventory_generation)),
                "conflict: stale inventory"
            );
            ensure!(
                a.get("selection_generation").is_none_or(
                    |g| g.is_u64() && g == &self.policy.snapshot()["selection_generation"]
                ),
                "conflict: stale selection"
            );
        }
        let editing_nodes = op == "graph.apply" && a["node_patch"] == true;
        if editing_nodes {
            ensure!(
                a["inventory_generation"].is_u64()
                    && (!self.uses_policy()
                        || a["selection_generation"]
                            == self.policy.snapshot()["selection_generation"]),
                "conflict: refresh patchbay before applying"
            );
        }
        if op == "graph.apply" && !disconnecting && !editing_nodes {
            // A full replacement from an older editor must never flatten a
            // processed branch. Explicit route.remove remains available.
            let rows = a["graph"]["routes"].as_array();
            for old in self.graph()["routes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|r| r["composite"].is_object())
            {
                ensure!(
                    rows.is_some_and(|rows| rows.iter().any(|r| r["from"] == old["from"]
                        && r["to"] == old["to"]
                        && r["composite"] == old["composite"])),
                    "conflict: retain input FX or explicitly remove its route"
                );
            }
        }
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
                self.prepare_wiring(&mut graph, editing_nodes)?;
                if editing_nodes {
                    self.node_policy(&graph)?;
                }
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
                shutdown();
                self.stop_audio();
                return Ok(json!({"running":false}));
            }
            "status" | "doctor" => return Ok(self.status()),
            "schema" | "capabilities" => return Ok(schema()),
            "composite.inspect" | "composite.validate" | "instance.set" | "instance.reset"
            | "publication.bind" => return self.effect_command(op, a),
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
            "engine.pause" | "engine.resume" | "mic.mute" | "mic.unmute" => {
                let mut next = self.safety.clone();
                match op {
                    "engine.pause" => next.paused = true,
                    "engine.resume" => next.paused = false,
                    "mic.mute" => next.muted = true,
                    "mic.unmute" => next.muted = false,
                    _ => unreachable!(),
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
                self.stop_audio();
                self.manual = None;
                self.overlay = None;
                self.draft = None;
                self.safety.paused = true;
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
                self.restore_registered_devices();
                self.policy
                    .inventory(&self.devices)
                    .map_err(anyhow::Error::msg)?;
                self.stop_audio();
                self.safety.paused = true;
            }
            #[cfg(target_os = "macos")]
            "device.publish" => {
                let uid = a["uid"].as_str().context("uid")?;
                let on = a["published"].as_bool().context("published")?;
                self.sync_private_buses();
                crate::direct_monitor::publish(uid, on)?;
                self.change(op);
                return Ok(json!({"uid":uid,"published":on}));
            }
            "device.list" => return Ok(self.devices.clone()),
            "device.show" => {
                return Ok(self.devices["all"]
                    .as_array()
                    .and_then(|v| v.iter().find(|d| d["id"] == id))
                    .context("unknown device")?
                    .clone());
            }
            "provider.ui_status" | "provider.open_ui" => return providers::ui(self, op, a),
            #[cfg(target_os = "macos")]
            "provider.control_status"
            | "provider.control_set"
            | "provider.control_save"
            | "provider.control_reset"
            | "provider.control_handoff" => return self.control_command(op, a),
            "provider.list" | "provider.status" => {
                let mut status = json!({"healthy":self.provider.healthy(),"processors":self.processors,"processor":if self.processors.len()==1{self.processors.values().next()}else{None},"supported":cfg!(target_os="macos")});
                if op == "provider.list" {
                    let (providers, discovering) = providers::list(self);
                    status["providers"] = Value::Array(providers);
                    #[cfg(target_os = "macos")]
                    for p in status["providers"].as_array_mut().unwrap() {
                        if let Some(ds) = p["devices"].as_array_mut() {
                            for d in ds {
                                if let Some((_, visible)) = d["uid"]
                                    .as_str()
                                    .and_then(crate::direct_monitor::publication)
                                {
                                    d["published"] = json!(visible);
                                }
                            }
                        }
                    }
                    status["discovering"] = json!(discovering);
                }
                return Ok(status);
            }
            "provider.panel" | "provider.inspect" | "provider.put" | "provider.refresh"
            | "provider.create" | "provider.update" | "provider.remove" | "provider.rename"
            | "provider.stop" => {
                return providers::command(self, op, a);
            }
            "processor.list" if !self.uses_policy() => return Ok(json!([])),
            "driver.status" => {
                #[cfg(target_os = "macos")]
                let available = crate::virtual_devices::installed();
                #[cfg(not(target_os = "macos"))]
                let available = false;
                return Ok(
                    json!({"supported":cfg!(target_os="macos"),"available":available,"protocol":"arv2","install_requires_admin":true,"provider":"VirtualMix","install_url":"https://github.com/gw31415/virtualmix"}),
                );
            }
            "processor.get" => return self.processor(a),
            "processor.open_ui" => {
                let processor = self.processor(a)?;
                let uid = processor["uid"].as_str().context("processor missing uid")?;
                crate::provider::open_ui(id, uid).map_err(anyhow::Error::msg)?;
                return Ok(json!({"opened":id}));
            }
            "metrics" => {
                #[cfg(feature = "route-profile")]
                {
                    let mut stats = self.stats.clone();
                    stats["route_profile"] = crate::audio::route_profile::snapshot();
                    return Ok(stats);
                }
                #[cfg(not(feature = "route-profile"))]
                return Ok(self.stats.clone());
            }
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
            "virtual.disconnect" => return self.disconnect_virtual(a),
            "virtual.plan" | "virtual.rate" | "virtual.show" | "virtual.publish"
            | "virtual.list" | "virtual.create" | "virtual.update" | "virtual.remove" => {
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
                let status = self.status();
                r["reason"] = status["route_reasons"][i].clone();
                r["runtime_error"] = json!(self.error);
                r["active"] = json!(
                    status["runtime"]["state"] == "running"
                        && r["reason"].is_null()
                        && !blocked()
                        && r["mute"] != true
                );
                return Ok(r);
            }
            "composite.apply" => {
                ensure!(
                    self.graph()["node_patch"] != true
                        && self.policy.snapshot()["node_patch"] != true,
                    "ノードの配線画面で編集してください。"
                );
                let mut args = a.clone();
                let i = a["index"].as_u64().context("expected route index")? as usize;
                let rows = self.routes();
                let row = rows.get(i).context("unknown route")?;
                ensure!(
                    row["from"] == a["from"] && row["to"] == a["to"],
                    "conflict: stale route"
                );
                if self.uses_policy() && self.policy.snapshot()["key"].is_string() {
                    let index = self.policy.snapshot()["routes"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .position(|r| r["id"] == row["id"])
                        .context("save the new cable to a scene and apply it before adding FX")?;
                    args["index"] = json!(index);
                    let mut policy = self.policy.clone();
                    policy.call(op, &args).map_err(anyhow::Error::msg)?;
                    if self.overlay.is_some() {
                        let mut graph = self.graph().clone();
                        for route in graph["routes"].as_array().unwrap() {
                            if let Some(shared) = route["shared_from"].as_str() {
                                ensure!(policy.snapshot()["routes"].as_array().unwrap().iter().enumerate().any(|(j,r)|
                                    r["id"]==shared && policy.snapshot()["graph"]["routes"][j]["composite"].is_object()),
                                    "disconnect shared sends before removing the processor");
                            }
                        }
                        Self::refresh_bindings(&mut graph, policy.snapshot());
                        graph_checked(&graph)?;
                        self.manual = Some(graph);
                        self.overlay = Some(Self::snapshot_topology(policy.snapshot()));
                    }
                    self.policy = policy;
                } else {
                    let graph = self
                        .policy
                        .edit_manual_fx(self.effective_snapshot(), &args)?;
                    self.manual = Some(graph);
                }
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
                                    ("route.set", "mute")
                                        | ("engine.set", "buffer_size" | "sample_rate")
                                ),
                                "unknown field"
                            );
                            target[k] = v.clone();
                        }
                    }
                    _ => (),
                }
                ensure!(
                    !g["routes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|r| r.get("gain_db").is_some()),
                    "invalid_request: use a Gain device in nodes"
                );
                let mut graph = graph_checked(&g)?;
                if op == "engine.set" && graph["engine"] == self.graph()["engine"] {
                    return Ok(self.status());
                }
                let mut overlay = self.prepare_wiring(&mut graph, editing_nodes)?;
                // Engine-only changes must not detach form bindings or
                // write a stale copy of a dynamic preset's routing.
                if op == "engine.set"
                    && overlay.is_none()
                    && self.uses_policy()
                    && self.policy.snapshot()["preset"].is_string()
                {
                    let snap = self.policy.snapshot();
                    let mut expected = snap["graph"].clone();
                    expected["engine"] = graph["engine"].clone();
                    if graph_checked(&expected)? == graph {
                        for (route, metadata) in graph["routes"]
                            .as_array_mut()
                            .unwrap()
                            .iter_mut()
                            .zip(snap["routes"].as_array().into_iter().flatten())
                        {
                            for field in ["id", "bindings"] {
                                if let Some(v) = metadata.get(field) {
                                    route[field] = v.clone();
                                }
                            }
                        }
                        overlay = Some(self.topology());
                    }
                }
                if op == "engine.set"
                    && let Some(draft) = &self.draft
                {
                    let mut pending: Config = serde_json::from_value(draft.clone())?;
                    pending.engine = serde_json::from_value(graph["engine"].clone())?;
                    self.check_virtual_rate(&pending)?;
                    validate_config(pending)
                        .map_err(|e| anyhow::anyhow!("conflict: draft: {}", e.join("; ")))?;
                }
                if op == "graph.validate" {
                    return Ok(graph);
                }
                if op == "route.draft_add" {
                    self.draft = Some(graph.clone());
                    self.change(op);
                    return Ok(graph);
                }
                if editing_nodes && let Some(policy) = self.node_policy(&graph)? {
                    self.policy = policy;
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
                let audio_state =
                    |s: &Value| json!([s["key"], s["graph"], s["routes"], s["processors"]]);
                let before = matches!(
                    op,
                    "startup.set"
                        | "settings.edit"
                        | "settings.delete"
                        | "preset.delete"
                        | "role.bind"
                        | "role.unbind"
                        | "scene.save"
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
                            | "settings.edit"
                            | "param.reset"
                            | "scene.param_clear"
                            | "role.bind"
                            | "role.unbind"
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
                if matches!(op, "role.bind" | "role.unbind" | "settings.edit") && self.uses_policy()
                {
                    let mut preview = args.clone();
                    preview["dry_run"] = json!(true);
                    let next = self.policy.call(op, &preview).map_err(anyhow::Error::msg)?;
                    ensure!(
                        next["reason"] != "scene_topology_unavailable"
                            || self.policy.snapshot()["reason"] == "scene_topology_unavailable",
                        "conflict: この変更で保存済みの配線が使えなくなります。別のプリセットに切り替えてから変更し、元の割り当てに戻すと配線を復元できます。"
                    );
                    ensure!(
                        (self.overlay.is_none() && self.draft.is_none())
                            || Self::snapshot_topology(&next) == self.topology(),
                        "conflict: この変更で配線が変わります。下書きを適用または破棄し、配線を保存してプリセットを選び直してください。"
                    );
                }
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
                        | "preset.duplicate"
                ) {
                    self.change(op)
                }
                if matches!(op, "processor.show" | "processor.set" | "processor.reset") {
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
        let key = request["request_id"]
            .as_str()
            .filter(|_| op != "provider.panel")
            .or_else(|| {
                matches!(op, "provider.create")
                    .then(|| request["args"]["request_id"].as_str())
                    .flatten()
            });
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
            ensure!(
                !matches!(
                    op,
                    "composite.apply" | "instance.set" | "instance.reset" | "publication.bind"
                ) || request.get("if_revision").is_some(),
                "conflict: FX and publication edits require if_revision"
            );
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
            if matches!(op, "provider.create")
                && let Some(k) = args.get("request_id")
            {
                ensure!(
                    k.as_str() == key && key.is_some(),
                    "invalid_request: inconsistent request_id"
                );
            }
            self.services.request_id(key);
            self.publication_request = key.map(str::to_owned);
            let result = self.command(op, args);
            self.publication_request = None;
            self.services.request_id(None);
            let result = result?;
            Ok(
                json!({"api_version":1,"ok":true,"revision":self.revision,"inventory_generation":self.inventory_generation,"request_id":key,"data":result,"runtime_error":self.error}),
            )
        })();
        let response=result.unwrap_or_else(|e|{
 let message=format!("{e:#}");let code=["conflict","stale_form","resync_required","unsupported","invalid_request","outcome_unknown","unverified","busy","unavailable","denied"].into_iter().find(|s|message.contains(s)).unwrap_or("operation_failed");
 json!({"ok":false,"api_version":1,"revision":self.revision,"error":{"code":code,"message":message}})
 });
        if let Some(k) = key
            && self.provider_job.is_none()
            && !self.requests.iter().any(|(id, ..)| id == k)
        {
            if self.requests.len() >= 64 {
                self.requests.pop_front();
            }
            let saving = {
                #[cfg(target_os = "macos")]
                {
                    op == "provider.control_save"
                        && self.control.values().any(control::Resident::needs_reply)
                }
                #[cfg(not(target_os = "macos"))]
                {
                    false
                }
            };
            let cached = if self.services.has_job() || saving {
                json!({"ok":false,"api_version":1,"error":{"code":"busy","message":"service operation pending"}})
            } else {
                response.clone()
            };
            self.requests.push_back((k.into(), request.clone(), cached))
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
#[cfg(target_os = "macos")]
pub(crate) fn service_inhibited() -> bool {
    blocked_panic()
        || SHUTDOWN.load(Ordering::Acquire)
        || !crate::status_item::MENU_RUNNING.load(Ordering::Acquire)
        || std::env::var_os("AUDIOROUTER_HOME").is_some()
}
fn blocked_panic() -> bool {
    PANIC.blocked()
}
// Keep one listener available for the panic gate even when HAL blocks the writer.
const LISTENERS: usize = 5;
static WAITING: AtomicUsize = AtomicUsize::new(0);
struct ReplySlot<'a>(&'a AtomicUsize);
impl<'a> ReplySlot<'a> {
    fn reserve(count: &'a AtomicUsize, stopping: bool) -> Option<Self> {
        // then_some eagerly creates the guard, returning the slot on rejection.
        // Leave a second slot for service cancellation when normal
        // requests are waiting on a provider, in addition to panic.
        let limit = if stopping {
            LISTENERS - 1
        } else {
            LISTENERS - 2
        };
        (count.fetch_add(1, Ordering::Relaxed) < limit).then_some(Self(count))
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
    } else if let Some(slot) = ReplySlot::reserve(&WAITING, req["op"] == "provider.stop") {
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
pub fn start() -> Result<()> {
    #[cfg(target_os = "macos")]
    let menu = crate::status_item::enter_resident()?;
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
    ctrlc::set_handler(shutdown)?;
    // Hold ownership on the main thread through audio drain and UI teardown.
    #[cfg(target_os = "macos")]
    if menu {
        return crate::status_item::run_menu(move || serve(dir));
    }
    serve(dir)
}

fn serve(dir: PathBuf) -> Result<()> {
    let (tx, rx) = mpsc::sync_channel(32);
    listen(tx)?;
    providers::discover();
    let mut c = Controller::new(dir.clone())?;
    services::reconcile(&mut c);
    if !SHUTDOWN.load(Ordering::Acquire) {
        c.restore_registered_devices();
    }
    if !SHUTDOWN.load(Ordering::Acquire) {
        c.refresh();
    }
    let mut tick = Instant::now();
    let mut slow = tick;
    let mut pending = Vec::<groups::Pending>::new();
    while !SHUTDOWN.load(Ordering::Acquire) {
        c.provider.begin_cycle();
        #[cfg(target_os = "macos")]
        c.pump_control();
        let changed = c.services.pump();
        if changed {
            if !c.devices.is_null() {
                c.reconcile();
            }
            c.change("provider.status");
        }
        pending.retain_mut(|job| !job.finish(&mut c));
        let interval = if c.engine.is_some() || !pending.is_empty() {
            Duration::from_millis(40)
        } else {
            Duration::from_millis(500)
        };
        if let Ok((req, reply, ack)) = rx.recv_timeout(interval.saturating_sub(tick.elapsed())) {
            if SHUTDOWN.load(Ordering::Acquire) {
                break;
            }
            let panel = req["op"] == "provider.panel";
            let r = c.respond(req);
            #[cfg(target_os = "macos")]
            if let Some(control) = c.control.values_mut().find(|c| c.needs_reply()) {
                control.reply = Some((reply, r));
                continue;
            }
            if let Some((id, work)) = c.services.take_job() {
                pending.push(groups::Pending::new(id, work, reply, r, panel));
                continue;
            }
            if let Some(work) = c.provider_job.take() {
                thread::spawn(move || {
                    let _ = reply.send(work.finish(r));
                });
                continue;
            }
            let _ = reply.send(r);
            if SHUTDOWN.load(Ordering::Acquire) {
                let _ = ack.recv_timeout(Duration::from_millis(500));
                break;
            }
        }
        if !SHUTDOWN.load(Ordering::Acquire) && tick.elapsed() >= interval {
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
    c.provider.release();
    c.services.close();
    #[cfg(unix)]
    let _ = fs::remove_file(audiorouter::socket_path()?);
    fs::remove_file(dir.join("unclean"))?;
    Ok(())
}
#[cfg(test)]
mod safety_tests {
    use super::*;
    #[test]
    fn unpublished_fixed_route_prepares_without_demand_and_keeps_voice() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Controller::new(dir.path().into()).unwrap();
        c.devices = policy::with_system_devices(&json!({"all":[
            {"id":"mic","uid":"mic","maxInputChannels":1},
            {"id":"out","uid":"out","maxOutputChannels":2}
        ]}));
        let mut config:Config=serde_json::from_value(json!({"routes":[
            {"from":"id:mic","to":"id:out","from_channels":[1],"to_channels":[1]},
            {"from":"id:coreaudio:dev.amas.appcapture.00000000000000000000000000000001","to":"id:out","from_channels":[1],"to_channels":[1]}
        ]})).unwrap();
        c.services
            .get_mut(crate::distribution::SELECTION_ID)
            .unwrap()
            .mock = Some(|_, args| {
            assert_eq!(args["demand"], json!([]));
            anyhow::bail!("missing")
        });
        config.routes[1].mute = true;
        assert_eq!(c.available_routes(&config).unwrap().0.routes.len(), 1);
        assert!(
            !c.services
                .get_mut(crate::distribution::SELECTION_ID)
                .unwrap()
                .failed
        );
        config.routes[1].mute = false;
        let available = c.available_routes(&config).unwrap().0;
        assert!(
            c.services
                .get_mut(crate::distribution::SELECTION_ID)
                .unwrap()
                .failed
        );
        assert_eq!(available.routes.len(), 1);
        assert_eq!(available.routes[0].from, "id:mic");
    }
    #[test]
    fn processor_failure_never_substitutes_raw_mic_or_drops_the_independent_mix() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Controller::new(dir.path().into()).unwrap();
        c.devices = policy::with_system_devices(&json!({"all":[
            {"id":"mic","uid":"mic","maxInputChannels":1},
            {"id":"koe","uid":"Koe_UID","maxInputChannels":2,"maxOutputChannels":2},
            {"id":"music","uid":"dev.amas.appcapture.00000000000000000000000000000001","maxInputChannels":2},
            {"id":"mix","uid":"mix","maxOutputChannels":2}
        ]}));
        let route = |from: &str, to: &str| json!({"from":from,"to":to,"from_channels":[1],"to_channels":[1]});
        let config:Config=serde_json::from_value(json!({"routes":[route("id:mic","id:koe"),route("id:koe","id:mix"),route("id:music","id:mix")]})).unwrap();
        c.reasons = vec![Value::Null; 3];
        let reduced = c
            .without_processor(&config, "Koe_UID", "lease_lost")
            .unwrap();
        assert_eq!(reduced.routes.len(), 1);
        assert_eq!(reduced.routes[0].from, "id:music");
        assert_eq!(reduced.routes[0].to, "id:mix");
        assert!(c.reasons[2].is_null());
        assert_eq!(c.reasons[0]["code"], "stream_unavailable");
        assert_eq!(c.reasons[1]["code"], "stream_unavailable");
    }
    #[test]
    fn legacy_empty_grants_do_not_block_mic_to_koe() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("safety.json"),
            r#"{"paused":false,"muted":false,"grants":[],"headphones":[],"speakers":[]}"#,
        )
        .unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.devices = policy::with_system_devices(&json!({"all":[
            {"id":"mic","name":"MacBook Airのマイク","uid":"BuiltInMic","maxInputChannels":1},
            {"id":"fx","name":"Koe","uid":"Koe_UID","maxInputChannels":1,"maxOutputChannels":1},
            {"id":"mix","uid":"dev.amas.virtualmix.mix","maxOutputChannels":2}
        ]}));
        c.manual = Some(json!({"routes":[
            {"from":"mic","to":"fx","from_channels":[1],"to_channels":[1],"gain_db":-3.0},
            {"from":"fx","to":"mix","from_channels":[1],"to_channels":[2],"mute":true}
        ]}));
        let config = c.config().unwrap();
        let (available, _) = c.available_routes(&config).unwrap();
        assert_eq!(available.routes.len(), 2);
        assert_eq!(available.routes[0].nodes[0].gain_db.unwrap(), -3.);
        assert!(!available.routes[0].mute);
        assert!(available.routes[1].mute);
        assert_eq!(available.routes[1].to_channels, [2]);
        assert_eq!(c.reasons, [Value::Null, Value::Null]);
        c.reasons[0] = json!({"code":"device_unavailable"});
        assert_eq!(c.displayed_reasons(&[0])[1]["code"], "stream_unavailable");
    }

    #[test]
    fn system_routes_follow_the_current_device_without_extra_steps() {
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
        let (engine, _) = pinned(&config, &c.devices, &c.publication).unwrap();
        assert_eq!(engine.devices[0].device, "id:a");
        assert_eq!(engine.routes[0].to, "system:output");
        validate_pinned_config(engine).unwrap();
        assert_eq!(c.graph(), &graph);
        assert_eq!(c.available_routes(&config).unwrap().0.routes.len(), 1);
        c.devices = inv("b");
        assert_eq!(c.available_routes(&config).unwrap().0.routes.len(), 1);
        let (next, _) = pinned(&config, &c.devices, &c.publication).unwrap();
        assert_eq!(next.devices[0].device, "id:b");
        assert!(endpoint(&c.devices, "id:system:output", true).is_err());
        c.devices = policy::with_system_devices(&json!({"all":[]}));
        assert!(c.available_routes(&config).unwrap().0.routes.is_empty());
        assert_eq!(c.reasons[0]["code"], "device_unavailable");
    }
    #[test]
    fn inspect_is_read_only() {
        assert_eq!(describe("provider.inspect")["read_only"], true);
        assert_eq!(describe("provider.put")["read_only"], false);
    }
    #[test]
    fn failed_monitor_retry_preserves_capture_mix_and_reason_indices() {
        let config: Config = serde_json::from_value(json!({
            "devices":[{"name":"listen","device":"id:system:output"}],
            "routes":[
                {"from":"system:input","to":"koe","from_channels":[1],"to_channels":[1]},
                {"from":"absent","to":"mix","from_channels":[1],"to_channels":[1]},
                {"from":"koe","to":"listen","from_channels":[1],"to_channels":[1]},
                {"from":"koe","to":"mix","from_channels":[1],"to_channels":[1]},
                {"from":"id:app-input","to":"mix","from_channels":[1],"to_channels":[1]}
            ]
        }))
        .unwrap();
        let reasons = [
            Value::Null,
            json!({"code":"device_unavailable"}),
            Value::Null,
            Value::Null,
            Value::Null,
        ];
        let apps = BTreeSet::from([4]);
        let choices = retry_exclusions(&config, &reasons, &apps, "unsupported format");
        assert_eq!(choices[0], BTreeSet::from([2]));
        assert_eq!(choices[1], apps);
        assert!(choices.contains(&BTreeSet::from([2, 4])));
        let app_error = retry_exclusions(
            &config,
            &reasons,
            &apps,
            "failed to open input stream for id:app-input with 32 frames: unavailable",
        );
        assert_eq!(app_error[0], apps);
        let mut send = retry_exclusions(
            &config,
            &reasons,
            &apps,
            "failed to start input stream for system:input: missing",
        )
        .remove(0);
        exclude_orphan_returns(
            &mut send,
            &[0, 2, 3, 4],
            &[
                ("mic".into(), "koe".into()),
                ("koe".into(), "phones".into()),
                ("koe".into(), "mix".into()),
                ("app".into(), "mix".into()),
            ],
            &["koe"],
        );
        assert_eq!(send, BTreeSet::from([0, 2, 3]));
        assert!(reasons[2].is_null() && reasons[4].is_null());
        let (reduced, excluded) = without_system_routes(&config, &reasons, false, true);
        assert_eq!(excluded, vec![2]);
        assert_eq!(
            reduced
                .routes
                .iter()
                .map(|r| r.from.as_str())
                .collect::<Vec<_>>(),
            ["system:input", "koe", "id:app-input"]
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
            {"id":"b","uid":"dev.amas.virtualmix.mix","maxInputChannels":2,"maxOutputChannels":2}
        ]}));
        let graph = json!({"routes":[
            {"from":"id:system:input","to":"b","from_channels":[1],"to_channels":[1]},
            {"from":"b","to":"a","from_channels":[1],"to_channels":[1]},
            {"from":"system:input","to":"b","from_channels":[2],"to_channels":[1]}
        ]});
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
        published.insert("player".into(), "dev.amas.virtualmix.read".into());
        published.insert("mix".into(), "dev.amas.virtualmix.write".into());
        let mut inv = json!({
            "inputs":[{"id":"other","name":"player","uid":"unowned"},{"id":"a","name":"player","uid":"dev.amas.virtualmix.read"}],
            "outputs":[{"id":"b","name":"mix","uid":"dev.amas.virtualmix.write"}]
        });
        let mut physical = config.clone();
        physical.virtual_devices.retain(|v| v.name != "player");
        inv["inputs"][1]["name"] = json!("Renamed");
        assert_eq!(pinned(&physical, &inv, &published).unwrap().1[0].0, "other");
        let (engine, pairs) = pinned(&config, &inv, &published).unwrap();
        assert_eq!(pairs, vec![("a".to_string(), "b".to_string())]);
        assert_eq!(engine.virtual_devices[0].name, "id:a");
        validate_config(engine).unwrap();
        // An unregistered logical ID cannot select even a unique same-name
        // loopback from another owner.
        let mut missing = published.clone();
        missing.remove("mix");
        assert!(pinned(&config, &inv, &missing).is_err());
        inv["inputs"].as_array_mut().unwrap().pop();
        assert!(pinned(&config, &inv, &published).is_err());
    }
    #[test]
    fn older_state_keeps_pause_and_mute_without_endpoint_rules() {
        let state: Safety = serde_json::from_value(
            json!({"paused":true,"muted":false,"headphones":[["old","old"]]}),
        )
        .unwrap();
        assert_eq!(json!(state), json!({"paused":true,"muted":false}));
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
        let mut held = (2..LISTENERS)
            .map(|_| ReplySlot::reserve(&count, false).unwrap())
            .collect::<Vec<_>>();
        assert!(ReplySlot::reserve(&count, false).is_none());
        let cancellation = ReplySlot::reserve(&count, true).unwrap();
        assert!(ReplySlot::reserve(&count, true).is_none());
        assert_eq!(count.load(Ordering::Relaxed), LISTENERS - 1);
        drop(cancellation);
        held.pop();
        assert!(ReplySlot::reserve(&count, false).is_some());
    }
    #[test]
    fn virtual_output_limiter_follows_uid_without_touching_hardware_or_graph() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("A");
        fs::create_dir(&root).unwrap();
        fs::write(dir.path().join("root"), root.to_str().unwrap()).unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.safety.paused = true;
        let entries = c
            .edit_virtuals(
                "virtual.create",
                &json!({"id":"mix","limiter":true}),
                |_, _| Ok(|| {}),
            )
            .unwrap();
        let uid = &entries[0]["uid"];
        c.restore_virtuals(|_, _| Ok(())).unwrap();
        assert_eq!(
            c.command("virtual.show", &json!({"id":"mix"})).unwrap()["limiter"],
            true
        );
        let inventory = |selected: bool| {
            policy::with_system_devices(&json!({"all":[
                {"id":"mic","uid":"mic","maxInputChannels":2},
                {"id":"sink","uid":uid,"maxOutputChannels":2,"isDefaultOutput":selected},
                {"id":"speakers","uid":"physical","maxOutputChannels":2,"isDefaultOutput":!selected}
            ]}))
        };
        let route = |to| json!({"from":"mic","to":to,"from_channels":[1],"to_channels":[1]});
        let graph = json!({"virtual_devices":[{"name":"mix","channels":2}],
            "devices":[{"name":"system:output","device":"system:output","limiter":true},
                       {"name":"mix","device":"mix","limiter":true}],
            "routes":[route("mix"),route("id:sink"),route("system:output")]});
        c.manual = Some(graph.clone());
        c.draft = Some(graph.clone());
        c.devices = inventory(true);
        assert_eq!(
            c.status()["virtual_outputs"],
            json!({"mix":"mix","id:sink":"mix","system:output":"mix"})
        );
        let check = |c: &Controller, enabled| {
            let (engine, _) = c.engine_config(&c.config().unwrap()).unwrap();
            let p = validate_pinned_config(engine).unwrap();
            assert!(p.routes.iter().all(|r| r.to == "mix"));
            assert_eq!(p.devices.iter().filter(|d| d.needs_output).count(), 1);
            assert_eq!(p.device_by_name("mix").unwrap().limiter, enabled);
        };
        check(&c, true);
        let edit = |c: &mut Controller, uid: &Value| {
            c.edit_virtuals(
                "virtual.update",
                &json!({"id":"mix","uid":uid,"limiter":false}),
                |_, _| -> Result<fn()> { panic!("limiter must not republish") },
            )
        };
        let rename = c.edit_virtuals(
            "virtual.update",
            &json!({"id":"mix","uid":uid,"name":"Renamed"}),
            |_, _| -> Result<fn()> { panic!("must not republish during a draft") },
        );
        assert!(rename.unwrap_err().to_string().contains("draft"));
        assert_eq!(c.draft.as_ref(), Some(&graph));
        assert!(edit(&mut c, &json!("stale")).is_err());
        assert_eq!(edit(&mut c, uid).unwrap()[0]["limiter"], false);
        check(&c, false);
        assert_eq!(c.draft.as_ref(), Some(&graph));
        assert_eq!(c.manual.as_ref(), Some(&graph));
        c.devices = inventory(false);
        let (engine, _) = c.engine_config(&c.config().unwrap()).unwrap();
        let p = validate_pinned_config(engine).unwrap();
        assert!(p.device_by_name("system:output").unwrap().limiter);
        assert!(!p.device_by_name("mix").unwrap().limiter);
        assert!(c.status()["virtual_outputs"]["system:output"].is_null());
        c.devices = inventory(true);
        check(&c, false);
        c.restore_virtuals(|_, _| Ok(())).unwrap();
        check(&c, false);
    }

    #[test]
    fn ordinary_engine_edit_keeps_preset_and_roundtrips_without_wiring() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("A");
        fs::create_dir(&root).unwrap();
        fs::write(dir.path().join("root"), root.to_str().unwrap()).unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.safety.paused = true;
        c.update_inventory(json!({"all":[],"inputs":[],"outputs":[]}), false);
        c.command("config.init", &json!({})).unwrap();
        c.command("config.reload", &json!({})).unwrap();
        c.command("preset.apply", &json!({"id":"record"})).unwrap();
        c.command("engine.set", &json!({"set":{"buffer_size":173}}))
            .unwrap();
        assert!(c.uses_policy());
        c.command("scene.save", &json!({"id":"adjusted"})).unwrap();
        c.command("scene.apply", &json!({"id":"adjusted"})).unwrap();
        assert_eq!(c.graph()["engine"]["buffer_size"], 173);
        assert_eq!(c.effective_snapshot()["preset"], "record");
    }

    #[test]
    fn virtual_plan_is_read_only_and_rate_changes_are_guarded() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        fs::create_dir(&root).unwrap();
        fs::write(dir.path().join("root"), root.to_str().unwrap()).unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.safety.paused = true;
        let edit = |c: &mut Controller, op, args| c.edit_virtuals(op, &args, |_, _| Ok(|| {}));
        for id in [" mix", "mix ", "id:key", "system:output", &"x".repeat(128)] {
            assert!(edit(&mut c, "virtual.create", json!({"id":id,"name":"Good"})).is_err());
        }
        let source = root.join("virtual.toml");
        assert!(!source.exists());
        fs::write(
            &source,
            "[[virtual_devices]]
id='mix'
name='A'
channels=2
",
        )
        .unwrap();
        let preview = c.command("virtual.plan", &json!({})).unwrap();
        assert_eq!(preview["changed"], true);
        assert!(preview["virtual_devices"][0]["uid"].is_null());
        assert!(!dir.path().join("virtual-registry.json").exists());
        fs::write(
            &source,
            "[[virtual_devices]]
id='mix'
name='B'
channels=2
",
        )
        .unwrap();
        assert!(edit(&mut c, "virtual.publish", json!({"hash":preview["hash"]})).is_err());
        assert!(edit(&mut c, "virtual.rate", json!({"sample_rate":44100})).is_err());
        let preview = c.command("virtual.plan", &json!({})).unwrap();
        let registered = edit(&mut c, "virtual.publish", json!({"hash":preview["hash"]})).unwrap();
        assert_eq!(
            c.command("virtual.plan", &json!({})).unwrap()["changed"],
            false
        );
        assert!(edit(&mut c, "virtual.rate", json!({"sample_rate":96000})).is_err());
        c.manual = Some(
            json!({"virtual_devices":[{"name":"mix","channels":2}],"routes":[{"from":"mic","to":"mix","from_channels":[1],"to_channels":[1]}]}),
        );
        assert!(edit(&mut c, "virtual.rate", json!({"sample_rate":44100})).is_err());
        assert!(
            c.command("engine.set", &json!({"set":{"sample_rate":44100}}))
                .is_err()
        );
        c.manual = None;
        let before = fs::read(&source).unwrap();
        assert!(
            c.edit_virtuals(
                "virtual.rate",
                &json!({"sample_rate":44100}),
                |_, _| -> Result<fn()> { anyhow::bail!("busy") }
            )
            .is_err()
        );
        assert_eq!(fs::read(&source).unwrap(), before);
        assert_eq!(
            edit(&mut c, "virtual.rate", json!({"sample_rate":44100})).unwrap(),
            registered
        );
        assert_eq!(c.status()["virtual_sample_rate"], 44100);
    }

    #[test]
    fn interrupted_virtual_create_recovers_before_auto_restore_and_disconnect_keeps_registration() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        fs::create_dir(&root).unwrap();
        fs::write(dir.path().join("root"), root.to_str().unwrap()).unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.safety.paused = true;
        c.publication_request = Some("create-voice".into());
        let mut uid = String::new();
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = c.edit_virtuals(
                "virtual.create",
                &json!({"id":"voice","name":"Voice","channels":1,"input_only":true}),
                |reg, _| {
                    uid = reg.device_uid("Voice")?;
                    Ok(|| -> () { panic!("simulated exit after HAL") })
                },
            );
        }));
        assert!(interrupted.is_err() && !uid.is_empty());
        assert!(!root.join("virtual.toml").exists());
        assert!(!dir.path().join("virtual-registry.json").exists());
        assert!(publication::pending(dir.path()).unwrap());
        fs::write(root.join("virtual.toml"), "# external").unwrap();
        assert!(
            c.restore_virtuals(|_, _| panic!("refuse before HAL"))
                .is_err()
        );
        assert!(c.publication.is_empty());
        fs::remove_file(root.join("virtual.toml")).unwrap();
        let mut calls = 0;
        c.restore_virtuals(|reg, _| {
            calls += 1;
            assert_eq!(reg.device_uid("Voice")?, uid);
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(c.publication["voice"], uid);
        assert!(!publication::pending(dir.path()).unwrap());
        let before = fs::read(dir.path().join("virtual-registry.json")).unwrap();
        c.manual = Some(
            json!({"virtual_devices":[{"name":"voice","channels":1,"input_only":true}],
            "routes":[
                {"from":"mic","to":"voice","from_channels":[1],"to_channels":[1]},
                {"from":"mic","to":"monitor","from_channels":[1],"to_channels":[1]}
            ]}),
        );
        assert!(
            c.command("virtual.disconnect", &json!({"id":"voice","uid":"stale"}))
                .is_err()
        );
        assert_eq!(c.routes().len(), 2);
        let args = json!({"id":"voice","uid":uid});
        assert_eq!(
            c.command("virtual.disconnect", &args).unwrap()["disconnected"],
            1
        );
        assert_eq!(
            c.command("virtual.disconnect", &args).unwrap()["disconnected"],
            0
        );
        assert_eq!(c.graph()["routes"][0]["to"], "monitor");
        assert_eq!(c.publication["voice"], uid);
        let fx = json!({"id":"one","definition":audiorouter::library::parse(audiorouter::library::EXAMPLE).unwrap()});
        c.manual.as_mut().unwrap()["routes"][0]["composite"] = fx.clone();
        c.devices = json!({"all":[],"inputs":[],"outputs":[{"id":"coreaudio:voice","uid":uid,"maxOutputChannels":1}]});
        let attach = json!({"id":"voice","uid":uid,"index":0,"from":"mic","to":"monitor"});
        c.command("publication.bind", &attach).unwrap();
        assert_eq!(c.graph()["routes"][1]["composite"]["id"], "one");
        assert!(c.command("publication.bind", &attach).is_err());
        assert_eq!(
            c.command("virtual.disconnect", &args).unwrap()["disconnected"],
            1
        );
        assert_eq!(c.graph()["routes"][0]["composite"]["id"], "one");
        assert_eq!(
            fs::read(dir.path().join("virtual-registry.json")).unwrap(),
            before
        );
    }
    #[test]
    fn virtual_registry_rejects_other_roots_before_publication() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("A");
        let other = dir.path().join("B");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&other).unwrap();
        fs::write(dir.path().join("root"), root.to_str().unwrap()).unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.safety.paused = true;
        c.update_inventory(json!({"all":[],"inputs":[],"outputs":[]}), false);
        let before = c
            .edit_virtuals("virtual.create", &json!({"id":"AU WET"}), |_, _| Ok(|| {}))
            .unwrap();
        let registry = dir.path().join("virtual-registry.json");
        let bytes = fs::read(&registry).unwrap();
        c.command("config.use", &json!({"id":other})).unwrap();
        assert!(
            c.status()["virtual_restore_error"]
                .as_str()
                .unwrap()
                .contains(root.to_str().unwrap())
        );
        for op in ["virtual.create", "virtual.publish"] {
            let e = c
                .edit_virtuals(op, &json!({"id":"X"}), |_, _| -> Result<fn()> {
                    panic!("must not call HAL")
                })
                .unwrap_err();
            assert!(e.to_string().starts_with("conflict:"));
        }
        assert!(!other.join("virtual.toml").exists());
        assert_eq!(fs::read(&registry).unwrap(), bytes);
        c.root = root;
        c.restore_virtuals(|_, _| Ok(())).unwrap();
        assert_eq!(c.status()["virtual_devices"], before);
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
        assert_eq!(
            c.status()["virtual_devices"],
            edit(&mut c, "virtual.list", json!({})).unwrap()
        );
        assert_eq!(c.publication.get("bus").unwrap(), uid.as_str().unwrap());
        c.safety.paused = true;
        c.manual = Some(json!({"virtual_devices":[{"name":"bus","channels":1}]}));
        assert_eq!(c.status()["snapshot"]["virtual_refs"][0]["uid"], uid);
        assert_eq!(c.status()["snapshot"]["virtual_refs"][0]["name"], "New");
        assert!(
            edit(&mut c, "virtual.remove", json!({"id":"bus"}))
                .unwrap_err()
                .to_string()
                .contains("referenced")
        );
        c.manual = Some(
            json!({"routes":[{"from":"id:offline","to":"id:sink","from_channels":[1],"to_channels":[1]}]}),
        );
        c.devices = json!({"outputs":[{"id":"sink","uid":uid}]});
        assert!(
            edit(&mut c, "virtual.remove", json!({"id":"bus"}))
                .unwrap_err()
                .to_string()
                .contains("in use")
        );
        c.manual = None;
        assert_eq!(current["name"], "New");
        assert_eq!(current["channels"], 1);
        assert_eq!(current["low_latency"], false);
        assert!(
            edit(&mut c, "virtual.create", json!({"id":"clone","name":"New"}))
                .unwrap_err()
                .to_string()
                .contains("duplicate")
        );
        c.devices = policy::with_system_devices(&json!({"all":[
            {"id":"sink","uid":uid,"maxInputChannels":1,"isDefaultInput":true}
        ]}));
        assert!(
            edit(&mut c, "virtual.remove", json!({"id":"bus"}))
                .unwrap_err()
                .to_string()
                .contains("system:input")
        );
        c.devices = Value::Null;
        let source = root.join("virtual.toml");
        let accepted = fs::read(&source).unwrap();
        let mut draft: File = toml::from_str(std::str::from_utf8(&accepted).unwrap()).unwrap();
        draft.engine.sample_rate = 44100;
        fs::write(&source, toml::to_string(&draft).unwrap()).unwrap();
        assert!(
            edit(&mut c, "virtual.update", json!({"id":"bus","name":"Other"}))
                .unwrap_err()
                .to_string()
                .contains("unpublished")
        );
        fs::write(&source, "virtual_devices = []").unwrap();
        assert_eq!(
            edit(&mut c, "virtual.show", json!({"id":"bus"})).unwrap(),
            current
        );
        assert!(
            edit(&mut c, "virtual.create", json!({"id":"clone"}))
                .unwrap_err()
                .to_string()
                .contains("unpublished")
        );
        fs::write(&source, accepted).unwrap();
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
        assert!(
            c.command(
                "route.set",
                &json!({"id":"0","set":{"gain_db":-4,"mute":true}})
            )
            .is_err()
        );
        c.command("route.set", &json!({"id":"0","set":{"mute":true}}))
            .unwrap();
        assert!(c.routes()[0].get("gain_db").is_none());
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
    fn disconnected_preset_keeps_virtual_without_capture_across_cable_edits() {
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
                g:virtual("AU WET")
                return g
            end}
        "#,
        )
        .unwrap();
        c.command("config.reload", &json!({})).unwrap();
        c.command("preset.apply", &json!({"id":"voice"})).unwrap();
        assert_eq!(
            c.services.states()[crate::distribution::SELECTION_ID],
            Value::Null
        );
        assert_eq!(c.status()["virtual_devices"], json!([]));
        assert!(!root.join("virtual.toml").exists());
        let edit =
            |c: &mut Controller, op, args: Value| c.edit_virtuals(op, &args, |_, _| Ok(|| {}));
        edit(&mut c, "virtual.create", json!({"id":"AU WET"})).unwrap();
        let uid = c.publication["AU WET"].clone();
        edit(&mut c, "virtual.create", json!({"id":"unrelated"})).unwrap();
        let devices = edit(
            &mut c,
            "virtual.update",
            json!({"id":"AU WET","name":"Renamed"}),
        )
        .unwrap();
        assert_eq!(c.status()["snapshot"]["virtual_refs"][0]["name"], "Renamed");
        assert!(c.services.states().get("destination").is_none());
        assert_eq!(c.status()["snapshot"]["virtual_refs"][0]["uid"], uid);
        let registry = dir.path().join("virtual-registry.json");
        let source = root.join("virtual.toml");
        let expected = (fs::read(&registry).unwrap(), fs::read(&source).unwrap());
        c.command("scene.save", &json!({"id":"wet"})).unwrap();
        assert!(edit(&mut c, "virtual.remove", json!({"id":"AU WET"})).is_err());
        assert!(c.routes().is_empty());
        assert_eq!(
            c.services.states()[crate::distribution::SELECTION_ID],
            Value::Null
        );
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
        assert_eq!(
            c.services.states()[crate::distribution::SELECTION_ID],
            Value::Null
        );
        assert_eq!(
            c.effective_snapshot()["graph"]["virtual_devices"][0]["name"],
            "AU WET"
        );
        c.command("graph.apply", &json!({"graph":{}})).unwrap();
        assert!(!c.uses_policy());
        assert_eq!(
            c.services.states()[crate::distribution::SELECTION_ID],
            Value::Null
        );
        c.command("preset.apply", &json!({"id":"record"})).unwrap();
        assert_eq!(
            c.services.states()[crate::distribution::SELECTION_ID],
            Value::Null
        );
        assert_eq!(c.status()["virtual_devices"], devices);
        c.command("scene.apply", &json!({"id":"wet"})).unwrap();
        assert_eq!(
            c.services.states()[crate::distribution::SELECTION_ID],
            Value::Null
        );
        c.command("preset.apply", &json!({"id":"voice"})).unwrap();
        assert_eq!(
            (fs::read(&registry).unwrap(), fs::read(&source).unwrap()),
            expected
        );
        assert_eq!(
            c.services.states()[crate::distribution::SELECTION_ID],
            Value::Null
        );
        assert!(
            c.restore_virtuals(|_, _| anyhow::bail!("driver unavailable"))
                .is_err()
        );
        assert_eq!(
            c.services.states()[crate::distribution::SELECTION_ID],
            Value::Null
        );
        assert_eq!(c.status()["virtual_devices"], devices);
        assert!(c.status()["snapshot"]["virtual_refs"][0]["uid"].is_null());
    }
    #[test]
    fn composite_policy_stays_pinned_across_cable_edits() {
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        fs::create_dir_all(root.join("presets")).unwrap();
        fs::create_dir_all(root.join("composites")).unwrap();
        fs::write(dir.path().join("root"), root.to_str().unwrap()).unwrap();
        let source = include_str!("../design/graph/voice.toml");
        let hash = format!("sha256:{:x}", Sha256::digest(source.as_bytes()));
        fs::write(root.join("composites/voice-1.toml"), source).unwrap();
        fs::write(
            root.join("presets/board.luau"),
            r#"
return {params={amount={type="number",default=3}}, build=function(ctx,p)
 local g=ctx:graph({sample_rate=48000, buffer="auto"})
 local voice=g:composite("talk",{id="voice",revision=1,digest="HASH"},{pitch=g:bind("amount")})
 g:route("wet","mic","phones",{channels={{1,1}},composite=voice})
 return g
end}"#
                .replace("HASH", &hash),
        )
        .unwrap();
        fs::write(
            root.join("main.luau"),
            "return {select=function(ctx) return ctx:preset('board') end}",
        )
        .unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.safety.paused = true;
        c.update_inventory(json!({"all":[],"inputs":[],"outputs":[]}), false);
        c.command("config.reload", &json!({})).unwrap();
        c.command("preset.apply", &json!({"id":"board"})).unwrap();
        let inspected = c
            .command("composite.inspect", &json!({"id":"voice","revision":1}))
            .unwrap();
        assert_eq!(inspected["digest"], hash);
        assert_eq!(inspected["plan"]["latency"], 88);
        let args = json!({"id":"talk","set":{"pitch":-5}});
        assert_eq!(
            c.respond(json!({"op":"instance.set","args":args}))["ok"],
            false
        );
        c.command("instance.set", &args).unwrap();
        assert_eq!(c.graph()["routes"][0]["composite"]["values"]["pitch"], -5.);
        c.command("instance.reset", &json!({"id":"talk"})).unwrap();
        assert_eq!(c.graph()["routes"][0]["composite"]["values"]["pitch"], 3.);
        assert!(
            c.command(
                "route.add",
                &json!({"route":{"from":"mic","to":"phones","from_channels":[1],"to_channels":[1]}})
            )
            .is_err()
        );
        let mut legacy = c.graph().clone();
        legacy["routes"][0]
            .as_object_mut()
            .unwrap()
            .remove("composite")
            .unwrap();
        assert!(c.command("graph.apply", &json!({"graph":legacy})).is_err());
        c.command(
            "route.draft_add",
            &json!({"route":{"from":"mic","to":"id:extra","from_channels":[1],"to_channels":[1]}}),
        )
        .unwrap();
        c.command("route.set", &json!({"id":"wet","set":{"mute":true}}))
            .unwrap();
        c.command("param.set", &json!({"set":{"amount":4}}))
            .unwrap();
        c.command("draft.apply", &json!({})).unwrap();
        assert!(c.uses_policy());
        assert_eq!(c.routes()[0]["id"], "wet");
        assert_eq!(c.graph()["routes"][0]["mute"], true);
        assert_eq!(
            c.config().unwrap().routes[0]
                .composite
                .as_ref()
                .unwrap()
                .values["pitch"],
            4.
        );
        assert_eq!(c.routes().len(), 2);
        let mut send = c.graph()["routes"][0].clone();
        send["to"] = json!("id:publish");
        c.command("route.add", &json!({"route":send})).unwrap();
        c.command("route.set", &json!({"id":"wet","set":{"mute":false}}))
            .unwrap();
        c.command("route.set", &json!({"id":"wet","set":{"mute":true}}))
            .unwrap();
        // A library save must be applicable without importing pending script edits.
        let fresh = source.replace("revision = 1", "revision = 2");
        c.command(
            "source.put",
            &json!({"id":"composites/voice-2.toml","source":fresh}),
        )
        .unwrap();
        let main = root.join("main.luau");
        let original = fs::read(&main).unwrap();
        fs::write(&main, "not a valid script").unwrap();
        let mut args = json!({"position":"output","index":0,"from":"mic","to":"phones","instance":"post","id":"voice","revision":2,"digest":hash,"values":{"pitch":2},"load_definition":true});
        assert!(c.command("composite.apply", &args).is_err());
        assert!(c.graph()["output_fx"].is_null());
        args["digest"] = json!(audiorouter::library::digest(&fresh));
        assert_eq!(
            c.respond(json!({"op":"composite.apply","args":args}))["ok"],
            false
        );
        c.command("composite.apply", &args).unwrap();
        assert_eq!(
            c.graph()["output_fx"]["phones"]["definition"]["revision"],
            2
        );
        fs::write(&main, original).unwrap();
        assert_eq!(c.graph()["output_fx"]["phones"]["id"], "post");
        assert_eq!(c.routes().len(), 3);
        let mut old = c.graph().clone();
        old.as_object_mut().unwrap().remove("output_fx");
        assert!(c.command("graph.apply", &json!({"graph":old})).is_err());
        c.command("scene.save", &json!({"id":"post"})).unwrap();
        c.command("scene.apply", &json!({"id":"post"})).unwrap();
        assert_eq!(c.graph()["output_fx"]["phones"]["id"], "post");
        assert_eq!(c.graph()["routes"][0]["mute"], true);
        assert_eq!(
            c.graph()["routes"][2]["composite"],
            c.graph()["routes"][0]["composite"]
        );
        assert_eq!(c.routes().len(), 3);
    }
    #[test]
    fn node_patch_updates_bound_gain_without_touching_the_saved_preset() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("config");
        fs::create_dir_all(root.join("presets")).unwrap();
        fs::write(dir.path().join("root"), root.to_str().unwrap()).unwrap();
        fs::write(
            root.join("main.luau"),
            "return {select=function(ctx) return ctx:preset('board') end}",
        )
        .unwrap();
        fs::write(root.join("presets/board.luau"),r#"return {params={level={type="number",min=-60,max=20,default=6.5}},build=function(ctx,p)
          local g=ctx:graph({sample_rate=48000,buffer=15})
          g:route("return","id:missing_src","id:missing_sink",{channels={{1,1}},gain_db=g:bind("level")})
          return g end}"#).unwrap();
        let mut c = Controller::new(dir.path().to_owned()).unwrap();
        c.safety.paused = true;
        c.command("config.reload", &json!({})).unwrap();
        c.command("preset.apply", &json!({"id":"board"})).unwrap();
        let mut g = c.graph().clone();
        assert_eq!(g["routes"][0]["nodes"][0]["gain_db"], 6.5);
        g["routes"][0]["nodes"][0]["gain_db"] = json!(10.5);
        let mut a = json!({"node_patch":true,"graph":g,"inventory_generation":c.inventory_generation,"selection_generation":c.policy.snapshot()["selection_generation"]});
        c.command("graph.apply", &a).unwrap();
        assert_eq!(c.effective_snapshot()["params"]["level"], 10.5);
        assert_eq!(c.routes()[0]["bindings"]["nodes"]["gain_return"], "level");
        a["graph"]["routes"][0]["nodes"][0]["gain_db"] = json!(21.);
        assert!(c.command("graph.apply", &a).is_err());
        assert_eq!(c.routes()[0]["nodes"][0]["gain_db"], 10.5);
        c.command("param.reset", &json!({"id":"level"})).unwrap();
        assert_eq!(c.routes()[0]["nodes"][0]["gain_db"], 6.5);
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
        c.command("role.bind", &json!({"id":"unrelated","value":"other"}))
            .unwrap();
        assert_eq!(c.routes().len(), 2);
        c.command("role.unbind", &json!({"id":"unrelated"}))
            .unwrap();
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
    fn draft_tracks_live_settings_and_blocks_destructive_route_edits() {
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
        assert!(
            c.command(
                "route.set",
                &json!({"id":"0","set":{"gain_db":-4,"mute":true}})
            )
            .is_err()
        );
        c.command("route.set", &json!({"id":"0","set":{"mute":true}}))
            .unwrap();
        c.command("engine.set", &json!({"set":{"buffer_size":256}}))
            .unwrap();
        c.command("draft.apply", &json!({})).unwrap();
        assert!(c.routes()[0].get("gain_db").is_none());
        assert_eq!(c.routes()[0]["mute"], true);
        assert_eq!(c.routes()[1]["to"], "second");
        assert_eq!(c.graph()["engine"]["buffer_size"], 256);
        c.command("route.draft_add", &route("third")).unwrap();
        let draft = c.draft.clone();
        let graph = c.graph().clone();
        for (op, args) in [
            ("route.add", route("fourth")),
            ("route.remove", json!({"id":"0"})),
            ("graph.apply", json!({"graph":{}})),
            ("graph.apply", json!({"graph":{},"dry_run":true})),
        ] {
            assert!(
                c.command(op, &args)
                    .unwrap_err()
                    .to_string()
                    .contains("draft")
            );
            assert_eq!(c.draft, draft);
            assert_eq!(*c.graph(), graph);
        }
        c.command("draft.discard", &json!({})).unwrap();
        for stale in [
            json!({"id":"0","inventory_generation":c.inventory_generation + 1}),
            json!({"id":"0","selection_generation":null}),
        ] {
            assert!(c.command("route.remove", &stale).is_err());
            assert_eq!(*c.graph(), graph);
        }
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
        let inventory = json!({"all":[
            {"id":"a","uid":"Koe_UID"},
            {"id":"b","uid":"dev.amas.virtualmix.123"},
            {"id":"h","uid":"headset","name":"Koe","physical":true,"maxInputChannels":1,"maxOutputChannels":2},
            {"id":"v","uid":"org.example.duplex","physical":false,"maxInputChannels":2,"maxOutputChannels":2}
        ]});
        let edge = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert!(check_feedback(&inventory, &[edge("a", "a")]).is_err());
        assert!(check_feedback(&inventory, &[edge("h", "h")]).is_ok());
        assert!(check_feedback(&inventory, &[edge("v", "v")]).is_err());
        assert!(check_feedback(&inventory, &[edge("v", "a"), edge("a", "v")]).is_err());
        assert!(check_feedback(&inventory, &[edge("v", "h"), edge("h", "v")]).is_ok());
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
