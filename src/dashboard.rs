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
    #[cfg(target_os = "macos")]
    let exe = crate::status_item::cli_path(exe);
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
pub fn menu(action: Option<serde_json::Value>) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let mut child = command(&exe, None);
    if let Some(action) = action {
        child.arg("--menu").arg(action.to_string());
    }
    child.stdin(std::process::Stdio::null());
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
    #[cfg(target_os = "macos")]
    #[test]
    fn resident_launches_outer_dashboard() {
        let exe = Path::new(
            "/Applications/Audio Router.app/Contents/Helpers/AudioRouterMenu.app/Contents/MacOS/AudioRouterMenu",
        );
        let cmd = command(exe, Some("voice fx"));
        assert_eq!(
            cmd.get_program(),
            "/Applications/Audio Router.app/Contents/MacOS/audiorouter-dashboard"
        );
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            ["--processor", "voice fx"]
        );
    }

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
