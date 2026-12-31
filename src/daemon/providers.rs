//! AudioRouter Device Provider v1. No control image discovery on the audio or meter threads.
use super::*;
use std::sync::{LazyLock, Mutex};
#[cfg(target_os = "macos")]
mod helper;

#[derive(Default)]
struct Registry {
    entries: Vec<Value>,
    last: Option<Instant>,
    scanning: bool,
    busy: BTreeSet<String>,
}
static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Default::default);
fn registry() -> std::sync::MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(|p| p.into_inner())
}

fn items(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
        .context("invalid provider string")
}
fn accepts(k: &Value, uid: &str) -> bool {
    k["uid"] == uid
        || k["uidPrefix"].as_str().is_some_and(|p| {
            (uid.starts_with(p) && uid.len() > p.len())
                || (p == crate::virtual_devices::UID_PREFIX
                    && crate::devices::mix_token(uid).is_some())
        })
}
pub(crate) fn check(p: &Value) -> Result<()> {
    let id = text(p, "id")?;
    text(p, "name")?;
    ensure!(
        p["version"] == 1
            && id.contains('.')
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b)),
        "unsupported provider"
    );
    ensure!(
        matches!(
            p["transport"].as_str(),
            Some("helper" | "service" | "fixed")
        ),
        "unsupported transport"
    );
    let mut methods = BTreeSet::new();
    if p["transport"] != "service" {
        ensure!(
            p["selection"].is_null() && p["service"].is_null() && p.get("inspect").is_none(),
            "invalid service capability"
        );
    } else {
        ensure!(
            p["service"] == "AudioDeviceService"
                && p.get("inspect").is_none_or(|v| v == "inventory")
                && p.get("selection")
                    .is_none_or(|v| v.as_object().is_some_and(|m| m.len() == 3)),
            "invalid service"
        );
        methods.insert(text(p, "list")?);
        if p["selection"].is_object() {
            ensure!(p["selectionProfile"] == 2, "unsupported selection profile");
            for action in ["protect", "put", "panel"] {
                ensure!(
                    methods.insert(text(&p["selection"], action)?),
                    "invalid selection method"
                );
            }
        }
    }
    let mut ids = BTreeSet::new();
    let kinds = items(&p["kinds"]);
    ensure!((1..=32).contains(&kinds.len()), "invalid kinds");
    let namespace = format!("{id}.");
    for k in kinds {
        text(k, "title")?;
        ensure!(
            k.get("offline").is_none() && k.get("readonly").is_none(),
            "reserved kind field"
        );
        ensure!(
            ids.insert(text(k, "id")?)
                && k["inputs"].as_u64().is_some_and(|n| n <= 256)
                && k["outputs"].as_u64().is_some_and(|n| n <= 256)
                && (k["inputs"] != 0 || k["outputs"] != 0)
                && k["rate"].is_u64(),
            "invalid kind"
        );
        if p["transport"] == "fixed" {
            let uid = text(k, "uid")?;
            #[cfg(target_os = "macos")]
            let legacy = crate::inline_loader::registration::legacy_fixed_uid(id, uid);
            #[cfg(not(target_os = "macos"))]
            let legacy = false;
            ensure!(
                !k["uidPrefix"].is_string()
                    && (uid.starts_with(&namespace) || legacy)
                    && ["create", "remove", "rename", "update", "stop"]
                        .iter()
                        .all(|a| k[*a].is_null()),
                "invalid fixed device"
            );
        } else {
            let prefix = text(k, "uidPrefix")?;
            ensure!(
                prefix.starts_with(&namespace)
                    && k["uid"].is_null()
                    && kinds
                        .iter()
                        .filter(
                            |other| prefix.starts_with(other["uidPrefix"].as_str().unwrap_or(""))
                        )
                        .count()
                        == 1,
                "overlapping UID prefixes"
            );
        }
        for action in ["create", "rename", "remove", "update", "stop"] {
            if k.get(action).is_some() {
                let method = text(k, action)?;
                if p["transport"] == "service" {
                    ensure!(
                        action != "stop"
                            && (action != "update" || p["selection"].is_null())
                            && methods.insert(method),
                        "invalid service method"
                    );
                }
            }
        }
        for key in ["settings", "createFields"] {
            let mut fields = BTreeSet::new();
            ensure!(
                items(&k[key]).len() <= 32 && (k[key].is_null() || k[key].is_array()),
                "invalid fields"
            );
            for f in items(&k[key]) {
                text(f, "title")?;
                ensure!(
                    fields.insert(text(f, "key")?)
                        && matches!(
                            f["type"].as_str(),
                            Some("text" | "bool" | "choice" | "integer")
                        ),
                    "invalid field"
                );
                ensure!(
                    f.get("required").is_none_or(Value::is_boolean)
                        && f.get("maxBytes").is_none_or(Value::is_u64)
                        && f.get("min").is_none_or(Value::is_i64)
                        && f.get("max").is_none_or(Value::is_i64)
                        && f.get("readonly").is_none(),
                    "invalid field constraint"
                );
                if f["type"] == "choice" {
                    ensure!(
                        !items(&f["choices"]).is_empty()
                            && items(&f["choices"])
                                .iter()
                                .all(|v| v.as_str().is_some_and(|s| !s.is_empty())),
                        "invalid choices"
                    );
                }
                if let Some(default) = f.get("default") {
                    field_value(f, default)?;
                }
            }
        }
    }
    if p["transport"] != "fixed" {
        text(p, "list")?;
        text(p, "rows")?;
    }
    if let Some(standalone) = p.get("standalone") {
        ensure!(
            p["transport"] == "fixed"
                && standalone.as_object().is_some_and(|m| m.len() == 2)
                && text(standalone, "load")? != text(standalone, "save")?,
            "invalid standalone settings"
        );
    }
    if p["transport"] == "helper" || p.get("standalone").is_some() {
        ensure!(
            text(p, "helperSHA256")?.len() == 64
                && text(p, "helperSHA256")?
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "invalid helper digest"
        );
    }
    Ok(())
}

fn field_value(f: &Value, v: &Value) -> Result<Value> {
    match f["type"].as_str() {
        Some("text") => {
            let s = v.as_str().context("invalid text")?.trim();
            ensure!(
                (f["required"] != true || !s.is_empty())
                    && !s.chars().any(char::is_control)
                    && s.len() as u64 <= f["maxBytes"].as_u64().unwrap_or(4096).min(4096),
                "invalid text length or character"
            );
            Ok(json!(s))
        }
        Some("integer")
            if v.as_i64().is_some_and(|n| {
                n >= f["min"].as_i64().unwrap_or(i64::MIN)
                    && n <= f["max"].as_i64().unwrap_or(i64::MAX)
            }) =>
        {
            Ok(v.clone())
        }
        Some("bool") if v.is_boolean() => Ok(v.clone()),
        Some("choice") if v.is_string() && items(&f["choices"]).contains(v) => Ok(v.clone()),
        _ => anyhow::bail!("invalid field value"),
    }
}
pub(super) fn values(fields: &Value, input: &Value, create: bool) -> Result<Value> {
    let mut output = json!({});
    for (key, v) in input.as_object().context("missing values")? {
        let f = items(fields)
            .iter()
            .find(|f| f["key"] == *key)
            .context("unknown field")?;
        output[key] = field_value(f, v)?;
    }
    if create {
        for f in items(fields) {
            let key = text(f, "key")?;
            if !output[key].is_null() {
                continue;
            }
            if let Some(d) = f.get("default") {
                output[key] = field_value(f, d)?;
            } else {
                ensure!(f["required"] != true, "missing required field");
            }
        }
    }
    Ok(output)
}

// HAL publication may lag creation. Any live device must already have the signed owner.
fn owned(p: &Value, uid: &str) -> bool {
    #[cfg(target_os = "macos")]
    if let Some(d) = crate::direct_monitor::device_id(uid) {
        return crate::audio::inline_monitor::provider(d).is_some_and(|id| p["driver"] == id);
    }
    let _ = (p, uid);
    true
}
pub(crate) fn rows(p: &Value, s: &Value) -> Result<Value> {
    let mut seen = BTreeSet::new();
    let mut out = vec![];
    let input = s[text(p, "rows")?]
        .as_array()
        .context("provider unavailable")?;
    ensure!(input.len() <= 256, "too many devices");
    for row in input {
        let uid = text(row, "uid")?;
        text(row, "name")?;
        let k = items(&p["kinds"])
            .iter()
            .find(|k| accepts(k, uid))
            .context("unexpected UID")?;
        ensure!(seen.insert(uid) && owned(p, uid), "conflict: UID ownership");
        let mut d = row.clone();
        d["kind"] = k["id"].clone();
        if p["transport"] == "helper" {
            if let Some(v) = row.get("values") {
                d["values"] = values(&k["settings"], v, false)?;
            }
            for field in ["inputs", "outputs", "rate"] {
                ensure!(
                    row.get(field).is_none_or(Value::is_u64),
                    "invalid device format"
                );
            }
        }
        if d["revision"].is_null() {
            d["revision"] = s["revision"].clone();
        }
        ensure!(d["revision"].is_u64(), "missing device revision");
        out.push(d);
    }
    Ok(Value::Array(out))
}

// Cache keys cover all signed metadata, including schema, signer and helper bytes.
pub(crate) fn digest(p: &Value) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(p.to_string()))
}
fn initialize(p: &mut Value) {
    p["declarationHash"] = json!(digest(p));
    p["devices"] = json!([]);
    p["error"] = Value::Null;
    p["pending"] = json!(false);
    p["queried"] = json!(p["transport"] == "fixed" || p["transport"] == "builtin");
}
fn same(a: &Value, b: &Value) -> bool {
    a["id"] == b["id"]
        && a["declarationHash"].is_string()
        && a["declarationHash"] == b["declarationHash"]
}
impl Registry {
    fn replace(&mut self, mut entries: Vec<Value>) {
        for entry in &mut entries {
            if entry["transport"] == "helper"
                && let Some(old) = self.entries.iter().find(|old| same(old, entry))
            {
                for k in ["devices", "queried", "error", "pending"] {
                    entry[k] = old[k].clone();
                }
            }
        }
        self.entries = entries;
    }
    fn complete(&mut self, p: &Value, status: Result<Value>) {
        self.busy.remove(p["id"].as_str().unwrap());
        if let Some(entry) = self.entries.iter_mut().find(|e| same(e, p)) {
            entry["pending"] = json!(false);
            match status {
                Ok(devices) => {
                    entry["queried"] = json!(true);
                    entry["devices"] = devices;
                    entry["error"] = Value::Null;
                }
                Err(e) => entry["error"] = json!(e.to_string()),
            }
        }
    }
}

// Prefix alone is never evidence of ownership. Only use live inventory when
// the corresponding HAL object still resolves to the signed driver's plug-in.
fn merge_live(p: &mut Value, all: &Value, owner: impl Fn(&str) -> Option<String>) {
    for d in items(all) {
        let Some(uid) = d["uid"].as_str() else {
            continue;
        };
        if d["unavailable"] == true
            || matches!(d["id"].as_str(), Some("system:input" | "system:output"))
            || items(&p["devices"]).iter().any(|r| r["uid"] == uid)
        {
            continue;
        }
        let Some(kind) = items(&p["kinds"]).iter().find(|k| accepts(k, uid)) else {
            continue;
        };
        if !owner(uid).is_some_and(|id| p["driver"] == id) {
            continue;
        }
        let row = json!({"kind":kind["id"],"uid":uid,"name":d["name"],"halOnly":true});
        p["devices"].as_array_mut().unwrap().push(row);
    }
}

#[cfg(target_os = "macos")]
fn standalone_entries(r: &Registry) -> std::collections::BTreeMap<String, Value> {
    if !crate::status_item::MENU_RUNNING.load(Ordering::Acquire)
        || std::env::var_os("AUDIOROUTER_HOME").is_some()
        || SHUTDOWN.load(Ordering::Acquire)
    {
        return Default::default();
    }
    let mut verified = std::collections::BTreeMap::new();
    for p in &r.entries {
        for d in items(&p["devices"]) {
            if let (Some(uid), Some(id)) = (d["uid"].as_str(), p["id"].as_str())
                && crate::inline_loader::registration::standalone_role(p, uid)
                && matches!(device_target(&r.entries, id, uid), Ok(Some(_)))
            {
                verified.insert(uid.to_owned(), p.clone());
            }
        }
    }
    verified
}
#[cfg(target_os = "macos")]
pub(crate) fn standalone_all() -> std::collections::BTreeMap<String, Value> {
    standalone_entries(&registry())
}
#[cfg(target_os = "macos")]
pub(crate) fn standalone(uid: &str) -> Option<Value> {
    standalone_all().remove(uid)
}
#[cfg(any(target_os = "macos", test))]
fn standalone_result(reply: Value, uid: &str) -> Result<Value> {
    ensure!(
        reply["ok"] == true,
        "{}",
        reply["error"]["message"]
            .as_str()
            .unwrap_or("standalone helper failed")
    );
    let d = &reply["data"];
    let revision = text(d, "revision")?;
    ensure!(
        d["uid"] == uid
            && ((d["origin"] == "config"
                && revision.len() == 64
                && revision.bytes().all(|b| b.is_ascii_hexdigit()))
                || (d["origin"] == "default" && revision == "default"))
            && d["params"].is_object(),
        "invalid standalone reply"
    );
    Ok(d.clone())
}

// Worker only. Revalidate the signed pair immediately before executing a
// private, digest-checked copy of the helper. No free-form method or path.
#[cfg(target_os = "macos")]
pub(crate) fn standalone_call(p: &Value, uid: &str, save: Option<(&str, &Value)>) -> Result<Value> {
    let current = standalone(uid).context("unverified standalone provider")?;
    ensure!(same(p, &current), "conflict: provider changed");
    let manifest = crate::inline_loader::registration::declaration(
        Path::new(text(&current, "appPath")?),
        Path::new("/Library/Audio/Plug-Ins/HAL"),
    )
    .context("unverified standalone provider")?;
    ensure!(
        digest(&manifest) == current["declarationHash"] && owned(&manifest, uid),
        "conflict: provider changed"
    );
    let (key, args) = match save {
        Some((revision, params)) => (
            "save",
            json!({"uid":uid,"expected_revision":revision,"params":params}),
        ),
        None => ("load", json!({"uid":uid})),
    };
    let op = text(&manifest["standalone"], key)?;
    let reply = helper::call(&manifest, &json!({"version":1,"op":op,"args":args}))?;
    standalone_result(reply, uid)
}

#[cfg(target_os = "macos")]
pub(super) fn verified_services() -> Vec<(String, String, bool)> {
    service_targets(&registry().entries)
}
#[cfg(target_os = "macos")]
fn service_targets(entries: &[Value]) -> Vec<(String, String, bool)> {
    entries
        .iter()
        .filter_map(|p| {
            let id = p["id"].as_str()?;
            let policy = crate::inline_loader::registration::service_policy(id)?;
            (p["transport"] == "service"
                && p["service"] == "AudioDeviceService"
                && policy.selection == p["selection"].is_object()
                && p["driver"] == policy.driver)
                .then_some((
                    id.into(),
                    p["declarationHash"].as_str()?.into(),
                    policy.selection,
                ))
        })
        .collect()
}

fn device_target<'a>(entries: &'a [Value], id: &str, uid: &str) -> Result<Option<&'a Value>> {
    let mut owners = entries.iter().flat_map(|p| {
        items(&p["devices"])
            .iter()
            .filter(move |d| d["uid"] == uid)
            .map(move |_| p)
    });
    let Some(owner) = owners.next() else {
        return Ok(None);
    };
    ensure!(
        owners.next().is_none()
            && owner["id"] == id
            && entries.iter().filter(|p| p["id"] == id).count() == 1,
        "conflict: device owner"
    );
    Ok(Some(owner))
}

pub(super) fn ui(c: &Controller, op: &str, args: &Value) -> Result<Value> {
    let id = text(args, "provider")?;
    let uid = text(args, "uid")?;
    ensure!(
        args.as_object().is_some_and(|m| m.len() == 2),
        "invalid_request: device target"
    );
    let (catalog, discovering) = list(c);
    let target = device_target(&catalog, id, uid)?;
    #[cfg(target_os = "macos")]
    let available = crate::status_item::MENU_RUNNING.load(Ordering::Acquire)
        && !SHUTDOWN.load(Ordering::Acquire)
        && std::env::var_os("AUDIOROUTER_HOME").is_none()
        && target
            .is_some_and(|p| crate::inline_loader::registration::panel_role(p) && owned(p, uid));
    #[cfg(not(target_os = "macos"))]
    let available = {
        let _ = target;
        false
    };
    let opened = available && op == "provider.open_ui";
    #[cfg(target_os = "macos")]
    if opened {
        crate::dashboard::menu(Some(
            json!({"action":"device_options","provider":id,"uid":uid}),
        ))?;
    }
    Ok(json!({"available":available,"discovering":discovering,"opened":opened}))
}

pub(super) fn discover() {
    let mut r = registry();
    if r.scanning
        || r.last
            .is_some_and(|t| t.elapsed() < Duration::from_secs(15))
    {
        return;
    }
    r.scanning = true;
    thread::spawn(|| {
        #[cfg(target_os = "macos")]
        let entries = scan();
        #[cfg(not(target_os = "macos"))]
        let entries = vec![];
        let mut r = registry();
        r.replace(entries);
        r.scanning = false;
        r.last = Some(Instant::now());
    });
}
#[cfg(target_os = "macos")]
fn scan() -> Vec<Value> {
    use crate::inline_loader::registration::declaration;
    let mut result = vec![];
    let mut duplicates = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for app in fs::read_dir("/Applications")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
    {
        if app.extension().is_none_or(|s| s != "app") {
            continue;
        }
        let Some(mut p) = declaration(&app, Path::new("/Library/Audio/Plug-Ins/HAL")) else {
            continue;
        };
        if p["transport"] != "builtin" && check(&p).is_err() {
            continue;
        }
        let id = p["id"].as_str().unwrap().to_owned();
        if !seen.insert(id.clone()) {
            duplicates.insert(id);
            continue;
        }
        initialize(&mut p);
        if p["transport"] == "fixed" {
            p["devices"]=Value::Array(items(&p["kinds"]).iter().filter(|k|owned(&p,k["uid"].as_str().unwrap())).map(|k|json!({"uid":k["uid"],"id":k["uid"],"kind":k["id"],"name":k["title"],"revision":0})).collect());
        }
        result.push(p);
    }
    result.retain(|p| !duplicates.contains(p["id"].as_str().unwrap()));
    result.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    result
}

// One pass per catalog, independent of whether the engine is running.
// Evaluate each end separately, including pinned UIDs missing from HAL.
type RemovalBlocks = std::collections::BTreeMap<String, (&'static str, String)>;
fn removal_blocks(c: &Controller) -> Result<RemovalBlocks> {
    let mut blocks = RemovalBlocks::new();
    for (label, graph) in [
        ("現在のルーティング", c.graph()),
        (
            "ルーティングの下書き",
            c.draft.as_ref().unwrap_or(&Value::Null),
        ),
        ("動作中のルーティング", &c.active[0]),
    ] {
        if graph.is_null() {
            continue;
        }
        let config: Config = serde_json::from_value(graph.clone())?;
        for v in &config.virtual_devices {
            if let Some(row) = c.virtual_devices.iter().find(|d| d["id"] == v.name) {
                let uid = text(row, "uid")?;
                blocks.entry(uid.into()).or_insert_with(|| {
                    (
                        "referenced",
                        format!("{label}で参照中です。先に参照を解除してください。"),
                    )
                });
            }
        }
        for route in &config.routes {
            for (alias, input) in [(&route.from, true), (&route.to, false)] {
                let device = binding(&config, alias);
                let id = device.strip_prefix("id:").unwrap_or(device);
                let uid = endpoint(&c.devices, device, input)
                    .ok()
                    .and_then(|d| d["uid"].as_str())
                    .or_else(|| id.strip_prefix("coreaudio:"));
                if let Some(uid) = uid {
                    blocks.entry(uid.into()).or_insert_with(|| {
                        (
                            "in use",
                            format!(
                                "{label}「{} → {}」で使用中です。先に接続を解除してください。",
                                route.from, route.to
                            ),
                        )
                    });
                }
            }
        }
    }
    for (system, input, side) in [
        ("system:input", true, "入力"),
        ("system:output", false, "出力"),
    ] {
        if let Ok(d) = endpoint(&c.devices, system, input)
            && let Some(uid) = d["uid"].as_str()
        {
            blocks.insert(
                uid.into(),
                (
                    system,
                    format!("システムの既定の{side}です。先に別のデバイスに切り替えてください。"),
                ),
            );
        }
    }
    Ok(blocks)
}
pub(super) fn check_removal<'a>(
    c: &Controller,
    uids: impl IntoIterator<Item = &'a str>,
) -> Result<()> {
    let mut uids = uids.into_iter().peekable();
    if uids.peek().is_none() {
        return Ok(());
    }
    let blocks = removal_blocks(c)?;
    for uid in uids {
        if let Some((code, reason)) = blocks.get(uid) {
            anyhow::bail!("conflict: {code}: {reason}");
        }
    }
    Ok(())
}

fn display_only(devices: &Value) -> Value {
    Value::Array(
        items(devices)
            .iter()
            .map(|d| json!({"uid":d["uid"],"name":d["name"],"kind":d["kind"],"readonly":true}))
            .collect(),
    )
}
// The shared snapshot contains display data only. The native panel's
// opaque data never enters inventory, status, logs or route authority.
pub(crate) fn selection_status(p: &Value, raw: &Value) -> Result<Value> {
    ensure!(
        raw["revision"].is_u64() && raw["state"] == "ready",
        "invalid selection status"
    );
    let mut devices = rows(p, raw)?;
    for d in devices.as_array_mut().unwrap() {
        ensure!(
            d["revision"] == raw["revision"],
            "conflict: mixed selection revisions"
        );
        let info = &d["display"];
        let display = if info["empty"].is_boolean() && info["summary"].is_string() {
            json!({"empty":info["empty"],"summary":info["summary"],"message":info["message"].as_str()})
        } else {
            Value::Null
        };
        *d = json!({"uid":d["uid"],"kind":d["kind"],"name":d["name"],"revision":d["revision"],"display":display});
    }
    Ok(
        json!({"state":"ready","revision":raw["revision"],"devices":devices,"message":raw["message"].as_str()}),
    )
}
fn snapshot_rows(p: &Value, status: &Value) -> Result<Value> {
    if p["selection"].is_null() {
        return rows(p, status);
    }
    let mut v = json!({"revision":status["revision"]});
    v[text(p, "rows")?] = status["devices"].clone();
    rows(p, &v)
}
pub(crate) fn panel_response(p: &Value, args: &Value, epoch: &str, v: Value) -> Result<Value> {
    ensure!(
        v["uid"] == args["uid"]
            && v["revision"] == args["expected_revision"]
            && v["panel"].is_object()
            && items(&p["kinds"])
                .iter()
                .any(|k| k["id"] == args["kind"] && accepts(k, v["uid"].as_str().unwrap_or(""))),
        "conflict: stale or mismatched panel"
    );
    Ok(
        json!({"provider":p["id"],"uid":args["uid"],"display_id":args["display_id"],"declarationHash":args["declarationHash"],
        "owner_epoch":epoch,"revision":v["revision"],"panel":v["panel"]}),
    )
}
fn service_snapshot(c: &Controller, p: &mut Value) {
    let id = p["id"].as_str().unwrap();
    if let Some(host) = c.services.get(id) {
        let mut status = host.status.clone();
        if status.is_null() {
            status = json!({"state":"offline"});
        }
        status["pending"] = json!(host.pending);
        status["queried"] = json!(!host.status.is_null());
        if host
            .declaration
            .as_ref()
            .is_some_and(|h| p["declarationHash"] != *h)
        {
            status = json!({"state":"unavailable","queried":true,"message":"unavailable: restart AudioRouter after provider update"});
        } else if status["state"] != "ready"
            && let Some(last) = &host.last_devices
        {
            if let Ok(d) = snapshot_rows(p, last) {
                p["devices"] = display_only(&d);
                p["queried"] = json!(true);
            }
        } else if status["state"] != "ready"
            && let Some(result) = &host.inventory
        {
            match result {
                Ok(devices) => {
                    p["devices"] = devices.clone();
                    p["queried"] = json!(true);
                }
                Err(e) => p["error"] = json!(e),
            }
        }
        p["state"] = status["state"].clone();
        p["pending"] = json!(host.pending);
        if status["state"] == "ready" {
            match snapshot_rows(p, &status) {
                Ok(d) => {
                    p["devices"] = d;
                    p["queried"] = json!(true);
                    p["owner_epoch"] = status["owner_epoch"].clone();
                }
                Err(e) => {
                    p["error"] = json!(e.to_string());
                    status = json!({"state":"unavailable","queried":true,"message":e.to_string()});
                }
            }
        } else if status["queried"] == true {
            p["error"] = json!(
                status["message"]
                    .as_str()
                    .unwrap_or("状態を確認できません。")
            );
        }
        p["status"] = status;
    }
}
pub(super) fn list(c: &Controller) -> (Vec<Value>, bool) {
    discover();
    let (entries, loading) = {
        let r = registry();
        (r.entries.clone(), r.scanning || r.last.is_none())
    };
    let mut result = Vec::new();
    for mut p in entries {
        match p["transport"].as_str() {
            Some("builtin") => {
                result.insert(0, builtin::catalog(c, p));
                continue;
            }
            Some("service") => {
                service_snapshot(c, &mut p);
            }
            _ => {}
        }
        #[cfg(target_os = "macos")]
        if matches!(p["transport"].as_str(), Some("service" | "helper")) {
            merge_live(&mut p, &c.devices["all"], |uid| {
                crate::direct_monitor::device_id(uid)
                    .and_then(crate::audio::inline_monitor::provider)
            });
        }
        result.push(p);
    }
    filter_claims(&mut result);
    let blocks = removal_blocks(c);
    for p in &mut result {
        if let Some(devices) = p["devices"].as_array_mut() {
            for d in devices {
                d["removeBlocked"] = match &blocks {
                    Ok(reasons) => reasons
                        .get(d["uid"].as_str().unwrap_or_default())
                        .map(|(_, s)| json!(s))
                        .unwrap_or_default(),
                    Err(_) => json!("ルーティングの使用状況を確認できません。"),
                };
            }
        }
    }
    (result, loading)
}

fn filter_claims(result: &mut [Value]) {
    let mut seen = BTreeSet::new();
    let mut conflicts = BTreeSet::new();
    for d in result.iter().flat_map(|p| items(&p["devices"])) {
        if let Some(uid) = d["uid"].as_str()
            && !seen.insert(uid.to_owned())
        {
            conflicts.insert(uid.to_owned());
        }
    }
    for p in result {
        let owner = json!({"driver":p["driver"]});
        if let Some(devices) = p["devices"].as_array_mut() {
            devices.retain(|d| {
                d["uid"]
                    .as_str()
                    .is_some_and(|uid| !conflicts.contains(uid) && owned(&owner, uid))
            });
        }
    }
}

pub(super) struct Job {
    provider: Value,
    request: Value,
    kind: Value,
}
impl Job {
    pub(super) fn finish(self, mut response: Value) -> Value {
        #[cfg(target_os = "macos")]
        let result = helper::call(&self.provider, &self.request).and_then(|v| {
            if self.request["action"] == "create" {
                created(&self.provider, &self.kind, &v)?;
            }
            Ok(v)
        });
        #[cfg(not(target_os = "macos"))]
        let result: Result<Value> = Err(anyhow::anyhow!("unsupported provider"));
        // A mutation may have committed even if its acknowledgement was lost.
        // Reconcile once, never replay it, and leave the worker off the graph writer.
        #[cfg(target_os = "macos")]
        helper::reconcile(self.provider);
        match result {
            Ok(v) => response["data"] = v,
            Err(e) => {
                response["ok"] = json!(false);
                response["error"] = json!({"code":"outcome_unknown","message":e.to_string()});
            }
        }
        response
    }
}
pub(crate) fn created(p: &Value, k: &Value, v: &Value) -> Result<()> {
    let uid = text(v, "uid")?;
    ensure!(
        accepts(k, uid) && owned(p, uid),
        "outcome_unknown: unexpected UID"
    );
    Ok(())
}
fn prepare(p: &Value, action: &str, a: &Value) -> Result<Job> {
    ensure!(
        matches!(
            action,
            "create" | "rename" | "update" | "remove" | "stop" | "put" | "panel"
        ),
        "unsupported operation"
    );
    let mut args = json!({});
    let kind = if action == "create" {
        let kind = text(a, "kind")?;
        let intent = text(a, "request_id")?;
        ensure!(intent.len() <= 128, "invalid request_id");
        args["request_id"] = json!(intent);
        kind
    } else {
        let uid = text(a, "uid")?;
        let d = items(&p["devices"])
            .iter()
            .find(|d| d["uid"] == uid)
            .context("conflict: device unavailable")?;
        ensure!(owned(p, uid), "conflict: HAL ownership");
        args["uid"] = json!(uid);
        args["id"] = d["id"].clone();
        if action != "stop" {
            ensure!(
                p["error"].is_null() && p["pending"] != true,
                "conflict: refresh required"
            );
            ensure!(
                a["revision"].is_u64() && a["revision"] == d["revision"],
                "conflict: stale device revision"
            );
            args["expected_revision"] = a["revision"].clone();
            if p["transport"] == "service" {
                ensure!(
                    text(a, "owner_epoch")? == text(p, "owner_epoch")?,
                    "conflict: owner changed"
                );
                args["owner_epoch"] = a["owner_epoch"].clone();
            }
        }
        text(d, "kind")?
    };
    let k = items(&p["kinds"])
        .iter()
        .find(|k| k["id"] == kind)
        .context("unsupported kind")?;
    let op = if matches!(action, "put" | "panel") {
        text(&p["selection"], action)?
    } else {
        text(k, action)?
    };
    let fields = match action {
        "create" | "rename" => &k["createFields"],
        "update" => &k["settings"],
        _ => &Value::Null,
    };
    if !fields.is_null() {
        args["values"] = values(fields, &a["values"], action == "create")?;
        if action == "rename" {
            ensure!(
                args["values"].as_object().is_some_and(|v| v.len() == 1)
                    && args["values"]["name"].is_string(),
                "invalid rename"
            );
        }
    }
    Ok(Job {
        provider: p.clone(),
        kind: k.clone(),
        request: json!({"version":1,"op":op,"action":action,"kind":kind,"args":args}),
    })
}

// An inspection is never a revision or an owner epoch. Copy only display fields.
pub(crate) fn inventory(p: &Value, v: &Value) -> Result<Value> {
    let input = v[text(p, "rows")?]
        .as_array()
        .context("invalid inventory")?;
    ensure!(input.len() <= 256, "too many devices");
    let mut seen = BTreeSet::new();
    let mut out = vec![];
    for row in input {
        let uid = text(row, "uid")?;
        let kind = text(row, "kind")?;
        ensure!(
            items(&p["kinds"])
                .iter()
                .any(|k| k["id"] == kind && accepts(k, uid))
                && seen.insert(uid)
                && owned(p, uid),
            "conflict: inventory UID"
        );
        out.push(json!({"uid":uid,"kind":kind,"name":text(row,"name")?,"readonly":true}));
    }
    Ok(Value::Array(out))
}
pub(crate) fn device_method<'a>(
    p: &'a Value,
    action: &str,
    args: &Value,
) -> Result<(&'a Value, &'a str)> {
    ensure!(
        p["transport"] == "service"
            && p["selection"].is_null()
            && matches!(action, "create" | "rename" | "update" | "remove"),
        "unsupported service action"
    );
    let k = items(&p["kinds"])
        .iter()
        .find(|k| k["id"] == args["kind"])
        .context("unsupported device kind")?;
    if action != "create" {
        let uid = text(args, "uid")?;
        ensure!(accepts(k, uid) && owned(p, uid), "conflict: service UID");
    }
    Ok((k, text(k, action)?))
}
fn service_command(c: &mut Controller, p: &Value, action: &str, a: &Value) -> Result<Value> {
    let id = text(p, "id")?;
    ensure!(a["provider"] == id, "conflict: service identity");
    let selection = p["selection"].is_object();
    if let Some(hash) = a.get("declarationHash") {
        ensure!(hash == &p["declarationHash"], "conflict: provider changed");
    }
    let host = c.services.resolve(id, selection)?;
    host.bind(text(p, "declarationHash")?)?;
    if matches!(action, "refresh" | "inspect") {
        if action == "inspect" {
            ensure!(p["inspect"] == "inventory", "unsupported inventory");
            if host.status["state"] == "ready" {
                return Ok(display_only(&p["devices"]));
            }
        }
        if host.pending {
            return Ok(json!({"pending":true}));
        }
        return host.submit(action, &json!({}));
    }
    let job = prepare(p, action, a)?;
    let mut args = job.request["args"].clone();
    if !selection {
        args["kind"] = job.kind["id"].clone();
        device_method(p, action, &args)?;
        return host.submit(action, &args);
    }
    ensure!(
        matches!(action, "create" | "rename" | "put" | "panel" | "remove"),
        "unsupported selection action"
    );
    let fields = args.as_object_mut().unwrap();
    fields.remove("id");
    fields.insert("kind".into(), job.kind["id"].clone());
    if matches!(action, "panel" | "put") {
        ensure!(
            a["declarationHash"] == p["declarationHash"]
                && a.as_object().is_some_and(|m| m.len() == 6),
            "conflict: stale or invalid selection envelope"
        );
        if action == "panel" {
            args["display_id"] = json!(text(a, "display_id")?);
            args["declarationHash"] = p["declarationHash"].clone();
        } else {
            ensure!(
                a["payload"].is_object() && serde_json::to_vec(&a["payload"])?.len() <= 65536,
                "invalid_request: payload"
            );
            args["payload"] = a["payload"].clone();
        }
    }
    if let Some(values) = args.as_object_mut().unwrap().remove("values") {
        args["name"] = values["name"].clone();
    }
    let result = host.submit(action, &args)?;
    if action == "create" && !result.is_null() {
        created(p, &job.kind, &result)?;
    }
    Ok(result)
}

pub(super) fn command(c: &mut Controller, op: &str, a: &Value) -> Result<Value> {
    let id = text(a, "provider")?;
    let action = op
        .strip_prefix("provider.")
        .context("unsupported operation")?;
    if action == "remove" {
        check_removal(c, std::iter::once(text(a, "uid")?))?;
    }
    let (catalog, _) = list(c);
    let p = catalog
        .iter()
        .find(|p| p["id"] == id)
        .context("unverified provider")?;
    if p["transport"] == "service" {
        return service_command(c, p, action, a);
    }
    if action == "refresh" {
        return match p["transport"].as_str() {
            #[cfg(target_os = "macos")]
            Some("helper") => {
                helper::refresh(p)?;
                Ok(json!({"pending":true}))
            }

            _ => anyhow::bail!("unsupported refresh"),
        };
    }
    if p["transport"] == "builtin" {
        if action != "create" {
            ensure!(
                items(&p["devices"]).iter().any(|d| d["uid"] == a["uid"]),
                "conflict: device unavailable"
            );
        }
        return builtin::command(c, p, op, a);
    }
    let job = prepare(p, action, a)?;
    match p["transport"].as_str() {
        Some("helper") => {
            #[cfg(target_os = "macos")]
            ensure!(helper::reserve(p)?, "provider busy");
            c.provider_job = Some(job);
            Ok(Value::Null)
        }
        _ => anyhow::bail!("unsupported provider operation"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unassigned_fixed_device_has_one_panel_target_without_a_processor() {
        let p = json!({"id":"example.device","transport":"fixed","devices":[{"uid":"port"}]});
        assert_eq!(
            device_target(std::slice::from_ref(&p), "example.device", "port").unwrap(),
            Some(&p)
        );
        assert!(device_target(std::slice::from_ref(&p), "other.provider", "port").is_err());
        assert!(
            device_target(std::slice::from_ref(&p), "example.device", "missing")
                .unwrap()
                .is_none()
        );
        assert!(device_target(&[p.clone(), p], "example.device", "port").is_err());
    }
    #[test]
    fn standalone_requires_fixed_signed_metadata_and_matching_response() {
        let mut p = json!({"version":1,"id":"example.voice","name":"Voice","transport":"fixed",
            "kinds":[{"id":"input","title":"Voice","uid":"example.voice.input","inputs":1,"outputs":0,"rate":48000}],
            "standalone":{"load":"get","save":"put"}});
        assert!(check(&p).is_err());
        p["helperSHA256"] = json!("0".repeat(64));
        check(&p).unwrap();
        p["standalone"]["load"] = json!("put");
        assert!(check(&p).is_err());
        let v = json!({"ok":true,"data":{"uid":"u","revision":"default","origin":"default","params":{}}});
        assert!(standalone_result(v.clone(), "u").is_ok());
        assert!(standalone_result(v, "v").is_err());
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn signed_catalog_routes_only_approved_services_without_user_preferences() {
        let mut ac: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/selection-provider.json"))
                .unwrap();
        initialize(&mut ac);
        let mut wrong = ac.clone();
        wrong["driver"] = json!("example.sound.driver");
        let fixed = json!({"id":"dev.amas.koe","transport":"fixed"});
        assert!(
            service_targets(&[fixed, wrong, native("other.example", (1, 0), "ports")]).is_empty()
        );
        let targets = service_targets(std::slice::from_ref(&ac));
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].0, ac["id"]);
        assert_eq!(targets[0].1, ac["declarationHash"]);
        assert!(targets[0].2);
    }
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires signed fixed provider, matching driver and fresh isolated HOME"]
    fn signed_standalone_round_trip() {
        let path = |name| fs::canonicalize(std::env::var_os(name).unwrap()).unwrap();
        let home = path("HOME");
        assert!(
            home.starts_with("/private/tmp")
                && home == path("AUDIOROUTER_HOME")
                && path("XDG_CONFIG_HOME") == home.join("config")
                && fs::read_dir(home.join("config")).unwrap().next().is_none()
        );
        let app = path("FIXED_TEST_APP");
        let driver = path("FIXED_TEST_DRIVER");
        let p =
            crate::inline_loader::registration::verify_declaration(&app, std::iter::once(driver))
                .unwrap();
        check(&p).unwrap();
        let uid = text(&p["kinds"][0], "uid").unwrap();
        let mut registered = p.clone();
        registered["appPath"] = json!("/Applications/Koe.app");
        assert!(crate::inline_loader::registration::standalone_role(
            &registered,
            uid
        ));
        let call = |key: &str, args: Value| -> Result<Value> {
            let q = json!({"version":1,"op":p["standalone"][key],"args":args});
            standalone_result(helper::call(&p, &q)?, uid)
        };
        let load = || call("load", json!({"uid":uid})).unwrap();
        let initial = load();
        assert_eq!(initial["origin"], "default");
        let args =
            json!({"uid":uid,"expected_revision":initial["revision"],"params":initial["params"]});
        let saved = call("save", args.clone()).unwrap();
        assert_eq!(saved["origin"], "config");
        assert_eq!(saved, load());
        assert!(call("save", args).is_err());
        assert_eq!(saved, load());
        assert!(fs::read_dir(home.join("config")).unwrap().next().is_some());
    }
    #[test]
    fn panel_envelopes_isolate_two_providers_and_stale_edits() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Controller::new(dir.path().into()).unwrap();
        for (provider, key) in [
            (crate::distribution::SELECTION_ID, "rowsA"),
            ("example.second", "independent"),
        ] {
            let mut p = native(provider, (4, 0), key);
            p["selectionProfile"] = json!(2);
            p["selection"] = json!({"panel":"view","put":"choose","protect":"guard"});
            p["kinds"][0].as_object_mut().unwrap().remove("update");
            check(&p).unwrap();
            initialize(&mut p);
            let uid = format!("{provider}.port.unique");
            let mut raw = json!({"state":"ready","revision":3,"private":"hidden"});
            raw[key] = json!([{"uid":uid,"name":"Signal","private":"hidden","display":{"summary":"OK","empty":false}}]);
            let mut status = selection_status(&p, &raw).unwrap();
            assert!(!status.to_string().contains("hidden"));
            status["owner_epoch"] = json!("same");
            let host = c.services.get_mut(provider).unwrap();
            host.status = status;
            host.mock = Some(|action, args| {
                assert_eq!(action, "put");
                assert_eq!(args["expected_revision"], 3);
                assert_eq!(args["payload"]["uid"], "untrusted");
                assert_ne!(args["uid"], "untrusted");
                assert!(args.get("op").is_none());
                Ok(json!({}))
            });
            service_snapshot(&c, &mut p);
            let mut a = json!({"uid":uid,"provider":provider,"owner_epoch":"same","revision":3,
                "declarationHash":p["declarationHash"],"payload":{"uid":"untrusted","op":"remove","expected_revision":55}});
            service_command(&mut c, &p, "put", &a).unwrap();
            a["revision"] = json!(2);
            assert!(service_command(&mut c, &p, "put", &a).is_err());
            a["revision"] = json!(3);
            a["op"] = json!("remove");
            assert!(service_command(&mut c, &p, "put", &a).is_err());
            let request = json!({"uid":uid,"expected_revision":3,"kind":"port","display_id":"window-1","declarationHash":p["declarationHash"]});
            let mut panel = json!({"uid":uid,"revision":3,"panel":{"provider":"foreign","display_id":"window-2"}});
            let result = panel_response(&p, &request, "same", panel.clone()).unwrap();
            assert_eq!(result["display_id"], "window-1");
            assert_eq!(result["provider"], provider);
            panel["uid"] = json!("foreign");
            assert!(panel_response(&p, &request, "same", panel).is_err());
        }
    }
    fn fixture() -> Value {
        serde_json::from_str(include_str!("../../protocol/tests/device-provider.json")).unwrap()
    }
    // Two unrelated native roles with no selection, no stereo assumption
    // and different row keys. These do not extend the shipping allowlist.
    fn native(id: &str, channels: (u32, u32), key: &str) -> Value {
        let mut p = json!({"version":1,"id":id,"driver":format!("{id}.driver"),"name":id,
            "transport":"service","service":"AudioDeviceService","inspect":"inventory",
            "list":format!("{id}.list"),"rows":key,
            "kinds":[{"id":"port","uidPrefix":format!("{id}.port."),"title":"Port",
              "inputs":channels.0,"outputs":channels.1,"rate":44100,
              "create":format!("{id}.make"),"remove":format!("{id}.drop"),
              "update":format!("{id}.edit"),"settings":[{"key":"pad","title":"Pad","type":"bool"}]}]});
        check(&p).unwrap();
        initialize(&mut p);
        p
    }
    #[test]
    fn independent_services_bind_identity_status_methods_and_completion() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Controller::new(dir.path().into()).unwrap();
        let mut a = native("example.input", (1, 0), "ports");
        let mut b = native("example.output", (0, 8), "lines");
        for p in [&a, &b] {
            let id = text(p, "id").unwrap();
            let host = c.services.resolve(id, false).unwrap();
            host.bind(text(p, "declarationHash").unwrap()).unwrap();
            host.status = json!({"state":"ready","owner_epoch":id,"revision":7});
            host.status[text(p, "rows").unwrap()] =
                json!([{"uid":format!("{id}.port.one"),"name":"Same"}]);
        }
        c.services.get_mut("example.input").unwrap().mock = Some(|action, args| {
            assert_eq!(action, "update");
            assert_eq!(args["uid"], "example.input.port.one");
            Ok(json!({"reply":"A"}))
        });
        c.services.get_mut("example.output").unwrap().mock = Some(|action, args| {
            assert_eq!(action, "update");
            assert_eq!(args["uid"], "example.output.port.one");
            Ok(json!({"reply":"B"}))
        });
        service_snapshot(&c, &mut a);
        service_snapshot(&c, &mut b);
        for (target, foreign, reply) in [(&a, &b, "A"), (&b, &a, "B")] {
            let mut args = json!({"provider":target["id"],"uid":target["devices"][0]["uid"],
                 "owner_epoch":target["owner_epoch"],"revision":7,"values":{"pad":true}});
            assert_eq!(
                service_command(&mut c, target, "update", &args).unwrap()["reply"],
                reply
            );
            assert!(service_command(&mut c, foreign, "update", &args).is_err());
            assert!(service_command(&mut c, target, "put", &args).is_err());
            let wire = json!({"kind":"port","uid":args["uid"]});
            assert_eq!(
                device_method(target, "update", &wire).unwrap().1,
                target["kinds"][0]["update"]
            );
            assert!(device_method(foreign, "update", &wire).is_err());
            assert!(device_method(target, "protect", &wire).is_err());
            args["owner_epoch"] = foreign["owner_epoch"].clone();
            assert!(service_command(&mut c, target, "update", &args).is_err());
            args["owner_epoch"] = target["owner_epoch"].clone();
            args["uid"] = foreign["devices"][0]["uid"].clone();
            assert!(service_command(&mut c, target, "update", &args).is_err());
        }
        assert!(c.services.resolve("example.input", true).is_err());
        assert!(
            c.services
                .resolve(crate::distribution::SELECTION_ID, false)
                .is_err()
        );
        assert!(
            c.services
                .get(crate::distribution::SELECTION_ID)
                .unwrap()
                .status
                .is_null()
        );
        let (tx, rx) = mpsc::channel();
        c.services.get_mut("example.input").unwrap().job = Some(rx);
        c.services.get_mut("example.output").unwrap().pending = true;
        tx.send(Ok(json!({"reply":"A"}))).unwrap();
        let (id, work) = c.services.take_job().unwrap();
        assert_eq!(id, "example.input");
        c.services
            .get_mut(&id)
            .unwrap()
            .finish(&work.recv().unwrap());
        assert!(c.services.get("example.output").unwrap().pending);
    }
    #[test]
    fn inspection_has_no_edit_authority_and_cannot_cross_declarations() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Controller::new(dir.path().into()).unwrap();
        let mut p = native("example.input", (1, 0), "ports");
        let row = json!({"uid":"example.input.port.one","kind":"port","name":"Signal","revision":7,"id":"private","owner_epoch":"secret"});
        assert!(inventory(&p, &json!({"ports":[row,row]})).is_err());
        let d = inventory(&p, &json!({"ports":[row]})).unwrap();
        assert_eq!(
            d,
            json!([{"uid":row["uid"],"kind":"port","name":"Signal","readonly":true}])
        );
        let host = c.services.resolve("example.input", false).unwrap();
        host.bind(text(&p, "declarationHash").unwrap()).unwrap();
        host.inventory = Some(Ok(d));
        let mut replaced = p.clone();
        service_snapshot(&c, &mut p);
        assert_eq!(p["queried"], true);
        assert!(p["owner_epoch"].is_null());
        assert!(
            prepare(
                &p,
                "remove",
                &json!({"uid":row["uid"],"revision":7,"owner_epoch":"secret"})
            )
            .is_err()
        );
        replaced["declarationHash"] = json!("changed");
        service_snapshot(&c, &mut replaced);
        assert_eq!(replaced["devices"], json!([]));
        assert_eq!(replaced["status"]["state"], "unavailable");
    }
    #[test]
    fn removal_protects_paused_draft_active_and_direct_service_paths() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = Controller::new(dir.path().into()).unwrap();
        c.safety.paused = true;
        let key = "1".repeat(32);
        let uid = format!("{}.{key}", crate::distribution::SELECTION_ID);
        let graph = json!({"devices":[{"name":"voice","device":format!("id:coreaudio:{uid}")}],"routes":[{"from":"voice","to":"id:missing","from_channels":[1],"to_channels":[1],"mute":true}]});
        c.manual = Some(graph.clone());
        let args = json!({"provider":"example.sound","uid":uid,"revision":7});
        assert!(
            command(&mut c, "provider.remove", &args)
                .unwrap_err()
                .to_string()
                .contains("現在のルーティング")
        );
        c.manual = None;
        c.draft = Some(graph.clone());
        assert!(
            check_removal(&c, [uid.as_str()])
                .unwrap_err()
                .to_string()
                .contains("下書き")
        );
        c.draft = None;
        c.active = json!([graph]);
        assert!(check_removal(&c, [uid.as_str()]).is_err());
        assert!(check_removal(&c, ["different"]).is_ok());
        c.active = Value::Null;
        assert!(check_removal(&c, [uid.as_str()]).is_ok());
        c.devices = policy::with_system_devices(
            &json!({"all":[{"id":"input","uid":uid,"isDefaultInput":true,"maxInputChannels":2}]}),
        );
        assert!(
            check_removal(&c, [uid.as_str()])
                .unwrap_err()
                .to_string()
                .contains("system:input")
        );
    }
    #[test]
    fn third_party_create_configure_and_read_only() {
        let mut p = fixture();
        check(&p).unwrap();
        let a = json!({"kind":"line","request_id":"abc","values":{"name":"  Voice  "}});
        let job = prepare(&p, "create", &a).unwrap();
        assert_eq!(job.request["op"], "make");
        assert_eq!(
            job.request["args"]["values"],
            json!({"name":"Voice","mode":"stereo"})
        );
        let d = json!({"uid":"example.sound.line.1","name":"Voice","values":{"pad":false}});
        created(&p, &job.kind, &d).unwrap();
        p["devices"] = rows(
            &p,
            &json!({"revision":7,"devices":[d,{"uid":"example.sound.monitor.1","name":"Voice"}]}),
        )
        .unwrap();
        let mut update = json!({"uid":d["uid"],"revision":7,"values":{"pad":true}});
        let edit = prepare(&p, "update", &update).unwrap();
        assert_eq!(edit.request["op"], "edit");
        assert_eq!(edit.request["args"]["values"], json!({"pad":true}));
        update["revision"] = json!(8);
        assert!(prepare(&p, "update", &update).is_err());
        update["revision"] = json!(7);
        update["values"]["extra"] = json!(true);
        assert!(prepare(&p, "update", &update).is_err());
        assert!(
            prepare(
                &p,
                "remove",
                &json!({"uid":"example.sound.monitor.1","revision":7})
            )
            .is_err()
        );
        assert!(
            prepare(
                &p,
                "create",
                &json!({"kind":"readonly","request_id":"b","values":{}})
            )
            .is_err()
        );
    }
    #[test]
    fn reject_ambiguous_or_reserved_claims() {
        let mut p = fixture();
        p["kinds"][1]["uidPrefix"] = json!("example.sound.line.2");
        assert!(check(&p).is_err());
        p["kinds"][1]["uidPrefix"] = json!("dev.amas.appcapture.");
        assert!(check(&p).is_err());
        let mut claims = [
            json!({"devices":[{"uid":"example.sound.line.1"}]}),
            json!({"devices":[{"uid":"example.sound.line.1"}]}),
        ];
        filter_claims(&mut claims);
        assert!(claims.iter().all(|p| items(&p["devices"]).is_empty()));
    }
    #[test]
    fn fixed_devices_cannot_create() {
        let mut p = json!({"version":1,"id":"example.sound","name":"Sound","transport":"fixed","kinds":[{"id":"only","uid":"example.sound.mic","title":"Mic","inputs":1,"outputs":0,"rate":48000}]});
        check(&p).unwrap();
        p["kinds"][0]["create"] = json!("create");
        assert!(check(&p).is_err());
    }
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires a Developer ID signed app stage and its installed root-owned driver"]
    fn signed_stage() {
        let path = std::env::var("DEVICE_PROVIDER_STAGE").unwrap();
        let p = crate::inline_loader::registration::declaration(
            Path::new(&path),
            Path::new("/Library/Audio/Plug-Ins/HAL"),
        )
        .expect("signed provider declaration");
        if p["transport"] != "builtin" {
            check(&p).unwrap();
        }
        assert_eq!(p["panelInfo"]["ABIVersion"], 1);
        assert_eq!(p["panelInfo"]["SymbolPrefix"], "audio_device_ui");
        assert_eq!(p["teamID"], "P5X9736J6B");
    }
    #[test]
    fn rescan_keeps_last_success_but_discards_changed_declarations_and_late_replies() {
        let mut p = fixture();
        initialize(&mut p);
        let mut r = Registry::default();
        r.replace(vec![p.clone()]);
        assert_eq!(r.entries[0]["queried"], false);
        assert_eq!(r.entries[0]["pending"], false);
        r.complete(&p, Ok(json!([])));
        assert_eq!(r.entries[0]["queried"], true);
        let cached = json!([{"uid":"example.sound.line.previous"}]);
        r.complete(&p, Ok(cached.clone()));
        r.replace(vec![p.clone()]);
        r.complete(&p, Err(anyhow::anyhow!("timeout")));
        assert_eq!(r.entries[0]["devices"], cached);
        assert_eq!(r.entries[0]["error"], "timeout");
        let mut next = fixture();
        next["helperSHA256"] = json!("1".repeat(64));
        initialize(&mut next);
        r.replace(vec![next]);
        r.complete(&p, Ok(cached));
        assert_eq!(r.entries[0]["devices"], json!([]));
        assert_eq!(r.entries[0]["queried"], false);
    }

    #[test]
    fn dormant_endpoints_need_live_driver_ownership_and_no_revision_is_invented() {
        let mut p = fixture();
        initialize(&mut p);
        let all = json!([{"name":"A","uid":"example.sound.line.1"},{"name":"A","uid":"example.sound.line.2"},{"name":"B","uid":"example.sound.monitor.1"},{"name":"B","uid":"example.sound.monitor.1"}]);
        merge_live(&mut p, &all, |uid| match uid {
            "example.sound.line.1" => None,
            "example.sound.line.2" => Some("other.driver".into()),
            _ => Some("example.sound.driver".into()),
        });
        assert_eq!(
            p["devices"],
            json!([{"name":"B","uid":"example.sound.monitor.1","kind":"readonly","halOnly":true}])
        );
    }

    #[test]
    fn service_capabilities_and_owner_are_checked_per_operation() {
        let mut p: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/selection-provider.json"))
                .unwrap();
        check(&p).unwrap();
        let uid = format!("{}1", p["kinds"][0]["uidPrefix"].as_str().unwrap());
        p["devices"] = json!([{"uid":uid,"kind":"input","revision":4,"id":"i"}]);
        p["owner_epoch"] = json!("current");
        let mut args = json!({"uid":uid,"revision":4,"owner_epoch":"old"});
        assert!(prepare(&p, "remove", &args).is_err());
        args["owner_epoch"] = json!("current");
        assert_eq!(
            prepare(&p, "remove", &args).unwrap().request["args"]["owner_epoch"],
            "current"
        );
        p["kinds"][0]["remove"] = p["selection"]["put"].clone();
        assert!(check(&p).is_err());
        let mut third = fixture();
        third["selection"] = p["selection"].clone();
        assert!(check(&third).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "run protocol/tests/signed-helper.py with a Developer ID Application identity"]
    fn signed_helper_round_trip() {
        use crate::inline_loader::registration::verify_declaration;
        let root = std::path::PathBuf::from(std::env::var_os("DEVICE_PROVIDER_FIXTURE").unwrap());
        let app = root.join("Sound.app");
        let driver = root.join("Sound.driver");
        let mut p = verify_declaration(&app, std::iter::once(driver.clone())).unwrap();
        check(&p).unwrap();
        initialize(&mut p);
        assert_eq!(p["id"], "example.sound");
        // The fixture is run as a single isolated test, with no installed
        // providers. Exercise the same public dispatch used by the dashboard.
        assert_eq!(
            std::env::var_os("AUDIOROUTER_HOME").unwrap(),
            root.as_os_str()
        );
        let mut c = Controller::new(root.clone()).unwrap();
        let mut other = fixture();
        other["id"] = json!("example.other");
        initialize(&mut other);
        {
            let mut r = registry();
            r.last = Some(Instant::now());
            r.replace(vec![p.clone(), other]);
        }
        for _ in 0..3 {
            let res = c.respond(json!({"op":"provider.list","args":{}}));
            assert_eq!(res["ok"], true);
            let r = registry();
            assert!(
                r.busy.is_empty()
                    && r.entries.iter().all(|e| e["queried"] == false
                        && e["pending"] == false
                        && e["error"].is_null())
            );
        }
        let query = json!({"op":"provider.refresh","args":{"provider":p["id"]}});
        assert_eq!(c.respond(query.clone())["ok"], true);
        assert_eq!(c.respond(query)["ok"], true);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !registry().busy.is_empty() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        {
            let r = registry();
            assert_eq!(r.entries[0]["devices"][0]["revision"], 7);
            assert_eq!(r.entries[1]["queried"], false);
            assert!(r.entries[1]["error"].is_null());
        }
        let create = |id: &str| {
            let job = prepare(
                &p,
                "create",
                &json!({"kind":"line","request_id":id,"values":{"name":"Voice"}}),
            )?;
            let reply = helper::call(&p, &job.request)?;
            created(&p, &job.kind, &reply)?;
            Ok::<_, anyhow::Error>(reply)
        };
        let made = create("intent").unwrap();
        assert_eq!(made, create("intent").unwrap());
        assert!(
            create("foreign")
                .unwrap_err()
                .to_string()
                .contains("unexpected UID")
        );
        assert!(
            create("timeout")
                .unwrap_err()
                .to_string()
                .contains("timeout")
        );
        let reply = helper::call(
            &p,
            &json!({"version":1,"op":p["list"],"action":"list","args":{}}),
        )
        .unwrap();
        p["devices"] = rows(&p, &reply).unwrap();
        assert_eq!(p["devices"][0]["uid"], made["uid"]);
        let mut args = json!({"uid":made["uid"],"revision":7,"values":{"pad":true}});
        let edit = prepare(&p, "update", &args).unwrap();
        assert_eq!(helper::call(&p, &edit.request).unwrap()["revision"], 8);
        args["revision"] = json!(8);
        assert!(prepare(&p, "update", &args).is_err());
        let mut wrong = p.clone();
        wrong["teamID"] = json!("0000000000");
        assert!(
            helper::call(&wrong, &edit.request)
                .unwrap_err()
                .to_string()
                .contains("signature")
        );
        // Corrupt a disposable private copy, never the staged signed app.
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap();
        fs::create_dir_all(path.join("Contents/Helpers")).unwrap();
        fs::write(
            path.join("Contents/Helpers/AudioRouterDeviceProvider"),
            b"changed",
        )
        .unwrap();
        p["appPath"] = json!(path);
        assert!(
            helper::call(&p, &edit.request)
                .unwrap_err()
                .to_string()
                .contains("bytes")
        );
    }
}
