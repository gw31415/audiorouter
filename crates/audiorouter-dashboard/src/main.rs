//! Native client. Only the IO worker connects to the control socket.
mod activation;
#[cfg(native_forms)]
mod composite_edit;
mod dialog;
mod failure;
#[cfg(native_forms)]
mod patch_graph;
use dialog::Edit;
#[cfg(target_os = "macos")]
mod device_ui;
mod input;

#[cfg(native_forms)]
mod native_forms;
#[cfg(target_os = "macos")]
mod signed_ui;
mod view;
use gpui::{prelude::*, *};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const BG: u32 = 0x11151c;
const PANEL: u32 = 0x1a202b;
const LINE: u32 = 0x303a49;
const MUTED: u32 = 0x9caec5;
const TEXT: u32 = 0xe6edf7;
const ACCENT: u32 = 0x72dcca;
const ACTIVE: u32 = 0x214842;
const RED: u32 = 0x832f42;
fn row() -> Div {
    div().flex().flex_row().items_center().gap_2()
}
fn col() -> Div {
    div().flex().flex_col().gap_2()
}
fn label(x: impl Into<SharedString>) -> Div {
    div()
        .text_color(rgb(MUTED))
        .text_size(px(12.))
        .child(x.into())
}
fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn strval(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
fn title(x: &str) -> &str {
    match x {
        "preset" => "プリセット",
        "selected" => "選択中",
        "channels" => "チャンネル",
        "devices" => "機器",
        "diagnostics" => "診断",
        "changes" => "変更",
        "log" => "ログ",
        "draft.apply" => "配線を適用",
        "draft.discard" => "破棄",
        "scene.save" => "プリセットとして保存",
        "selection.auto" => "自動",
        "live.reset" => "元に戻す",
        _ => x,
    }
}
fn call(op: &str, args: Value) -> ActionSpec {
    ActionSpec::Call(op.to_owned(), args)
}
fn ask(op: &str, args: Value, name: &str, value: &str) -> ActionSpec {
    ActionSpec::Edit(op.into(), args, name.into(), value.into())
}
#[derive(Clone, Hash)]
enum ActionSpec {
    Multi(String, String, bool, Value),
    Call(String, Value),
    Edit(String, Value, String, String),
    Confirm,
    Cancel,
    Panel(&'static str),
    Processor(String),
    Device(String),
    Card(String),
    DeviceOptions(String),
    Pin(String),
    Unpin(String),
    Item(&'static str, String),
    Virtual(&'static str, Value),
    Connect(String, String),
    Channels(view::channels::Change),
    Tab(String, String),
    Focus(usize),
    Port(String),
    Zoom(i16),
    Align,
    Center,
    Lock,
}
impl ActionSpec {
    // A reorder during a pointer press must never retarget its release to a
    // different endpoint, action or preset that inherited the same row.
    fn control_id(&self, ordinal: usize) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        (self, ordinal).hash(&mut hasher);
        hasher.finish()
    }
}
struct State {
    status: Value,
    devices: Value,
    meters: Value,
    logs: Value,
    draft: Value,
}
enum Update {
    Quit,
    Activate(Value),
    Sync(Box<State>, Option<Result<u64, String>>),
    Levels(Value),
    Flow,
    #[cfg(native_forms)]
    PatchCatalog(Result<Value, String>),
    #[cfg(native_forms)]
    PatchApplied(Result<Value, String>),
    #[cfg(native_forms)]
    Registered(Value, Result<Value, String>),
    Message(String),
    DeviceCreated(String, String),
    #[cfg(target_os = "macos")]
    DeviceReply(usize, String, Result<(), String>),
    #[cfg(native_forms)]
    VirtualReview(Value, Value, Value),
    #[cfg(native_forms)]
    FormReply(u64, Result<Value, String>, String, Value),
    #[cfg(target_os = "macos")]
    PresetForm(Value, Result<Value, String>),
    DeviceRemoved(String),
    OpenFolder(std::path::PathBuf),
    Plan(Value, String, Value),
}
fn rpc(op: &str, args: Value, rev: Value) -> Result<Value, String> {
    let mut msg = json!({"api_version":1,"op":op,"args":args});
    if !rev.is_null() {
        msg["if_revision"] = rev
    }
    let r = audiorouter::send(&msg).map_err(|e| e.to_string())?;
    if r["ok"] == true {
        Ok(r)
    } else {
        let message = strval(&r["error"]["message"]);
        if message.contains("virtual device name") && message.contains("already in use") {
            return Err("同じ名前の仮想デバイスがあります。".into());
        }
        if message.contains("apply or discard the pending routing draft first") {
            return Err("先に配線の下書きを適用または破棄してください。".into());
        }
        Err(message
            .replace(
                "scene is in use",
                "使用中または起動時に選択されたプリセットです。",
            )
            .replace("unknown scene", "プリセットが見つかりません。")
            .replace("scene", "プリセット"))
    }
}
fn selection_request(data: &Value, op: String, mut args: Value) -> (String, Value) {
    if data["paused"] == true
        && matches!(
            op.as_str(),
            "selection.auto" | "scene.apply" | "preset.apply"
        )
    {
        let snapshot = &data["snapshot"];
        let same = match op.as_str() {
            "selection.auto" => snapshot["selection"] == json!({}),
            "scene.apply" => args["id"].is_string() && snapshot["selection"]["scene"] == args["id"],
            _ => args["id"].is_string() && snapshot["selection"]["preset"] == args["id"],
        };
        if same && snapshot["override"] != true {
            return ("engine.resume".into(), json!({}));
        }
        args["resume"] = json!(true);
    }
    (op, args)
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn off_preserves_live_on_return_and_resumes_another_selection_after_apply() {
    let mut d =
        json!({"paused":true,"snapshot":{"scene":"desk","selection":{},"params":{"gain":-4}}});
    assert_eq!(
        selection_request(&d, "selection.auto".into(), json!({})),
        ("engine.resume".into(), json!({}))
    );
    for key in ["scene", "preset"] {
        let op = format!("{key}.apply");
        d["snapshot"] = json!({(key):"desk","selection":{}});
        // The effective automatic choice is not an explicit selection.
        assert_eq!(
            selection_request(&d, op.clone(), json!({"id":"desk"})),
            (op.clone(), json!({"id":"desk","resume":true}))
        );
        d["snapshot"]["selection"][key] = json!("desk");
        assert_eq!(
            selection_request(&d, op, json!({"id":"desk"})),
            ("engine.resume".into(), json!({}))
        );
        assert_eq!(
            selection_request(&d, "selection.auto".into(), json!({})),
            ("selection.auto".into(), json!({"resume":true}))
        );
    }
    let other = json!({"id":"other"});
    assert_eq!(
        selection_request(&d, "preset.apply".into(), other.clone()).1,
        json!({"id":"other","resume":true})
    );
    d["paused"] = json!(false);
    assert_eq!(
        selection_request(&d, "preset.apply".into(), other.clone()).1,
        other
    );
}

fn runtime_error(reply: &Value) -> Option<&str> {
    reply["runtime_error"]
        .as_str()
        .or_else(|| reply["data"]["runtime_error"].as_str())
        .filter(|s| !s.is_empty())
}
fn config_folder(reply: &Value) -> Result<std::path::PathBuf, String> {
    let root = std::path::PathBuf::from(strval(&reply["data"]["root"]));
    if !root.is_absolute() || !root.is_dir() {
        return Err("設定フォルダが見つかりません。".into());
    }
    Ok(root)
}
#[cfg(test)]
#[::core::prelude::v1::test]
fn config_folder_accepts_only_existing_absolute_directories() {
    let dir = std::env::temp_dir();
    assert_eq!(config_folder(&json!({"data":{"root":dir}})).unwrap(), dir);
    for root in [
        ".",
        "~",
        "$HOME",
        "/dev/null",
        "https://example.org",
        "$(pwd)",
    ] {
        assert!(config_folder(&json!({"data":{"root":root}})).is_err());
    }
}
fn execute(op: &str, args: Value, rev: Value, devices: &Value) -> Result<Update, String> {
    if op == "config.openFolder" {
        let root = config_folder(&rpc("config.paths", json!({}), rev)?)?;
        return Ok(Update::OpenFolder(root));
    }
    if op == "service.stop" {
        return match audiorouter::request(op, json!({})) {
            Ok(reply) if reply["ok"] == true => Ok(Update::Quit),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
                ) =>
            {
                Ok(Update::Quit)
            }
            Ok(reply) => Err(format!(
                "終了できませんでした — {}",
                strval(&reply["error"]["message"])
            )),
            Err(e) => Err(format!("終了できませんでした — {e}")),
        };
    }
    if op == "service.start" {
        let path = std::env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name(format!("audiorouter{}", std::env::consts::EXE_SUFFIX));
        let o = std::process::Command::new(path)
            .args(["service", "start"])
            .output()
            .map_err(|e| e.to_string())?;
        if !o.status.success() {
            return Err(String::from_utf8_lossy(&o.stderr).into_owned());
        }
        return Ok(Update::Message(String::new()));
    }
    #[cfg(native_forms)]
    if op == "virtual.plan" {
        let reply = rpc(op, json!({}), rev.clone())?;
        return Ok(Update::VirtualReview(
            args["serial"].clone(),
            rev,
            reply["data"].clone(),
        ));
    }
    let mut args = args;
    // Local context for the confirmation only. Do not pass the current
    // graph to the daemon as part of the proposed configuration.
    let edit = args.as_object_mut().and_then(|a| a.remove("_device_edit"));
    if let Some(context) = &edit {
        if op != "graph.apply"
            || !rev.is_u64()
            || rpc("graph.get", json!({}), rev.clone())?["data"] != context["base"]
        {
            return Err("配線が変わりました。もう一度選択してください。".into());
        }
        view::route_fx::preserve(&context["base"], &args["graph"])?;
        let validated = rpc(
            "graph.validate",
            json!({"graph":args["graph"]}),
            rev.clone(),
        )?;
        view::route_fx::preserve(&context["base"], &validated["data"])?;
        args["graph"] = validated["data"].clone();
    }
    let manual = args.as_object_mut().and_then(|a| a.remove("_manual_graph"));
    if matches!(
        op,
        "preset.apply" | "scene.apply" | "config.reload" | "graph.apply"
    ) {
        args["dry_run"] = json!(true);
    }
    let r = rpc(op, args.clone(), rev)?;
    if !matches!(
        op,
        "config.check"
            | "scene.save"
            | "scene.duplicate"
            | "scene.rename"
            | "preset.create"
            | "preset.duplicate"
            | "startup.set"
            | "provider.refresh"
    ) && r["data"].get("plan_id").is_none()
        && let Some(reason) = runtime_error(&r)
    {
        return Ok(Update::Message(format!("音声を開始できません。 {reason}")));
    }
    if let Some(id) = r["data"].get("plan_id") {
        if let Some(context) = &edit {
            view::route_fx::preserve(&context["base"], &r["data"]["preview"])?;
            return Ok(Update::Plan(
                id.clone(),
                strval(&context["summary"]).into(),
                r["revision"].clone(),
            ));
        }
        let p = &r["data"]["preview"];
        let graph = p.get("graph").unwrap_or(p);
        let routes = list(&graph["routes"]);
        let lines = routes
            .iter()
            .take(5)
            .map(|r| view::describe_route(graph, r, devices))
            .collect::<Vec<_>>()
            .join("\n");
        let name = if op == "config.reload"
            && manual
                .as_ref()
                .is_some_and(|g| g != p.get("graph").unwrap_or(p))
        {
            "現在の手動配線が設定ファイルの内容に置き換わります。"
        } else if op == "config.reload" {
            "ディスクの設定を採用"
        } else if op == "graph.apply" {
            "配線の変更"
        } else {
            strval(&args["id"])
        };
        return Ok(Update::Plan(
            id.clone(),
            format!("{name}   ·   接続 {} 件\n{lines}", routes.len()),
            r["revision"].clone(),
        ));
    }
    if op == "provider.create" {
        let d = &r["data"];
        let uid = d["uid"]
            .as_str()
            .ok_or("追加したデバイスを確認できません。")?;
        return Ok(Update::DeviceCreated(
            format!("device:coreaudio:{uid}"),
            strval(&d["name"]).into(),
        ));
    }
    if op == "provider.remove"
        && let Some(uid) = args["uid"].as_str()
    {
        return Ok(Update::DeviceRemoved(format!("device:coreaudio:{uid}")));
    }
    if op == "virtual.remove"
        && let Some(device) = list(&devices["virtual"])
            .iter()
            .find(|d| d["id"] == args["id"])
        && let Some(uid) = device["uid"].as_str()
    {
        return Ok(Update::DeviceRemoved(format!("device:coreaudio:{uid}")));
    }
    if op == "virtual.create"
        && let Some(device) = list(&r["data"]).iter().find(|d| d["id"] == args["id"])
        && let Some(uid) = device["uid"].as_str()
    {
        return Ok(Update::DeviceCreated(
            format!("device:coreaudio:{uid}"),
            strval(&device["name"]).to_owned(),
        ));
    }
    Ok(Update::Message(String::new()))
}

type Request = (String, Value, Value);
fn worker(
    rx: mpsc::Receiver<Request>,
    tx: async_channel::Sender<Update>,
    visible: Arc<AtomicBool>,
) {
    let mut previous = Value::Null;
    let mut watch = failure::ConnectionWatch::default();
    let mut tick = Instant::now();
    let mut meters = Value::Null;
    let mut devices = Value::Null;
    let mut logs = Value::Null;
    let mut draft = Value::Null;
    let mut active = false;
    loop {
        let timeout = if !visible.load(Ordering::Relaxed) {
            Duration::from_secs(2)
        } else if active {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(700)
        };
        let mut provider_failure = None;
        let mut activation = None;
        let mut mute_ack = None;
        #[cfg(target_os = "macos")]
        let mut device_reply = None;
        let force = match rx.recv_timeout(if previous.is_null() {
            Duration::ZERO
        } else {
            timeout
        }) {
            Ok((op, layout, _)) if op == "local.save_layout" => {
                if let Err(e) = view::patchbay::Layout::store(layout) {
                    let _ = tx.try_send(Update::Message(format!(
                        "表示位置を保存できませんでした — {e}"
                    )));
                }
                continue;
            }
            #[cfg(target_os = "macos")]
            Ok((op, args, rev)) if op == "settings.form" => {
                let key = json!([[args["mode"], args["id"]], rev]);
                let result = rpc(&op, args, rev).map(|mut r| r["data"].take());
                if tx.send_blocking(Update::PresetForm(key, result)).is_err() {
                    return;
                }
                continue;
            }
            #[cfg(native_forms)]
            Ok((op, args, _)) if op == "local.patch_catalog" => {
                let _ = tx.send_blocking(Update::PatchCatalog(registered_devices().map(
                    |mut value| {
                        value["request"] = args;
                        value
                    },
                )));
                continue;
            }
            #[cfg(native_forms)]
            Ok((op, args, rev)) if op == "local.publish" => {
                let result = view::internal::publish(&args, rev, rpc);
                device_reply = Some(Update::FormReply(
                    args["serial"].as_u64().unwrap(),
                    result,
                    op,
                    json!({"provider":"AudioRouter"}),
                ));
                true
            }
            #[cfg(native_forms)]
            Ok((op, args, rev)) if op == "local.register" => {
                let result = rpc("source.put", args["file"].clone(), rev);
                let _ = tx.send_blocking(Update::Registered(args["action"].clone(), result));
                true
            }
            #[cfg(native_forms)]
            Ok((op, args, rev)) if op == "local.patch_apply" => {
                let result = rpc("graph.apply", args, rev);
                let _ = tx.send_blocking(Update::PatchApplied(result));
                true
            }
            Ok((op, request, _)) if op == "refresh" => {
                activation = (!request.is_null()).then_some(request);
                true
            }
            Ok((op, args, rev)) if view::mutes::is_mute(&op, &args) => {
                mute_ack = Some(rpc(&op, args, rev).and_then(|reply| {
                    if let Some(error) = runtime_error(&reply) {
                        return Err(error.to_owned());
                    }
                    reply["revision"]
                        .as_u64()
                        .ok_or_else(|| "ミュートの反映を確認できませんでした。".into())
                }));
                true
            }
            #[cfg(target_os = "macos")]
            Ok((op, mut args, rev))
                if matches!(
                    op.as_str(),
                    "provider.put" | "provider.rename" | "provider.update"
                ) && args["_host"].is_u64() =>
            {
                let token = args
                    .as_object_mut()
                    .unwrap()
                    .remove("_host")
                    .unwrap()
                    .as_u64()
                    .unwrap() as usize;
                let name = args
                    .as_object_mut()
                    .unwrap()
                    .remove("_target_name")
                    .unwrap_or_default();
                let result = rpc(&op, args, rev).map(|_| ());
                device_reply = Some(Update::DeviceReply(token, strval(&name).to_owned(), result));
                true
            }
            #[cfg(native_forms)]
            Ok((op, mut args, rev)) if op.starts_with("provider.") && args["_form"].is_u64() => {
                let serial = args
                    .as_object_mut()
                    .unwrap()
                    .remove("_form")
                    .unwrap()
                    .as_u64()
                    .unwrap();
                let reply = rpc(&op, args.clone(), rev).map(|mut r| r["data"].take());
                if tx
                    .send_blocking(Update::FormReply(serial, reply, op, args))
                    .is_err()
                {
                    return;
                }
                true
            }
            Ok((op, args, rev))
                if matches!(op.as_str(), "provider.inspect" | "provider.refresh") =>
            {
                // Failures before dispatch do not appear in the provider's snapshot.
                let id = args["provider"].clone();
                if let Err(error) = rpc(&op, args, rev) {
                    provider_failure = Some((id, error));
                }
                true
            }
            Ok((op, args, rev)) => {
                let msg = execute(&op, args, rev, &devices).unwrap_or_else(Update::Message);
                if tx.send_blocking(msg).is_err() {
                    return;
                }
                true
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Err(_) => false,
        };
        let read = |op| {
            rpc(op, json!({}), Value::Null)
                .ok()
                .map(|mut r| r["data"].take())
                .unwrap_or_default()
        };
        let mut dirty = force;
        if force || Instant::now() >= tick {
            let status = rpc("status", json!({}), Value::Null)
                .unwrap_or_else(|e| json!({"ok":false,"error":{"message":e}}));
            if watch.poll(status["ok"] == true)
                && tx
                    .send_blocking(Update::Message("常駐サービスとの接続が切れました。".into()))
                    .is_err()
            {
                return;
            }
            active = status["ok"] == true
                && status["data"]["runtime"]["state"] == "running"
                && status["data"]["paused"] != true
                && status["data"]["panic"] != true;
            if force || status != previous || devices["discovering"] == true {
                dirty = true;
                if status["ok"] == true {
                    // A confirmed mute cannot change the registry. Reuse the prior
                    // device snapshot only for the same inventory and own revision.
                    let reuse = matches!(mute_ack,Some(Ok(rev)) if status["revision"]==rev)
                        && devices.is_object()
                        && status["inventory_generation"].is_u64()
                        && status["inventory_generation"] == previous["inventory_generation"];
                    if !reuse {
                        devices = read("device.list");
                        if cfg!(target_os = "macos") && devices.is_object() {
                            let mut catalog = read("provider.list");
                            if let Some((id, error)) = provider_failure
                                && let Some(p) = catalog["providers"]
                                    .as_array_mut()
                                    .and_then(|rows| rows.iter_mut().find(|p| p["id"] == id))
                                && p["pending"] != true
                                && p["error"].is_null()
                                && p["status"]["state"] != "ready"
                            {
                                p["error"] = json!(error);
                            }
                            devices["registry_discovering"] = catalog["discovering"].clone();
                            devices["providers"] = catalog["providers"].clone();
                            devices["discovering"] = json!(
                                catalog["discovering"] == true
                                    || list(&catalog["providers"])
                                        .iter()
                                        .any(|p| p["pending"] == true)
                            );
                            devices["virtual"] = status["data"]["virtual_devices"].clone();
                            devices["virtual_error"] =
                                status["data"]["virtual_restore_error"].clone();
                        }
                    }
                    logs = read("logs");
                    draft = if status["data"]["has_draft"] == false {
                        status["data"]["graph"].clone()
                    } else {
                        read("draft.show")
                    };
                } else {
                    devices = Value::Null;
                    logs = Value::Null;
                    draft = Value::Null;
                }
                previous = status;
            }
            tick = Instant::now() + Duration::from_millis(650);
        }
        let levels = if active && visible.load(Ordering::Relaxed) {
            read("meter.get")
        } else {
            Value::Null
        };
        if levels != meters {
            meters = levels;
            if !dirty && tx.send_blocking(Update::Levels(meters.clone())).is_err() {
                return;
            }
        } else if !dirty && active && visible.load(Ordering::Relaxed) && tx.is_empty() {
            // Reuse an existing meter tick during silence. Never delay an edit,
            // clone an unchanged snapshot or perform an extra IPC for animation.
            let _ = tx.try_send(Update::Flow);
        }
        if dirty
            && tx
                .send_blocking(Update::Sync(
                    Box::new(State {
                        status: previous.clone(),
                        devices: devices.clone(),
                        meters: meters.clone(),
                        logs: logs.clone(),
                        draft: draft.clone(),
                    }),
                    mute_ack,
                ))
                .is_err()
        {
            return;
        }
        // Acknowledge edits only after publishing the new snapshot.
        #[cfg(target_os = "macos")]
        if let Some(reply) = device_reply
            && tx.send_blocking(reply).is_err()
        {
            return;
        }
        // A menu action may follow a preset switch before the next status
        // tick. Deliver it after its own fresh state, not the cached snapshot.
        if let Some(id) = activation
            && tx.send_blocking(Update::Activate(id)).is_err()
        {
            return;
        }
    }
}
fn packaged_dashboard(path: &std::path::Path) -> bool {
    path.ends_with("Contents/MacOS/audiorouter-dashboard")
        && path
            .ancestors()
            .nth(3)
            .and_then(std::path::Path::extension)
            .is_some_and(|ext| ext == "app")
}

// A retiring daemon may accept a connection and close it without replying.
// Only a missing socket or refused connection confirms that a start is needed.
fn service_absent(mut probe: impl FnMut() -> std::io::Result<Value>) -> bool {
    use std::io::ErrorKind;
    for attempt in 0..=3 {
        match probe().err().map(|e| e.kind()) {
            Some(ErrorKind::NotFound | ErrorKind::ConnectionRefused) => return true,
            Some(ErrorKind::UnexpectedEof) if attempt < 3 => {
                std::thread::sleep(Duration::from_millis(50))
            }
            _ => return false,
        }
    }
    false
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn packaged_launch_rechecks_only_eof() {
    use std::{io::ErrorKind, path::Path};
    assert!(packaged_dashboard(Path::new(
        "/Applications/Renamed.app/Contents/MacOS/audiorouter-dashboard"
    )));
    assert!(!packaged_dashboard(Path::new(
        "/build/Contents/MacOS/audiorouter-dashboard"
    )));
    let mut probes = [ErrorKind::UnexpectedEof, ErrorKind::ConnectionRefused].into_iter();
    assert!(service_absent(|| Err(probes.next().unwrap().into())));
    assert!(!service_absent(|| Ok(json!({"ok":true}))));
    assert!(!service_absent(|| Err(ErrorKind::InvalidData.into())));
    assert!(!service_absent(|| Err(ErrorKind::UnexpectedEof.into())));
}

struct Connection {
    tx: mpsc::SyncSender<Request>,
    updates: async_channel::Sender<Update>,
    events: async_channel::Receiver<Update>,
    visible: Arc<AtomicBool>,
}
impl Connection {
    fn start(start_service: bool) -> Self {
        let (tx, rx) = mpsc::sync_channel(24);
        let (updates, events) = async_channel::bounded(4);
        let visible = Arc::new(AtomicBool::new(true));
        let out = updates.clone();
        let flag = visible.clone();
        std::thread::spawn(move || {
            // Serialize initial launch and quit on the same worker. A later
            // disconnect must never auto-restart a deliberately stopped service.
            if start_service
                && service_absent(|| audiorouter::request("service.status", json!({})))
                && let Err(e) = execute("service.start", json!({}), Value::Null, &Value::Null)
            {
                let _ = out.try_send(Update::Message(e));
            }
            worker(rx, out, flag)
        });
        Self {
            tx,
            updates,
            events,
            visible,
        }
    }
}

struct Dashboard {
    #[cfg(native_forms)]
    internal: Option<view::internal::Session>,
    pending_processor: Option<String>,
    pending_device: Option<(String, String)>,
    state: State,
    tx: mpsc::SyncSender<Request>,
    updates: async_channel::Sender<Update>,
    incidents: failure::Incidents,
    edit: Option<Edit>,
    tabs: HashMap<String, String>,
    focus: usize,
    port: Option<String>,
    zoom: f32,
    layout: view::patchbay::Layout,
    serial: usize,
    panel: &'static str,
    popup: &'static str,
    options_uid: String,
    #[cfg(target_os = "macos")]
    form_hosts: [device_ui::Host; 2],
    preset_item: String,
    tool_epoch: u64,
    inspector_page: &'static str,
    inspector_generation: u64,
    item: String,
    viewport: Point<f32>,
    keyboard: FocusHandle,
    matrix: Option<view::channels::Editor>,
    gesture: Option<view::Gesture>,
    live: view::live::Live,
}
impl Dashboard {
    fn new(
        w: &mut Window,
        cx: &mut Context<Self>,
        connection: Connection,
        mut first: Option<Update>,
        layout: view::patchbay::Layout,
        zoom: f32,
    ) -> Self {
        #[cfg(target_os = "macos")]
        if !cfg!(test) {
            view::native::listen(w, cx, connection.visible.clone());
        }
        let Connection {
            tx,
            updates,
            events,
            #[cfg(not(target_os = "macos"))]
                visible: flag,
            ..
        } = connection;
        #[cfg(native_forms)]
        if !cfg!(test) {
            let weak = cx.weak_entity();
            w.on_window_should_close(cx, move |_, cx| {
                weak.update(cx, |this, cx| {
                    if this.internal.as_ref().is_some_and(|s| !s.inline()) {
                        this.internal_action(json!({"op":"exit"}), cx);
                        false
                    } else {
                        true
                    }
                })
                .unwrap_or(true)
            });
        }
        let keyboard = cx.focus_handle();
        keyboard.focus(w);
        // A tab stop can disappear with its popup or inspector. Without a
        // live focus path GPUI dispatches keys outside the dashboard.
        cx.on_focus_lost(w, |this, w, _| this.keyboard.focus(w))
            .detach();
        cx.observe_window_activation(w, move |this, w, _| {
            // AppKit tracks actual visibility separately from keyboard focus.
            #[cfg(not(target_os = "macos"))]
            flag.store(w.is_window_active(), Ordering::Relaxed);
            if w.is_window_active() {
                this.keyboard.focus(w);
                let _ = this
                    .tx
                    .try_send(("refresh".into(), Value::Null, Value::Null));
            } else {
                this.cancel_drag();
            }
        })
        .detach();
        let parent = w.window_handle();
        cx.spawn(async move |weak, cx| {
            loop {
                let event = match first.take() {
                    Some(update) => update,
                    None => match events.recv().await {
                        Ok(update) => update,
                        Err(_) => break,
                    },
                };
                if weak
                    .update(cx, |this, cx| {
                        if !matches!(event, Update::Levels(_) | Update::Flow) {
                            this.tool_epoch = this.tool_epoch.wrapping_add(1);
                        }
                        match event {
                            #[cfg(target_os = "macos")]
                            Update::PresetForm(key, result) => this.receive_preset(key, result),
                            Update::Quit => {
                                cx.quit();
                                return;
                            }
                            Update::Activate(id) => {
                                this.pending_device = None;
                                this.pending_processor = None;
                                if id["action"] == "device_options" {
                                    this.pending_device = Some((
                                        strval(&id["provider"]).to_owned(),
                                        strval(&id["uid"]).to_owned(),
                                    ));
                                } else if let Some(id) = id.as_str() {
                                    this.pending_processor = Some(id.to_owned());
                                } else {
                                    activation::dispatch(parent, id, cx);
                                }
                            }
                            Update::Flow => {
                                if !this.layout.flowing
                                    || this.edit.is_some()
                                    || !this.popup.is_empty()
                                {
                                    return;
                                }
                            }
                            Update::Levels(levels) => this.state.meters = levels,
                            Update::Sync(state, mute_ack) => {
                                for message in this.incidents.changed(&state.status) {
                                    failure::report(None, &message);
                                }
                                let changed = this.snapshot()["selection_generation"]
                                    != state.status["data"]["snapshot"]["selection_generation"];
                                this.live.sync(
                                    &state.status["revision"],
                                    changed,
                                    &state.status["data"]["snapshot"]["key"],
                                );
                                this.reconcile_selection(&state.status["data"]);
                                if changed {
                                    this.port = None;
                                    this.cancel_drag();
                                    this.matrix = None;
                                }
                                if state.status["ok"] != true {
                                    this.panel = "";
                                    this.popup = "";
                                    this.dismiss_dialog(cx);
                                    this.cancel_drag();
                                }
                                if let Some(ack) = mute_ack {
                                    this.finish_mute(ack, &state.status);
                                }
                                #[cfg(target_os = "macos")]
                                if this.state.status["inventory_generation"]
                                    != state.status["inventory_generation"]
                                    || this.state.status["revision"] != state.status["revision"]
                                    || this.state.status["ok"] != state.status["ok"]
                                    || this.state.status["data"]["runtime"]["state"]
                                        != state.status["data"]["runtime"]["state"]
                                {
                                    audiorouter::native_menu::refresh(
                                        &state.status,
                                        &state.devices,
                                    );
                                    let title = audiorouter::native_menu::title(&state.status);
                                    cx.defer(move |cx| {
                                        let _ =
                                            parent.update(cx, |_, w, _| w.set_window_title(&title));
                                    });
                                }
                                if state.status["data"]["paused"] == true
                                    && this.data()["paused"] != true
                                {
                                    this.cancel_drag();
                                }
                                this.state = *state;
                                #[cfg(target_os = "macos")]
                                this.refresh_presets();
                                view::group::attach_registry(
                                    &mut this.state.devices,
                                    &this.state.status["data"],
                                );
                                if this.layout.bind_pins(&this.state.devices) {
                                    this.save_layout();
                                }
                                this.check_matrix(cx);
                                this.flush_deferred();
                            }
                            #[cfg(native_forms)]
                            Update::PatchCatalog(reply) => this.patch_catalog(reply, cx),
                            #[cfg(native_forms)]
                            Update::Registered(action, reply) => match reply {
                                Err(m) => crate::failure::report(None, &m),
                                Ok(_)
                                    if action["op"] == "group"
                                        && this.internal.as_ref().is_some_and(|s| {
                                            s.inline()
                                                && action["digest"]
                                                    == audiorouter::library::digest(
                                                        &json!(s.edit.root()).to_string(),
                                                    )
                                        }) =>
                                {
                                    this.internal_action(action, cx)
                                }
                                Ok(_) => cx.notify(),
                            },
                            #[cfg(native_forms)]
                            Update::PatchApplied(reply) => this.patch_applied(reply, cx),
                            #[cfg(native_forms)]
                            Update::VirtualReview(serial, rev, plan) => {
                                this.receive_virtual_plan(serial, rev, plan)
                            }
                            Update::OpenFolder(path) => cx.open_with_system(&path),
                            Update::DeviceRemoved(id) => {
                                this.forget_device(&id);
                            }
                            #[cfg(target_os = "macos")]
                            Update::DeviceReply(token, name, result) => {
                                this.device_reply(token, &name, result)
                            }
                            #[cfg(native_forms)]
                            Update::FormReply(serial, reply, op, args) => {
                                if serial == 0 && op == "local.publish" {
                                    if let Err(m) = reply {
                                        crate::failure::report(None, &m);
                                    }
                                } else {
                                    this.receive_form_reply(serial, reply, &op, &args)
                                }
                            }
                            Update::DeviceCreated(id, name) => {
                                this.pin_device(id, name);
                            }
                            Update::Message(msg) => {
                                if !msg.is_empty() {
                                    this.incidents.submitted(&msg);
                                    failure::report(None, &msg);
                                }
                            }
                            Update::Plan(id, label, rev) => {
                                this.offer_plan(id, label, rev, parent, cx)
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            state: State {
                status: Value::Null,
                devices: Value::Null,
                meters: Value::Null,
                logs: Value::Null,
                draft: Value::Null,
            },
            tx,
            updates,
            incidents: Default::default(),
            edit: None,
            tabs: HashMap::new(),
            focus: 0,
            port: None,
            zoom,
            layout,
            serial: 0,
            panel: "",
            popup: "",
            options_uid: String::new(),
            #[cfg(target_os = "macos")]
            form_hosts: Default::default(),
            preset_item: String::new(),
            tool_epoch: 0,
            inspector_page: "",
            inspector_generation: 0,

            pending_processor: None,
            pending_device: None,
            item: String::new(),
            #[cfg(native_forms)]
            internal: None,
            viewport: point(960., 600.),
            keyboard,
            matrix: None,
            gesture: None,
            live: Default::default(),
        }
    }
    fn data(&self) -> &Value {
        &self.state.status["data"]
    }
    fn snapshot(&self) -> &Value {
        &self.data()["snapshot"]
    }
    fn send(&mut self, op: String, args: Value, rev: Value) {
        let (op, args) = selection_request(self.data(), op, args);
        if self.live.busy() && rev.is_u64() {
            if matches!(
                op.as_str(),
                "param.set" | "route.set" | "scene.save" | "live.reset"
            ) && rev == self.state.status["revision"]
                && self.live.defer((op, args, rev))
            {
                return;
            }
            crate::failure::report(None, "調整中です。反映後にもう一度操作してください。");
            return;
        }
        if view::mutes::is_mute(&op, &args) {
            if let Err(error) = self
                .live
                .mutes
                .enqueue(&self.state.status, &args, &rev, &self.tx)
            {
                crate::failure::report(None, &error);
            }
            return;
        }
        if self.tx.try_send((op, args, rev)).is_err() {
            crate::failure::report(None, "操作が混み合っています");
        }
    }
    fn save_layout(&self) {
        let _ = self.tx.try_send((
            "local.save_layout".into(),
            self.layout.encode(self.zoom),
            Value::Null,
        ));
    }
    fn act(&mut self, a: ActionSpec, w: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_blocks(&a, w, cx) {
            return;
        }
        #[cfg(native_forms)]
        let clicked_card = match &a {
            ActionSpec::Card(key) => Some(key.clone()),
            _ => None,
        };
        #[cfg(native_forms)]
        if self.dispatch_node_action(&a, cx) {
            return;
        }
        let a = if let ActionSpec::Card(key) = &a {
            let Some(action) =
                view::group::card_action(self.data(), &self.state.devices, &self.layout.pins, key)
            else {
                return;
            };
            action
        } else {
            a
        };
        #[cfg(target_os = "macos")]
        if matches!(
            a,
            ActionSpec::Card(_) | ActionSpec::DeviceOptions(_) | ActionSpec::Processor(_)
        ) {
            let (_, links) = view::group::displayed_cards(self.data(), &self.state.devices);
            if !view::group::has_settings(self.data(), &self.state.devices, &links, &a) {
                return;
            }
        }
        self.tool_epoch = self.tool_epoch.wrapping_add(1);
        if w.window_handle().downcast::<Dashboard>().is_some()
            && (!self.popup.is_empty()
                || matches!(
                    a,
                    ActionSpec::Panel(_) | ActionSpec::Focus(_) | ActionSpec::Connect(..)
                ))
        {
            self.keyboard.focus(w);
        }
        if matches!(
            &a,
            ActionSpec::Edit(..)
                | ActionSpec::Device(_)
                | ActionSpec::Card(_)
                | ActionSpec::DeviceOptions(_)
                | ActionSpec::Focus(_)
                | ActionSpec::Processor(_)
                | ActionSpec::Connect(..)
        ) {
            self.popup = "";
        }
        if matches!(
            &a,
            ActionSpec::Connect(..) | ActionSpec::Focus(_) | ActionSpec::Processor(_)
        ) {
            Self::bring_main_forward(w, cx);
        }
        if matches!(
            &a,
            ActionSpec::Panel("")
                | ActionSpec::Device(_)
                | ActionSpec::Focus(_)
                | ActionSpec::Connect(..)
        ) {
            self.layout.clear_card();
        }
        let save_layout = matches!(
            &a,
            ActionSpec::Lock | ActionSpec::Zoom(_) | ActionSpec::Align | ActionSpec::Center
        );
        let rev = self.state.status["revision"].clone();
        match a {
            ActionSpec::Multi(id, option, selected, generation) => {
                if generation == self.snapshot()["selection_generation"] {
                    self.multi_toggle(&id, &option, selected, cx);
                } else {
                    crate::failure::report(
                        None,
                        "設定が変更されました。もう一度操作してください。",
                    );
                }
            }
            ActionSpec::Pin(id) => {
                if let Some(choice) = view::group::picker(&self.state.devices)
                    .into_iter()
                    .find(|d| d["id"] == id)
                {
                    self.pin_device(id, strval(&choice["name"]).to_owned());
                    if w.window_handle()
                        .downcast::<view::tools::Utility>()
                        .is_some()
                    {
                        w.remove_window();
                    }
                }
            }
            ActionSpec::Unpin(id) => self.unpin_device(&id),
            ActionSpec::DeviceOptions(id) => {
                #[cfg(target_os = "macos")]
                {
                    if let Some(p) = view::group::provider(&self.state.devices, &id)
                        && matches!(p["transport"].as_str(), Some("service" | "helper"))
                        && p["pending"] != true
                        // A selection panel without an owner is prepared by its form,
                        // including when an inventory inspection is still in flight.
                        && !(p["transport"] == "service" && p["selection"].is_object()
                            && p["owner_epoch"].is_null() && signed_ui::allowed(p))
                    {
                        self.send(
                            "provider.refresh".into(),
                            json!({"provider":p["id"]}),
                            Value::Null,
                        );
                    }
                    #[cfg(native_forms)]
                    if view::group::provider(&self.state.devices, &id).is_some() {
                        let key = clicked_card.unwrap_or_else(|| {
                            list(&self.state.devices["all"])
                                .iter()
                                .find(|d| d["uid"] == id)
                                .map(|d| format!("device:{}", view::group::key(d)))
                                .unwrap_or_else(|| format!("device:coreaudio:{id}"))
                        });
                        self.open_device_settings(key, id, cx);
                    }
                }
                #[cfg(not(target_os = "macos"))]
                let _ = id;
            }
            ActionSpec::Card(id) => {
                self.item = id;
                self.matrix = None;
                #[cfg(native_forms)]
                {
                    self.panel = "";
                    self.layout.edit_card(self.item.clone());
                    self.forms_tool("card_settings", cx);
                }
                #[cfg(not(native_forms))]
                {
                    self.panel = "device";
                    self.keyboard.focus(w);
                }
            }
            ActionSpec::Device(id) => {
                self.item = id;
                self.panel = "device";
                self.matrix = None;
                self.keyboard.focus(w);
            }
            ActionSpec::Processor(id) => {
                let Some(uid) = list(&self.snapshot()["processors"])
                    .iter()
                    .find(|p| p["id"] == id)
                    .and_then(|p| p["uid"].as_str())
                    .map(str::to_owned)
                else {
                    return;
                };
                self.act(ActionSpec::DeviceOptions(uid), w, cx);
                #[cfg(native_forms)]
                if let Some(key) = clicked_card {
                    self.layout.edit_card(key);
                }
                self.keyboard.focus(w);
            }
            ActionSpec::Item(key, id) => {
                self.preset_item = id;
                self.popup = if key == "scene" {
                    "scene"
                } else {
                    "preset_item"
                };
                self.keyboard.focus(w);
            }
            ActionSpec::Panel(name) => {
                let name = if matches!(name, "patch" | "capture") {
                    "virtuals"
                } else {
                    name
                };
                #[cfg(all(target_os = "macos", not(test)))]
                if matches!(name, "more" | "pick") {
                    let status = self.state.status.clone();
                    audiorouter::native_menu::popup(status, name != "more");
                    return;
                }
                if !self.tool(name, w, cx) {
                    if matches!(name, "more" | "pick" | "startup") {
                        self.popup = if self.popup == name { "" } else { name };
                    } else if name == "dismiss" {
                        self.popup = "";
                    } else {
                        self.popup = "";
                        self.matrix = None;
                        self.panel = if self.panel == name { "" } else { name };
                        if self.panel == "channels" {
                            self.open_channels();
                        }
                    }
                    self.keyboard.focus(w);
                }
            }
            ActionSpec::Call(op, mut args) => {
                if op == "config.reload" && self.snapshot()["override"] == true {
                    args["_manual_graph"] = self.data()["graph"].clone();
                }
                if op == "startup.set" && !cfg!(target_os = "macos") {
                    self.popup = "pick";
                }
                if matches!(
                    op.as_str(),
                    "preset.apply"
                        | "scene.apply"
                        | "selection.auto"
                        | "config.reload"
                        | "engine.pause"
                        | "engine.resume"
                ) {
                    self.popup = "";
                }
                self.send(op, args, rev)
            }
            ActionSpec::Edit(op, args, key, s) => {
                self.show_dialog(Edit::new(op, args, key, s, rev, w.window_handle(), cx), cx);
            }
            ActionSpec::Virtual(key, value) => {
                if let Some(e) = self.edit.as_mut()
                    && e.key == "virtual.name"
                {
                    e.args[key] = value;
                    w.refresh();
                }
            }
            ActionSpec::Confirm => self.submit_form(w, cx),
            ActionSpec::Cancel if self.edit.is_some() => self.dismiss_dialog(cx),
            ActionSpec::Cancel => {
                if matches!(self.panel, "new" | "channels") {
                    self.panel = "";
                }
                self.keyboard.focus(w);
                self.matrix = None;
            }
            ActionSpec::Connect(from, to) => self.connect(from, to),
            ActionSpec::Channels(change) if self.edit.is_some() => self.edit_matrix(change, w),
            ActionSpec::Channels(change) => self.change_mapping(change),
            ActionSpec::Tab(id, key) => {
                if id == "bottom" && w.window_handle().downcast::<Dashboard>().is_some() {
                    self.tool("bottom", w, cx);
                }
                self.tabs.insert(id, key);
            }
            ActionSpec::Focus(i) => {
                self.matrix = None;
                self.focus = i;
                self.panel = "selected";
                self.tabs.insert("inspector".into(), "selected".into());
            }
            ActionSpec::Port(id) => self.port = (self.port.as_ref() != Some(&id)).then_some(id),
            ActionSpec::Center => self.layout.center(),
            ActionSpec::Align => {
                self.layout.align();
            }
            ActionSpec::Lock => self.layout.locked = !self.layout.locked,
            ActionSpec::Zoom(d) => {
                self.zoom = if d == 0 {
                    1.
                } else {
                    (self.zoom + f32::from(d) / 100.).clamp(0.7, 1.6)
                }
            }
        }
        if save_layout {
            self.save_layout();
        }
        cx.notify()
    }
    fn btn(
        &mut self,
        label: impl Into<SharedString>,
        color: u32,
        action: ActionSpec,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        self.serial += 1;
        button(action.control_id(self.serial), label.into(), color)
            .when(
                self.edit.is_none()
                    || matches!(
                        &action,
                        ActionSpec::Virtual(..)
                            | ActionSpec::Channels(..)
                            | ActionSpec::Cancel
                            | ActionSpec::Confirm
                    ),
                |b| b.tab_index(0).focus(|s| s.bg(rgb(0x375973))),
            )
            .on_click(cx.listener(move |this, _, w, cx| this.act(action.clone(), w, cx)))
    }
}
fn button(serial: u64, label: SharedString, color: u32) -> Stateful<Div> {
    div()
        .id(("control", serial))
        .debug_selector(|| label.to_string())
        .flex_none()
        .px_2()
        .py_1()
        .rounded_md()
        .bg(rgb(color))
        .text_color(rgb(if color == ACTIVE { ACCENT } else { TEXT }))
        .text_size(px(12.))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(0x3c5263)))
        .child(label)
}
fn main() {
    let (processor, requests) = match activation::start() {
        Ok(Some(value)) => value,
        Ok(None) => return,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    Application::new().run(move |cx| {
        #[cfg(target_os = "macos")]
        activation::regular();
        input::bind(cx);
        let mut closing = false;
        cx.on_window_closed(move |cx| {
            if !closing
                && !cx
                    .windows()
                    .iter()
                    .any(|w| w.downcast::<Dashboard>().is_some())
            {
                closing = true;
                activation::close_dashboard(cx);
            }
        })
        .detach();
        // Use the worker's first snapshot before showing the window. A slow
        // or missing daemon must not keep the disconnected UI from opening.
        let start_service = cfg!(target_os = "macos")
            && processor.is_none()
            && [
                "AUDIOROUTER_HOME",
                "SSH_CONNECTION",
                "SSH_CLIENT",
                "SSH_TTY",
            ]
            .iter()
            .all(|k| std::env::var_os(k).is_none())
            && std::env::current_exe()
                .is_ok_and(|p| packaged_dashboard(&p) && p.with_file_name("audiorouter").is_file());
        let connection = Connection::start(start_service);
        let timeout = connection.updates.clone();
        cx.spawn(async move |cx| {
            let deadline = cx.spawn(async move |_| {
                Timer::after(Duration::from_millis(350)).await;
                let _ = timeout.try_send(Update::Flow);
            });
            let first = connection.events.recv().await.ok();
            drop(deadline);
            let _ = cx.update(move |cx| {
                #[cfg(target_os = "macos")]
                let screen = view::native::opening_screen(cx);
                #[cfg(not(target_os = "macos"))]
                let screen: Option<(DisplayId, Bounds<Pixels>)> = None;
                let (display_id, usable) = screen
                    .or_else(|| cx.primary_display().map(|d| (d.id(), d.bounds())))
                    .map(|(id, b)| (Some(id), b))
                    .unwrap_or((
                        None,
                        Bounds::new(point(px(0.), px(0.)), size(px(960.), px(488.))),
                    ));
                let (mut layout, zoom) = view::patchbay::Layout::load();
                let available = point(f32::from(usable.size.width), f32::from(usable.size.height));
                let opening = layout.opening_size(first.as_ref(), available);
                let bounds =
                    Bounds::centered_at(usable.center(), size(px(opening.x), px(opening.y)));
                let window = cx
                    .open_window(
                        WindowOptions {
                            #[cfg(all(target_os = "macos", not(test)))]
                            window_background: WindowBackgroundAppearance::Transparent,
                            window_bounds: Some(WindowBounds::Windowed(bounds)),
                            display_id,
                            window_min_size: Some(size(
                                px(556f32.min(opening.x)),
                                px(380f32.min(opening.y)),
                            )),
                            titlebar: Some(TitlebarOptions {
                                title: Some("AudioRouter".into()),
                                ..Default::default()
                            }),
                            ..Default::default()
                        },
                        |w, cx| {
                            cx.new(|cx| {
                                let view = Dashboard::new(w, cx, connection, first, layout, zoom);
                                if let Some(value) = processor {
                                    let _ =
                                        view.tx.try_send(("refresh".into(), value, Value::Null));
                                }
                                view
                            })
                        },
                    )
                    .unwrap();
                #[cfg(target_os = "macos")]
                activation::install_menu(window, cx);
                activation::listen(window, requests, cx);
                cx.activate(true);
            });
        })
        .detach();
    });
}

#[cfg(native_forms)]
fn registered_devices() -> Result<Value, String> {
    use audiorouter::library;
    let result = rpc("source.list", json!({}), Value::Null)?;
    let mut catalog = serde_json::Map::new();
    let mut skipped = 0;
    for path in list(&result["data"])
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| s.starts_with("composites/") && s.ends_with(".toml"))
    {
        let item = rpc("source.read", json!({"id":path}), Value::Null)
            .ok()
            .and_then(|r| library::parse_device(strval(&r["data"]["source"])).ok())
            .filter(|d| library::path(d) == path);
        if let Some(d) = item {
            catalog.insert(format!("{}-{}", d.id, d.revision), json!(d));
        } else {
            skipped += 1;
        }
    }
    Ok(json!({"catalog":catalog,"skipped":skipped}))
}
