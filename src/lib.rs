//! User-local control channel shared by the CLI and native dashboard.
//! Each connection carries exactly one bounded JSON request and one response.
use serde_json::{Value, json};
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    path::PathBuf,
};
#[cfg(target_os = "macos")]
pub mod native_menu;
pub use audiorouter_core::composite;
pub mod device;
pub mod library;
mod operations;
pub use operations::operations;
pub mod policy;
pub mod virtual_config;
pub const LIMIT: u64 = 4 * 1024 * 1024;
pub fn state_dir() -> io::Result<PathBuf> {
    if let Some(root) = env::var_os("AUDIOROUTER_HOME") {
        let root = PathBuf::from(root);
        if !root.is_absolute() {
            return Err(io::Error::other("AUDIOROUTER_HOME must be absolute"));
        }
        return Ok(root.join("state"));
    }
    #[cfg(target_os = "macos")]
    let dir = dirs::data_dir().map(|p| p.join("AudioRouter"));
    #[cfg(windows)]
    let dir = dirs::data_local_dir().map(|p| p.join("AudioRouter"));
    #[cfg(all(unix, not(target_os = "macos")))]
    let dir = dirs::state_dir().map(|p| p.join("audiorouter"));
    dir.ok_or_else(|| io::Error::other("missing state directory"))
}
pub fn config_dir() -> io::Result<PathBuf> {
    if env::var_os("AUDIOROUTER_HOME").is_some() {
        return Ok(state_dir()?.with_file_name("config"));
    }
    #[cfg(windows)]
    let path = dirs::config_dir().map(|p| p.join("AudioRouter"));
    #[cfg(unix)]
    let path = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| dirs::home_dir().map(|p| p.join(".config")))
        .map(|p| p.join("audiorouter"));
    path.ok_or_else(|| io::Error::other("missing config directory"))
}
pub fn socket_path() -> io::Result<PathBuf> {
    #[cfg(unix)]
    {
        Ok(state_dir()?.join("control.sock"))
    }
    #[cfg(windows)]
    {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        state_dir()?.hash(&mut hash);
        Ok(format!(r"\\.\pipe\AudioRouter-{:x}", hash.finish()).into())
    }
}
pub fn read_frame(stream: impl Read) -> io::Result<Value> {
    let mut bytes = Vec::new();
    BufReader::new(stream.take(LIMIT + 1)).read_until(b'\n', &mut bytes)?;
    if bytes.is_empty() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if bytes.len() as u64 > LIMIT || bytes.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "truncated or oversized control frame",
        ));
    }
    serde_json::from_slice(&bytes).map_err(Into::into)
}
pub fn write_frame(mut stream: impl Write, msg: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(msg)?;
    if bytes.len() as u64 >= LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "oversized control frame",
        ));
    }
    bytes.push(b'\n');
    stream.write_all(&bytes)
}
#[cfg(unix)]
pub fn configure(stream: &std::os::unix::net::UnixStream) -> io::Result<()> {
    let timeout = Some(std::time::Duration::from_secs(8));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: fd is borrowed from a live Unix stream, output pointers are valid.
        let uid = unsafe {
            #[cfg(target_os = "macos")]
            {
                let (mut uid, mut gid) = (0, 0);
                if libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) != 0 {
                    return Err(io::Error::last_os_error());
                }
                uid
            }
            #[cfg(target_os = "linux")]
            {
                let mut c: libc::ucred = std::mem::zeroed();
                let mut n = std::mem::size_of_val(&c) as libc::socklen_t;
                if libc::getsockopt(
                    stream.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_PEERCRED,
                    (&mut c as *mut libc::ucred).cast(),
                    &mut n,
                ) != 0
                {
                    return Err(io::Error::last_os_error());
                }
                c.uid
            }
        };
        if uid != unsafe { libc::geteuid() } {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "different control user",
            ));
        }
    }
    Ok(())
}
pub fn send(msg: &Value) -> io::Result<Value> {
    #[cfg(unix)]
    let mut stream = std::os::unix::net::UnixStream::connect(socket_path()?)?;
    #[cfg(unix)]
    configure(&stream)?;
    #[cfg(windows)]
    let mut stream = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(socket_path()?)?;
    write_frame(&mut stream, msg)?;
    read_frame(stream)
}
pub fn request(op: &str, args: Value) -> io::Result<Value> {
    send(&json!({"api_version":1,"op":op,"args":args}))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frames() {
        assert_eq!(
            read_frame(io::empty()).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        let mut b = vec![];
        write_frame(&mut b, &json!({"x":"a\nb"})).unwrap();
        assert_eq!(read_frame(&b[..]).unwrap()["x"], "a\nb");
        b.pop();
        assert!(read_frame(&b[..]).is_err());
        assert!(read_frame(&vec![b' '; LIMIT as usize + 1][..]).is_err());
    }
}
