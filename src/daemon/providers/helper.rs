//! A signed helper is never mapped into the router process.
use super::*;
use crate::inline_loader::registration::verified_helper;
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    process::{Command, Stdio},
};

pub(super) fn call(p: &Value, req: &Value) -> Result<Value> {
    let source = Path::new(text(p, "appPath")?).join("Contents/Helpers/AudioRouterDeviceProvider");
    ensure!(source.symlink_metadata()?.is_file(), "invalid helper");
    let mut bytes = vec![];
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(source)?
        .take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 16 * 1024 * 1024
            && p["helperSHA256"] == format!("{:x}", Sha256::digest(&bytes)),
        "unverified helper bytes"
    );
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let path = dir.path().join("AudioRouterDeviceProvider");
    fs::write(&path, bytes)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o500))?;
    ensure!(verified_helper(&path, p), "unverified helper signature");
    run(&path, req, p["transport"] == "fixed")
}

fn run(path: &Path, req: &Value, standalone: bool) -> Result<Value> {
    use std::io::{Seek, SeekFrom};
    let mut input = tempfile::tempfile()?;
    let bytes = serde_json::to_vec(req)?;
    ensure!(bytes.len() <= 65536, "oversized provider request");
    input.write_all(&bytes)?;
    input.rewind()?;
    let mut output = tempfile::tempfile()?;
    let mut cmd = Command::new(path);
    cmd.env_clear();
    if standalone {
        for key in ["HOME", "XDG_CONFIG_HOME"] {
            if let Some(dir) = std::env::var_os(key).filter(|d| Path::new(d).is_absolute()) {
                cmd.env(key, dir);
            }
        }
    }
    let mut child = cmd
        .stdin(input)
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "provider failed");
            break;
        }
        if start.elapsed() > Duration::from_secs(2) || output.metadata()?.len() > 131072 {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("provider timeout or oversized response")
        }
        thread::sleep(Duration::from_millis(10));
    }
    output.seek(SeekFrom::Start(0))?;
    let mut data = vec![];
    output.take(131073).read_to_end(&mut data)?;
    ensure!(data.len() <= 131072, "oversized response");
    let reply: Value = serde_json::from_slice(&data)?;
    ensure!(reply.is_object(), "invalid provider reply");
    Ok(reply)
}

pub(super) fn reserve(p: &Value) -> Result<bool> {
    let id = text(p, "id")?;
    let mut r = registry();
    let index = r
        .entries
        .iter()
        .position(|e| same(e, p))
        .context("conflict: provider changed")?;
    if !r.busy.insert(id.into()) {
        return Ok(false);
    }
    r.entries[index]["pending"] = json!(true);
    Ok(true)
}
pub(super) fn refresh(p: &Value) -> Result<()> {
    if reserve(p)? {
        reconcile(p.clone());
    }
    Ok(())
}
pub(super) fn reconcile(p: Value) {
    thread::spawn(move || {
        let status = call(
            &p,
            &json!({"version":1,"op":p["list"],"action":"list","args":{}}),
        )
        .and_then(|s| rows(&p, &s));
        registry().complete(&p, status);
    });
}
