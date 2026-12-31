//! Interactive user-session service lifecycle. Registration never grants recording.
use crate::success;
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    fs, io,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
pub fn offline(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}
fn running() -> Result<bool> {
    match audiorouter::request("service.status", json!({})) {
        Ok(v) => {
            ensure!(v["ok"] == true, "bad service response");
            Ok(true)
        }
        Err(e) if offline(&e) => Ok(false),
        Err(e) => Err(e.into()),
    }
}
fn wait_stopped() -> Result<()> {
    // The final response precedes listener shutdown. Probing that socket in
    // between can race EOF and even connect to a dying worker, so wait on the
    // same lock that guards engine ownership.
    let lock = fs::OpenOptions::new()
        .write(true)
        .open(audiorouter::state_dir()?.join("service.lock"))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) => {
                ensure!(Instant::now() < deadline, "service stop timed out");
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}
fn start() -> Result<()> {
    if running()? {
        return Ok(());
    }
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("daemon")
        .current_dir(dirs::home_dir().unwrap_or_else(std::env::temp_dir))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe and captures no parent state.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd.spawn()?;
    let end = Instant::now() + Duration::from_secs(10);
    while !running()? {
        if let Some(status) = child.try_wait()? {
            ensure!(
                running()?,
                "daemon exited {status}. Run audiorouter daemon for diagnostics."
            );
            break;
        }
        ensure!(Instant::now() < end, "daemon did not become ready");
        std::thread::sleep(Duration::from_millis(50))
    }
    Ok(())
}
fn stop() -> Result<()> {
    // A status probe competes for an ordinary listener. Send the urgent
    // stop directly so it can close the audio gate even if the writer stalls.
    match audiorouter::request("service.stop", json!({})) {
        Ok(v) => {
            ensure!(v["ok"] == true, "{v}");
            wait_stopped()
        }
        Err(e) if offline(&e) => Ok(()),
        Err(e) => Err(e.into()),
    }
}
#[cfg(not(windows))]
fn registration() -> Result<std::path::PathBuf> {
    let home = dirs::home_dir().ok_or_else(|| io::Error::other("missing home"))?;
    #[cfg(target_os = "macos")]
    return Ok(home.join("Library/LaunchAgents/dev.amas.audiorouter.plist"));
    #[cfg(not(target_os = "macos"))]
    return Ok(home.join(".config/systemd/user/audiorouter.service"));
}
fn enabled() -> Result<bool> {
    #[cfg(target_os = "macos")]
    return Ok(registration()?.is_file());
    #[cfg(all(unix, not(target_os = "macos")))]
    return Ok(Command::new("systemctl")
        .args(["--user", "is-enabled", "audiorouter.service"])
        .output()
        .is_ok_and(|o| o.status.success()));
    #[cfg(windows)]
    return Ok(Command::new("schtasks")
        .args(["/Query", "/TN", "AudioRouter"])
        .output()?
        .status
        .success());
}
fn register(on: bool) -> Result<()> {
    ensure!(
        std::env::var_os("AUDIOROUTER_HOME").is_none(),
        "login registration requires the standard state directory"
    );
    let exe = std::env::current_exe()?;
    #[cfg(target_os = "macos")]
    let exe = crate::status_item::cli_path(&exe);
    let exe = exe.to_string_lossy().into_owned();
    #[cfg(unix)]
    {
        let path = registration()?;
        if on {
            #[cfg(target_os = "macos")]
            let text = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>Label</key><string>dev.amas.audiorouter</string>
<key>ProgramArguments</key><array><string>{}</string><string>daemon</string></array>
<key>RunAtLoad</key><true/></dict></plist>"#,
                exe.replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
            );
            #[cfg(not(target_os = "macos"))]
            let text = format!(
                "[Unit]\nDescription=AudioRouter\n[Service]\nExecStart=\"{}\" daemon\n[Install]\nWantedBy=default.target\n",
                exe.replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('%', "%%")
                    .replace('$', "$$")
            );
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(&path, text)?;
        }
        #[cfg(not(target_os = "macos"))]
        ensure!(
            Command::new("systemctl")
                .args([
                    "--user",
                    if on { "enable" } else { "disable" },
                    "audiorouter.service"
                ])
                .status()?
                .success(),
            "systemd user service unavailable"
        );
        if !on && path.exists() {
            fs::remove_file(path)?;
        }
    }
    #[cfg(windows)]
    {
        let mut cmd = Command::new("schtasks");
        if on {
            cmd.args([
                "/Create",
                "/F",
                "/SC",
                "ONLOGON",
                "/IT",
                "/TN",
                "AudioRouter",
                "/TR",
                &format!("\"{exe}\" daemon"),
            ]);
        } else {
            cmd.args(["/Delete", "/F", "/TN", "AudioRouter"]);
        }
        ensure!(cmd.output()?.status.success(), "task registration failed");
    }
    Ok(())
}
pub fn run(op: &str, args: &Value) -> Result<Value> {
    let now = args["now"] == true;
    match op {
        "service.start" => start()?,
        "service.stop" => stop()?,
        "service.restart" => {
            stop()?;
            start()?
        }
        "service.enable" => {
            register(true)?;
            if now {
                start()?
            }
        }
        "service.disable" => {
            register(false)?;
            if now {
                stop()?
            }
        }
        "service.status" => (),
        _ => bail!("unknown service command"),
    }
    Ok(success(
        json!({"running":running()?,"enabled":enabled()?,"socket":audiorouter::socket_path()?}),
    ))
}
