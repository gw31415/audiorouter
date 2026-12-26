//! The grant names one selector and its owned mix sink. The transient
//! aggregate device is private to the daemon and is never a policy endpoint.
use crate::{app_tap::Tap, config::Config, preset_virtuals::Publication};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub const SOURCE: &str = "app:selected";
pub const PRIVATE_PREFIX: &str = "dev.amas.audiorouter.tap.";

// Only internal plans use these aliases. Tying them to the aggregate UID
// keeps surviving inputs stable even when the first app leaves the mix.
pub fn private_uid(alias: &str) -> Option<&str> {
    alias
        .strip_prefix("app:")
        .filter(|uid| uid.starts_with(PRIVATE_PREFIX))
}

pub fn expand(config: &mut Config, inputs: &[String]) -> Result<()> {
    ensure!(!inputs.is_empty(), "missing application input");
    let index = config
        .routes
        .iter()
        .position(|r| r.from == SOURCE)
        .context("application route missing")?;
    let route = config.routes.remove(index);
    let device = config
        .devices
        .iter()
        .position(|d| d.name == SOURCE)
        .context("application source missing")?;
    let template = config.devices.remove(device);
    let mut routes = Vec::with_capacity(inputs.len());
    for uid in inputs {
        ensure!(uid.starts_with(PRIVATE_PREFIX), "invalid application input");
        let name = format!("app:{uid}");
        ensure!(
            !config.devices.iter().any(|d| d.name == name),
            "duplicate application input"
        );
        config.devices.push(crate::config::DeviceConfig {
            name: name.clone(),
            device: format!("id:coreaudio:{uid}"),
            limiter: template.limiter,
        });
        let mut next = route.clone();
        next.from = name;
        routes.push(next);
    }
    config.routes.splice(index..index, routes);
    Ok(())
}

pub fn selection(
    snapshot: &Value,
    config: &Config,
    published: &Publication,
) -> Result<Vec<String>> {
    let capture = &snapshot["app_capture"];
    let binding = capture["binding"]
        .as_str()
        .context("missing application selection")?;
    let ids = &capture["bundle_ids"];
    ensure!(
        capture["alias"] == SOURCE
            && snapshot["params"][binding] == *ids
            && snapshot["form"]
                .as_array()
                .is_some_and(|fields| fields.iter().any(|f| f["type"] == "multiselect"
                    && f["id"] == binding
                    && f["value"] == *ids
                    && (f["source"] == "live" || f["source"] == "scene"))),
        "application capture must match the selected applications"
    );
    let selected: Vec<String> = serde_json::from_value(ids.clone())?;
    ensure!(
        !selected.is_empty() && selected.iter().all(|id| !id.trim().is_empty()),
        "no applications selected"
    );
    mix_uid(config, published)?;
    Ok(selected)
}

pub fn mix_uid<'a>(config: &Config, published: &'a Publication) -> Result<&'a str> {
    let mut candidates = config.routes.iter().filter(|r| r.from == SOURCE);
    let route = candidates.next().context("missing application route")?;
    ensure!(
        candidates.next().is_none()
            && !crate::validate::system_endpoint(&route.to)
            && !published.unavailable(&route.to)
            && config.virtual_devices.iter().any(|v| v.name == route.to)
            && !config
                .devices
                .iter()
                .any(|d| (d.name == route.to || d.name == SOURCE) && d.device != d.name),
        "application capture requires a single owned virtual mix input"
    );
    published
        .ids
        .get(&route.to)
        .map(String::as_str)
        .context("missing owned mix")
}

pub fn filter_options(apps: &mut Value, readers: &[String]) {
    if let Some(rows) = apps.as_array_mut() {
        rows.retain(|row| !readers.iter().any(|id| row["id"] == *id));
    }
}

// Use the normal live binding so closing the call cannot silently restore
// capture. The saved scene and any unrelated, temporarily closed apps survive.
pub fn removal(snapshot: &Value, readers: &[String]) -> Option<Value> {
    let capture = &snapshot["app_capture"];
    let binding = capture["binding"].as_str()?;
    let ids = capture["bundle_ids"].as_array()?;
    let keep: Vec<_> = ids
        .iter()
        .filter(|id| !readers.iter().any(|r| **id == *r))
        .collect();
    (keep.len() < ids.len()).then(|| json!({"id":binding,"value":keep}))
}

pub struct Capture {
    mix_uid: String,
    tap: Tap,
    selected: Vec<String>,
    pub inputs: Vec<String>,
    blocked: Vec<String>,
    pub status: Value,
}
impl Capture {
    pub fn new() -> Self {
        Self {
            mix_uid: String::new(),
            tap: Tap::new(),
            selected: vec![],
            inputs: vec![],
            blocked: vec![],
            status: Value::Null,
        }
    }
    pub fn waiting(&self) -> bool {
        !self.selected.is_empty() && self.inputs.is_empty()
    }
    pub fn stop(&mut self) {
        if !self.selected.is_empty()
            && let Err(e) = self.tap.set(&[], "")
        {
            tracing::warn!("release application tap: {e:#}");
        }
        self.selected.clear();
        self.blocked.clear();
        self.inputs.clear();
        self.status = Value::Null;
    }
    pub fn blocked(&self) -> &[String] {
        &self.blocked
    }
    pub fn select(&mut self, selected: Vec<String>, mix_uid: &str) {
        if self.selected != selected || self.mix_uid != mix_uid {
            self.mix_uid = mix_uid.into();
            self.selected = selected;
            self.poll();
        }
    }
    pub fn poll(&mut self) -> bool {
        if self.selected.is_empty() {
            return false;
        }
        let result = self
            .tap
            .set(&self.selected, &self.mix_uid)
            .map(|_| self.tap.inputs());
        let changed = self.blocked != self.tap.blocked();
        self.blocked = self.tap.blocked().to_vec();
        self.update(result) || changed
    }
    fn update(&mut self, result: Result<Vec<String>>) -> bool {
        let previous = std::mem::take(&mut self.inputs);
        let old = std::mem::take(&mut self.status);
        self.status = match result {
            Ok(inputs) if inputs.is_empty() => {
                json!({"code":"app_pending","message":"選択したアプリの再生を待っています"})
            }
            Ok(inputs) if inputs.iter().all(|uid| uid.starts_with(PRIVATE_PREFIX)) => {
                self.inputs = inputs;
                json!({"code":"active"})
            }
            Ok(_) => {
                json!({"code":"app_unavailable","message":"アプリ音声の入力を確認できません"})
            }
            Err(e) => {
                json!({"code":"app_unavailable","message":format!("アプリ音声を取得できません: {e:#}")})
            }
        };
        self.status["bundle_ids"] = json!(self.selected);
        self.inputs != previous || self.status != old
    }
    pub fn failed(&mut self, e: &anyhow::Error) {
        // Do not keep a private aggregate recording after a failed open.
        // The next slow poll can retry the same approved selection.
        if let Err(err) = self.tap.set(&[], "") {
            tracing::warn!("release failed application tap: {err:#}");
        }
        self.inputs.clear();
        self.status = json!({"code":"app_unavailable","bundle_ids":self.selected,"message":format!("アプリ音声を接続できません: {e:#}")});
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_inputs_keep_identity_and_route_controls_when_another_leaves() {
        let base: Config = serde_json::from_value(json!({
            "devices":[{"name":SOURCE,"device":SOURCE}],
            "routes":[{"from":SOURCE,"to":"Mix","from_channels":[1,2],"to_channels":[1,2],"gain_db":-6.0,"mute":true}]
        })).unwrap();
        let inputs = vec![format!("{PRIVATE_PREFIX}a"), format!("{PRIVATE_PREFIX}b")];
        let mut both = base.clone();
        expand(&mut both, &inputs).unwrap();
        let mut one = base.clone();
        expand(&mut one, &inputs[1..]).unwrap();
        assert_eq!(private_uid(&one.routes[0].from), Some(inputs[1].as_str()));
        assert_eq!(json!(one.routes[0]), json!(both.routes[1]));
        assert_eq!(json!(one.devices[0]), json!(both.devices[1]));
        assert!(one.routes[0].mute);
        assert_eq!(one.routes[0].gain_db, -6.0);
        assert!(expand(&mut base.clone(), &["global".into()]).is_err());
        assert!(expand(&mut base.clone(), &[]).is_err());
    }

    #[test]
    fn remove_only_mix_readers_from_options_and_active_scene() {
        let mut options = json!([{"id":"call"},{"id":"player"}]);
        let readers = vec!["call".into()];
        filter_options(&mut options, &readers);
        assert_eq!(options, json!([{"id":"player"}]));
        let mut s =
            json!({"app_capture":{"binding":"sources","bundle_ids":["call","closed","player"]}});
        assert_eq!(
            removal(&s, &readers),
            Some(json!({"id":"sources","value":["closed","player"]}))
        );
        s["app_capture"]["bundle_ids"] = json!(["call"]);
        assert_eq!(
            removal(&s, &readers),
            Some(json!({"id":"sources","value":[]}))
        );
        s["app_capture"]["bundle_ids"] = json!([]);
        assert_eq!(removal(&s, &readers), None);
    }

    #[test]
    fn selected_apps_must_match_live_form_and_owned_mix() {
        let mut snap = json!({
            "app_capture":{"binding":"apps","bundle_ids":["example.player","example.game"],"alias":SOURCE},
            "params":{"apps":["example.player","example.game"]},
            "form":[{"type":"multiselect","id":"apps","source":"live","value":["example.player","example.game"]}],
        });
        let mut config: Config = serde_json::from_value(json!({
            "virtual_devices":[{"name":"Mix","channels":2}],
            "routes":[{"from":SOURCE,"to":"Mix","from_channels":[1,2],"to_channels":[1,2]}]
        }))
        .unwrap();
        let mut published = Publication::default();
        assert!(selection(&snap, &config, &published).is_err());
        published.ids.insert("Mix".into(), "uid".into());
        assert_eq!(
            selection(&snap, &config, &published).unwrap(),
            ["example.player", "example.game"]
        );
        snap["form"][0]["source"] = json!("default");
        assert!(selection(&snap, &config, &published).is_err());
        snap["form"][0]["source"] = json!("scene");
        snap["app_capture"]["bundle_ids"] = json!(["unselected"]);
        assert!(selection(&snap, &config, &published).is_err());
        snap["app_capture"]["bundle_ids"] = snap["params"]["apps"].clone();
        config.routes.push(config.routes[0].clone());
        assert!(selection(&snap, &config, &published).is_err());
    }

    #[test]
    fn pending_capture_retains_selection_until_stopped() {
        let mut capture = Capture::new();
        capture.selected = vec!["example.player".into()];
        capture.update(Ok(vec![format!("{PRIVATE_PREFIX}1")]));
        assert!(!capture.waiting());
        capture.update(Ok(vec![]));
        assert!(capture.waiting());
        assert_eq!(capture.status["code"], "app_pending");
        assert_eq!(capture.status["bundle_ids"], json!(["example.player"]));
        capture.update(Ok(vec![format!("{PRIVATE_PREFIX}2")]));
        assert!(!capture.waiting());
        assert_eq!(capture.status["code"], "active");
        capture.stop();
        assert!(!capture.waiting());
        assert!(capture.status.is_null());
    }

    #[test]
    fn unavailable_tap_cannot_fall_back_to_previous_or_ambient_source() {
        let mut capture = Capture::new();
        let first = format!("{PRIVATE_PREFIX}123");
        assert!(capture.update(Ok(vec![first.clone()])));
        assert_eq!(capture.inputs, [first.clone()]);
        assert!(!capture.update(Ok(vec![first.clone()])));
        assert!(capture.update(Ok(vec![])));
        assert!(capture.inputs.is_empty());
        assert!(capture.update(Ok(vec!["global".to_owned()])));
        assert!(capture.inputs.is_empty());
        capture.update(Ok(vec![first]));
        assert!(capture.update(Err(anyhow::anyhow!("permission denied"))));
        assert!(capture.inputs.is_empty());
        assert_eq!(capture.status["code"], "app_unavailable");
    }
}
