//! The GPUI window and the Swift view both live on AppKit's main thread.
use super::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::Cell,
    ffi::{CString, c_char, c_void},
    os::unix::ffi::OsStrExt,
    ptr::NonNull,
    rc::Rc,
    sync::OnceLock,
};

const LIB: &str = "/Applications/Koe.app/Contents/Frameworks/KoeUI.dylib";
const REQUIREMENT: &str = r#"anchor apple generic and identifier "dev.amas.koe.KoeUI" and certificate leaf[subject.OU] = "P5X9736J6B" and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"#;
const INCOMPATIBLE: &str = "操作画面を読み込めません。署名済みの最新版 Koe.app を「アプリケーション」にインストールしてください。";
type Handle = *mut c_void;
type Create = unsafe extern "C" fn(Handle, *const c_char) -> Handle;
type Frame = unsafe extern "C" fn(Handle, f64, f64, f64, f64);
type Destroy = unsafe extern "C" fn(Handle);
struct Api {
    create: Create,
    frame: Frame,
    destroy: Destroy,
}
static API: OnceLock<Api> = OnceLock::new();

unsafe extern "C" {
    fn dlopen(path: *const c_char, flags: i32) -> Handle;
    fn dlsym(lib: Handle, name: *const c_char) -> Handle;
}

// Same verify-before-load discipline as inline_loader. An update to Koe.app
// cannot replace the verified bytes between codesign and dlopen.
fn stage() -> Result<tempfile::TempDir, &'static str> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|_| "一時フォルダを作成できません。")?;
    let file = dir.path().join("KoeUI.dylib");
    let meta = std::fs::symlink_metadata(LIB).map_err(|_| INCOMPATIBLE)?;
    if !meta.is_file() || meta.len() > 128 * 1024 * 1024 {
        return Err(INCOMPATIBLE);
    }
    std::fs::copy(LIB, &file).map_err(|_| INCOMPATIBLE)?;
    let check = std::process::Command::new("/usr/bin/codesign")
        .args([
            "--verify",
            "--strict",
            "--all-architectures",
            &format!("-R={REQUIREMENT}"),
        ])
        .arg(file)
        .output()
        .map_err(|_| INCOMPATIBLE)?;
    if !check.status.success() {
        return Err("Koe の署名を確認できません。公式版を再インストールしてください。");
    }
    Ok(dir)
}

fn load(dir: tempfile::TempDir) -> Result<(), &'static str> {
    if API.get().is_some() {
        return Ok(());
    }
    let path = CString::new(dir.path().join("KoeUI.dylib").as_os_str().as_bytes())
        .map_err(|_| INCOMPATIBLE)?;
    const RTLD_NOW_LOCAL_FIRST: i32 = 0x2 | 0x4 | 0x100;
    // SAFETY: the signed UI exports this versioned ABI. Keep the image
    // pinned for the process lifetime, including Swift metadata and callbacks.
    unsafe {
        let lib = NonNull::new(dlopen(path.as_ptr(), RTLD_NOW_LOCAL_FIRST)).ok_or(INCOMPATIBLE)?;
        let create = dlsym(lib.as_ptr(), c"koe_ui_create_v1".as_ptr());
        let frame = dlsym(lib.as_ptr(), c"koe_ui_frame_v1".as_ptr());
        let destroy = dlsym(lib.as_ptr(), c"koe_ui_destroy_v1".as_ptr());
        if create.is_null() || frame.is_null() || destroy.is_null() {
            return Err(INCOMPATIBLE);
        }
        let _ = API.set(Api {
            create: std::mem::transmute::<Handle, Create>(create),
            frame: std::mem::transmute::<Handle, Frame>(frame),
            destroy: std::mem::transmute::<Handle, Destroy>(destroy),
        });
    }
    Ok(())
}

struct Native {
    api: &'static Api,
    ptr: NonNull<c_void>,
    bounds: Cell<Option<Bounds<Pixels>>>,
}
impl Drop for Native {
    fn drop(&mut self) {
        // SAFETY: unique owner, on the same GPUI thread as create.
        unsafe {
            (self.api.destroy)(self.ptr.as_ptr());
        }
    }
}

#[derive(Default)]
pub(super) struct Host {
    native: Option<Rc<Native>>,
    error: Option<&'static str>,
    processor: String,
    loading: Option<Rc<()>>,
}
impl Host {
    pub(super) fn sync(&mut self, id: Option<&str>, w: &Window, cx: &mut Context<Dashboard>) {
        let Some(id) = id else {
            *self = Self::default();
            return;
        };
        if self.processor != id {
            *self = Self {
                processor: id.to_owned(),
                ..Default::default()
            };
        }
        if self.native.is_some() || self.error.is_some() || self.loading.is_some() {
            return;
        }
        if let Some(api) = API.get() {
            let Some(RawWindowHandle::AppKit(parent)) =
                HasWindowHandle::window_handle(w).ok().map(|h| h.as_raw())
            else {
                self.error = Some(INCOMPATIBLE);
                return;
            };
            let Ok(id) = CString::new(id) else {
                self.error = Some(INCOMPATIBLE);
                return;
            };
            // SAFETY: parent is a live NSView and Swift copies the string synchronously.
            let ptr = unsafe { (api.create)(parent.ns_view.as_ptr(), id.as_ptr()) };
            if let Some(ptr) = NonNull::new(ptr) {
                self.native = Some(Rc::new(Native {
                    ptr,
                    api,
                    bounds: Cell::new(None),
                }));
            } else {
                self.error = Some("Koe の操作画面を作成できません。");
            }
            return;
        }
        let ticket = Rc::new(());
        self.loading = Some(ticket.clone());
        let staged = cx.background_executor().spawn(async { stage() });
        cx.spawn(async move |weak, cx| {
            let staged = staged.await;
            let _ = weak.update(cx, |this, cx| {
                if !this
                    .host
                    .loading
                    .as_ref()
                    .is_some_and(|v| Rc::ptr_eq(v, &ticket))
                {
                    return;
                }
                this.host.loading = None;
                if this.panel == "processor" {
                    this.host.error = staged.and_then(load).err();
                    cx.notify();
                }
            });
        })
        .detach();
    }
    pub(super) fn element(&self, height: f32) -> AnyElement {
        let Some(native) = &self.native else {
            return label(self.error.unwrap_or("Koe を読み込み中…")).into_any_element();
        };
        let view = Rc::downgrade(native);
        canvas(
            |_, _, _| (),
            move |bounds, _, w, _| {
                let Some(view) = view.upgrade() else { return };
                let b = bounds.intersect(&w.content_mask().bounds);
                if view.bounds.replace(Some(b)) == Some(b) {
                    return;
                }
                let pt = |x: Pixels| f64::from(f32::from(x));
                // SAFETY: frame is called on the main thread while the view is retained.
                unsafe {
                    (view.api.frame)(
                        view.ptr.as_ptr(),
                        pt(b.origin.x),
                        pt(b.origin.y),
                        pt(b.size.width).max(0.),
                        pt(b.size.height).max(0.),
                    );
                }
            },
        )
        .w_full()
        .h(px(height))
        .flex_none()
        .into_any_element()
    }
}
