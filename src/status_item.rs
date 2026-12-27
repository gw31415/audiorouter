//! The GUI resident keeps the existing Dimble identity and owns the engine.
//! CLI and LaunchAgent entry points exec it without leaving a supervisor.
use objc2::{MainThreadOnly, define_class, msg_send, rc::Retained, runtime::ProtocolObject};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSImage, NSSquareStatusItemLength, NSStatusBar,
};
use objc2_app_kit::{
    NSApplicationDelegate, NSApplicationTerminateReply, NSEvent, NSEventModifierFlags, NSEventType,
    NSStatusItem,
};
use objc2_foundation::{MainThreadMarker, ns_string};
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint};
use std::{ffi::c_void, path::Path};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGSessionCopyCurrentDictionary() -> *const c_void;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(obj: *const c_void);
}
fn packaged(path: &Path) -> bool {
    path.parent().is_some_and(|dir| {
        dir.ends_with("Contents/MacOS")
            && dir
                .parent()
                .and_then(Path::parent)
                .and_then(Path::extension)
                .is_some_and(|ext| ext == "app")
    })
}
fn graphical() -> bool {
    if [
        "AUDIOROUTER_HOME",
        "SSH_CONNECTION",
        "SSH_CLIENT",
        "SSH_TTY",
    ]
    .iter()
    .any(|key| std::env::var_os(key).is_some())
    {
        return false;
    }
    // SAFETY: The Copy function returns a retained session dictionary or null
    // outside a Quartz login session. Release the retained value exactly once.
    unsafe {
        let session = CGSessionCopyCurrentDictionary();
        if session.is_null() {
            return false;
        }
        CFRelease(session);
    }
    true
}

const HELPER: &str = "Helpers/AudioRouterMenu.app/Contents/MacOS/AudioRouterMenu";

fn menu_path(daemon: &Path) -> Option<std::path::PathBuf> {
    (packaged(daemon) && !daemon.ends_with(HELPER))
        .then(|| daemon.parent().unwrap().parent().unwrap().join(HELPER))
}

pub fn enter_resident() -> anyhow::Result<bool> {
    let exe = std::env::current_exe()?.canonicalize()?;
    if !packaged(&exe) || !graphical() {
        return Ok(false);
    }
    enter_gui(&exe)
}

fn enter_gui(exe: &Path) -> anyhow::Result<bool> {
    use std::os::unix::process::CommandExt;
    if let Some(menu) = menu_path(exe) {
        return Err(std::process::Command::new(menu).arg("daemon").exec().into());
    }
    Ok(exe.ends_with(HELPER))
}

pub fn cli_path(exe: &Path) -> std::path::PathBuf {
    if exe.ends_with(HELPER) {
        exe.ancestors().nth(5).unwrap().join("MacOS/audiorouter")
    } else {
        exe.to_owned()
    }
}

pub static MENU_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

thread_local! {
    static ITEM: std::cell::OnceCell<Retained<NSStatusItem>> = const { std::cell::OnceCell::new() };
    static TERMINATING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

define_class!(
    // SAFETY: AppKit owns the delegate callbacks on the main thread.
    #[unsafe(super=NSObject)]
    #[thread_kind=MainThreadOnly]
    struct ResidentDelegate;
    unsafe impl NSObjectProtocol for ResidentDelegate {}
    unsafe impl NSApplicationDelegate for ResidentDelegate {
        #[unsafe(method(applicationShouldTerminate:))]
        fn application_should_terminate(&self, _: &NSApplication) -> NSApplicationTerminateReply {
            TERMINATING.set(true);
            crate::daemon::shutdown();
            NSApplicationTerminateReply::TerminateLater
        }
    }
);

// Run on the main queue even on early errors or a controller panic. A menu
// may still be tracking when a CLI stop or SIGTERM arrives.
struct WorkerDone;
impl Drop for WorkerDone {
    fn drop(&mut self) {
        dispatch2::DispatchQueue::main().exec_async(|| {
            let mtm = MainThreadMarker::new().unwrap();
            let app = NSApplication::sharedApplication(mtm);
            ITEM.with(|slot| {
                if let Some(menu) = slot.get().and_then(|item| item.menu(mtm)) {
                    menu.cancelTrackingWithoutAnimation();
                }
            });
            if TERMINATING.get() {
                app.replyToApplicationShouldTerminate(true);
            }
            app.stop(None);
            // stop: takes effect after the next event, even with no input.
            if let Some(event) = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                NSEventType::ApplicationDefined, NSPoint::default(), NSEventModifierFlags::empty(),
                0., 0, None, 0, 0, 0
            ) {
                app.postEvent_atStart(&event, true);
            }
        });
    }
}

pub fn run_menu(serve: impl FnOnce() -> anyhow::Result<()> + Send + 'static) -> anyhow::Result<()> {
    let mtm = MainThreadMarker::new().expect("menu main thread");
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: NSObject's init is used on the allocated delegate on main.
    let delegate: Retained<ResidentDelegate> =
        unsafe { msg_send![ResidentDelegate::alloc(mtm), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let bar = NSStatusBar::systemStatusBar();
    let item = bar.statusItemWithLength(NSSquareStatusItemLength);
    if let Some(button) = item.button(mtm) {
        let title = ns_string!("AudioRouter");
        if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            ns_string!("waveform.path"),
            Some(title),
        ) {
            image.setTemplate(true);
            button.setImage(Some(&image));
        } else {
            button.setTitle(ns_string!("AR"));
        }
        audiorouter::native_menu::bind(&item, &button, |item| {
            let result = if let Some(item) = item {
                match item["action"].as_str() {
                    Some("quit") => std::thread::Builder::new()
                        .name("menu-quit".into())
                        .spawn(quit)
                        .map(drop),
                    Some("off") => std::thread::Builder::new()
                        .name("menu-off".into())
                        .spawn(move || {
                            let reply = audiorouter::request("engine.pause", serde_json::json!({}));
                            if !matches!(&reply, Ok(v) if v["ok"] == true) {
                                tracing::warn!(?reply, "cannot switch off audio");
                            }
                        })
                        .map(drop),
                    _ => crate::dashboard::menu(Some(item)),
                }
            } else {
                crate::dashboard::menu(None)
            };
            if let Err(err) = result {
                tracing::warn!("cannot open dashboard: {err}");
            }
        });
        MENU_RUNNING.store(true, std::sync::atomic::Ordering::Release);
    }
    ITEM.with(|slot| {
        let _ = slot.set(item);
    });
    let worker = std::thread::Builder::new()
        .name("audio-controller".into())
        .spawn(move || {
            let _done = WorkerDone;
            serve()
        })?;
    app.run();
    crate::daemon::shutdown();
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("audio controller panicked"))?
}

fn close_dashboard(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::net::UnixStream;
    let mut stream = UnixStream::connect(dir.join("ui.sock"))?;
    audiorouter::configure(&stream)?;
    stream.set_read_timeout(Some(std::time::Duration::from_millis(250)))?;
    stream.set_write_timeout(Some(std::time::Duration::from_millis(250)))?;
    audiorouter::write_frame(
        &mut stream,
        &serde_json::json!({"menu":{"action":"quit-ui"}}),
    )?;
    if audiorouter::read_frame(stream)? != true {
        return Err(std::io::Error::other("dashboard did not accept quit"));
    }
    Ok(())
}

fn quit() {
    // Never spawn a dashboard just to close it. Deliver the UI request
    // before stopping this process, which also owns the status item.
    if let Err(error) = audiorouter::state_dir().and_then(|dir| close_dashboard(&dir))
        && !matches!(
            error.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
        )
    {
        tracing::warn!(%error, "cannot close dashboard");
    }
    crate::daemon::shutdown();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gui_exec_keeps_pid_and_passes_daemon_argument() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::{Command, Stdio};
        // Run exec in a separate test process against a stub. No AppKit or
        // real service instance is started, even inside a GUI login session.
        const STUB: &str = "AUDIOROUTER_TEST_RESIDENT_STUB";
        if let Some(exe) = std::env::var_os(STUB) {
            panic!("exec returned: {:?}", enter_gui(Path::new(&exe)));
        }
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp
            .path()
            .join("Audio Router.app/Contents/MacOS/audiorouter");
        let helper = menu_path(&exe).unwrap();
        assert!(enter_gui(&helper).unwrap());
        std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
        std::fs::write(&helper, "#!/bin/sh\necho RESIDENT=$$,$#,$1\n").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .arg("status_item::tests::gui_exec_keeps_pid_and_passes_daemon_argument")
            .arg("--exact")
            .env(STUB, exe)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains(&format!("RESIDENT={pid},1,daemon")),
            "{out:?}"
        );
    }

    #[test]
    fn quit_only_contacts_an_existing_dashboard() {
        let dir = tempfile::tempdir().unwrap();
        assert!(close_dashboard(dir.path()).is_err());
        let listener = std::os::unix::net::UnixListener::bind(dir.path().join("ui.sock")).unwrap();
        for accepted in [true, false] {
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let (mut stream, _) = listener.accept().unwrap();
                    assert_eq!(
                        audiorouter::read_frame(&mut stream).unwrap(),
                        serde_json::json!({"menu":{"action":"quit-ui"}})
                    );
                    audiorouter::write_frame(stream, &serde_json::json!(accepted)).unwrap();
                });
                assert_eq!(close_dashboard(dir.path()).is_ok(), accepted);
            });
        }
    }
    #[test]
    fn only_bundled_daemon_has_a_menu_item() {
        assert!(packaged(Path::new(
            "/Users/A/Applications/AudioRouter.app/Contents/MacOS/audiorouter"
        )));
        assert_eq!(
            menu_path(Path::new(
                "/Applications/AudioRouter.app/Contents/MacOS/audiorouter"
            ))
            .unwrap(),
            Path::new("/Applications/AudioRouter.app/Contents").join(HELPER)
        );
        let cli = Path::new("/Applications/Audio Router.app/Contents/MacOS/audiorouter");
        let menu = menu_path(cli).unwrap();
        assert!(menu_path(&menu).is_none());
        assert_eq!(cli_path(&menu), cli);
        assert_eq!(cli_path(cli), cli);
        assert!(menu_path(Path::new("/opt/bin/audiorouter")).is_none());
        assert!(!packaged(Path::new(
            "/tmp/nobundle/Contents/MacOS/audiorouter"
        )));
    }
}
