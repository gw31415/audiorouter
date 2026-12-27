//! Independent document utilities. They own navigation and focus, and borrow
//! the live Dashboard model for rendering, without creating new IPC workers.
use super::*;

fn root(page: &str) -> Option<&'static str> {
    match page {
        "settings" | "sample_rate" | "buffer_size" => Some("settings"),
        "roles" => Some("roles"),
        "virtuals" => Some("virtuals"),
        "bottom" => Some("bottom"),
        _ => None,
    }
}
fn title(page: &str) -> &'static str {
    match page {
        "roles" => "機器の役割",
        "virtuals" => "デバイスを追加",
        "sample_rate" => "サンプルレート",
        "buffer_size" => "バッファサイズ",
        "bottom" => "診断とログ",
        _ => "設定",
    }
}
pub(crate) fn command(e: &KeyDownEvent) -> bool {
    let m = e.keystroke.modifiers;
    if cfg!(target_os = "macos") {
        m.platform
    } else {
        m.control
    }
}

pub(crate) fn tab(e: &KeyDownEvent, w: &mut Window) -> bool {
    if e.keystroke.key != "tab" {
        return false;
    }
    if e.keystroke.modifiers.shift {
        w.focus_prev();
    } else {
        w.focus_next();
    }
    true
}
pub(crate) struct Utility {
    model: WeakEntity<Dashboard>,
    pub(crate) page: &'static str,
    keyboard: FocusHandle,
    epoch: u64,
    blocked: bool,
}
impl Render for Utility {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.page;
        let home = root(page).unwrap_or(page);
        let Ok((contents, shield)) = self.model.update(cx, |model, cx| {
            // Serial IDs are scoped to one window, not the render order of
            // unrelated windows or live-updating meters.
            let old = std::mem::take(&mut model.serial);
            let mut body = col().gap_3().p_5();
            if page != home {
                body = body.child(
                    row()
                        .child(model.btn(
                            format!("‹  {}", title(home)),
                            BG,
                            ActionSpec::Panel(home),
                            cx,
                        ))
                        .child(div().flex_1())
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(title(page))),
                );
            }
            if model.state.status["ok"] != true {
                body = body.child(label("常駐サービスに接続していません"));
            } else {
                body = match page {
                    "settings" => body
                        .child(Dashboard::pointer_capture(cx))
                        .child(label("オーディオ"))
                        .child(model.engine_settings(page, cx))
                        .child(model.entry(
                            "機器の役割",
                            "割り当て",
                            ActionSpec::Panel("roles"),
                            cx,
                        ))
                        .child(div().h_px().bg(rgb(LINE)))
                        .child(label("配線図"))
                        .child(model.layout_tools(cx)),
                    "sample_rate" | "buffer_size" => body.child(model.engine_settings(page, cx)),
                    "roles" => body.child(model.role_settings(cx)),
                    "virtuals" => body.child(model.virtual_list(cx)),
                    _ => body.child(model.tool_component(page, cx)),
                };
            }
            model.serial = old;
            (
                body,
                model.edit.as_ref().map(|_| Dashboard::modal_shield(cx)),
            )
        }) else {
            return div();
        };
        div()
            .size_full()
            .bg(rgb(PANEL))
            .text_color(rgb(TEXT))
            .text_size(px(14.))
            .track_focus(&self.keyboard)
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, w, cx| {
                if this.blocked || tab(e, w) {
                    return;
                }
                let key = e.keystroke.key.as_str();
                if command(e) && key == "w" {
                    w.remove_window();
                    return;
                }
                let back = key == "escape" || (command(e) && key == "[");
                if back && page == home {
                    if key == "escape" {
                        w.remove_window();
                    }
                    return;
                }
                let action = if back {
                    ActionSpec::Panel(home)
                } else if command(e) && matches!(key, "," | "comma") {
                    ActionSpec::Panel("settings")
                } else if key == "d" && !command(e) {
                    ActionSpec::Panel("patch")
                } else {
                    return;
                };
                let _ = this.model.update(cx, |model, cx| model.act(action, w, cx));
            }))
            .child(
                div()
                    .id(page)
                    .size_full()
                    .overflow_y_scroll()
                    .child(contents),
            )
            .when_some(shield, |d, s| d.child(s))
    }
}
impl Dashboard {
    pub(crate) fn tool(&mut self, page: &'static str, w: &Window, cx: &mut Context<Self>) -> bool {
        #[cfg(native_forms)]
        if !cfg!(test) && self.forms_tool(page, cx) {
            return true;
        }
        let Some(home) = root(page) else { return false };
        let navigate = w.window_handle().downcast::<Utility>().is_some();
        self.popup = "";
        let dashboard = cx.weak_entity();
        // Opening a GPUI window draws its root synchronously. Defer until the
        // originating action has released its borrow of Dashboard.
        cx.defer(move |cx| {
            let Some(model) = dashboard.upgrade() else {
                return;
            };
            for handle in cx
                .windows()
                .into_iter()
                .filter_map(|h| h.downcast::<Utility>())
            {
                if handle.read(cx).is_ok_and(|v| root(v.page) == Some(home)) {
                    let _ = handle.update(cx, |view, w, cx| {
                        if navigate || page != home {
                            view.page = page;
                        }
                        view.keyboard.focus(w);
                        crate::activation::show(w);
                        cx.notify();
                    });
                    return;
                }
            }
            let dimensions = match home {
                "roles" => size(px(530.), px(550.)),
                "virtuals" => size(px(500.), px(560.)),
                "bottom" => size(px(680.), px(470.)),
                _ => size(px(420.), px(430.)),
            };
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None, dimensions, cx,
                ))),
                window_min_size: Some(size(px(360.), px(260.))),
                titlebar: Some(TitlebarOptions {
                    title: Some(title(home).into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            if let Err(error) = cx.open_window(options, |w, cx| {
                cx.new(|cx| {
                    let keyboard = cx.focus_handle();
                    keyboard.focus(w);
                    cx.on_focus_lost(w, |this: &mut Utility, w, _| this.keyboard.focus(w))
                        .detach();
                    cx.observe_window_activation(w, |this: &mut Utility, w, _| {
                        if w.is_window_active() {
                            this.keyboard.focus(w);
                        }
                    })
                    .detach();
                    cx.observe(&model, |this: &mut Utility, model, cx| {
                        let epoch = model.read(cx).tool_epoch;
                        let blocked = model.read(cx).edit.is_some();
                        if this.epoch != epoch || this.blocked != blocked {
                            this.blocked = blocked;
                            this.epoch = epoch;
                            cx.notify();
                        }
                    })
                    .detach();
                    Utility {
                        model: model.downgrade(),
                        page,
                        keyboard,
                        epoch: model.read(cx).tool_epoch,
                        blocked: model.read(cx).edit.is_some(),
                    }
                })
            }) {
                model.update(cx, |_, cx| {
                    crate::failure::report(None, &format!("ウインドウを開けません。 {error}"));
                    cx.notify();
                });
            }
        });
        true
    }
    pub(crate) fn bring_main_forward(w: &Window, cx: &mut Context<Self>) {
        if w.window_handle().downcast::<Utility>().is_some()
            || w.window_handle().downcast::<Inspector>().is_some()
        {
            cx.defer(|cx| {
                if let Some(main) = cx
                    .windows()
                    .into_iter()
                    .find_map(|h| h.downcast::<Dashboard>())
                {
                    let _ = main.update(cx, |model, w, _| {
                        crate::activation::show(w);
                        model.keyboard.focus(w);
                    });
                }
            });
        }
    }
    fn tool_component(&mut self, page: &str, cx: &Context<Self>) -> AnyElement {
        let s = self.snapshot().clone();
        let fallback = {
            json!({"id":"bottom","kind":"tabs","children":[
                {"id":"diagnostics","kind":"list","ref":"diagnostics"},
                {"id":"changes","kind":"preview","ref":"draft.diff"},
                {"id":"log","kind":"list","ref":"logs"}
            ]})
        };
        self.component(compact::slot(&s["view"], page).unwrap_or(&fallback), &s, cx)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn auxiliary_pages_reuse_their_own_window() {
        assert_eq!(root("settings"), root("sample_rate"));
        assert_ne!(root("bottom"), root("virtuals"));
        for key in ["processor", "selected", "channels", "pick", "more"] {
            assert!(root(key).is_none());
        }
    }
}

pub(crate) struct Inspector {
    model: WeakEntity<Dashboard>,
    page: &'static str,
    keyboard: FocusHandle,
}
impl Render for Inspector {
    fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Ok((contents, shield)) = self.model.update(cx, |m, cx| {
            let old = std::mem::take(&mut m.serial);
            let contents = m.inspector_panel(&m.snapshot().clone(), cx);
            m.serial = old;
            (
                contents,
                m.edit.as_ref().map(|_| Dashboard::modal_shield(cx)),
            )
        }) else {
            return div();
        };
        div()
            .size_full()
            .bg(rgb(PANEL))
            .text_color(rgb(TEXT))
            .text_size(px(14.))
            .track_focus(&self.keyboard)
            .on_key_down(cx.listener(|_, e: &KeyDownEvent, w, _| {
                if tab(e, w) {
                    return;
                }
                if e.keystroke.key == "escape" || (command(e) && e.keystroke.key == "w") {
                    w.remove_window();
                }
            }))
            .child(
                self.model
                    .update(cx, |_, cx| Dashboard::pointer_capture(cx))
                    .unwrap(),
            )
            .child(contents)
            .when_some(shield, |d, s| d.child(s))
    }
}
impl Dashboard {
    pub(super) fn sync_inspector(&mut self, w: &Window, cx: &mut Context<Self>) {
        let page = if cfg!(target_os = "macos")
            && matches!(
                self.panel,
                "selected" | "channels" | "new" | "device" | "preset" | "manage-presets"
            )
            && !cfg!(test)
        {
            ""
        } else {
            self.panel
        };
        if self.inspector_page == page {
            return;
        }
        self.inspector_page = page;
        self.inspector_generation = self.inspector_generation.wrapping_add(1);
        let generation = self.inspector_generation;
        let weak = cx.weak_entity();
        let parent = w.bounds();
        let display = w.display(cx);
        let display_id = display.as_ref().map(|d| d.id());
        let screen = display.map(|d| d.bounds());
        let (title, width, height) = match page {
            "device" => (
                "接続一覧",
                374.,
                (70. + self.data()["graph"]["routes"]
                    .as_array()
                    .map_or(0, Vec::len) as f32
                    * 46.)
                    .clamp(118., 500.),
            ),
            "preset" => (
                "現在のプリセット",
                380.,
                (140. + super::compact::preset_fields(self.snapshot()).count() as f32 * 94.)
                    .clamp(240., 540.),
            ),
            "channels" => ("チャンネル", 432., 372.),
            "new" => ("新しい接続", 432., 348.),
            _ => ("接続設定", 382., 327.),
        };
        #[cfg(target_os = "macos")]
        let origin = native::inspector_origin(w, width, height);
        #[cfg(not(target_os = "macos"))]
        let origin: Option<Point<Pixels>> = None;
        cx.defer(move |cx| {
            let Some(model) = weak.upgrade() else { return };
            if model.read(cx).inspector_generation != generation {
                return;
            }
            for h in cx
                .windows()
                .into_iter()
                .filter_map(|h| h.downcast::<Inspector>())
            {
                let _ = h.update(cx, |_, w, _| w.remove_window());
            }
            if page.is_empty() {
                return;
            }
            let mut bounds = Bounds::centered(None, size(px(width), px(height)), cx);
            if let Some(origin) = origin {
                bounds.origin = origin;
            } else if let Some(screen) = screen {
                let right = parent.right() + px(8.);
                bounds.origin.x = if right + px(width) <= screen.right() {
                    right
                } else {
                    (parent.left() - px(width + 8.)).max(screen.left() + px(6.))
                };
                bounds.origin.y = parent
                    .top()
                    .max(screen.top() + px(30.))
                    .min(screen.bottom() - px(height + 10.));
            }
            let options = WindowOptions {
                display_id,
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(315.), px(130.))),
                is_minimizable: false,
                titlebar: Some(TitlebarOptions {
                    title: Some(title.into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            if let Err(err) = cx.open_window(options, |w, cx| {
                cx.new(|cx| {
                    let keyboard = cx.focus_handle();
                    keyboard.focus(w);
                    cx.observe(&model, |_: &mut Inspector, _, cx| cx.notify())
                        .detach();
                    cx.on_release(move |this: &mut Inspector, cx| {
                        let page = this.page;
                        let _ = this.model.update(cx, |m, cx| {
                            if m.inspector_page == page && m.inspector_generation == generation {
                                m.panel = "";
                                m.inspector_page = "";
                                m.matrix = None;
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                    Inspector {
                        model: model.downgrade(),
                        page,
                        keyboard,
                    }
                })
            }) {
                model.update(cx, |m, cx| {
                    m.panel = "";
                    crate::failure::report(None, &err.to_string());
                    cx.notify();
                });
            }
        });
    }
}
