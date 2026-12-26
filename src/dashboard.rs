//! The dashboard handles single-instance activation, including processor focus.
//! Never wait for its IPC round trip on the daemon's control thread.
use std::{
    io,
    path::Path,
    process::{Child, Command},
    sync::Mutex,
};
static CHILDREN: Mutex<Vec<Child>> = Mutex::new(Vec::new());
fn command(exe: &Path, processor: Option<&str>) -> Command {
    let mut cmd = Command::new(exe.with_file_name(format!(
        "audiorouter-dashboard{}",
        std::env::consts::EXE_SUFFIX
    )));
    if let Some(id) = processor {
        cmd.args(["--processor", id]);
    }
    cmd
}
pub fn launch(processor: Option<&str>) -> io::Result<()> {
    spawn(command(&std::env::current_exe()?, processor))
}
#[cfg(target_os = "macos")]
pub fn menu(action: serde_json::Value) -> io::Result<()> {
    let mut child = command(&std::env::current_exe()?, None);
    child.arg("--menu").arg(action.to_string());
    spawn(child)
}
fn spawn(mut command: Command) -> io::Result<()> {
    let child = command.spawn()?;
    CHILDREN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(child);
    Ok(())
}
pub fn reap() {
    let mut children = CHILDREN.lock().unwrap_or_else(|e| e.into_inner());
    children.retain_mut(|child| matches!(child.try_wait(), Ok(None)));
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dashboard_launch_preserves_sibling_path_and_exact_id() {
        let exe = Path::new("/Applications/Audio Router.app/Contents/MacOS/audiorouter");
        let cmd = command(exe, Some("voice fx"));
        assert_eq!(
            cmd.get_program(),
            exe.with_file_name(format!(
                "audiorouter-dashboard{}",
                std::env::consts::EXE_SUFFIX
            ))
            .as_os_str()
        );
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            ["--processor", "voice fx"]
        );
        assert_eq!(command(exe, None).get_args().count(), 0);
    }
}
