use super::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ffi::{CStr, CString, c_char, c_void};
unsafe extern "C" {
    fn ARPositionResume(view: *mut c_void, x: f32, y: f32);
    fn ARActivateResume(focus_only: bool);
    fn ARInstallBackdrop(view: *mut c_void);
    fn AROpeningScreen(rect: *mut f32) -> u32;
    fn ARInspectorOrigin(view: *mut c_void, width: f32, height: f32, origin: *mut f32);
    fn ARNext() -> *mut c_char;
    fn ARSync(view: *mut c_void, data: *const c_char);
    fn free(ptr: *mut c_void);
}
pub(super) fn resume_slot() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |bounds, _, window, _| {
            if let Some(RawWindowHandle::AppKit(handle)) = HasWindowHandle::window_handle(window)
                .ok()
                .map(|h| h.as_raw())
            {
                let center = bounds.center();
                // SAFETY: the main-thread call borrows the live Metal view.
                unsafe {
                    ARPositionResume(handle.ns_view.as_ptr(), center.x.into(), center.y.into())
                };
            }
        },
    )
    .w(px(128.))
    .h(px(38.))
    .flex_none()
}

pub(super) fn activate_resume(focus_only: bool) {
    // SAFETY: invoked only from the main window's key handler.
    unsafe { ARActivateResume(focus_only) }
}

pub(super) fn inspector_origin(w: &Window, width: f32, height: f32) -> Option<Point<Pixels>> {
    if cfg!(test) {
        // GPUI test windows have no underlying AppKit view.
        return None;
    }
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(w).ok()?.as_raw() else {
        return None;
    };
    let mut origin = [0f32; 2];
    // SAFETY: main-thread call with a borrowed NSView and space for two coordinates.
    unsafe { ARInspectorOrigin(handle.ns_view.as_ptr(), width, height, origin.as_mut_ptr()) }
    Some(point(px(origin[0]), px(origin[1])))
}
pub(crate) fn opening_screen(cx: &App) -> Option<(DisplayId, Bounds<Pixels>)> {
    let mut rect = [0f32; 4];
    // SAFETY: GPUI calls this on the main thread. AppKit fills four floats.
    let id = unsafe { AROpeningScreen(rect.as_mut_ptr()) };
    let display = cx
        .displays()
        .into_iter()
        .find(|d| u32::from(d.id()) == id)?;
    let [x, y, w, h] = rect;
    Some((
        display.id(),
        Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
    ))
}
thread_local! {
    static LAST:std::cell::RefCell<Value>=const{std::cell::RefCell::new(Value::Null)};
    static SIGNAL:std::cell::RefCell<Option<async_channel::Sender<()>>>=const{std::cell::RefCell::new(None)};
}
#[unsafe(no_mangle)]
extern "C" fn ARWake() {
    SIGNAL.with(|slot| {
        if let Some(tx) = slot.borrow().as_ref() {
            let _ = tx.try_send(());
        }
    });
}
pub(crate) fn listen(w: &Window, cx: &mut Context<Dashboard>) {
    let Some(window) = w.window_handle().downcast::<Dashboard>() else {
        return;
    };
    if let Some(RawWindowHandle::AppKit(handle)) =
        HasWindowHandle::window_handle(w).ok().map(|h| h.as_raw())
    {
        // SAFETY: main-thread setup, borrowing the Metal view only for this call.
        unsafe { ARInstallBackdrop(handle.ns_view.as_ptr()) };
    }
    let (tx, rx) = async_channel::bounded(1);
    SIGNAL.with(|slot| slot.replace(Some(tx)));
    cx.spawn(async move |weak, cx| {
        while rx.recv().await.is_ok() {
            if weak.upgrade().is_none() {
                break;
            }
            loop {
                // SAFETY: The main-thread queue hands ownership of strdup storage to us.
                let ptr = unsafe { ARNext() };
                if ptr.is_null() {
                    break;
                }
                let event = unsafe {
                    let event = serde_json::from_slice::<Value>(CStr::from_ptr(ptr).to_bytes());
                    free(ptr.cast());
                    event
                };
                if let Ok(event) = event {
                    let _ = window.update(cx, |m, w, cx| m.native_event(&event, w, cx));
                }
            }
        }
    })
    .detach();
}
impl Dashboard {
    fn detail_state(&self) -> Value {
        use channels::{Mapping, PAGE, pairs};
        if self.edit.is_some() {
            return json!({});
        }
        let graph = &self.data()["graph"];
        let rev = &self.state.status["revision"];
        if self.panel == "preset" {
            return self.parameter_matrix();
        }
        if self.panel == "device" {
            let (mut cards, links) = group::cards(
                list(&graph["routes"]),
                graph,
                &self.snapshot()["processors"],
                &self.state.devices,
            );
            group::include_pins(&mut cards, &self.state.devices, &self.layout.pins);
            let Some(card) = cards.get(&self.item) else {
                return json!({});
            };
            let rows:Vec<_>=links.iter().enumerate().filter_map(|(i,[a,b])|{
                let (arrow,id)=if a==&self.item { (if a==b {"↻"} else {"→"}, b) }else if b==&self.item {("←",a)}else{return None};
                Some(json!({"id":i,"title":format!("{}  {}　　{}",arrow,self.card_name(id,&cards[id].title),self.route_label(i))}))
            }).collect();
            return json!({"target":["device",self.item,rev],"title":self.card_name(&self.item,&card.title),"rows":rows});
        }
        if !matches!(self.panel, "channels" | "new") {
            return json!({});
        }
        let Some(edit) = self.current_editor() else {
            return json!({});
        };
        let r = &edit.route;
        let counts = self.counts(r);
        let mut sizes = counts.map(|n| if n == 0 { PAGE } else { n });
        let mut cells = Vec::new();
        for (a, b) in pairs(r) {
            sizes[0] = sizes[0].max(a);
            sizes[1] = sizes[1].max(b);
            if a > edit.start[0]
                && a <= edit.start[0] + PAGE
                && b > edit.start[1]
                && b <= edit.start[1] + PAGE
            {
                cells.push([a, b]);
            }
        }
        let maps = Mapping::available(counts[0], counts[1]);
        let current = maps.iter().position(|m| {
            let mut spec = json!({});
            m.apply(&mut spec);
            pairs(&spec).eq(pairs(r))
        });
        json!({"target":[self.panel,self.focus,r["from"],r["to"],edit.revision],"title":format!("{} → {}",self.device_label(strval(&r["from"])),self.device_label(strval(&r["to"]))),"stale":edit.revision!=*rev,
            "start":edit.start,"sizes":sizes,"page":PAGE,"cells":cells,"maps":maps.iter().map(|m|m.title()).collect::<Vec<_>>(),"current":current.map_or(-1,|n|n as i64),"enabled":pairs(r).next().is_some(),"existing":edit.index.is_some()})
    }
    fn detail_event(&mut self, e: &Value, w: &mut Window, cx: &mut Context<Self>) {
        use channels::{Change, Mapping};
        let state = self.detail_state();
        if state["target"].is_null() || e["target"] != state["target"] {
            return;
        }
        let index = e["index"].as_u64().unwrap_or_default() as usize;
        let action = match strval(&e["op"]) {
            "close" => ActionSpec::Panel(""),
            "back" => ActionSpec::Panel("selected"),
            "unpin" if self.panel == "device" && list(&state["rows"]).is_empty() => {
                ActionSpec::Unpin(self.item.clone())
            }
            "focus" => ActionSpec::Focus(index),
            "map" => ActionSpec::Channels(Change::Map(
                [Mapping::Mono, Mapping::Dual, Mapping::Stereo][index],
            )),
            "page" => {
                ActionSpec::Channels(Change::Page(index, e["start"].as_u64().unwrap() as usize))
            }
            "cell" => ActionSpec::Channels(Change::Toggle(
                index,
                e["column"].as_u64().unwrap() as usize,
            )),
            "apply" => ActionSpec::Channels(Change::Submit),
            _ => return,
        };
        self.act(action, w, cx)
    }
    fn native_route(&self) -> Value {
        let i = self.focus;
        let graph = &self.data()["graph"];
        let r = &graph["routes"][i];
        if self.panel != "selected" || self.edit.is_some() || !r.is_object() {
            return json!({});
        }
        let s = self.snapshot();
        let route = &s["routes"][i];
        let id = strval(&route["id"]);
        let bound = |key: &str| {
            list(&s["form"])
                .iter()
                .find(|f| f["id"] == route["bindings"][key])
        };
        let enabled = |key: &str| {
            !route["bindings"][key].is_string()
                || bound(key).is_some_and(|f| f["enabled"] != false && f["locked"] != true)
        };
        let f = bound("gain_db").unwrap_or(&Value::Null);
        let value = self
            .gesture
            .as_ref()
            .filter(|g| g.route.as_deref() == Some(id))
            .map(|g| &g.last)
            .or_else(|| self.live.value(&live::Control::Route(id.into())))
            .unwrap_or(&r["gain_db"]);
        let device = list(&graph["devices"])
            .iter()
            .find(|d| d["name"] == r["to"]);
        let channels = list(&r["from_channels"])
            .iter()
            .zip(list(&r["to_channels"]))
            .map(|(a, b)| format!("{a} → {b}"))
            .collect::<Vec<_>>();
        let approval_required = self.data()["route_reasons"][i]["code"] == "approval_required";
        json!({"target":[id,r["from"],r["to"],r["from_channels"],r["to_channels"],s["selection_generation"],self.data()["inventory_generation"]],
          "name":format!("{} → {}",self.device_label(strval(&r["from"])),self.device_label(strval(&r["to"]))),
          "status":self.route_label(i),"gain":value,"min":f["min"].as_f64().unwrap_or(-60.),"max":f["max"].as_f64().unwrap_or(20.),"step":f["step"].as_f64().unwrap_or(0.5),
          "mute":self.live.mutes.value(id).unwrap_or(r["mute"]==true),"gainEnabled":enabled("gain_db"),"muteEnabled":enabled("mute"),
          "limiter":device.is_some_and(|d|d["limiter"]==true),"limiterEnabled":device.is_some(),"approvalRequired":approval_required,
          "channels":format!("チャンネル　{}…",if channels.len()<=3 { channels.join("、") } else { format!("{} 件",channels.len()) })})
    }
    pub(super) fn native_sync(&self, w: &Window, cx: &App) {
        let Some(RawWindowHandle::AppKit(handle)) =
            HasWindowHandle::window_handle(w).ok().map(|h| h.as_raw())
        else {
            return;
        };
        #[cfg(native_forms)]
        let forms = self.forms_state();
        #[cfg(not(native_forms))]
        let forms = json!({});
        let resume = (self.router_off() && self.edit.is_none() && self.popup.is_empty())
            .then(|| &self.state.status["revision"]);
        let state = json!({"resume":resume,"preset":self.preset_state(),"route":self.native_route(),"forms":forms,"sheet":self.sheet_state(cx),"detail":self.detail_state()});
        if LAST.with(|last| *last.borrow() == state) {
            return;
        }
        let data = CString::new(state.to_string()).unwrap();
        LAST.with(|last| last.replace(state));
        // SAFETY: AppKit consumes both borrowed pointers synchronously on its main thread.
        unsafe { ARSync(handle.ns_view.as_ptr(), data.as_ptr()) }
    }
    fn native_event(&mut self, e: &Value, w: &mut Window, cx: &mut Context<Self>) {
        if e["op"] == "router.resume" {
            if self.router_off()
                && self.edit.is_none()
                && self.popup.is_empty()
                && e["revision"] == self.state.status["revision"]
            {
                self.act(call("engine.resume", json!({})), w, cx);
            }
            return;
        }
        if e["preset"] == true || e["target"][0] == "parameter_matrix" {
            self.preset_event(e, w, cx);
            cx.notify();
            return;
        }
        if e["detail"] == true {
            self.detail_event(e, w, cx);
            return;
        }
        if e["sheet"] == true {
            self.sheet_event(e, w, cx);
            return;
        }
        #[cfg(native_forms)]
        if e["forms"] == true {
            self.forms_event(e, w, cx);
            cx.notify();
            return;
        }
        let state = self.native_route();
        if state["target"].is_null() || e["target"] != state["target"] {
            return;
        }
        let id = &state["target"][0];
        let i = self.focus;
        let mut graph = self.data()["graph"].clone();
        let r = &graph["routes"][i];
        let action = match strval(&e["op"]) {
            "close" => ActionSpec::Panel(""),
            "channels" => ActionSpec::Panel("channels"),
            "remove" => ask(
                "route.remove",
                json!({"id":id,"display":describe_route(&graph,r,&self.state.devices)}),
                "",
                "",
            ),
            "grant" if state["approvalRequired"] == true => self.grant_action(i, r),
            "mute" if state["muteEnabled"] == true => call(
                "route.set",
                json!({"id":id,"set":{"mute":e["value"].as_f64()==Some(1.)}}),
            ),
            "gain" if state["gainEnabled"] == true => {
                let mut gesture = Gesture {
                    origin: point(px(0.), px(0.)),
                    moved: true,
                    field: state.clone(),
                    route: Some(strval(id).into()),
                    generation: self.snapshot()["selection_generation"].clone(),
                    revision: self.state.status["revision"].clone(),
                    last: gain_step(&state, e["value"].as_f64().unwrap_or_default(), 0.),
                    live: None,
                    track: None,
                };
                self.live_value(&mut gesture, cx);
                cx.notify();
                return;
            }
            "limiter" => {
                let output = r["to"].clone();
                let Some(d) = graph["devices"]
                    .as_array_mut()
                    .and_then(|ds| ds.iter_mut().find(|d| d["name"] == output))
                else {
                    return;
                };
                d["limiter"] = json!(e["value"].as_f64() == Some(1.));
                call("graph.apply", json!({"graph":graph}))
            }
            _ => return,
        };
        self.act(action, w, cx)
    }
}
