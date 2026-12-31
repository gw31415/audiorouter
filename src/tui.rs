//! A read-only subscription until the user explicitly presses a control key.
use anyhow::{Result, ensure};
use crossterm::{
    cursor,
    event::{self, Event, KeyCode, KeyModifiers},
    execute, queue,
    style::{Color, ResetColor, SetForegroundColor},
    terminal,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, Write},
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthChar;

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
fn fit(s: &str, width: usize) -> String {
    let mut left = width;
    let mut printed = String::new();
    for c in s.chars().filter(|c| !c.is_control()) {
        let w = c.width().unwrap_or(0);
        if w > left {
            break;
        }
        left -= w;
        printed.push(c)
    }
    printed.push_str(&" ".repeat(left));
    printed
}
fn bar(m: &Value, n: usize) -> String {
    let level = m["peak"].as_f64().unwrap_or(0.);
    let db = 20. * level.log10();
    let lit = ((db + 60.) / 60. * n as f64).clamp(0., n as f64) as usize;
    format!(
        "{}{} {}",
        "█".repeat(lit),
        "░".repeat(n - lit),
        if m["clipped"] == true {
            "CLIP".into()
        } else if level > 0. {
            format!("{db:4.0}")
        } else {
            "   –".into()
        }
    )
}
#[derive(Default)]
struct View {
    status: Value,
    devices: Value,
    routes: Value,
    metrics: Value,
    logs: Value,
    selected: Option<usize>,
    confirm_reload: Option<Value>,
    offset: usize,
    viewport: usize,
    message: String,
}
impl View {
    fn update_routes(&mut self, routes: Value, status: &Value) {
        let identity = |r: &Value, s: &Value| {
            let endpoint = |side: &str| {
                list(&s["data"]["graph"]["devices"])
                    .iter()
                    .find(|d| d["name"] == r[side])
                    .map_or(&r[side], |d| &d["device"])
                    .clone()
            };
            json!([
                r["id"],
                endpoint("from"),
                endpoint("to"),
                r["from_channels"],
                r["to_channels"]
            ])
        };
        if self.routes.is_null() {
            self.selected = (!list(&routes).is_empty()).then_some(0);
        } else if let Some(i) = self.selected {
            let old = identity(&self.routes[i], &self.status);
            self.selected = list(&routes)
                .iter()
                .position(|r| identity(r, status) == old);
            if self.selected.is_none() {
                self.message = "Route changed. Use arrow keys to select a route.".into();
            }
        }
        self.routes = routes;
    }
    fn selected_row(&self) -> Option<usize> {
        let selected = self.selected?;
        let preceding = list(&self.routes).get(..selected)?;
        Some(
            preceding
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    let reason = text(&self.status["data"]["route_reasons"][i]["code"]);
                    1 + usize::from(!reason.is_empty())
                        + list(&r["from_channels"])
                            .len()
                            .min(list(&r["to_channels"]).len())
                })
                .sum(),
        )
    }
    fn mute_args(&mut self, kind: event::KeyEventKind) -> Option<Value> {
        if kind != event::KeyEventKind::Press {
            return None;
        }
        if !(self.offset..self.offset + self.viewport).contains(&self.selected_row()?) {
            self.message = "Selected route off screen. Use arrow keys to select a route.".into();
            return None;
        }
        let route = &self.routes[self.selected?];
        if let Some(binding) = route["bindings"]["mute"].as_str()
            && list(&self.routes)
                .iter()
                .any(|other| other["id"] != route["id"] && other["bindings"]["mute"] == binding)
        {
            self.message =
                "Mute is shared across routes. Edit the preset parameter instead.".into();
            return None;
        }
        let data = &self.status["data"];
        let mut args = json!({"id":route["id"], "set":{"mute":route["mute"] != true},
            "inventory_generation":data["inventory_generation"].as_u64()?});
        if let Some(generation) = data["snapshot"]["selection_generation"].as_u64() {
            args["selection_generation"] = json!(generation);
        }
        Some(args)
    }
    fn reload_ready(&mut self) -> bool {
        let revision = &self.status["revision"];
        if (self.status["data"]["snapshot"]["override"] == true
            || self.status["data"]["has_draft"] == true)
            && self.confirm_reload.take().as_ref() != Some(revision)
        {
            self.confirm_reload = Some(revision.clone());
            self.message =
                "Reload discards manual routes and drafts. Press r again to reload.".into();
            return false;
        }
        true
    }
    fn name(&self, alias: &str) -> &str {
        let devices = list(&self.devices["all"]);
        let key = list(&self.status["data"]["graph"]["devices"])
            .iter()
            .find(|d| d["name"] == alias)
            .map_or(alias, |d| text(&d["device"]));
        let id = key.strip_prefix("id:").unwrap_or(key);
        let Some(device) = devices.iter().find(|d| d["id"] == id) else {
            return "";
        };
        let group = devices
            .iter()
            .find(|d| d["id"] == device["groupId"])
            .unwrap_or(device);
        text(&group["name"])
    }
    fn label(&self, alias: &str) -> String {
        let n = self.name(alias);
        if n.is_empty() { alias.into() } else { n.into() }
    }
    fn rows(&self, levels: &Value, width: usize) -> Vec<(Color, String)> {
        let mut rows = vec![];
        let s = &self.status["data"];
        let col = (width.saturating_sub(17) / 2).max(8);
        let entries = list(&levels["meters"]);
        // For four stereo routes or fewer, scanning avoids an allocation
        // and is at least as fast as indexing every meter.
        let meters = (entries.len() > 16 && list(&self.routes).len() > 4).then(|| {
            let mut index = HashMap::with_capacity(entries.len());
            for m in entries {
                let key = (text(&m["alias"]), text(&m["side"]), m["channel"].as_u64());
                index.entry(key).or_insert(m);
            }
            index
        });
        let meter = |alias: &str, side: &str, channel: &Value| {
            let m = match &meters {
                Some(index) => index.get(&(alias, side, channel.as_u64())).copied(),
                None => entries
                    .iter()
                    .find(|m| m["alias"] == alias && m["side"] == side && &m["channel"] == channel),
            }
            .unwrap_or(&Value::Null);
            format!(" {channel:>2} {}", bar(m, col.saturating_sub(10).min(42)))
        };
        for (i, r) in list(&self.routes).iter().enumerate() {
            let from = text(&r["from"]);
            let to = text(&r["to"]);
            let state = if r["mute"] == true { "MUTE" } else { "" };
            let color = if Some(i) == self.selected {
                Color::Cyan
            } else {
                Color::White
            };
            let marker = if Some(i) == self.selected { "▶" } else { " " };
            rows.push((
                color,
                format!(
                    "{marker} {} ──{:^9}──▶ {}",
                    fit(&self.label(from), col),
                    state,
                    fit(&self.label(to), col)
                ),
            ));
            let reason = text(&s["route_reasons"][i]["code"]);
            if !reason.is_empty() {
                rows.push((Color::Yellow, format!("  {} · {reason}", text(&r["id"]))));
            }
            for (a, b) in list(&r["from_channels"])
                .iter()
                .zip(list(&r["to_channels"]))
            {
                let l = meter(from, "input", a);
                let r = meter(to, "output", b);
                rows.push((
                    if l.contains("CLIP") || r.contains("CLIP") {
                        Color::Red
                    } else {
                        Color::Green
                    },
                    format!("  {}      ──▶      {}", fit(&l, col), r),
                ));
            }
        }
        if rows.is_empty() {
            rows.push((
                Color::Yellow,
                format!("  No routes  {}", text(&s["snapshot"]["reason"])),
            ));
        }
        for r in list(&s["snapshot"]["inactive"]) {
            rows.push((
                Color::Yellow,
                format!("  {} · {}", text(&r["id"]), text(&r["reason"])),
            ));
        }
        for warning in list(&s["runtime"]["warnings"]) {
            rows.push((Color::Yellow, text(warning).into()));
        }
        rows
    }
    fn draw(&mut self, levels: &Value) -> Result<()> {
        let (w, h) = terminal::size()?;
        let width = w.saturating_sub(1) as usize;
        let mut buf = Vec::new();
        let mut line = |y: u16, color: Color, label: &str| -> io::Result<()> {
            if y < h {
                queue!(buf, cursor::MoveTo(0, y), SetForegroundColor(color))?;
                write!(buf, "{}", fit(label, width))?;
            }
            Ok(())
        };
        let s = &self.status["data"];
        let e = &s["graph"]["engine"];
        let state = if s["paused"] == true {
            "OFF"
        } else {
            text(&s["runtime"]["state"])
        };
        line(
            0,
            Color::Cyan,
            &format!(
                " AudioRouter   {state}   {} / {}    {} Hz · {} fr   {}",
                text(&s["snapshot"]["preset"]),
                text(&s["snapshot"]["scene"]),
                e["sample_rate"],
                e["buffer_size"],
                text(&s["monitor"])
            ),
        )?;
        let rows = self.rows(levels, width);
        let size = h.saturating_sub(6) as usize;
        self.viewport = size;
        self.offset = self.offset.min(rows.len().saturating_sub(size));
        for y in 0..size {
            let row = rows.get(self.offset + y);
            line(
                1 + y as u16,
                row.map_or(Color::White, |r| r.0),
                row.map_or("", |r| &r.1),
            )?;
        }
        let t = &self.metrics["total"];
        line(
            h.saturating_sub(5),
            Color::DarkGrey,
            &format!(
                " Frames   dropped {}   starved {}   trimmed {}     xruns {} in / {} out",
                t["dropped"], t["starved"], t["trimmed"], t["input_xruns"], t["output_xruns"]
            ),
        )?;
        let log = list(&self.logs["events"])
            .last()
            .map_or("", |v| text(&v["message"]));
        line(h.saturating_sub(4), Color::DarkGrey, log)?;
        line(
            h.saturating_sub(3),
            Color::Yellow,
            if self.message.is_empty() {
                text(&s["error"])
            } else {
                &self.message
            },
        )?;
        line(
            h.saturating_sub(2),
            Color::White,
            " ↑↓ route   m mute   PgUp/Dn scroll   ^L reset peaks",
        )?;
        line(
            h.saturating_sub(1),
            Color::Cyan,
            " q close     p preset off/on    r reload",
        )?;
        queue!(buf, ResetColor)?;
        let mut out = io::stdout().lock();
        out.write_all(&buf)?;
        out.flush()?;
        Ok(())
    }
}
fn read(op: &str) -> Result<Value> {
    let reply = audiorouter::request(op, json!({}))?;
    ensure!(reply["ok"] == true, "{}", reply["error"]);
    Ok(reply)
}
struct Screen;
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            ResetColor,
            terminal::LeaveAlternateScreen,
            cursor::Show
        );
    }
}
pub fn run() -> Result<Value> {
    let mut v = View::default();
    terminal::enable_raw_mode()?;
    let _screen = Screen;
    execute!(io::stdout(), terminal::EnterAlternateScreen, cursor::Hide)?;
    let mut next = Instant::now();
    loop {
        let meters = read("meter.get")?;
        if meters["revision"] != v.status["revision"]
            || meters["inventory_generation"] != v.status["inventory_generation"]
            || Instant::now() >= next
        {
            let mut status = read("status")?;
            if status["inventory_generation"] != v.status["inventory_generation"] {
                let mut devices = read("device.list")?;
                if devices["inventory_generation"] != status["inventory_generation"] {
                    continue;
                }
                v.devices = devices["data"].take();
            }
            if status["revision"] != v.status["revision"]
                || status["inventory_generation"] != v.status["inventory_generation"]
            {
                // The effective snapshot contains the routes for this exact revision.
                let routes = status["data"]["snapshot"]["routes"].take();
                v.update_routes(routes, &status);
            }
            v.status = status;
            v.metrics = read("metrics")?["data"].take();
            v.logs = read("logs")?["data"].take();
            next = Instant::now() + Duration::from_secs(1);
        }
        v.draw(&meters["data"])?;
        if !event::poll(Duration::from_millis(75))? {
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind == event::KeyEventKind::Release {
            continue;
        }
        if key.code != KeyCode::Char('r') && v.confirm_reload.take().is_some() {
            v.message.clear();
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let mut args = json!({});
        let op = match key.code {
            KeyCode::Esc | KeyCode::Char('q') => break,
            KeyCode::Char('c') if ctrl => break,
            KeyCode::Char('l') if ctrl => "meter.reset",
            KeyCode::PageDown => {
                v.offset += 5;
                continue;
            }
            KeyCode::PageUp => {
                v.offset = v.offset.saturating_sub(5);
                continue;
            }
            KeyCode::Up | KeyCode::Down => {
                let down = key.code == KeyCode::Down;
                let len = list(&v.routes).len();
                v.selected = (len > 0).then(|| match v.selected {
                    Some(i) if down => (i + 1).min(len - 1),
                    Some(i) => i.saturating_sub(1),
                    None if down => 0,
                    None => len - 1,
                });
                v.message.clear();
                v.offset = v
                    .selected_row()
                    .unwrap_or(0)
                    .saturating_sub(usize::from(v.viewport > 1));
                continue;
            }
            KeyCode::Char('m') => {
                let Some(mute) = v.mute_args(key.kind) else {
                    continue;
                };
                args = mute;
                "route.set"
            }
            KeyCode::Char('r') if key.kind == event::KeyEventKind::Press && v.reload_ready() => {
                "config.reload"
            }
            KeyCode::Char('p') if key.kind != event::KeyEventKind::Press => continue,
            KeyCode::Char('p') if v.status["data"]["paused"] == true => "engine.resume",
            KeyCode::Char('p') => "engine.pause",
            _ => continue,
        };
        let msg = json!({"op":op,"args":args,"if_revision":v.status["revision"]});
        let reply = audiorouter::send(&msg)?;
        v.message = text(&reply["error"]["message"]).into();
        next = Instant::now();
    }
    Ok(Value::Null)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_follows_identity_and_reload_requires_same_revision() {
        let mut v = View::default();
        let row = |id: &str| json!({"id":id,"from":"mic","to":id});
        let mut s = json!({"revision":1,"data":{"snapshot":{"override":true}}});
        v.update_routes(json!([row("a"), row("b"), row("c")]), &s);
        v.selected = Some(1);
        v.update_routes(json!([row("b"), row("c")]), &s);
        assert_eq!(v.selected, Some(0));
        v.update_routes(json!([row("c")]), &s);
        assert_eq!(v.selected, None);
        v.status = s.clone();
        assert!(!v.reload_ready());
        s["revision"] = json!(2);
        v.status = s;
        assert!(!v.reload_ready());
        assert!(v.reload_ready());
    }
    #[test]
    fn mute_guards_the_displayed_inventory_and_selection_and_ignores_repeat() {
        let mut view = View {
            routes: json!([{"id":"bus","mute":false}]),
            selected: Some(0),
            viewport: 5,
            status: json!({"data":{"inventory_generation":7,"snapshot":{"selection_generation":4}}}),
            ..Default::default()
        };
        assert_eq!(
            view.mute_args(event::KeyEventKind::Press),
            Some(json!({
                "id":"bus","set":{"mute":true},"inventory_generation":7,"selection_generation":4
            }))
        );
        assert!(view.mute_args(event::KeyEventKind::Repeat).is_none());
        view.offset = 5;
        assert!(view.mute_args(event::KeyEventKind::Press).is_none());
        assert!(view.message.contains("off screen"));
        view.offset = 0;
        view.routes =
            json!([{"id":"a","bindings":{"mute":"both"}},{"id":"b","bindings":{"mute":"both"}}]);
        assert!(view.mute_args(event::KeyEventKind::Press).is_none());
        assert!(view.message.contains("shared"));
        view.selected = None;
        assert!(view.mute_args(event::KeyEventKind::Press).is_none());
    }
    #[test]
    fn physical_labels_keep_directional_meters_and_escape_control_chars() {
        let v = View {
            devices: json!({"all":[{"id":"mic","name":"Kraken","groupId":"mic"},{"id":"speaker","name":"USB output","groupId":"mic"}]}),
            routes: json!([{"from":"mic","to":"speaker","from_channels":[1],"to_channels":[1]}]),
            ..Default::default()
        };
        let levels = json!({"meters":[{"alias":"mic","channel":1,"side":"input","peak":1.0},{"alias":"speaker","channel":1,"side":"output","peak":0.0}]});
        let rows = v.rows(&levels, 80);
        assert_eq!(rows[0].1.matches("Kraken").count(), 2);
        assert!(rows[1].1.contains("█") && rows[1].1.contains("░"));
        let mut many = v;
        many.routes = json!(vec![many.routes[0].clone(); 6]);
        let mut indexed = levels.clone();
        indexed["meters"]
            .as_array_mut()
            .unwrap()
            .extend((0..20).map(|i| json!({"alias":"mic","side":"output","channel":i,"peak":0.0})));
        many.status = json!({"data":{"route_reasons":[{"code":"unavailable"}]}});
        many.selected = Some(4);
        assert_eq!(many.selected_row(), Some(9));
        assert!(many.rows(&levels, 80)[9].1.starts_with('▶'));
        assert_eq!(many.rows(&levels, 80), many.rows(&indexed, 80));
        assert_eq!(fit("声\x1b\n音", 3), "声 ");
    }
}
