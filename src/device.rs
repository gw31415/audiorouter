//! Common device capabilities used by the policy runtime and dashboard.
//! A device has one identity. Its processing and publication roles compose.
use serde_json::{Value, json};
#[derive(Clone, Debug)]
pub struct Device {
    pub kind: &'static str,
    pub title: &'static str,
    pub symbol: &'static str,
    traits: Vec<&'static str>,
    settings: Vec<&'static str>,
}
impl Device {
    fn base(kind: &'static str, title: &'static str, symbol: &'static str) -> Self {
        Self {
            kind,
            title,
            symbol,
            traits: vec!["Device"],
            settings: vec![],
        }
    }
    fn mix(mut self, t: &'static str, ui: &'static str) -> Self {
        self.traits.push(t);
        if !ui.is_empty() && !self.settings.contains(&ui) {
            self.settings.push(ui);
        }
        self
    }
    pub fn has(&self, t: &str) -> bool {
        self.traits.contains(&t)
    }
    pub fn visibility(mut self, published: bool) -> Self {
        self.traits
            .retain(|t| !matches!(*t, "Published" | "Internal"));
        self.mix(if published { "Published" } else { "Internal" }, "")
    }
    pub fn physical() -> Self {
        Self::base("hardware", "オーディオデバイス", "hardware")
            .mix("Physical", "routing")
            .visibility(true)
    }
    pub fn provider() -> Self {
        Self::base("provider", "仮想デバイス", "hardware")
            .mix("Virtual", "provider")
            .visibility(true)
    }
    pub fn mixer() -> Self {
        Self::base("virtual", "仮想ミキサー", "mix")
            .mix("Virtual", "provider")
            .mix("Mixer", "")
            .visibility(true)
    }
    pub fn processor(instance: &Value) -> Self {
        // A legacy audio endpoint and a patch instance share one parameter profile.
        if instance["uid"] == "Koe_UID"
            || instance["bindings"]["pitch"].is_string()
            || instance["bindings"]["formant"].is_string()
        {
            Self::processing("koe")
                .unwrap()
                .mix("Provider", "provider")
                .visibility(true)
        } else {
            Self::provider().mix("Effect", "parameters")
        }
    }
    pub fn provided(provider: &str, uid: &str, values: &Value) -> Self {
        match provider {
            "dev.amas.virtualmix" => Self::mixer().visibility(values["published"] != false),
            "dev.amas.appcapture" => Self::base("capture", "アプリ音声", "capture")
                .mix("Virtual", "provider")
                .mix("Source", "")
                .visibility(true),
            "dev.amas.koe" => Self::processor(&json!({"uid":uid})),
            "" => Self::physical(),
            _ => Self::provider(),
        }
    }
    pub const PROCESSING: [&'static str; 5] = ["gain", "denoise", "koe", "mix", "nested"];
    pub fn processing(kind: &str) -> Option<Self> {
        let d = match kind {
            "gain" => Self::base("gain", "Gain", "gain").mix("Effect", "parameters"),
            "denoise" => Self::base("denoise", "ノイズ除去", "denoise").mix("Effect", "parameters"),
            "koe" => Self::base("koe", "Koe", "fx").mix("Effect", "parameters"),
            "mix" => Self::base("mix", "仮想ミキサー", "mix").mix("Mixer", "routing"),
            "nested" => Self::base("nested", "複合デバイス", "group").mix("Composite", "patchbay"),
            _ => return None,
        };
        Some(
            d.mix("Through", "")
                .mix("Virtual", "publication")
                .visibility(false),
        )
    }
    pub fn can_insert(&self) -> bool {
        self.has("Through")
    }
    pub fn node(n: &crate::composite::Node) -> Self {
        let kind = if n.composite.is_some() {
            "nested"
        } else if n.plugin.is_some() {
            "koe"
        } else if n.builtin.as_deref() == Some("denoise") {
            "denoise"
        } else if n.gain_db.is_some() {
            "gain"
        } else {
            "mix"
        };
        let mut d = Self::processing(kind).unwrap();
        if let Some(child) = &n.composite {
            if child.nodes.iter().any(|c| Self::node(c).has("Effect")) {
                d = d.mix("Effect", "");
            }
            if !child.controls.is_empty() {
                d = d.mix("Parameterized", "parameters");
            }
        }
        d
    }
    pub fn settings(&self) -> &[&'static str] {
        &self.settings
    }
    /// Numeric components in card order. Bounds and values come from each instance.
    pub fn quick_settings(&self) -> &'static [&'static str] {
        match self.kind {
            "gain" => &["gain"],
            "denoise" => &["reduction"],
            "koe" => &["pitch", "formant"],
            _ => &[],
        }
    }
    pub fn descriptor(&self) -> Value {
        json!({"kind":self.kind,"managed":self.has("Through") || matches!(self.kind,"capture"|"virtual"),"title":self.title,"symbol":self.symbol,"traits":self.traits,"settings":self.settings,"quick":self.quick_settings()})
    }
    pub fn classes() -> Value {
        let mut classes = json!({});
        for (role, ui) in [
            ("Physical", "routing"),
            ("Virtual", "provider"),
            ("Effect", "parameters"),
            ("Composite", "patchbay"),
            ("Through", ""),
            ("Published", ""),
            ("Internal", ""),
        ] {
            classes[role] = Self::base(role, role, "").mix(role, ui).descriptor();
        }
        for d in [
            Self::physical(),
            Self::provider(),
            Self::mixer(),
            Self::provided("dev.amas.appcapture", "", &Value::Null),
        ]
        .into_iter()
        .chain(Self::PROCESSING.into_iter().filter_map(Self::processing))
        {
            classes[d.kind] = d.descriptor();
        }
        classes
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn publication_composes_without_replacing_the_editor() {
        let private = Device::processing("nested").unwrap();
        let public = private.clone().visibility(true);
        for role in ["Device", "Composite", "Virtual", "Published"] {
            assert!(public.has(role));
        }
        assert!(!public.has("Internal"));
        assert!(private.has("Internal"));
        assert_eq!(private.settings(), public.settings());
    }
}
