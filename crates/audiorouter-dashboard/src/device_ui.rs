//! The GPUI window and the AppKit view both live on AppKit's main thread.
use super::*;
use std::{
    cell::RefCell,
    ffi::{CString, c_char, c_void},
    os::unix::ffi::OsStrExt,
    ptr::NonNull,
    rc::Rc,
};

const INCOMPATIBLE: &str =
    "デバイスの設定画面を読み込めません。提供元のアプリと対応バージョンを確認してください。";
type Handle = *mut c_void;
type Emit = unsafe extern "C" fn(Handle, *const c_char);
type Create = unsafe extern "C" fn(Handle, *const c_char, Emit, Handle) -> Handle;
type UpdateView = unsafe extern "C" fn(Handle, *const c_char);
type Frame = unsafe extern "C" fn(Handle, f64, f64, f64, f64);
type Destroy = unsafe extern "C" fn(Handle);
#[derive(Clone, Copy)]
pub(crate) struct Api {
    create: Create,
    update: UpdateView,
    frame: Frame,
    destroy: Destroy,
}
thread_local! { static APIS: RefCell<HashMap<String,(Value,Api)>>=RefCell::new(HashMap::new()); }

unsafe extern "C" {
    #[cfg(native_forms)]
    fn ARManagerBind(parent: Handle, handle: Handle, frame: Option<Frame>);
    fn ARDeviceEmit(token: Handle, event: *const c_char);
    fn dlopen(path: *const c_char, flags: i32) -> Handle;
    fn dlsym(lib: Handle, name: *const c_char) -> Handle;
}

pub(crate) fn load(dir: tempfile::TempDir) -> Result<Api, &'static str> {
    let path = CString::new(dir.path().join("panel.dylib").as_os_str().as_bytes())
        .map_err(|_| INCOMPATIBLE)?;
    const RTLD_NOW_LOCAL_FIRST: i32 = 0x2 | 0x4 | 0x100;
    // SAFETY: the signed UI exports this versioned ABI. Keep the image
    // pinned for the process lifetime, including AppKit metadata and callbacks.
    unsafe {
        let lib = NonNull::new(dlopen(path.as_ptr(), RTLD_NOW_LOCAL_FIRST)).ok_or(INCOMPATIBLE)?;
        let create = dlsym(lib.as_ptr(), c"audio_device_ui_create_v1".as_ptr());
        let frame = dlsym(lib.as_ptr(), c"audio_device_ui_frame_v1".as_ptr());
        let update = dlsym(lib.as_ptr(), c"audio_device_ui_update_v1".as_ptr());
        let destroy = dlsym(lib.as_ptr(), c"audio_device_ui_destroy_v1".as_ptr());
        if update.is_null() || create.is_null() || frame.is_null() || destroy.is_null() {
            return Err(INCOMPATIBLE);
        }
        Ok(Api {
            update: std::mem::transmute::<Handle, UpdateView>(update),
            create: std::mem::transmute::<Handle, Create>(create),
            frame: std::mem::transmute::<Handle, Frame>(frame),
            destroy: std::mem::transmute::<Handle, Destroy>(destroy),
        })
    }
}

struct Native {
    api: Api,
    ptr: NonNull<c_void>,
    #[cfg(native_forms)]
    container: Option<objc2::rc::Retained<objc2_app_kit::NSView>>,
}
impl Drop for Native {
    fn drop(&mut self) {
        // SAFETY: unique owner, on the same GPUI thread as create.
        unsafe {
            #[cfg(native_forms)]
            if let Some(parent) = &self.container {
                ARManagerBind(
                    objc2::rc::Retained::as_ptr(parent).cast_mut().cast(),
                    std::ptr::null_mut(),
                    None,
                );
            }
            (self.api.destroy)(self.ptr.as_ptr());
        }
    }
}

#[derive(Default)]
pub(super) struct Host {
    native: Option<Rc<Native>>,
    error: Option<&'static str>,
    pub(crate) uid: String,
    pub(crate) declaration: Value,
    pub(crate) token: usize,
    last: Value,
    pub(crate) scope: Value,
    pub(crate) response: Value,
    pub(crate) query: String,
    pub(crate) polled: bool,
    pub(crate) presented: bool,
    pub(crate) window: Option<objc2::rc::Retained<objc2_app_kit::NSWindow>>,
    incident: String,
    pub(crate) pending: usize,
    pub(crate) message: String,
    loading: Option<Rc<()>>,
    parent: Option<NonNull<c_void>>,
    // Prevent a detached container's address being reused before the next render.
    _container: Option<objc2::rc::Retained<objc2_app_kit::NSView>>,
}
// The selection panel is opaque. Allow its initial asynchronous discovery
// to settle without making the host interpret any provider-specific fields.
fn panel_delay(step: u8) -> Duration {
    Duration::from_millis(match step {
        0 => 20,
        1 => 120,
        2 => 350,
        3 => 850,
        _ => 2500,
    })
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn panel_poll_defers_first_request_and_backs_off() {
    assert!(panel_delay(0) > Duration::ZERO);
    assert!(panel_delay(1) < Duration::from_millis(200));
    for step in 0..4 {
        assert!(panel_delay(step) < panel_delay(step + 1));
    }
    assert_eq!(panel_delay(u8::MAX), Duration::from_millis(2500));
}

impl Host {
    pub(crate) fn visible(&self) -> bool {
        if self
            ._container
            .as_ref()
            .is_some_and(|v| v.isHiddenOrHasHiddenAncestor() || v.window().is_none())
        {
            return false;
        }
        self.window
            .as_ref()
            .is_some_and(|w| w.isVisible() && !w.isMiniaturized())
    }
    pub(crate) fn incident(&mut self, w: &Window, reason: &str) {
        if self.incident != reason {
            self.incident = reason.to_owned();
            failure::report(Some(w), reason);
        }
    }
    pub(crate) fn failure(&self) -> &'static str {
        self.error.unwrap_or("")
    }
    pub(crate) fn failed(&self) -> bool {
        self.error.is_some()
    }
    #[cfg(native_forms)]
    pub(crate) fn place(&self) {
        if let Some(view) = &self.native
            && let Some(container) = &view.container
        {
            // SAFETY: Native retains the view and unbinds before destroying the panel.
            unsafe {
                ARManagerBind(
                    objc2::rc::Retained::as_ptr(container).cast_mut().cast(),
                    view.ptr.as_ptr(),
                    Some(view.api.frame),
                );
            }
        }
    }
    pub(crate) fn sync(
        &mut self,
        id: &str,
        p: &Value,
        parent: NonNull<c_void>,
        slot: usize,
        cx: &mut Context<Dashboard>,
    ) {
        let declaration = json!([
            p["id"],
            p["teamID"],
            p["panelInfo"],
            p["appPath"],
            p["version"],
            p["panel"],
            p["declarationHash"]
        ]);
        if self.token == 0
            || self.uid != id
            || self.declaration != declaration
            || self.parent != Some(parent)
        {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
            *self = Self {
                parent: Some(parent),
                // SAFETY: AppKit lends this container on the main thread.
                _container: unsafe {
                    objc2::rc::Retained::retain(parent.cast::<objc2_app_kit::NSView>().as_ptr())
                },
                uid: id.into(),
                declaration: declaration.clone(),
                token: NEXT.fetch_add(1, Ordering::Relaxed),
                ..Default::default()
            };
        }
        if self.native.is_some() || self.error.is_some() || self.loading.is_some() {
            return;
        }
        let key = strval(&p["id"]).to_owned();
        if key.is_empty() {
            self.error = Some("デバイスが見つかりません。「デバイスを管理…」で確認してください。");
            return;
        }
        if let Some((cached, api)) = APIS.with_borrow(|a| a.get(&key).cloned()) {
            if cached != declaration {
                self.error = Some("提供元が変更されました。AudioRouter を再起動してください。");
                return;
            }
            let Ok(id) = CString::new(id) else {
                self.error = Some(INCOMPATIBLE);
                return;
            };
            // SAFETY: parent is a live NSView and AppKit copies the string synchronously.
            if self.uid.is_empty() {
                self.error = Some(INCOMPATIBLE);
                return;
            }
            let ptr = unsafe {
                (api.create)(
                    parent.as_ptr(),
                    id.as_ptr(),
                    ARDeviceEmit,
                    self.token as Handle,
                )
            };
            if let Some(ptr) = NonNull::new(ptr) {
                self.native = Some(Rc::new(Native {
                    ptr,
                    api,
                    #[cfg(native_forms)]
                    container: self._container.clone(),
                }));
                if p["transport"] == "service" && p["selection"].is_object() {
                    let token = self.token;
                    // SAFETY: the form lends a live main-thread NSView.
                    self.window =
                        unsafe { parent.cast::<objc2_app_kit::NSView>().as_ref() }.window();
                    cx.spawn(async move |weak, cx| {
                        let mut step = 0u8;
                        loop {
                            Timer::after(panel_delay(step)).await;
                            if !weak
                                .update(cx, |d, cx| {
                                    let h = &mut d.form_hosts[slot];
                                    if h.token != token || h.failed() {
                                        return false;
                                    }
                                    if !h.visible() {
                                        h.response = Value::Null;
                                        h.query.clear();
                                        h.polled = false;
                                        step = if h.presented { 4 } else { 1 };
                                    } else if !h.presented && !h.last.is_null() {
                                        // The signed view has already received its initial
                                        // state on a previous turn of the main loop.
                                        h.presented = true;
                                        step = 1;
                                        cx.notify();
                                    } else if d.edit.is_none()
                                        && h.pending == 0
                                        && h.query.is_empty()
                                    {
                                        if h.scope.is_null() {
                                            // Registry changes notify the model. Do not consume
                                            // the fast follow-up polls before ownership is ready.
                                            step = 1;
                                        } else {
                                            step = step.saturating_add(1);
                                            h.polled = false;
                                            cx.notify();
                                        }
                                    }
                                    true
                                })
                                .unwrap_or(false)
                            {
                                break;
                            }
                        }
                    })
                    .detach();
                }
            } else {
                self.error = Some("デバイスの設定画面を作成できません。");
            }
            return;
        }
        let ticket = Rc::new(());
        self.loading = Some(ticket.clone());
        let p = p.clone();
        let staged = cx
            .background_executor()
            .spawn(async move { signed_ui::stage(&p).ok_or(INCOMPATIBLE) });
        cx.spawn(async move |weak, cx| {
            let staged = staged.await;
            let _ = weak.update(cx, |this, cx| {
                let host = &mut this.form_hosts[slot];
                if !host
                    .loading
                    .as_ref()
                    .is_some_and(|v| Rc::ptr_eq(v, &ticket))
                {
                    return;
                }
                host.loading = None;
                // Another window may have finished staging this same
                // image during verification. Avoid registering its classes twice.
                if let Some((cached, _)) = APIS.with_borrow(|a| a.get(&key).cloned()) {
                    host.error = (cached != declaration).then_some(INCOMPATIBLE);
                } else {
                    host.error = staged
                        .and_then(load)
                        .map(|api| APIS.with_borrow_mut(|a| a.insert(key, (declaration, api))))
                        .err();
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub(crate) fn update(&mut self, mut snapshot: Value) {
        let Some(native) = &self.native else {
            return;
        };
        if !self.message.is_empty() && !snapshot["error"].is_string() {
            snapshot["error"] = json!(self.message);
        }
        snapshot["busy"] = json!(self.pending != 0 || snapshot["pending"] == true);
        if self.last == snapshot {
            return;
        }
        let Ok(text) = CString::new(snapshot.to_string()) else {
            return;
        };
        self.last = snapshot;
        // SAFETY: synchronous main-thread copy, retained view. Callbacks enqueue only.
        unsafe { (native.api.update)(native.ptr.as_ptr(), text.as_ptr()) }
    }
}
