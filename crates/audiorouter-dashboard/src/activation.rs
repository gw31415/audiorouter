//! Reopen the existing GPUI window, without leaving a dashboard process
//! behind after the window closes. No polling, no control-plane mutations.
use super::*;
use std::io;
#[cfg(target_os = "macos")]
use std::{
    fs::{self, File},
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::Path,
};

// GPUI 0.2.2 sets Regular in applicationDidFinishLaunching: immediately
// before calling our run closure. Keep the dashboard regular even in the LSUIElement bundle.
// The daemon owns the only status item. This process dies with the main window.
#[cfg(target_os = "macos")]
pub(super) fn regular() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    let app = NSApplication::sharedApplication(MainThreadMarker::new().expect("GPUI main thread"));
    if app.activationPolicy() != NSApplicationActivationPolicy::Regular {
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    }
    if app.activationPolicy() != NSApplicationActivationPolicy::Regular {
        eprintln!("AudioRouter: AppKit did not enter foreground mode");
    }
}

// Relinquish the Dock entry before terminating the UI. AppKit may deliver
// activation callbacks synchronously, so leave the window-close borrow first.
pub(super) fn close_dashboard(cx: &mut App) {
    #[cfg(target_os = "macos")]
    cx.spawn(async move |cx| {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
        let app =
            NSApplication::sharedApplication(MainThreadMarker::new().expect("GPUI main thread"));
        if !app.setActivationPolicy(NSApplicationActivationPolicy::Accessory) {
            eprintln!("AudioRouter: AppKit did not leave foreground mode");
        }
        let _ = cx.update(|app| app.quit());
    })
    .detach();
    #[cfg(not(target_os = "macos"))]
    cx.quit();
}

#[cfg(all(target_os = "macos", not(test)))]
fn restore(w: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Some(RawWindowHandle::AppKit(handle)) =
        HasWindowHandle::window_handle(w).ok().map(|h| h.as_raw())
    else {
        return;
    };
    // SAFETY: the handle borrows GPUI's live NSView on the AppKit main thread.
    let view = unsafe { handle.ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
    if let Some(window) = view.window()
        && window.isMiniaturized()
    {
        window.deminiaturize(None);
    }
}

pub(crate) fn show(w: &mut Window) {
    #[cfg(all(target_os = "macos", not(test)))]
    restore(w);
    w.activate_window();
}

type Activation = Option<Value>;
type Requests = async_channel::Receiver<Activation>;

fn processor(id: &str) -> io::Result<String> {
    if id.is_empty() || id.len() > 4096 || id.chars().any(char::is_control) {
        return Err(io::Error::other("invalid processor ID"));
    }
    Ok(id.to_owned())
}

fn parse_menu(value: Value) -> io::Result<Value> {
    let key = strval(&value["action"]);
    if key == "device_options" {
        if ["provider", "uid"].iter().all(|k| {
            value[*k].as_str().is_some_and(|v| {
                !v.trim().is_empty() && v.len() <= 1024 && !v.chars().any(char::is_control)
            })
        }) {
            return Ok(value);
        }
        return Err(io::Error::other("invalid device target"));
    }
    let allowed = matches!(
        key,
        "virtuals"
            | "devices"
            | "settings"
            | "bottom"
            | "pick"
            | "rename"
            | "delete"
            | "auto"
            | "capture"
            | "fields"
            | "manage-presets"
            | "overwrite"
            | "save"
            | "reset"
            | "reload"
            | "clear"
            | "unmute"
            | "off"
            | "resume-wiring"
            | "quit-ui"
            | "preset"
            | "scene"
    );
    if !allowed
        || (!matches!(key, "quit-ui" | "bottom") && !value["revision"].is_u64())
        || (matches!(key, "rename" | "delete")
            && !matches!(strval(&value["mode"]), "preset" | "scene"))
        || (matches!(key, "preset" | "scene" | "rename" | "delete")
            && processor(strval(&value["id"])).is_err())
    {
        return Err(io::Error::other("invalid menu action"));
    }
    Ok(value)
}

fn args(args: &[String]) -> io::Result<Activation> {
    match args {
        [] => Ok(None),
        [option, id] if option == "--processor" => processor(id).map(|id| Some(json!(id))),
        [option, payload] if option == "--menu" => {
            parse_menu(serde_json::from_str(payload)?).map(Some)
        }
        _ => Err(io::Error::other(
            "usage: audiorouter-dashboard [--processor ID]",
        )),
    }
}

#[cfg(target_os = "macos")]
fn forward(
    dir: &Path,
    request: &Activation,
    tx: async_channel::Sender<Activation>,
) -> io::Result<bool> {
    use std::io::ErrorKind;
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    fs::create_dir_all(dir)?;
    let meta = dir.symlink_metadata()?;
    // SAFETY: geteuid has no preconditions.
    if !meta.is_dir() || meta.uid() != unsafe { geteuid() } {
        return Err(io::Error::other("unsafe dashboard state directory"));
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    // Serialize stale-socket recovery with initial bind, not window lifetime.
    let lock = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join("dashboard.lock"))?;
    lock.lock()?;
    // The receiver can close while waiting for the startup lock. Do not
    // replace a stale socket with a listener that has no event consumer.
    if tx.is_closed() {
        return Err(io::Error::new(ErrorKind::BrokenPipe, "dashboard closed"));
    }
    let path = dir.join("ui.sock");
    match UnixStream::connect(&path) {
        Ok(mut stream) => {
            audiorouter::configure(&stream)?;
            let payload = if request.as_ref().is_some_and(Value::is_object) {
                json!({"menu":request})
            } else {
                json!({"processor":request})
            };
            audiorouter::write_frame(&mut stream, &payload)?;
            if audiorouter::read_frame(stream)? != true {
                return Err(io::Error::other("dashboard busy"));
            }
            return Ok(true);
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => {
            use std::os::unix::fs::FileTypeExt;
            if !path.symlink_metadata()?.file_type().is_socket() {
                return Err(e);
            }
            fs::remove_file(&path)?;
        }
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(path)?;
    std::thread::Builder::new()
        .name("dashboard-activation".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                if audiorouter::configure(&stream).is_err() {
                    continue;
                }
                let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                let Ok(msg) = audiorouter::read_frame(&mut stream) else {
                    continue;
                };
                let id = if let Some(menu) = msg.get("menu") {
                    let Ok(action) = parse_menu(menu.clone()) else {
                        continue;
                    };
                    Some(action)
                } else {
                    match msg.get("processor") {
                        Some(Value::Null) => None,
                        Some(Value::String(id)) => match processor(id) {
                            Ok(id) => Some(json!(id)),
                            Err(_) => continue,
                        },
                        _ => continue,
                    }
                };
                let ok = if id.as_ref().is_some_and(|a| a["action"] == "quit-ui") {
                    // Closing must survive a burst of pending activations.
                    tx.send_blocking(id).is_ok()
                } else {
                    tx.try_send(id).is_ok()
                };
                let _ = audiorouter::write_frame(stream, &json!(ok));
                if tx.is_closed() {
                    break;
                }
            }
        })?;
    Ok(false)
}

pub(super) fn start() -> io::Result<Option<(Activation, Requests)>> {
    let id = args(&std::env::args().skip(1).collect::<Vec<_>>())?;
    let (tx, rx) = async_channel::bounded::<Activation>(16);
    #[cfg(target_os = "macos")]
    if forward(&audiorouter::state_dir()?, &id, tx.clone())?
        || id.as_ref().is_some_and(|a| a["action"] == "quit-ui")
    {
        return Ok(None);
    }
    drop(tx);
    Ok(Some((id, rx)))
}

pub(super) fn listen(handle: WindowHandle<Dashboard>, rx: Requests, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Ok(id) = rx.recv().await {
            if handle
                .update(cx, |this, w, cx| {
                    if id.as_ref().is_some_and(|a| a["action"] == "quit-ui") {
                        cx.quit();
                        return;
                    }
                    cx.activate(true);
                    show(w);
                    this.keyboard.focus(w);
                    if this.edit.is_some() {
                        this.dialog_blocks(&ActionSpec::Panel("dismiss"), w, cx);
                    }
                    if this
                        .tx
                        .try_send(("refresh".into(), json!(id), Value::Null))
                        .is_err()
                        && id.is_some()
                    {
                        crate::failure::report(
                            None,
                            "操作が混み合っています。もう一度操作してください。",
                        );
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
}

fn owner<'a>(catalog: &'a Value, provider: &str, uid: &str) -> Option<&'a Value> {
    let p = view::group::provider(catalog, uid)?;
    (p["id"] == provider
        && list(&p["devices"])
            .iter()
            .filter(|d| d["uid"] == uid)
            .count()
            == 1)
        .then_some(p)
}

pub(super) fn valid_target(catalog: &Value, provider: &str, uid: &str) -> bool {
    #[cfg(target_os = "macos")]
    return owner(catalog, provider, uid).is_some_and(signed_ui::allowed);
    #[cfg(not(target_os = "macos"))]
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn device_navigation_requires_unique_provider_and_uid() {
        let req = json!({"action":"device_options","provider":"p","uid":"u"});
        assert!(parse_menu(req.clone()).is_ok());
        for bad in [json!(""), json!("u\n"), Value::Null] {
            for field in ["provider", "uid"] {
                let mut invalid = req.clone();
                invalid[field] = bad.clone();
                assert!(parse_menu(invalid).is_err());
            }
        }
        let mut catalog = json!({"providers":[{"id":"p","devices":[{"uid":"u","name":"v"}]}]});
        assert!(owner(&catalog, "p", "u").is_some());
        assert!(owner(&catalog, "q", "u").is_none());
        assert!(owner(&catalog, "p", "v").is_none());
        catalog["providers"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"q","devices":[{"uid":"u"}]}));
        assert!(owner(&catalog, "p", "u").is_none());
    }

    #[::core::prelude::v1::test]
    fn accepts_only_processor_or_focus() {
        assert_eq!(args(&[]).unwrap(), None);
        assert_eq!(
            args(&["--processor".into(), "voice".into()])
                .unwrap()
                .as_ref()
                .and_then(Value::as_str),
            Some("voice")
        );
        for id in ["", "a\nb", "\0"] {
            assert!(args(&["--processor".into(), id.into()]).is_err());
        }
        assert!(args(&["--processor".into()]).is_err());
    }
    #[cfg(target_os = "macos")]
    #[::core::prelude::v1::test]
    fn recovers_stale_socket_and_delivers_activations() {
        let dir = tempfile::tempdir().unwrap();
        drop(UnixListener::bind(dir.path().join("ui.sock")).unwrap());
        let (tx, rx) = async_channel::bounded(2);
        assert!(!forward(dir.path(), &None, tx.clone()).unwrap());
        for request in [
            Some(json!("voice")),
            Some(json!({"action":"settings","revision":1})),
            Some(json!({"action":"off","revision":1})),
            Some(json!({"action":"resume-wiring","revision":1})),
            Some(json!({"action":"bottom"})),
            Some(json!({"action":"quit-ui"})),
            None,
        ] {
            assert!(forward(dir.path(), &request, tx.clone()).unwrap());
            assert_eq!(rx.try_recv().unwrap(), request);
        }
        // Reject a full queue without spawning a second server.
        tx.try_send(None).unwrap();
        tx.try_send(None).unwrap();
        assert!(forward(dir.path(), &None, tx.clone()).is_err());
        rx.close();
        // Wake accept if the worker has already begun waiting again.
        if let Ok(mut stream) = UnixStream::connect(dir.path().join("ui.sock")) {
            let _ = audiorouter::write_frame(&mut stream, &json!({"processor":null}));
        }
        let closed = tempfile::tempdir().unwrap();
        assert_eq!(
            forward(closed.path(), &None, tx).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        assert!(!closed.path().join("ui.sock").exists());
    }
}

#[cfg(target_os = "macos")]
pub(super) fn install_menu(handle: WindowHandle<Dashboard>, cx: &mut App) {
    let _ = handle.update(cx, |ui, _, _| {
        let tx = ui.tx.clone();
        let updates = ui.updates.clone();
        audiorouter::native_menu::install(move |item| {
            if let Some(action) = item {
                if action["action"] == "quit" {
                    if tx
                        .try_send(("service.stop".into(), json!({}), Value::Null))
                        .is_err()
                    {
                        let _ = updates.try_send(Update::Message(
                            "終了できません。もう一度お試しください。".into(),
                        ));
                    }
                    return;
                }
                if matches!(
                    strval(&action["action"]),
                    "settings"
                        | "dashboard"
                        | "bottom"
                        | "virtuals"
                        | "devices"
                        | "pick"
                        | "capture"
                        | "fields"
                        | "manage-presets"
                ) {
                    let _ = updates.try_send(Update::Activate(action));
                } else if tx
                    .try_send(("refresh".into(), action, Value::Null))
                    .is_err()
                {
                    let _ = updates.try_send(Update::Message(
                        "操作が混み合っています。もう一度操作してください。".into(),
                    ));
                }
            }
        });
    });
}
pub(super) fn dispatch(parent: AnyWindowHandle, value: Value, cx: &mut Context<Dashboard>) {
    let Some(handle) = parent.downcast::<Dashboard>() else {
        return;
    };
    cx.defer(move |cx| {
        let _ = handle.update(cx, |ui, w, cx| {
            let key = strval(&value["action"]);
            let s = ui.snapshot();
            let fresh = ui.state.status["ok"] == true
                && value["revision"] == ui.state.status["revision"]
                && value["generation"] == s["selection_generation"];
            let action = match key {
                "dashboard" => {
                    cx.activate(true);
                    show(w);
                    ui.keyboard.focus(w);
                    return;
                }
                "virtuals" => ActionSpec::Panel("virtuals"),
                "devices" => ActionSpec::Panel("devices"),
                "settings" => ActionSpec::Panel("settings"),
                "bottom" => ActionSpec::Panel("bottom"),
                "pick" => ActionSpec::Panel("pick"),
                "capture" => ActionSpec::Panel("capture"),
                #[cfg(target_os = "macos")]
                "manage-presets" => {
                    cx.activate(true);
                    ui.open_presets();
                    cx.notify();
                    return;
                }
                "fields" => ActionSpec::Panel("preset"),
                _ if !fresh => {
                    crate::failure::report(
                        None,
                        "設定が変更されました。メニューを開き直してください。",
                    );
                    cx.notify();
                    return;
                }
                "connect" => {
                    let endpoint = |k: &str, field: &str| {
                        list(&ui.state.devices["all"])
                            .iter()
                            .find(|d| d["id"] == value[k] && d[field].as_u64().unwrap_or(0) > 0)
                            .map(view::endpoint)
                    };
                    let (Some(a), Some(b)) = (
                        endpoint("from", "maxInputChannels"),
                        endpoint("to", "maxOutputChannels"),
                    ) else {
                        return;
                    };
                    if a == b || value["inventory"] != ui.state.status["inventory_generation"] {
                        return;
                    }
                    ActionSpec::Connect(a, b)
                }
                "rename" if value["mode"] == "scene" => ask(
                    "scene.rename",
                    json!({"id":value["id"]}),
                    "name",
                    strval(&value["id"]),
                ),
                "delete" if matches!(strval(&value["mode"]), "preset" | "scene") => ask(
                    &format!("{}.delete", strval(&value["mode"])),
                    json!({"id":value["id"]}),
                    "",
                    "",
                ),
                "auto"
                    if ui.data()["paused"] == true
                        && s["selection"] == json!({})
                        && s["override"] != true =>
                {
                    call("engine.resume", json!({}))
                }
                "auto" if s["override"] == true || ui.data()["has_draft"] == true => {
                    ask("selection.auto", json!({}), "", "")
                }
                "auto" => call("selection.auto", json!({})),
                "preset" | "scene" => call(&format!("{key}.apply"), json!({"id":value["id"]})),
                "overwrite" if s["scene"].is_string() => ask(
                    "scene.save",
                    json!({"id":s["scene"],"overwrite":true}),
                    "",
                    "",
                ),
                "save"
                    if s["preset"].is_string()
                        && (s["override"] != true || !list(&s["processors"]).is_empty()) =>
                {
                    ask("scene.save", json!({}), "id", "")
                }
                "save" if list(&s["processors"]).is_empty() => ask(
                    "preset.create",
                    json!({"graph":ui.data()["graph"]}),
                    "id",
                    "",
                ),
                "reset" => ask("live.reset", json!({}), "", ""),
                "reload" => call("config.reload", json!({})),
                "clear" => ask("panic.clear", json!({}), "", ""),
                "unmute" => ask("mic.unmute", json!({}), "", ""),
                "resume-wiring"
                    if ui.data()["paused"] == true
                        && (s["override"] == true || ui.data()["has_draft"] == true) =>
                {
                    call("engine.resume", json!({}))
                }
                "off" => call("engine.pause", json!({})),
                _ => return,
            };
            if matches!(&action,ActionSpec::Panel(k) if *k==ui.popup||*k==ui.panel) {
                return;
            }
            ui.act(action, w, cx);
        });
    });
}
