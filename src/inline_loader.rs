//! macOS audio monitor ABI v1. Only discovery and teardown touch the filesystem,
//! Security.framework and dyld. The callback owns one prepared context.
use std::{
    ffi::{CStr, CString, c_char, c_void},
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::{ffi::OsStrExt, fs::MetadataExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    ptr::{NonNull, null_mut},
};

use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL};

type Dict = CFDictionary<CFString, CFType>;
type Create = unsafe extern "C" fn(u32, u32, u32) -> *mut c_void;
type Latency = unsafe extern "C" fn(*mut c_void) -> u32;
type Destroy = unsafe extern "C" fn(*mut c_void);
type Process = unsafe extern "C" fn(*mut c_void, *mut f32, u32, *const u8, u32);

const ABI: u32 = 1;
const LIBRARY: &str = "Contents/Frameworks/AudioMonitor.dylib";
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

fn driver_team(id: &str, req: &CFType) -> Option<String> {
    let hal = Path::new("/Library/Audio/Plug-Ins/HAL");
    if !hal.ancestors().all(root_owned) {
        return None;
    }
    fs::read_dir(hal).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        if path.extension()? != "driver" || !root_owned(&path) {
            return None;
        }
        let info = signing_info(&path, req)?;
        // SAFETY: process-lifetime Security.framework key.
        let key = unsafe { &*kSecCodeInfoIdentifier };
        if info.get(key)?.downcast::<CFString>().ok()?.to_string() != id {
            return None;
        }
        team(&info)
    })
}

fn manifest(info: &Dict, uid: &str, driver_id: &str) -> Option<(u32, String)> {
    // SAFETY: process-lifetime Security.framework key.
    let plist = dictionary(info.get(unsafe { &*kSecCodeInfoPList })?)?;
    let provider = dictionary(plist.get(&CFString::from_str("AudioMonitorProvider"))?)?;
    let version = provider
        .get(&CFString::from_str("ABIVersion"))?
        .downcast::<CFNumber>()
        .ok()?;
    if version.as_i32()? != ABI as i32
        || string(&provider, "DeviceUID")? != uid
        || string(&provider, "DriverBundleID")? != driver_id
    {
        return None;
    }
    let fourcc: [u8; 4] = string(&provider, "ParameterSelector")?
        .as_bytes()
        .try_into()
        .ok()?;
    if !fourcc.iter().all(u8::is_ascii_graphic) {
        return None;
    }
    Some((
        u32::from_be_bytes(fourcc),
        string(&provider, "LibrarySHA256")?,
    ))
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
        let snapshot = Self(Path::new(dir).join("AudioMonitor.dylib"));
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

struct Library(NonNull<c_void>);

impl Library {
    fn symbol(&self, name: &CStr) -> Option<NonNull<c_void>> {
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

// A local loopback needs the existing channel mix only. It never loads a
// library and still uses the same exclusive-writer gate and HAL fallback.
pub(crate) enum Processor {
    Loopback,
    External(ExternalProcessor),
}

impl Processor {
    pub fn selector(&self) -> u32 {
        match self {
            Self::Loopback => 0,
            Self::External(provider) => provider.selector,
        }
    }

    pub fn latency_frames(&self) -> usize {
        match self {
            Self::Loopback => 0,
            Self::External(provider) => provider.latency as usize,
        }
    }

    pub fn process(&mut self, samples: &mut [f32], params: &[u8]) {
        match self {
            Self::Loopback if params.is_empty() => samples.fill(0.),
            Self::Loopback => (),
            Self::External(provider) => provider.process(samples, params),
        }
    }
}

pub(crate) struct ExternalProcessor {
    _library: Library,
    context: NonNull<c_void>,
    render: Process,
    destroy: Destroy,
    selector: u32,
    latency: u32,
    channels: usize,
    max_samples: usize,
}

// SAFETY: ABI v1 contexts allow exclusive transfer between threads.
// Calls require &mut self and the context is never shared.
unsafe impl Send for ExternalProcessor {}

impl ExternalProcessor {
    pub fn process(&mut self, samples: &mut [f32], params: &[u8]) {
        let Ok(len) = u32::try_from(params.len()) else {
            samples.fill(0.);
            return;
        };
        if !samples.len().is_multiple_of(self.channels) {
            samples.fill(0.);
            return;
        }
        for chunk in samples.chunks_mut(self.max_samples) {
            // SAFETY: validated v1 ABI. The exclusive context and both buffers
            // are live for this call. No chunk exceeds the negotiated bound.
            unsafe {
                (self.render)(
                    self.context.as_ptr(),
                    chunk.as_mut_ptr(),
                    (chunk.len() / self.channels) as u32,
                    params.as_ptr(),
                    len,
                );
            }
        }
    }
}

impl Drop for ExternalProcessor {
    fn drop(&mut self) {
        // SAFETY: unique successful create, destroyed before dropping _library.
        unsafe {
            (self.destroy)(self.context.as_ptr());
        }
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
    if driver_bundle_id == crate::virtual_devices::BUNDLE_ID
        && uid.starts_with(crate::virtual_devices::UID_PREFIX)
    {
        return Some(Processor::Loopback);
    }
    let max_samples = (channels as usize).checked_mul(max_frames as usize)?;
    // Probe just one fixed relative name per top-level application. No device,
    // config or environment value is ever interpreted as a library path.
    let driver = std::cell::OnceCell::new();
    let req = developer_id()?;
    fs::read_dir("/Applications")
        .ok()?
        .flatten()
        .find_map(|entry| {
            let app = entry.path();
            if app.extension()? != "app" || !entry.file_type().ok()?.is_dir() {
                return None;
            }
            let source = app.join(LIBRARY);
            if !fs::symlink_metadata(&source).ok()?.is_file() {
                return None;
            }
            let info = signing_info(&app, &req)?;
            let (selector, digest) = manifest(&info, uid, driver_bundle_id)?;
            let expected = driver
                .get_or_init(|| driver_team(driver_bundle_id, &req))
                .as_ref()?;
            if team(&info)? != *expected {
                return None;
            }
            let snapshot = Snapshot::copy(&source, &digest)?;
            let image = signing_info(&snapshot.0, &req)?;
            if team(&image)? != *expected {
                return None;
            }
            let path = CString::new(snapshot.0.as_os_str().as_bytes()).ok()?;
            // SAFETY: only load the verified snapshot. RTLD_FIRST excludes symbols
            // in dependencies. The provider's ABI tag is checked before creation.
            unsafe {
                let lib = Library(NonNull::new(dlopen(path.as_ptr(), RTLD_NOW_LOCAL_FIRST))?);
                let version: unsafe extern "C" fn() -> u32 =
                    std::mem::transmute(lib.symbol(c"audio_monitor_abi")?);
                if version() != ABI {
                    return None;
                }
                let create: Create = std::mem::transmute(lib.symbol(c"audio_monitor_create")?);
                let destroy: Destroy = std::mem::transmute(lib.symbol(c"audio_monitor_destroy")?);
                let render: Process = std::mem::transmute(lib.symbol(c"audio_monitor_process")?);
                let latency_frames: Latency =
                    std::mem::transmute(lib.symbol(c"audio_monitor_latency_frames")?);
                let context = NonNull::new(create(rate, channels, max_frames))?;
                let latency = latency_frames(context.as_ptr());
                if latency > rate {
                    destroy(context.as_ptr());
                    return None;
                }
                Some(Processor::External(ExternalProcessor {
                    _library: lib,
                    context,
                    render,
                    destroy,
                    selector,
                    latency,
                    channels: channels as usize,
                    max_samples,
                }))
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_monitor_needs_no_provider_or_warmup() {
        let mut p = load(
            "dev.amas.audiorouter.0123456789abcdef.Test",
            crate::virtual_devices::BUNDLE_ID,
            48000,
            2,
            15,
        )
        .unwrap();
        assert_eq!(p.latency_frames(), 0);
        assert_eq!(p.selector(), 0);
        let mut block = [0.125, -0.75];
        p.process(&mut block, &[1]);
        assert_eq!(block, [0.125, -0.75]);
        p.process(&mut block, &[]);
        assert_eq!(block, [0., 0.]);
    }

    #[test]
    fn rejects_unrelated_or_malformed_manifests() {
        let manifest_for = |abi, selector| {
            let provider = Dict::from_slices(
                &[
                    &CFString::from_str("ABIVersion"),
                    &CFString::from_str("DeviceUID"),
                    &CFString::from_str("DriverBundleID"),
                    &CFString::from_str("ParameterSelector"),
                    &CFString::from_str("LibrarySHA256"),
                ],
                &[
                    &CFNumber::new_i32(abi),
                    &CFString::from_str("device"),
                    &CFString::from_str("org.example.driver"),
                    &CFString::from_str(selector),
                    &CFString::from_str("digest"),
                ],
            );
            let plist =
                Dict::from_slices(&[&CFString::from_str("AudioMonitorProvider")], &[&provider]);
            // SAFETY: process-lifetime signing dictionary key.
            Dict::from_slices(&[unsafe { &*kSecCodeInfoPList }], &[&plist])
        };
        let id = "org.example.driver";
        let info = manifest_for(1, "ctrl");
        assert_eq!(
            manifest(&info, "device", id),
            Some((u32::from_be_bytes(*b"ctrl"), "digest".to_owned()))
        );
        assert!(manifest(&info, "unknown", id).is_none());
        assert!(manifest(&info, "device", "another.driver").is_none());
        assert!(manifest(&manifest_for(2, "ctrl"), "device", id).is_none());
        assert!(manifest(&manifest_for(1, "abc"), "device", id).is_none());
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
