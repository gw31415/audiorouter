use super::*;
struct Tip(String);
impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .bg(rgb(PANEL))
            .rounded_md()
            .text_color(rgb(TEXT))
            .text_size(px(12.))
            .child(self.0.clone())
    }
}
pub(super) fn symbol(key: &str, kind: &str, z: f32) -> impl IntoElement + use<> {
    device_symbol(key, kind, false, z)
}
pub(super) fn device_symbol(
    key: &str,
    kind: &str,
    effect: bool,
    z: f32,
) -> impl IntoElement + use<> {
    let (title, lines): (&str, &[&[(u8, u8)]]) = match kind {
        "public" => (
            "他のアプリに公開",
            &[
                &[(9, 3), (3, 3), (3, 16), (16, 16), (16, 10)],
                &[(8, 11), (17, 2)],
                &[(11, 2), (17, 2), (17, 8)],
            ],
        ),
        "private" => (
            "AudioRouter 内部で処理",
            &[
                &[(2, 2), (18, 2), (18, 18), (2, 18), (2, 2)],
                &[(6, 6), (14, 6), (14, 12), (6, 12)],
                &[(9, 9), (6, 12), (9, 15)],
            ],
        ),
        "system-out" => (
            "システム出力",
            &[
                &[(2, 7), (6, 7), (11, 3), (11, 17), (6, 13), (2, 13), (2, 7)],
                &[(14, 7), (15, 9), (15, 11), (14, 13)],
                &[(16, 4), (18, 7), (18, 13), (16, 16)],
            ],
        ),
        "group" => (
            "複合デバイス",
            &[
                &[(1, 6), (10, 2), (19, 6), (10, 10), (1, 6)],
                &[(1, 10), (10, 14), (19, 10)],
                &[(1, 14), (10, 18), (19, 14)],
            ],
        ),
        "mix" => (
            "仮想ミキサー",
            &[
                &[(2, 4), (6, 4), (12, 10), (18, 10)],
                &[(2, 16), (6, 16), (12, 10)],
            ],
        ),
        "gain" => (
            "ゲイン",
            &[
                &[(2, 15), (2, 12)],
                &[(7, 15), (7, 9)],
                &[(12, 15), (12, 6)],
                &[(17, 15), (17, 3)],
            ],
        ),
        "fx" => (
            "エフェクト",
            &[&[
                (1, 10),
                (4, 10),
                (6, 5),
                (9, 16),
                (12, 2),
                (15, 10),
                (19, 10),
            ]],
        ),
        "denoise" => (
            "ノイズ除去",
            &[
                &[
                    (1, 10),
                    (4, 10),
                    (6, 6),
                    (9, 14),
                    (12, 4),
                    (15, 10),
                    (19, 10),
                ],
                &[(3, 18), (17, 2)],
            ],
        ),
        "capture" => (
            "アプリ音声",
            &[
                &[(2, 3), (18, 3), (18, 16), (2, 16), (2, 3)],
                &[(2, 7), (18, 7)],
                &[(5, 5), (6, 5)],
            ],
        ),
        "system-in" => (
            "システム入力",
            &[
                &[(7, 3), (13, 3), (13, 11), (7, 11), (7, 3)],
                &[(4, 9), (4, 12), (7, 15), (13, 15), (16, 12), (16, 9)],
                &[(10, 15), (10, 19)],
            ],
        ),
        "lim" => (
            "出力リミッター",
            &[&[(3, 3), (17, 3)], &[(2, 16), (7, 7), (13, 7), (18, 16)]],
        ),
        _ => (
            "オーディオデバイス",
            &[
                &[(2, 4), (18, 4), (18, 16), (2, 16), (2, 4)],
                &[(5, 10), (9, 10)],
                &[(13, 10), (15, 10)],
            ],
        ),
    };
    let color = match kind {
        "public" => ACCENT,
        "lim" => 0xf6c976,
        _ if effect => 0xc6afff,
        "group" => 0x8ebcff,
        "mix" | "capture" => 0x8dc9d6,
        _ => MUTED,
    };
    div()
        .id(SharedString::from(format!("symbol:{key}:{kind}")))
        .size(px(17. * z))
        .flex_none()
        .tooltip(move |_, cx| cx.new(|_| Tip(title.into())).into())
        .child(
            canvas(
                |_, _, _| (),
                move |b, _, w, _| {
                    let at = |(x, y): (u8, u8)| {
                        b.origin + point(px(x as f32 * 0.85 * z), px(y as f32 * 0.85 * z))
                    };
                    for line in lines {
                        let mut p = PathBuilder::stroke(px(1.55 * z));
                        p.move_to(at(line[0]));
                        for &pt in &line[1..] {
                            p.line_to(at(pt));
                        }
                        if let Ok(p) = p.build() {
                            w.paint_path(p, rgb(color));
                        }
                    }
                },
            )
            .size_full(),
        )
}
