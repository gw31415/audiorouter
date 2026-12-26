//! A temporary cable belongs to the canvas, never to an OS drag session.
//! Both directions are supported. Endpoint names stay out of drag feedback.
use super::*;
#[derive(Clone)]
pub(super) struct Port {
    pub id: String,
    pub source: bool,
    pub online: bool,
    pub right: bool,
    pub pos: Point<f32>,
}
impl Port {
    pub fn accepts(&self, other: &Self) -> bool {
        self.source != other.source && self.online && other.online && self.id != other.id
    }
    pub fn near(&self, p: Point<f32>) -> bool {
        let d = self.pos - p;
        d.x.hypot(d.y) <= 13.
    }
}
pub(super) struct Cable {
    pub port: Port,
    pub cursor: Point<f32>,
    pub dragging: bool,
}
impl Layout {
    pub(super) fn cable_move(&mut self, position: Point<Pixels>) -> bool {
        if self.cable.is_none() || self.clicking(position) {
            return false;
        }
        self.press = None;
        let local = position - self.origin.get();
        let cable = self.cable.as_mut().unwrap();
        cable.cursor = point(f32::from(local.x), f32::from(local.y));
        cable.dragging = true;
        true
    }
    pub(super) fn cable_end(&mut self, position: Point<Pixels>) -> Option<ActionSpec> {
        self.cable_move(position);
        let c = self.cable.take()?;
        if !c.dragging {
            return None;
        }
        let target = self.targets.iter().rev().find(|port| port.near(c.cursor))?;
        if !c.port.accepts(target) {
            return None;
        }
        let (a, b) = if c.port.source {
            (&c.port, target)
        } else {
            (target, &c.port)
        };
        Some(ActionSpec::Connect(a.id.clone(), b.id.clone()))
    }
    pub(super) fn preview(&self) -> Option<Curve> {
        let c = self.cable.as_ref().filter(|c| c.dragging)?;
        let target = self
            .targets
            .iter()
            .rev()
            .find(|port| port.near(c.cursor) && port.accepts(&c.port));
        let a = c.port.pos;
        let b = target.map_or(c.cursor, |t| t.pos);
        let bend = ((a.x - b.x).abs() * 0.45).clamp(28., 205.);
        let c1 = point(a.x + if c.port.right { bend } else { -bend }, a.y);
        let c2 = point(
            b.x + if target.map_or(!c.port.right, |t| t.right) {
                bend
            } else {
                -bend
            },
            b.y,
        );
        Some([a, c1, c2, b])
    }
}
