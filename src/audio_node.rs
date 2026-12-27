//! AudioNode 1.0. See protocol/SPEC.md and protocol/include/AudioNode.h.
#[cfg(target_os = "macos")]
use crate::inline_loader::Library;
use anyhow::{Result, bail, ensure};
use std::{
    ffi::{CString, c_char, c_void},
    ptr::{null, null_mut},
    sync::{Arc, Mutex},
};
#[cfg(not(target_os = "macos"))]
struct Library;
type Handle = *mut c_void;
const VERSION: u32 = 1 << 16;
const EFFECT: u32 = 1;
const SOURCE: u32 = 2;
const SELECTION: u32 = 1;
const PREVIEW: u32 = 2;
const DISCONTINUITY: u32 = 2;
#[cfg(all(test, target_os = "macos"))]
const NODE: &std::ffi::CStr = c"selected";
// Serializes image control calls, including deferred teardown. Never taken on RT.
static CONTROL: Mutex<()> = Mutex::new(());
fn lock() -> std::sync::MutexGuard<'static, ()> {
    CONTROL.lock().unwrap_or_else(|p| p.into_inner())
}

#[repr(C)]
struct Config {
    size: u32,
    kind: u32,
    rate: u32,
    channels: u32,
    max_frames: u32,
    selection_count: u32,
    node_id: *const c_char,
    sink_id: *const c_char,
    selection: *const *const c_char,
    revision: u64,
    generation: u64,
}
#[repr(C)]
struct Block {
    size: u32,
    flags: u32,
    frame_index: u64,
    time_ns: u64,
    epoch: u64,
    samples: *mut f32,
    parameters: *const u8,
    frames: u32,
    parameter_bytes: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Api {
    size: u32,
    version: u32,
    kind: u32,
    capabilities: u32,
    create: Option<unsafe extern "C" fn(*const Config, *mut Handle, *mut u32) -> i32>,
    destroy: Option<unsafe extern "C" fn(Handle)>,
    render: Option<unsafe extern "C" fn(Handle, *const Block, *mut u32) -> i32>,
    epoch: Option<unsafe extern "C" fn(Handle) -> u64>,
    renew: Option<unsafe extern "C" fn(Handle, u64) -> i32>,
    catalog: Option<
        unsafe extern "C" fn(*const c_char, *const c_char, *mut u8, u32, *mut u32, *mut u64) -> i32,
    >,
    acknowledge: Option<unsafe extern "C" fn(*const c_char, *const c_char, u64) -> i32>,
}
impl Api {
    // SAFETY: provider guarantees at least one aligned size word and its declared extent.
    unsafe fn read(p: *const Self, kind: u32) -> Option<Self> {
        if p.is_null() || unsafe { p.cast::<u32>().read() } < size_of::<Self>() as u32 {
            return None;
        }
        let a = unsafe { p.read() };
        if a.version != VERSION || a.kind != kind {
            return None;
        }
        a.create?;
        a.destroy?;
        a.render?;
        let selected = a.capabilities & SELECTION != 0;
        if a.epoch.is_some() != (kind == SOURCE)
            || a.renew.is_some() != (kind == SOURCE)
            || selected && kind != SOURCE
            || a.capabilities & PREVIEW != 0 && !selected
            || a.catalog.is_some() != selected
            || a.acknowledge.is_some() != selected
        {
            return None;
        }
        Some(a)
    }
}
struct Image {
    api: Api,
    _lib: Option<Library>,
}
impl Image {
    #[cfg(target_os = "macos")]
    fn open(lib: Library, kind: u32) -> Option<Arc<Self>> {
        // SAFETY: verified native provider. Image owns the code behind the copied table.
        let api = unsafe {
            let get: unsafe extern "C" fn(u32) -> *const Api =
                std::mem::transmute(lib.symbol(c"audio_node_get_api")?);
            Api::read(get(VERSION), kind)?
        };
        Some(Arc::new(Self {
            api,
            _lib: Some(lib),
        }))
    }
    fn create(self: &Arc<Self>, cfg: &Config) -> Result<Instance> {
        ensure!(
            cfg.rate > 0 && matches!(cfg.channels, 1 | 2) && cfg.max_frames > 0,
            "unsupported audio format"
        );
        let mut ptr = null_mut();
        let mut latency = 0;
        // SAFETY: all cfg buffers are borrowed during this serialized call only.
        check(unsafe { self.api.create.unwrap()(cfg, &mut ptr, &mut latency) })?;
        ensure!(!ptr.is_null(), "missing AudioNode context");
        if latency > cfg.rate {
            unsafe { self.api.destroy.unwrap()(ptr) };
            bail!("invalid AudioNode latency")
        }
        Ok(Instance {
            image: self.clone(),
            ptr,
            latency,
            channels: cfg.channels as usize,
            max_samples: cfg.channels as usize * cfg.max_frames as usize,
        })
    }
}
fn check(status: i32) -> Result<()> {
    let label = match status {
        0 => return Ok(()),
        -1 => "invalid",
        -2 => "unsupported",
        -3 => "stale",
        -4 => "denied",
        -5 => "busy",
        -6 => "offline",
        -7 => "too small",
        _ => "failed",
    };
    bail!("AudioNode {label} ({status})")
}
struct Instance {
    image: Arc<Image>,
    ptr: Handle,
    latency: u32,
    channels: usize,
    max_samples: usize,
}
// SAFETY: context lifetime is pinned by its owner. Only the unique Stream
// holder calls render. Concurrent epoch and renewal are required by the ABI.
unsafe impl Send for Instance {}
unsafe impl Sync for Instance {}
impl Drop for Instance {
    fn drop(&mut self) {
        let _guard = lock();
        unsafe { self.image.api.destroy.unwrap()(self.ptr) }
    }
}
#[derive(Default)]
struct Stream {
    index: u64,
    previous: Option<u64>,
    failed: bool,
}
impl Stream {
    fn skip(&mut self, n: usize) {
        if let Some(next) = self.index.checked_add(n as u64) {
            self.index = next
        } else {
            self.failed = true
        }
        self.previous = None;
    }
    fn run(&mut self, ctx: &Instance, dst: &mut [f32], epoch: u64, params: &[u8]) -> bool {
        if self.failed
            || !dst.len().is_multiple_of(ctx.channels)
            || params.len() > 64
            || !dst.iter().all(|x| x.is_finite())
        {
            self.failed = true;
            dst.fill(0.);
            return false;
        }
        for part in dst.chunks_mut(ctx.max_samples) {
            let frames = (part.len() / ctx.channels) as u32;
            let block = Block {
                size: size_of::<Block>() as u32,
                flags: if self.previous == Some(epoch) {
                    0
                } else {
                    DISCONTINUITY
                },
                frame_index: self.index,
                time_ns: 0,
                epoch,
                samples: part.as_mut_ptr(),
                parameters: if params.is_empty() {
                    null()
                } else {
                    params.as_ptr()
                },
                frames,
                parameter_bytes: params.len() as u32,
            };
            self.skip(frames as usize);
            let mut valid = 0;
            // SAFETY: unique render owner, bounded block and writable sample extent.
            if self.failed
                || unsafe { ctx.image.api.render.unwrap()(ctx.ptr, &block, &mut valid) } != 0
                || valid > frames
                || epoch == 0 && valid != frames
                || !part.iter().all(|x| x.is_finite())
            {
                self.failed = true;
                dst.fill(0.);
                return false;
            }
            part[valid as usize * ctx.channels..].fill(0.);
            self.previous = Some(epoch);
        }
        true
    }
}

#[cfg(target_os = "macos")]
pub(crate) struct Effect {
    instance: Instance,
    stream: Stream,
    pub selector: u32,
}
#[cfg(target_os = "macos")]
impl Effect {
    pub fn new(
        lib: Library,
        id: &str,
        selector: u32,
        rate: u32,
        channels: u32,
        max_frames: u32,
    ) -> Option<Self> {
        let _guard = lock();
        let image = Image::open(lib, EFFECT)?;
        let node = CString::new(id).ok()?;
        let cfg = Config {
            size: size_of::<Config>() as u32,
            kind: EFFECT,
            rate,
            channels,
            max_frames,
            selection_count: 0,
            node_id: node.as_ptr(),
            sink_id: null(),
            selection: null(),
            revision: 0,
            generation: 0,
        };
        Some(Self {
            instance: image.create(&cfg).ok()?,
            stream: Stream::default(),
            selector,
        })
    }
    pub fn latency_frames(&self) -> usize {
        self.instance.latency as usize
    }
    pub fn process(&mut self, samples: &mut [f32], params: &[u8]) -> bool {
        self.stream.run(&self.instance, samples, 0, params)
    }
    pub fn reset(&mut self) {
        self.stream.previous = None;
    }
}
// The router consumes only Core Audio inputs. Retain a portable Source
// host for ABI conformance without any product-specific loader or route.
#[cfg_attr(not(test), allow(dead_code))]
mod source;

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::source::*;
    use super::*;
    use crate::inline_loader::fixture;
    use std::mem::offset_of;
    use std::sync::atomic::Ordering;
    #[test]
    fn abi_and_effect_contract() {
        assert_eq!(
            (size_of::<Api>(), size_of::<Block>(), size_of::<Config>()),
            (72, 56, 64)
        );
        assert_eq!(
            (
                offset_of!(Api, acknowledge),
                offset_of!(Block, samples),
                offset_of!(Config, revision)
            ),
            (64, 32, 48)
        );
        let short = 4u32;
        assert!(unsafe { Api::read((&raw const short).cast(), EFFECT) }.is_none());
        let mut effect = Effect::new(fixture(EFFECT), "gain", 0, 48000, 1, 15).unwrap();
        let mut api = effect.instance.image.api;
        api.render = None;
        assert!(unsafe { Api::read(&api, EFFECT) }.is_none());
        api = effect.instance.image.api;
        api.version = 2 << 16;
        assert!(unsafe { Api::read(&api, EFFECT) }.is_none());
        api = effect.instance.image.api;
        api.capabilities = 0x8000_0000;
        assert!(unsafe { Api::read(&api, EFFECT) }.is_some());
        api.capabilities = SELECTION;
        assert!(unsafe { Api::read(&api, EFFECT) }.is_none());
        assert_eq!(effect.latency_frames(), 37);
        let mut audio = [0.25; 257];
        assert!(effect.process(&mut audio, &[2]));
        assert_eq!(audio, [0.5; 257]);
        assert!(effect.process(&mut audio, &[]));
        assert_eq!(audio, [0.; 257]);
        audio.fill(0.5);
        assert!(!effect.process(&mut audio, &[0]));
        assert_eq!(audio, [0.; 257]);
        assert!(!effect.process(&mut audio, &[2]));
    }
    #[test]
    fn plain_source_and_stereo_effect() {
        let image = Image::open(
            crate::inline_loader::fixture_with_selection(SOURCE, false),
            SOURCE,
        )
        .unwrap();
        let provider = Provider(image, c"stream");
        assert!(provider.inventory().is_err());
        assert!(provider.catalog("speaker").is_err());
        assert!(
            provider
                .create("speaker", &["a".into()], 7, 42, 48000, 2, 15)
                .is_err()
        );
        let (mut control, mut source) =
            provider.create("speaker", &[], 0, 0, 48000, 2, 15).unwrap();
        control.renew().unwrap();
        let mut audio = [0.; 34];
        assert_eq!(source.render(&mut audio), 5);
        assert_eq!(audio, [0.25; 34]);
        let mut effect = Effect::new(fixture(EFFECT), "gain", 0, 48000, 2, 15).unwrap();
        audio[1] = -0.125;
        assert!(effect.process(&mut audio, &[2]));
        assert_eq!(&audio[..4], &[0.5, -0.25, 0.5, 0.5]);
    }
    #[test]
    fn source_ffi_and_revocation() {
        let p = Provider::fixture();
        let mut api = p.0.api;
        api.renew = None;
        assert!(unsafe { Api::read(&api, SOURCE) }.is_none());
        api = p.0.api;
        api.acknowledge = None;
        assert!(unsafe { Api::read(&api, SOURCE) }.is_none());
        let preview = p.inventory().unwrap();
        assert_eq!(preview.state, "ready");
        assert_eq!(preview.items.len(), 1);
        assert!(p.acknowledge("sink", 9).is_err());
        assert!(
            p.create("sink", &["A".into()], 9, 42, 48000, 2, 15)
                .is_err()
        );
        let catalog = p.catalog("sink").unwrap();
        assert_eq!(catalog.items[0].id, "A");
        assert!(p.acknowledge("sink", 6).is_err());
        p.acknowledge("sink", catalog.revision).unwrap();
        let create = |mode: &str| p.create("sink", &[mode.into()], 7, 42, 48000, 2, 15);
        assert!(create("L").is_err());
        let (mut control, mut source) = create("S").unwrap();
        let mut audio = [1.; 34];
        assert_eq!(source.render(&mut audio), 0);
        assert_eq!(audio, [0.; 34]);
        control.renew().unwrap();
        assert_eq!(source.render(&mut audio), 5);
        assert_eq!(&audio[26..], &[0.25, 0.25, 0., 0., 0.25, 0.25, 0., 0.]);
        control.revoke();
        assert!(!source.valid(5));
        assert!(control.renew().is_err());
        drop(source);
        assert!(control.retired());
        for mode in ["E", "F", "X", "N"] {
            let (mut c, mut s) = create(mode).unwrap();
            c.renew().unwrap();
            assert_eq!(s.render(&mut audio), 0, "{mode}");
            assert_eq!(audio, [0.; 34]);
            if mode != "E" {
                assert!(c.renew().is_err())
            }
        }
        for (mode, delta) in [("A", 0), ("D", 10_000_000)] {
            let (mut c, mut s) = create(mode).unwrap();
            c.renew().unwrap();
            c.0.deadline.store(now() + delta, Ordering::Release);
            assert!(c.renew().is_err());
            assert_eq!(s.render(&mut audio), 0);
            assert!(c.renew().is_err());
        }
    }
    #[test]
    #[ignore = "requires a staged Developer ID build"]
    fn signed_stage() {
        let path = std::fs::canonicalize(std::env::var_os("AUDIO_NODE_TEST_APP").unwrap()).unwrap();
        let driver =
            std::fs::canonicalize(std::env::var_os("AUDIO_SERVICE_TEST_DRIVER").unwrap()).unwrap();
        let load = |app: &std::path::Path, driver: &std::path::Path| {
            crate::inline_loader::registration::staged_service(app, driver)
        };
        assert!(load(&path, &path).is_none());
        let library = load(&path, &driver).expect("signed service image");
        assert!(library.symbol(c"audio_device_service_get_api").is_some());
        crate::app_capture::verify_staged_api(library).expect("DeviceService v1 selection ABI");
        // Modify a private copy only. Reject before reaching the ABI getter.
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().canonicalize().unwrap().join("AppCapture.app");
        assert!(
            std::process::Command::new("/usr/bin/ditto")
                .arg(path)
                .arg(&copy)
                .status()
                .unwrap()
                .success()
        );
        let lib = copy.join("Contents/Frameworks/AppCaptureService.dylib");
        let mut bytes = std::fs::read(&lib).unwrap();
        bytes[0] ^= 1;
        std::fs::write(&lib, bytes).unwrap();
        assert!(load(&copy, &driver).is_none());
    }
    #[test]
    fn malformed_catalog() {
        for bytes in [
            r#"{"items":[]}"#,
            r#"{"items":[],"blocked":[{"id":"b","generation":"01"}]}"#,
            r#"{"items":[{"id":"a","name":"x"},{"id":"a","name":"y"}],"blocked":[]}"#,
        ] {
            assert!(Catalog::decode(bytes.as_bytes(), 1).is_err());
        }
    }
}
