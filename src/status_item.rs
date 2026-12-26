//! A packaged per-user daemon owns one menu bar item. Headless and development
//! launches service NSWorkspace notifications without creating an NSApplication.

use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSImage, NSSquareStatusItemLength, NSStatusBar,
};
use objc2_foundation::{MainThreadMarker, ns_string};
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
        || !std::env::current_exe()
            .and_then(|path| path.canonicalize())
            .is_ok_and(|p| packaged(&p))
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
unsafe extern "C" {
    fn ar_prepare_workspace();
    fn ar_run_workspace_loop() -> !;
}

pub fn serve() -> anyhow::Result<()> {
    let mtm = MainThreadMarker::new().expect("daemon main thread");
    if !graphical() {
        // SAFETY: initialize on the main thread before any worker queries.
        unsafe { ar_prepare_workspace() };
        start_control()?;
        // SAFETY: called on the main thread. The control worker exits the
        // process after daemon cleanup, just as it does for the menu bar.
        unsafe { ar_run_workspace_loop() }
    }
    let app = NSApplication::sharedApplication(mtm);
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
                    _ => crate::dashboard::menu(item),
                }
            } else {
                crate::dashboard::launch(None)
            };
            if let Err(err) = result {
                tracing::warn!("cannot open dashboard: {err}");
            }
        });
    }
    start_control()?;
    app.run();
    Ok(())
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
    let reply = audiorouter::request("service.stop", serde_json::json!({}));
    if !matches!(&reply, Ok(v) if v["ok"] == true) {
        tracing::warn!(?reply, "cannot stop service through IPC");
        crate::daemon::shutdown();
    }
}

fn start_control() -> anyhow::Result<()> {
    std::thread::Builder::new()
        .name("router-control".into())
        .spawn(|| {
            // serve drops streams, releases leases and removes the socket and marker
            // before returning.
            let result = std::panic::catch_unwind(crate::daemon::serve);
            let code = match result {
                Ok(Ok(())) => 0,
                Ok(Err(e)) => {
                    eprintln!("{e:#}");
                    1
                }
                Err(_) => 1,
            };
            std::process::exit(code)
        })?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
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
        assert!(!packaged(Path::new("/opt/bin/audiorouter")));
        assert!(!packaged(Path::new(
            "/tmp/nobundle/Contents/MacOS/audiorouter"
        )));
    }
}
