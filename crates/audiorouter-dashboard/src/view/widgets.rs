use super::*;
impl Dashboard {
    pub(super) fn entry(
        &mut self,
        title: impl Into<SharedString>,
        detail: impl Into<SharedString>,
        action: ActionSpec,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        self.serial += 1;
        let title = title.into();
        row()
            .id(("entry", action.control_id(self.serial)))
            .tab_index(0)
            .focus(|s| s.bg(rgb(0x375973)))
            .debug_selector(|| title.to_string())
            .px_3()
            .py_2()
            .rounded_md()
            .cursor_pointer()
            .bg(rgb(BG))
            .hover(|e| e.bg(rgb(LINE)))
            .child(div().flex_1().min_w_0().truncate().child(title))
            .child(label(detail).max_w(px(155.)).truncate())
            .child(label("›"))
            .on_click(cx.listener(move |this, _, w, cx| this.act(action.clone(), w, cx)))
    }
}
impl Dashboard {
    pub(super) fn choice(
        &mut self,
        title: impl Into<SharedString>,
        selected: bool,
        action: ActionSpec,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        self.serial += 1;
        row()
            .id(("choice", action.control_id(self.serial)))
            .tab_index(0)
            .focus(|s| s.bg(rgb(0x375973)))
            .w_full()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(rgb(if selected { ACTIVE } else { PANEL }))
            .cursor_pointer()
            .hover(|e| e.bg(rgb(LINE)))
            .child(div().flex_1().min_w_0().truncate().child(title.into()))
            .when(selected, |r| {
                r.child(div().text_color(rgb(ACCENT)).child("✓"))
            })
            .on_click(cx.listener(move |this, _, w, cx| this.act(action.clone(), w, cx)))
    }
    pub(super) fn switch(
        &mut self,
        title: impl Into<SharedString>,
        on: bool,
        action: ActionSpec,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        self.serial += 1;
        row()
            .id(("switch", action.control_id(self.serial)))
            .tab_index(0)
            .focus(|s| s.bg(rgb(0x375973)))
            .w_full()
            .px_2()
            .py_2()
            .rounded_md()
            .cursor_pointer()
            .hover(|e| e.bg(rgb(LINE)))
            .child(div().flex_1().min_w_0().truncate().child(title.into()))
            .child(
                row()
                    .w(px(34.))
                    .h(px(20.))
                    .p(px(3.))
                    .rounded_full()
                    .bg(rgb(if on { ACCENT } else { 0x445263 }))
                    .when(on, |r| r.justify_end())
                    .child(
                        div()
                            .size(px(14.))
                            .rounded_full()
                            .bg(rgb(if on { BG } else { TEXT })),
                    ),
            )
            .on_click(cx.listener(move |this, _, w, cx| this.act(action.clone(), w, cx)))
    }
    pub(super) fn segment(
        &mut self,
        items: impl IntoIterator<Item = (String, bool, ActionSpec)>,
        cx: &Context<Self>,
    ) -> Div {
        let mut bar = row().w_full().gap_1().bg(rgb(BG)).p_1().rounded_lg();
        for (title, selected, action) in items {
            bar = bar.child(
                self.btn(title, if selected { LINE } else { BG }, action, cx)
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_center()
                    .py_1()
                    .text_color(rgb(if selected { TEXT } else { MUTED })),
            );
        }
        bar
    }
}
pub(super) fn slider(frac: f32) -> Div {
    let f = relative(frac.clamp(0., 1.));
    div()
        .relative()
        .w_full()
        .h(px(24.))
        .cursor(CursorStyle::ResizeLeftRight)
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(10.))
                .h(px(4.))
                .rounded_full()
                .bg(rgb(LINE))
                .child(div().h_full().w(f).rounded_full().bg(rgb(ACCENT))),
        )
        .child(
            div()
                .absolute()
                .left(f)
                .ml(px(-7.))
                .top(px(5.))
                .size(px(14.))
                .rounded_full()
                .bg(rgb(TEXT)),
        )
}
