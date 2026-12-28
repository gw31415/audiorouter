//! Signed CLAP inline effects and independent device services.
use crate::distribution::mac::{EFFECT_APP, EFFECT_ID, builtin_mix, role};
use std::{
    ffi::{CStr, CString, c_char, c_void},
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::{ffi::OsStrExt, fs::MetadataExt, fs::OpenOptionsExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    ptr::{NonNull, null_mut},
};

use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL};

type Dict = CFDictionary<CFString, CFType>;
const MAX_BYTES: u64 = 32 * 1024 * 1024;
const O_NOFOLLOW_ANY: i32 = 0x2000_0000;
const O_NONBLOCK: i32 = 0x4;
const RTLD_NOW_LOCAL_FIRST: i32 = 0x2 | 0x4 | 0x100;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecStaticCodeCreateWithPath(url: &CFURL, flags: u32, out: *mut *mut CFType) -> i32;
    fn SecRequirementCreateWithString(s: &CFString, flags: u32, out: *mut *mut CFType) -> i32;
    fn SecStaticCodeCheckValidity(code: &CFType, flags: u32, req: &CFType) -> i32;
    fn SecCodeCopySigningInformation(code: &CFType, flags: u32, out: *mut *mut Dict) -> i32;
    static kSecCodeInfoIdentifier: *const CFString;
    static kSecCodeInfoPList: *const CFString;
    static kSecCodeInfoTeamIdentifier: *const CFString;
}

unsafe extern "C" {
    fn CC_SHA256(data: *const u8, len: u32, hash: *mut u8) -> *mut u8;
    fn mkdtemp(template: *mut c_char) -> *mut c_char;
    fn dlopen(path: *const c_char, flags: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> i32;
}

// Restrict third-party code to Developer ID Application certificates, not
// ad-hoc signatures, self-signed identities or arbitrary Apple-issued certs.
fn developer_id() -> Option<CFRetained<CFType>> {
    let expression = CFString::from_str(
        "anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
         and certificate leaf[field.1.2.840.113635.100.6.1.13] exists",
    );
    let mut req = null_mut();
    // SAFETY: Security returns a retained SecRequirement (a CF object).
    unsafe {
        if SecRequirementCreateWithString(&expression, 0, &mut req) != 0 {
            return None;
        }
        Some(CFRetained::from_raw(NonNull::new(req)?))
    }
}

fn signing_info(path: &Path, req: &CFType) -> Option<CFRetained<Dict>> {
    // kSecCSCheckNestedCode | kSecCSStrictValidate | kSecCSNoNetworkAccess
    const STRICT_OFFLINE: u32 = (1 << 3) | (1 << 4) | (1 << 29);
    const SIGNING_INFO: u32 = 1 << 1;
    let url = if path.is_dir() {
        CFURL::from_directory_path(path)?
    } else {
        CFURL::from_file_path(path)?
    };
    let mut code = null_mut();
    let mut info = null_mut();
    // SAFETY: Create/Copy return retained CF objects. The SecStaticCode is kept
    // alive through validation and retrieval of its signed Info.plist.
    unsafe {
        if SecStaticCodeCreateWithPath(&url, 0, &mut code) != 0 {
            return None;
        }
        let code = CFRetained::from_raw(NonNull::new(code)?);
        if SecStaticCodeCheckValidity(&code, STRICT_OFFLINE, req) != 0
            || SecCodeCopySigningInformation(&code, SIGNING_INFO, &mut info) != 0
        {
            return None;
        }
        Some(CFRetained::from_raw(NonNull::new(info)?))
    }
}

fn team(info: &Dict) -> Option<String> {
    // SAFETY: security dictionary keys are process-lifetime CFStrings.
    let key = unsafe { &*kSecCodeInfoTeamIdentifier };
    let team = info.get(key)?.downcast::<CFString>().ok()?.to_string();
    (!team.is_empty()).then_some(team)
}

fn dictionary(value: CFRetained<CFType>) -> Option<CFRetained<Dict>> {
    let dict = value.downcast::<CFDictionary>().ok()?;
    // SAFETY: property lists only contain CFString keys and CFType values.
    Some(unsafe { CFRetained::cast_unchecked(dict) })
}

fn string(dict: &Dict, key: &str) -> Option<String> {
    Some(
        dict.get(&CFString::from_str(key))?
            .downcast::<CFString>()
            .ok()?
            .to_string(),
    )
}

fn root_owned(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|m| !m.is_symlink() && m.uid() == 0 && m.mode() & 0o022 == 0)
}

// A live HAL owner must map to exactly one signed installation.
fn signed_driver(id: &str, req: &CFType) -> Option<CFRetained<Dict>> {
    let info = installed_driver(id, req)?;
    (team(&info)? == TEAM).then_some(info)
}

// DM02 alone grants no code-loading or management authority.
pub(crate) fn timing_driver(uid: &str, driver: &str) -> bool {
    let Some(req) = developer_id() else {
        return false;
    };
    if let Some(r) = role(uid) {
        return r.driver == driver && signed_driver(driver, &req).is_some();
    }
    if driver.starts_with("dev.amas.") || uid.starts_with("dev.amas.") {
        return builtin_mix(uid, driver) && signed_mix_driver();
    }
    installed_driver(driver, &req).is_some()
}

fn installed_driver(id: &str, req: &CFType) -> Option<CFRetained<Dict>> {
    let hal = Path::new("/Library/Audio/Plug-Ins/HAL");
    if !hal.ancestors().all(root_owned) {
        return None;
    }
    let mut matches = fs::read_dir(hal).ok()?.flatten().filter_map(|entry| {
        let path = entry.path();
        if path.extension()? != "driver" || !root_owned(&path) {
            return None;
        }
        let info = signing_info(&path, req)?;
        (signed_id(&info)? == id).then_some(info)
    });
    let info = matches.next()?;
    if matches.next().is_some() || team(&info)?.is_empty() {
        return None;
    }
    let plist = dictionary(info.get(unsafe { &*kSecCodeInfoPList })?)?;
    (string(&plist, "CFBundleIdentifier")? == id).then_some(info)
}

pub(crate) fn signed_mix_driver() -> bool {
    developer_id()
        .and_then(|req| signed_driver(crate::virtual_devices::BUNDLE_ID, &req))
        .is_some()
}

fn native_host(req: &CFType) -> Option<()> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let info = signing_info(&exe, req)?;
    (team(&info)? == TEAM
        && matches!(
            signed_id(&info)?.as_str(),
            "audiorouter" | "dev.amas.audiorouter.menu"
        ))
    .then_some(())
}

fn sha256(data: &[u8]) -> Option<String> {
    use std::fmt::Write;
    let mut digest = [0u8; 32];
    // SAFETY: both buffers live for the call, and the input length fits CC_LONG.
    unsafe {
        CC_SHA256(
            data.as_ptr(),
            data.len().try_into().ok()?,
            digest.as_mut_ptr(),
        );
    }
    let mut hex = String::with_capacity(64);
    for byte in digest {
        write!(hex, "{byte:02x}").ok()?;
    }
    Some(hex)
}

// Never dlopen by the path under /Applications: an app update could replace
// the binary between verification and running dyld initializers. Bind an
// isolated snapshot to the exact digest in the signed app manifest instead.
struct Snapshot(PathBuf);

impl Snapshot {
    fn copy(source: &Path, digest: &str) -> Option<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW_ANY | O_NONBLOCK)
            .open(source)
            .ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() || !(1..=MAX_BYTES).contains(&metadata.len()) {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 != metadata.len() || sha256(&bytes)? != digest {
            return None;
        }
        let mut name = *b"/private/tmp/audiorouter.XXXXXXXX\0";
        // SAFETY: writable NUL-terminated template. mkdtemp creates a private
        // directory (0700) and returns the substituted name in the same buffer.
        let dir = unsafe {
            let ptr = mkdtemp(name.as_mut_ptr().cast());
            CStr::from_ptr(NonNull::new(ptr)?.as_ptr()).to_str().ok()?
        };
        let snapshot = Self(Path::new(dir).join("DeviceService.dylib"));
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o500)
            .open(&snapshot.0)
            .ok()?
            .write_all(&bytes)
            .ok()?;
        Some(snapshot)
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        if let Some(dir) = self.0.parent() {
            let _ = fs::remove_dir(dir);
        }
    }
}

pub(crate) struct Library(NonNull<c_void>);
// dyld handles can move between threads. All symbols remain pinned until
// the last owner releases this handle after the final provider call.
unsafe impl Send for Library {}
unsafe impl Sync for Library {}

impl Library {
    pub(crate) fn symbol(&self, name: &CStr) -> Option<NonNull<c_void>> {
        // SAFETY: handle remains live for the entire lifetime of the Processor.
        NonNull::new(unsafe { dlsym(self.0.as_ptr(), name.as_ptr()) })
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: exactly one dlclose for this successful dlopen.
        unsafe {
            dlclose(self.0.as_ptr());
        }
    }
}

const TEAM: &str = "P5X9736J6B";

fn signed_id(info: &Dict) -> Option<String> {
    let key = unsafe { &*kSecCodeInfoIdentifier };
    Some(info.get(key)?.downcast::<CFString>().ok()?.to_string())
}
fn signed_library(
    app: &Path,
    req: &CFType,
    manifest: &Dict,
    bundle: &str,
    module: &str,
) -> Option<Library> {
    let snapshot = Snapshot::copy(
        &app.join(format!("Contents/Frameworks/{module}.dylib")),
        &string(manifest, "LibrarySHA256")?,
    )?;
    let image = signing_info(&snapshot.0, req)?;
    if team(&image)? != TEAM || signed_id(&image)? != format!("{bundle}.{module}") {
        return None;
    }
    let path = CString::new(snapshot.0.as_os_str().as_bytes()).ok()?;
    // Only the verified, digest-bound private snapshot may reach dyld.
    Some(Library(NonNull::new(unsafe {
        dlopen(path.as_ptr(), RTLD_NOW_LOCAL_FIRST)
    })?))
}
const PLUGIN: &str = "dev.amas.koe.clap";
const AC01: u32 = u32::from_be_bytes(*b"ac01");

fn clap_digest(plist: &Dict, uid: &str, driver: &str) -> Option<String> {
    let m = dictionary(plist.get(&CFString::from_str("CLAPProvider"))?)?;
    if string(&m, "DeviceUID")? != uid
        || string(&m, "DriverBundleID")? != driver
        || string(&m, "ParameterSelector")? != "ac01"
        || string(&m, "PluginID")? != PLUGIN
    {
        return None;
    }
    string(&m, "LibrarySHA256")
}

// Copy the complete signed bundle, since validating a loose Mach-O would
// discard its signed Info.plist and resource seal. No recursive traversal.
fn verified_bundle(app: &Path, digest: &str, req: &CFType) -> Option<tempfile::TempDir> {
    let source = app.join("Contents/PlugIns/Koe.clap/Contents");
    let tmp = tempfile::Builder::new()
        .prefix("audiorouter.")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/private/tmp")
        .ok()?;
    let bundle = tmp.path().join("Koe.clap");
    let dest = bundle.join("Contents");
    for name in [
        "MacOS/Koe",
        "Info.plist",
        "Resources/CLAP-LICENSE.txt",
        "_CodeSignature/CodeResources",
    ] {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW_ANY | O_NONBLOCK)
            .open(source.join(name))
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || !(1..=MAX_BYTES).contains(&meta.len()) {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 != meta.len() || (name == "MacOS/Koe" && sha256(&bytes)? != digest) {
            return None;
        }
        let target = dest.join(name);
        fs::create_dir_all(target.parent()?).ok()?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o500)
            .open(target)
            .ok()?
            .write_all(&bytes)
            .ok()?;
    }
    let info = signing_info(&bundle, req)?;
    let plist = dictionary(info.get(unsafe { &*kSecCodeInfoPList })?)?;
    (team(&info)? == TEAM
        && signed_id(&info)? == PLUGIN
        && string(&plist, "CFBundleIdentifier")? == PLUGIN
        && string(&plist, "CFBundleExecutable")? == "Koe")
        .then_some(tmp)
}

unsafe extern "C" {
    fn ar_open(
        entry: *const c_void,
        path: *const c_char,
        max: u32,
        latency: *mut u32,
    ) -> *mut c_void;
    fn ar_close(effect: *mut c_void);
    fn ar_reset(effect: *mut c_void);
    fn ar_process(
        effect: *mut c_void,
        data: *mut f32,
        n: u32,
        params: *const u8,
        len: usize,
    ) -> bool;
}

pub(crate) struct Effect {
    state: NonNull<c_void>,
    latency: u32,
    _library: Library,
    _bundle: tempfile::TempDir,
}
// Only the unique tap calls process/reset. Live graph retirement transfers
// ownership back to the controller after the last callback.
unsafe impl Send for Effect {}
impl Effect {
    fn open(tmp: tempfile::TempDir, max: u32) -> Option<Self> {
        let bundle = tmp.path().join("Koe.clap");
        let path = CString::new(bundle.join("Contents/MacOS/Koe").as_os_str().as_bytes()).ok()?;
        let root = CString::new(bundle.as_os_str().as_bytes()).ok()?;
        let mut latency = 0;
        // SAFETY: only the verified private snapshot reaches dyld. The entry
        // table and all callbacks are pinned until ar_close has returned.
        unsafe {
            let lib = Library(NonNull::new(dlopen(path.as_ptr(), RTLD_NOW_LOCAL_FIRST))?);
            let entry = lib.symbol(c"clap_entry")?;
            let state = NonNull::new(ar_open(entry.as_ptr(), root.as_ptr(), max, &mut latency))?;
            Some(Self {
                state,
                latency,
                _library: lib,
                _bundle: tmp,
            })
        }
    }
}
impl Drop for Effect {
    fn drop(&mut self) {
        // SAFETY: no render owner remains and the library is still live.
        unsafe { ar_close(self.state.as_ptr()) }
    }
}
pub(crate) enum Processor {
    Loopback,
    Clap(Effect),
}
impl Processor {
    pub fn reset(&mut self, _samples: &mut [f32]) {
        if let Self::Clap(e) = self {
            unsafe { ar_reset(e.state.as_ptr()) }
        }
    }
    pub fn selector(&self) -> u32 {
        match self {
            Self::Loopback => 0,
            Self::Clap(_) => AC01,
        }
    }
    pub fn latency_frames(&self) -> usize {
        match self {
            Self::Loopback => 0,
            Self::Clap(e) => e.latency as usize,
        }
    }
    pub fn process(&mut self, samples: &mut [f32], params: &[u8]) -> bool {
        if let Self::Clap(e) = self {
            // SAFETY: Tap bounds each mono slice by the prepared u32 period;
            // both slices are borrowed only for this call.
            return unsafe {
                ar_process(
                    e.state.as_ptr(),
                    samples.as_mut_ptr(),
                    samples.len() as u32,
                    params.as_ptr(),
                    params.len(),
                )
            };
        }
        let ok = samples.iter().all(|x| x.is_finite());
        if !ok {
            samples.fill(0.);
        }
        ok
    }
}

pub(crate) fn load(
    uid: &str,
    driver_bundle_id: &str,
    rate: u32,
    channels: u32,
    max_frames: u32,
) -> Option<Processor> {
    if uid.is_empty()
        || driver_bundle_id.is_empty()
        || rate == 0
        || channels == 0
        || max_frames == 0
    {
        return None;
    }
    if builtin_mix(uid, driver_bundle_id) {
        return signed_mix_driver().then_some(Processor::Loopback);
    }
    load_verified(uid, driver_bundle_id, rate, channels, max_frames, None)
}
// A signed update is not by itself evidence that the fixed real-time profile
// and latency were tested. Keep the existing Inline policy independent.
pub(crate) fn load_composite_voice(max_frames: u32) -> Option<Processor> {
    load_verified(
        "Koe_UID",
        crate::distribution::mac::EFFECT_DRIVER,
        48000,
        1,
        max_frames,
        Some(&[
            "dbf81dfeb5415c453842dc7b306e4cc047d8a3c4107895ab122445c391781d72",
            "b5b64cbcee23aa63ab253ec2234f7f05b24c8b73a102693654fa4c2511d0abf7",
        ]),
    )
}
fn load_verified(
    uid: &str,
    driver_bundle_id: &str,
    rate: u32,
    channels: u32,
    max_frames: u32,
    expected: Option<&[&str]>,
) -> Option<Processor> {
    let policy = role(uid)?;
    if policy.driver != driver_bundle_id
        || policy.rate != rate
        || policy.channels != channels
        || std::env::var_os("AUDIOROUTER_HOME").is_some()
    {
        return None;
    }
    let req = developer_id()?;
    native_host(&req)?;
    signed_driver(driver_bundle_id, &req)?;
    let app = &Path::new("/Applications").join(policy.app);
    let info = signing_info(app, &req)?;
    let plist = dictionary(info.get(unsafe { &*kSecCodeInfoPList })?)?;
    if team(&info)? != TEAM
        || signed_id(&info)? != policy.bundle
        || string(&plist, "CFBundleIdentifier")? != policy.bundle
    {
        return None;
    }
    if policy.bundle != EFFECT_ID || policy.control != Some("AC01") {
        return None;
    }
    let digest = clap_digest(&plist, uid, driver_bundle_id)?;
    if expected.is_some_and(|v| !v.contains(&digest.as_str())) {
        return None;
    }
    let tmp = verified_bundle(app, &digest, &req)?;
    Effect::open(tmp, max_frames).map(Processor::Clap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_monitor_needs_no_provider_or_warmup() {
        let mut p = Processor::Loopback;
        assert_eq!(p.latency_frames(), 0);
        assert_eq!(p.selector(), 0);
        let mut block = [0.125, -0.75];
        p.process(&mut block, &[1]);
        assert_eq!(block, [0.125, -0.75]);
        p.process(&mut block, &[]);
        assert_eq!(block, [0.125, -0.75]);
    }

    #[test]
    fn refuses_other_devices() {
        assert!(load("Koe_UID", "org.example.driver", 48000, 1, 128).is_none());
        assert!(
            load(
                "dev.amas.audiorouter.tap.1",
                crate::virtual_devices::BUNDLE_ID,
                48000,
                1,
                128
            )
            .is_none()
        );
    }

    #[test]
    #[ignore = "requires a signed Koe.app stage"]
    fn signed_clap_stage() {
        let app = fs::canonicalize(std::env::var_os("CLAP_TEST_APP").unwrap()).unwrap();
        let req = developer_id().unwrap();
        let info = signing_info(&app, &req).unwrap();
        assert_eq!(team(&info).unwrap(), TEAM);
        assert_eq!(signed_id(&info).unwrap(), EFFECT_ID);
        let plist = dictionary(info.get(unsafe { &*kSecCodeInfoPList }).unwrap()).unwrap();
        let driver = crate::distribution::mac::EFFECT_DRIVER;
        assert!(clap_digest(&plist, "wrong", driver).is_none());
        assert!(clap_digest(&plist, "Koe_UID", "wrong").is_none());
        let digest = clap_digest(&plist, "Koe_UID", driver).unwrap();
        assert!(verified_bundle(&app, "wrong", &req).is_none());
        let tmp = verified_bundle(&app, &digest, &req).unwrap();
        assert_eq!(fs::metadata(tmp.path()).unwrap().mode() & 0o077, 0);
        let path = tmp.path().join("Koe.clap/Contents/MacOS/Koe");
        let path = CString::new(path.as_os_str().as_bytes()).unwrap();
        let lib =
            Library(NonNull::new(unsafe { dlopen(path.as_ptr(), RTLD_NOW_LOCAL_FIRST) }).unwrap());
        assert!(lib.symbol(c"clap_entry").is_some());
        drop(lib);
        // Exercise the signed resource seal independently of the Mach-O hash.
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().canonicalize().unwrap().join("Koe.app");
        assert!(
            std::process::Command::new("/usr/bin/ditto")
                .arg(&app)
                .arg(&copy)
                .status()
                .unwrap()
                .success()
        );
        let contents = copy.join("Contents/PlugIns/Koe.clap/Contents");
        fs::write(contents.join("Resources/CLAP-LICENSE.txt"), b"changed").unwrap();
        assert!(verified_bundle(&copy, &digest, &req).is_none());
        assert!(signing_info(&copy, &req).is_none());
        fs::remove_file(contents.join("MacOS/Koe")).unwrap();
        assert!(verified_bundle(&copy, &digest, &req).is_none());
    }

    #[test]
    fn staged_image_requires_exact_digest_and_no_symlinks() {
        // Use a small regular system file. No external code is executed.
        let source = Path::new("/usr/bin/true");
        let digest = sha256(&fs::read(source).unwrap()).unwrap();
        assert!(Snapshot::copy(source, "mismatch").is_none());
        let image = Snapshot::copy(source, &digest).unwrap();
        let path = image.0.clone();
        let link = path.with_extension("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(Snapshot::copy(&link, &digest).is_none());
        fs::remove_file(&link).unwrap();
        assert_eq!(sha256(&fs::read(&path).unwrap()).unwrap(), digest);
        drop(image);
        assert!(!path.parent().unwrap().exists());
    }
}

pub(crate) mod registration;

#[cfg(test)]
pub(crate) fn service_fixture() -> Library {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("service.dylib");
    assert!(
        std::process::Command::new("/usr/bin/clang")
            .args([
                "-dynamiclib",
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-Iprotocol/include",
                "protocol/tests/service.c",
                "-o"
            ])
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let name = CString::new(path.as_os_str().as_bytes()).unwrap();
    Library(NonNull::new(unsafe { dlopen(name.as_ptr(), RTLD_NOW_LOCAL_FIRST) }).unwrap())
}
