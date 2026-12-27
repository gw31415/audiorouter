//! The meter poll drives animation. No display-link, extra timer, or IPC.
use super::*;

pub(super) fn reduced_motion() -> bool {
    #[cfg(all(target_os = "macos", not(test)))]
    {
        objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
    }
    #[cfg(any(not(target_os = "macos"), test))]
    {
        false
    }
}

#[derive(Clone, Copy)]
pub(super) struct Ink {
    pub width: f32,
    pub running: bool,
    pub selected: bool,
}

fn stroke(
    window: &mut Window,
    curve: Curve,
    at: &impl Fn(Point<f32>) -> Point<Pixels>,
    width: f32,
    color: Rgba,
) {
    let [a, b, c, d] = curve;
    let mut line = PathBuilder::stroke(px(width));
    line.move_to(at(a));
    line.cubic_bezier_to(at(d), at(b), at(c));
    if let Ok(path) = line.build() {
        window.paint_path(path, color);
    }
}

// Sample by arc length so long cables flow at the same speed as short ones.
fn pulse(
    window: &mut Window,
    [a, b, c, d]: Curve,
    at: &impl Fn(Point<f32>) -> Point<Pixels>,
    phase: f32,
    width: f32,
) {
    let mut marks = PathBuilder::stroke(px(width));
    let mut p = a;
    let mut until = phase;
    let mut marked = false;
    let mut remaining: f32 = 0.;
    for i in 1..=32 {
        let t = i as f32 / 32.;
        let q = point(bezier(a.x, b.x, c.x, d.x, t), bezier(a.y, b.y, c.y, d.y, t));
        let v = q - p;
        let len = v.x.hypot(v.y);
        if len < 0.001 {
            p = q;
            continue;
        }
        let position = |s: f32| at(point(p.x + v.x * s / len, p.y + v.y * s / len));
        if remaining > 0. {
            marks.line_to(position(remaining.min(len)));
            remaining = (remaining - len).max(0.);
        }
        while until < len {
            marks.move_to(position(until));
            let end = until + 7.;
            marks.line_to(position(end.min(len)));
            remaining = (end - len).max(0.);
            until += 28.;
            marked = true;
        }
        until -= len;
        p = q;
    }
    if marked && let Ok(path) = marks.build() {
        window.paint_path(path, rgba(0xb7eeffec));
    }
}
pub(super) fn paint(
    window: &mut Window,
    curves: &[(Curve, u32)],
    inks: &[Ink],
    origin: Point<Pixels>,
    preview: Option<Curve>,
    motion: bool,
    transparent: bool,
) {
    let at = |p: Point<f32>| origin + point(px(p.x), px(p.y));
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let phase = (EPOCH.get_or_init(Instant::now).elapsed().as_millis() % 1750) as f32 * 0.016;
    // The meter worker suspends ticks while the dashboard is occluded.
    for (&(curve, color), ink) in curves.iter().zip(inks) {
        if ink.selected {
            stroke(
                window,
                curve,
                &at,
                ink.width + 6.,
                rgba((color << 8) | 0x35),
            );
        }
        if transparent {
            stroke(window, curve, &at, ink.width + 2., rgb(0x0c1118));
        }
        stroke(window, curve, &at, ink.width, rgb(color));
        if motion && ink.running {
            pulse(window, curve, &at, phase, ink.width);
        }
    }
    if let Some(curve) = preview {
        if transparent {
            stroke(window, curve, &at, 4.5, rgb(0x0c1118));
        }
        stroke(window, curve, &at, 2.5, rgb(0xa6e7ff));
    }
}
pub(super) fn glow(color: u32) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: rgba((color << 8) | 0x77).into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(12.),
        spread_radius: px(1.),
    }]
}
