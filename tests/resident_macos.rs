#![cfg(target_os = "macos")]
use std::{fs, process::Command};

#[test]
fn isolated_packaged_daemon_checks_lock_without_menu_or_ipc() {
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let state = home.path().join("state");
    fs::create_dir(&state).unwrap();
    let lock = fs::File::create(state.join("service.lock")).unwrap();
    lock.try_lock().unwrap();
    let socket = state.join("control.sock");
    fs::write(&socket, "untouched").unwrap();

    // No helper installed. Any attempt to exec it would fail before try_lock.
    let bin = home.path().join("Audio Router.app/Contents/MacOS");
    fs::create_dir_all(&bin).unwrap();
    let cli = bin.join("audiorouter");
    fs::copy(env!("CARGO_BIN_EXE_audiorouter"), &cli).unwrap();
    let out = Command::new(cli)
        .arg("daemon")
        .env("AUDIOROUTER_HOME", home.path())
        .env_remove("SSH_CLIENT")
        .env_remove("SSH_TTY")
        .env_remove("SSH_CONNECTION")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let diagnostic = String::from_utf8_lossy(&out.stderr);
    assert!(
        diagnostic.contains("service already running"),
        "{diagnostic}"
    );
    assert_eq!(fs::read_to_string(socket).unwrap(), "untouched");
}
