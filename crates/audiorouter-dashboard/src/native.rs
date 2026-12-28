use super::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ffi::{CStr, CString, c_char, c_void};
unsafe extern "C" {
    #[cfg(not(test))]
    fn ARPositionResume(view: *mut c_void, x: f32, y: f32);
    #[cfg(not(test))]
    fn ARActivateResume(focus_only: bool);
    fn ARInstallBackdrop(view: *mut c_void);
    fn AROpeningScreen(rect: *mut f32) -> u32;
    fn ARInspectorOrigin(view: *mut c_void, width: f32, height: f32, origin: *mut f32);
    fn ARContextMenu(view: *mut c_void, data: *const c_char);
    fn ARNext() -> *mut c_char;
    fn ARSync(view: *mut c_void, data: *const c_char);
    fn free(ptr: *mut c_void);
}
#[cfg(not(test))]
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

#[cfg(not(test))]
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
pub(crate) fn listen(w: &Window, cx: &mut Context<Dashboard>, visible: Arc<AtomicBool>) {
    let Some(window) = w.window_handle().downcast::<Dashboard>() else {
        return;
    };
    let (tx, rx) = async_channel::bounded(1);
    SIGNAL.with(|slot| slot.replace(Some(tx)));
    if let Some(RawWindowHandle::AppKit(handle)) =
        HasWindowHandle::window_handle(w).ok().map(|h| h.as_raw())
    {
        // SAFETY: main-thread setup, borrowing the Metal view only for this call.
        unsafe { ARInstallBackdrop(handle.ns_view.as_ptr()) };
    }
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
                    if let Some(shown) = event["dashboardVisible"].as_bool() {
                        if !visible.swap(shown, Ordering::Relaxed) && shown {
                            // Wake the idle worker even if another window stays key.
                            let _ = weak.update(cx, |m, _| {
                                let _ = m.tx.try_send(("refresh".into(), Value::Null, Value::Null));
                            });
                        }
                        continue;
                    }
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
        let rev = &self.state.status["revision"];
        if matches!(self.panel, "preset" | "manage-presets") {
            return self.parameter_matrix();
        }
        if self.panel == "device" {
            let (mut cards, links) = group::displayed_cards(self.data(), &self.state.devices);
            group::include_pins(&mut cards, &self.state.devices, &self.layout.pins);
            let Some(card) = cards.get(&self.item) else {
                return json!({});
            };
            let target = json!([
                self.panel,
                self.item,
                rev,
                self.data()["inventory_generation"],
                self.snapshot()["selection_generation"]
            ]);
            let title = self.card_name(&self.item, &card.title);
            let mut rows = vec![];
            for (i, [a, b]) in links.iter().enumerate() {
                let (arrow, id) = if a == &self.item {
                    (if a == b { "↻" } else { "→" }, b)
                } else if b == &self.item {
                    ("←", a)
                } else {
                    continue;
                };
                let status = self.route_label(i);
                rows.push(json!({"op":"focus","index":i,"title":format!("{}  {}　　{}    ›",arrow,self.card_name(id,&cards[id].title),status)}));
            }
            return json!({"target":target,"title":format!("{title}　接続一覧"),"rows":rows});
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
        json!({"target":[self.panel,self.focus,r["from"],r["to"],edit.revision,edit.inventory,edit.selection],"title":format!("{} → {}",self.device_label(strval(&r["from"])),self.device_label(strval(&r["to"]))),"stale":self.mapping_stale(&edit),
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
            "preset" if list(&state["rows"]).iter().any(|r| r["op"] == "preset") => {
                ActionSpec::Panel("preset")
            }
            "focus"
                if list(&state["rows"])
                    .iter()
                    .any(|r| r["op"] == "focus" && r["index"] == e["index"]) =>
            {
                ActionSpec::Focus(index)
            }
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
        if self.panel != "selected" || self.edit.is_some() {
            return json!({});
        }
        self.native_route_state(self.focus)
    }
    pub(super) fn native_route_state(&self, i: usize) -> Value {
        let graph = &self.data()["graph"];
        let r = &graph["routes"][i];
        if !r.is_object() {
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
        let access = self.route_access(i);
        let f = bound("gain_db").unwrap_or(&Value::Null);
        let value = self
            .gesture
            .as_ref()
            .filter(|g| g.route.as_deref() == Some(id))
            .map(|g| &g.last)
            .or_else(|| self.live.value(&live::Control::Route(id.into())))
            .unwrap_or(&r["gain_db"]);
        let (_, links) = group::displayed_cards(self.data(), &self.state.devices);
        let mut target = json!({});
        let limiter = links
            .get(i)
            .and_then(|link| {
                let key = &link[1];
                let action =
                    group::card_action(self.data(), &self.state.devices, &self.layout.pins, key)?;
                context_menu::limiter_item(
                    self.data(),
                    &self.state.devices,
                    key,
                    &links,
                    &action,
                    &mut target,
                )
            })
            .unwrap_or_else(|| {
                json!({"enabled":false,"checked":false,
            "reason":"この出力では LIM を変更できません。"})
            });
        let channels = list(&r["from_channels"])
            .iter()
            .zip(list(&r["to_channels"]))
            .map(|(a, b)| format!("{a} → {b}"))
            .collect::<Vec<_>>();
        json!({"target":[id,r["from"],r["to"],r["from_channels"],r["to_channels"],s["selection_generation"],self.data()["inventory_generation"],target,route["bindings"],i,r["composite"],graph["output_fx"][strval(&r["to"])]],
          "fx":route_fx::details(graph, r).unwrap_or_default(),
          "name":format!("{} → {}",self.device_label(strval(&r["from"])),self.device_label(strval(&r["to"]))),
          "status":self.route_label(i),"gain":value,"min":f["min"].as_f64().unwrap_or(-60.),"max":f["max"].as_f64().unwrap_or(20.),"step":f["step"].as_f64().unwrap_or(0.5),
          "mute":self.live.mutes.value(id).unwrap_or(r["mute"]==true),"gainEnabled":access.gain.is_none(),"muteEnabled":access.mute.is_none(),
          "gainReason":access.gain.unwrap_or("この接続のゲイン"),"muteReason":access.mute.unwrap_or("この接続のミュート"),
          "channelsEnabled":access.channels.is_none(),"channelsReason":access.channels.unwrap_or("この接続のチャンネルを変更"),
          "removeEnabled":access.remove.is_none(),"removeTitle":access.remove_title,"removeReason":access.remove.unwrap_or("この接続を削除"),
          "limiter":limiter["checked"],"limiterEnabled":limiter["enabled"],"limiterScope":limiter["reason"],"revision":self.state.status["revision"],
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
        let mut canvas = Value::Null;
        #[cfg(native_forms)]
        if let Some(s) = self
            .internal
            .as_ref()
            .filter(|_| self.edit.is_none() && self.popup.is_empty())
        {
            canvas = json!({"selectAll":s.inline() || !s.edit.current().nodes.is_empty(),"undo":s.edit.can_undo(),"redo":s.edit.can_redo()});
        }
        let state = json!({"canvasEdit":canvas,"resume":resume,"preset":self.preset_state(),"route":self.native_route(),"forms":forms,"sheet":self.sheet_state(cx),"detail":self.detail_state()});
        if LAST.with(|last| *last.borrow() == state) {
            return;
        }
        let data = CString::new(state.to_string()).unwrap();
        LAST.with(|last| last.replace(state));
        // SAFETY: AppKit consumes both borrowed pointers synchronously on its main thread.
        unsafe { ARSync(handle.ns_view.as_ptr(), data.as_ptr()) }
    }
    #[cfg(native_forms)]
    pub(super) fn draft_menu(w: &Window, menu: Value) {
        let Ok(data) = CString::new(menu.to_string()) else {
            return;
        };
        let Some(RawWindowHandle::AppKit(handle)) =
            HasWindowHandle::window_handle(w).ok().map(|h| h.as_raw())
        else {
            return;
        };
        // Same AppKit tracking loop as the main patchbay.
        unsafe {
            ARContextMenu(handle.ns_view.as_ptr(), data.as_ptr());
        }
    }
    fn context_available(&self) -> bool {
        self.state.status["ok"] == true
            && !self.router_off()
            && self.edit.is_none()
            && self.popup.is_empty()
            && self.gesture.is_none()
            && !self.layout.busy()
            && !matches!(self.panel, "channels" | "new")
    }
    pub(super) fn open_context_menu(
        &mut self,
        target: ActionSpec,
        show_mute: bool,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        if cfg!(test) || self.layout.context_open || !self.context_available() {
            return;
        }
        #[cfg(native_forms)]
        if self.node_context(&target, cx) {
            return;
        }
        let menu = self.context_menu(&target, show_mute);
        if !list(&menu["items"]).is_empty()
            && let Ok(data) = CString::new(menu.to_string())
        {
            // Paint without gain hints before AppKit starts its tracking loop.
            self.layout.context_open = true;
            cx.notify();
            w.on_next_frame(move |w, _| {
                let view = match HasWindowHandle::window_handle(w).ok().map(|h| h.as_raw()) {
                    Some(RawWindowHandle::AppKit(handle)) => handle.ns_view.as_ptr(),
                    _ => std::ptr::null_mut(),
                };
                // SAFETY: AppKit consumes these borrowed pointers synchronously.
                // A missing view reports cancellation through the same queue.
                unsafe { ARContextMenu(view, data.as_ptr()) };
            });
        }
    }
    pub(super) fn native_event(&mut self, e: &Value, w: &mut Window, cx: &mut Context<Self>) {
        #[cfg(native_forms)]
        #[cfg(native_forms)]
        if e["discardPatch"].is_boolean() {
            self.internal_action(
                json!({"op":if e["discardPatch"]==true{"exit"}else{"stay"}}),
                cx,
            );
            return;
        }
        #[cfg(native_forms)]
        if let Some(op) = e["canvasEdit"].as_str() {
            if self.edit.is_none()
                && self.popup.is_empty()
                && let Some(s) = self.internal.as_mut()
            {
                match op {
                    "selectAll" if s.inline() => self.layout.select_all_visible(),
                    "selectAll" => {
                        s.layout.draft_selection = s
                            .edit
                            .current()
                            .nodes
                            .iter()
                            .map(|n| n.id.clone())
                            .collect()
                    }
                    "undo" | "redo" => self.internal_action(json!({"op":op}), cx),
                    _ => return,
                }
                cx.notify();
            }
            return;
        }
        #[cfg(native_forms)]
        if e["forms"] == true && matches!(e["window"].as_str(), Some("devices" | "device_settings"))
        {
            self.forms_event(e, w, cx);
            cx.notify();
            return;
        }
        #[cfg(native_forms)]
        if self
            .internal
            .as_ref()
            .is_some_and(|s| !s.inline() || e["target"]["internal"] == true)
        {
            if e["context"] == true && e["target"]["internal"] == true {
                self.internal_menu_choice(e, cx);
            }
            return;
        }
        #[cfg(native_forms)]
        if e["registerPatch"] == true {
            self.register_patch(e, cx);
            return;
        }
        if e["context"] == true {
            self.layout.context_open = false;
            if e["op"].is_string() && self.context_available() {
                self.context_event(e, w, cx);
            }
            cx.notify();
            return;
        }
        if let Some(token) = e["deviceToken"].as_u64() {
            self.device_event(token as usize, &e["event"]);
            cx.notify();
            return;
        }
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
        if e["op"] != "close" && (!e["revision"].is_u64() || e["revision"] != state["revision"]) {
            cx.notify();
            return;
        }
        let action = match strval(&e["op"]) {
            "close" => ActionSpec::Panel(""),
            "channels" if state["channelsEnabled"] == true => ActionSpec::Panel("channels"),
            "remove" if state["removeEnabled"] == true => self.remove_action(i),
            "mute"
                if state["muteEnabled"] == true
                    && e["value"].as_f64() == Some(if state["mute"] == true { 0. } else { 1. }) =>
            {
                call(
                    "route.set",
                    json!({"id":id,"selection_generation":state["target"][5],"set":{"mute":state["mute"]!=true}}),
                )
            }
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
            "limiter"
                if state["limiterEnabled"] == true
                    && e["value"].as_f64()
                        == Some(if state["limiter"] == true { 0. } else { 1. }) =>
            {
                let Some(action) = context_menu::limit_action(self.data(), &state["target"][7])
                else {
                    return;
                };
                action
            }
            _ => return,
        };
        self.act(action, w, cx)
    }
}
