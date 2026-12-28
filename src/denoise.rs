//! One libspecbleach instance per mono signal. Open, configure and dispose
//! off the audio thread. Only process() is called by the render callback.
use anyhow::{Result, ensure};
#[cfg(target_os = "macos")]
use std::ffi::{CString, c_void};
#[cfg(target_os = "macos")]
type Process = unsafe extern "C" fn(*mut c_void, u32, *const f32, *mut f32) -> bool;
#[cfg(target_os = "macos")]
pub struct Denoise {
    library: Library,
    state: *mut c_void,
    process_fn: Process,
    free: unsafe extern "C" fn(*mut c_void),
}
#[cfg(target_os = "macos")]
struct Library(*mut c_void);
#[cfg(target_os = "macos")]
impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            libc::dlclose(self.0);
        }
    }
}
// The unique state moves into one callback and is never shared.
#[cfg(target_os = "macos")]
unsafe impl Send for Denoise {}
#[cfg(target_os = "macos")]
impl Drop for Denoise {
    fn drop(&mut self) {
        unsafe {
            (self.free)(self.state);
        }
    }
}
#[cfg(target_os = "macos")]
impl Denoise {
    pub fn new(db: f32) -> Result<Self> {
        use std::ffi::CStr;
        use std::os::unix::ffi::OsStrExt;
        let exe = std::env::current_exe()?.canonicalize()?;
        let bin = exe.parent().unwrap();
        let path = if bin.ends_with("Contents/MacOS") {
            bin.join("../Frameworks/libspecbleach.dylib")
        } else {
            std::path::Path::new(env!("OUT_DIR")).join("libspecbleach.dylib")
        };
        let path = CString::new(path.as_os_str().as_bytes())?;
        // Resolve all exports before installing the processor. Keep the
        // image loaded until after specbleach_denoiser_free returns.
        unsafe {
            let handle = libc::dlopen(
                path.as_ptr(),
                libc::RTLD_NOW | libc::RTLD_LOCAL | libc::RTLD_FIRST,
            );
            ensure!(!handle.is_null(), "libspecbleach could not be loaded");
            let library = Library(handle);
            let symbol = |name: &CStr| -> Result<*mut c_void> {
                let p = libc::dlsym(handle, name.as_ptr());
                ensure!(!p.is_null(), "libspecbleach missing {name:?}");
                Ok(p)
            };
            let create = std::mem::transmute::<
                *mut c_void,
                unsafe extern "C" fn(u32, f32) -> *mut c_void,
            >(symbol(c"ar_denoise_create")?);
            let free = std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void)>(
                symbol(c"specbleach_denoiser_free")?,
            );
            let process_fn = std::mem::transmute::<*mut c_void, Process>(symbol(
                c"specbleach_denoiser_process",
            )?);
            let state = create(audiorouter_core::composite::DENOISE_DELAY as u32, db);
            ensure!(
                !state.is_null(),
                "libspecbleach initialization or latency mismatch"
            );
            Ok(Self {
                library,
                state,
                process_fn,
                free,
            })
        }
    }
    pub fn process(&mut self, data: &mut [f32]) -> bool {
        let _keep = &self.library;
        let p = data.as_mut_ptr();
        unsafe { (self.process_fn)(self.state, data.len() as u32, p, p) }
    }
}
#[cfg(not(target_os = "macos"))]
pub struct Denoise;
#[cfg(not(target_os = "macos"))]
impl Denoise {
    pub fn new(_: f32) -> Result<Self> {
        anyhow::bail!("Denoise requires macOS")
    }
    pub fn process(&mut self, _: &mut [f32]) -> bool {
        false
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    #[test]
    fn short_callbacks_and_adaptive_reduction() {
        let n = audiorouter_core::composite::DENOISE_DELAY;
        let mut dry = Denoise::new(0.).unwrap();
        let mut wet = Denoise::new(9.).unwrap();
        let mut seed = 1234567u32;
        let mut power = [0.0f64; 4];
        let mut input = Vec::new();
        for block in 0..9600 {
            let mut x = [0.; 15];
            for v in &mut x {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                *v = 0.005 * (seed as f32 / 2147483648. - 1.);
                if (3200..6400).contains(&block) {
                    *v += 0.15 * (input.len() as f32 * 0.0301).sin();
                }
                input.push(*v);
            }
            let mut y = x;
            assert!(dry.process(&mut x) && wet.process(&mut y));
            for j in 0..15 {
                let k = block * 15 + j;
                let reference = if k < n { 0. } else { input[k - n] };
                assert!((x[j] - reference).abs() < 0.00001 && y[j].is_finite());
                let i = if (51000..63000).contains(&k) {
                    0
                } else if k >= 127000 {
                    2
                } else {
                    continue;
                };
                power[i] += (x[j] as f64).powi(2);
                power[i + 1] += (y[j] as f64).powi(2);
            }
        }
        let db = |i: usize| 10. * (power[i + 1] / power[i]).log10();
        println!("Denoise: tone {:.2} dB, noise {:.2} dB", db(0), db(2));
        assert!(db(0) > -2. && db(2) < -2.);
    }
}
