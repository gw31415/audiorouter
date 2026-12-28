//! DeviceService.h binding. Only the serial provider worker owns a Session.
use super::*;
use crate::inline_loader::Library;
use std::{
    ffi::c_void,
    ptr::{NonNull, null_mut},
};

const VERSION: u32 = 1 << 16;
const LIMIT: usize = 1 << 20;
#[repr(C)]
struct Config {
    size: u32,
    role: u32,
    mode: u32,
    host_instance: [u8; 16],
}
#[repr(C)]
struct State {
    size: u32,
    locality: u32,
    owner_epoch: [u8; 16],
}
#[repr(C)]
struct Prefix {
    size: u32,
    version: u32,
    capabilities: u64,
    open: Option<unsafe extern "C" fn(*const Config, *mut *mut c_void, *mut State) -> i32>,
    call: Option<unsafe extern "C" fn(*mut c_void, *const u8, u32, *mut u8, u32, *mut u32) -> i32>,
    close: Option<unsafe extern "C" fn(*mut c_void)>,
}
type Inspect = unsafe extern "C" fn(*mut u8, u32, *mut u32) -> i32;
#[repr(C)]
struct Extended {
    prefix: Prefix,
    inspect: Option<Inspect>,
}
pub(super) struct Api {
    prefix: &'static Prefix,
    inspect: Option<Inspect>,
}
impl Api {
    pub(super) fn inspect(&self) -> Result<Value> {
        let inspect = self.inspect.context("unsupported service inventory")?;
        let mut bytes = vec![0; LIMIT];
        let mut written = 0;
        // SAFETY: disjoint buffers remain live through this synchronous call.
        let rc = unsafe { inspect(bytes.as_mut_ptr(), LIMIT as u32, &mut written) };
        let bytes = bytes
            .get(..written as usize)
            .context("oversized inventory")?;
        check(rc, bytes)?;
        Ok(serde_json::from_slice(bytes)?)
    }

    pub(super) fn pin(library: Library, required: u64) -> Result<&'static Api> {
        // Even a rejected API may have initialized Objective-C classes.
        let lib = Box::leak(Box::new(library));
        let symbol = lib
            .symbol(c"audio_device_service_get_api")
            .context("unsupported DeviceService entry point")?;
        // SAFETY: checked image and role, RTLD_FIRST. Only read the mandatory
        // size field until the table covers the whole v1 prefix.
        let (api, inspect) = unsafe {
            let get: unsafe extern "C" fn(u32) -> *const Prefix = std::mem::transmute(symbol);
            let ptr = get(VERSION);
            ensure!(
                !ptr.is_null() && (*ptr).size as usize >= size_of::<Prefix>(),
                "unsupported DeviceService table"
            );
            let api = &*ptr;
            // Keep the original FFI pointer for the suffix. An old table may
            // end immediately after close, even if it advertises a bad bit.
            let inspect = if api.capabilities & 2 != 0 && api.size as usize >= size_of::<Extended>()
            {
                (*ptr.cast::<Extended>()).inspect
            } else {
                None
            };
            (api, inspect)
        };
        ensure!(
            api.version == VERSION
                && api.capabilities & required == required
                && (required & 2 == 0 || inspect.is_some())
                && api.open.is_some()
                && api.call.is_some()
                && api.close.is_some(),
            "unsupported DeviceService ABI"
        );
        Ok(Box::leak(Box::new(Self {
            prefix: api,
            inspect,
        })))
    }
    pub(super) fn connect(&'static self, host_instance: [u8; 16], claim: bool) -> Result<Session> {
        let config = Config {
            size: size_of::<Config>() as u32,
            role: 1,
            mode: if claim { 2 } else { 1 },
            host_instance,
        };
        let mut state = State {
            size: size_of::<State>() as u32,
            locality: 0,
            owner_epoch: [0; 16],
        };
        let mut raw = null_mut();
        // SAFETY: verified ABI, disjoint stack buffers. The returned handle
        // transfers to Session on success, even if the state is malformed.
        check(
            unsafe { (self.prefix.open.unwrap())(&config, &mut raw, &mut state) },
            &[],
        )?;
        let session = Session {
            api: self,
            handle: NonNull::new(raw).context("null service handle")?,
            epoch: hex(&state.owner_epoch),
            expired: false,
            proxy: state.locality == 2,
        };
        ensure!(
            state.size as usize >= size_of::<State>()
                && (state.locality == 2 || (claim && state.locality == 1))
                && state.owner_epoch != [0; 16],
            "invalid service state"
        );
        Ok(session)
    }
}
pub(super) struct Session {
    api: &'static Api,
    handle: NonNull<c_void>,
    pub epoch: String,
    pub expired: bool,
    pub proxy: bool,
}
impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: unique owner, calls are serialized and have returned.
        unsafe { (self.api.prefix.close.unwrap())(self.handle.as_ptr()) }
    }
}
impl Session {
    pub fn call(&mut self, op: &str, args: &Value, id: &str) -> Result<Value> {
        ensure!(!self.expired, "unavailable: service disconnected");
        ensure!(
            (1..=128).contains(&id.len()) && args.is_object(),
            "invalid_request: DeviceService envelope"
        );
        let request = serde_json::to_vec(
            &json!({"op":op,"args":args,"owner_epoch":self.epoch,"request_id":id}),
        )?;
        ensure!(
            request.len() <= LIMIT,
            "invalid_request: service request too large"
        );
        let mut response = vec![0u8; LIMIT];
        let mut written = 0;
        // SAFETY: buffers are disjoint, fully allocated before any side effect
        // and borrowed only for this synchronous call. Never retry a mutation.
        let rc = unsafe {
            (self.api.prefix.call.unwrap())(
                self.handle.as_ptr(),
                request.as_ptr(),
                request.len() as u32,
                response.as_mut_ptr(),
                LIMIT as u32,
                &mut written,
            )
        };
        self.expired = rc == -6 || written as usize > LIMIT;
        let bytes = response
            .get(..written as usize)
            .context("outcome_unknown: oversized service response")?;
        check(rc, bytes)?;
        let v: Value =
            serde_json::from_slice(bytes).context("outcome_unknown: invalid service response")?;
        ensure!(
            v.is_object(),
            "outcome_unknown: service response must be an object"
        );
        Ok(v)
    }
}
fn check(rc: i32, bytes: &[u8]) -> Result<()> {
    let code = match rc {
        0 => return Ok(()),
        -1 => "invalid_request",
        -2 => "unsupported",
        -3 => "conflict",
        -4 => "denied",
        -5 => "busy",
        -6 => "unavailable",
        -7 => "too_small",
        _ => "outcome_unknown",
    };
    let error = serde_json::from_slice::<Value>(bytes).unwrap_or_default();
    anyhow::bail!(
        "{code}: {}",
        error["message"]
            .as_str()
            .unwrap_or("DeviceService operation failed")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a staged Developer ID build"]
    fn signed_stage() {
        let path =
            std::fs::canonicalize(std::env::var_os("AUDIO_SERVICE_TEST_APP").unwrap()).unwrap();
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
    #[ignore = "requires Developer ID signed service and test driver, isolated configuration"]
    fn signed_inventory_without_open() {
        let path = |key| std::fs::canonicalize(std::env::var_os(key).unwrap()).unwrap();
        let app = path("AUDIO_SERVICE_TEST_APP");
        let driver = path("AUDIO_SERVICE_TEST_DRIVER");
        let p = crate::inline_loader::registration::verify_declaration(
            &app,
            std::iter::once(driver.clone()),
        )
        .unwrap();
        crate::daemon::providers::check(&p).unwrap();
        assert_eq!(p["inspect"], "inventory");
        let library = crate::inline_loader::registration::staged_service(&app, &driver).unwrap();
        let api = Api::pin(library, 3).unwrap();
        let v = api.inspect().unwrap();
        let rows = crate::daemon::providers::inventory(&p, &v).unwrap();
        assert!(
            rows.as_array()
                .unwrap()
                .iter()
                .all(|d| d["readonly"] == true)
        );
        assert!(
            v["groups"]
                .as_array()
                .unwrap()
                .iter()
                .all(|d| d.as_object().unwrap().len() == 3)
        );
    }
    #[test]
    fn independent_service_needs_no_selection_or_device() {
        let library = crate::inline_loader::service_fixture();
        // SAFETY: fixture symbol and image are pinned by Api::pin.
        let count: unsafe extern "C" fn() -> u32 =
            unsafe { std::mem::transmute(library.symbol(c"fixture_close_count").unwrap()) };
        let api = Api::pin(library, 0).unwrap();
        assert_eq!(api.prefix.capabilities, 0);
        assert!(api.inspect().is_err());
        for (i, claim) in [false, true].into_iter().enumerate() {
            let mut session = api.connect([1; 16], claim).unwrap();
            let request = session
                .call("example.add", &json!({"name":"入力"}), "my-request")
                .unwrap();
            assert_eq!(
                request,
                json!({"op":"example.add","args":{"name":"入力"},"request_id":"my-request","owner_epoch":"ab".repeat(16)})
            );
            assert!(session.call("example.add", &json!({}), "").is_err());
            assert!(
                session
                    .call("example.add", &json!({"x":"a".repeat(LIMIT)}), "large")
                    .is_err()
            );
            drop(session);
            assert_eq!(unsafe { count() }, i as u32 + 1);
        }
        assert!(Api::pin(crate::inline_loader::service_fixture(), 1).is_err());
    }
}
