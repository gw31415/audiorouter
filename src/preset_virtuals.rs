//! A separate HAL owner for the selected policy. Its identity file survives
//! deactivation, but the published set is derived only from the current plan.
use crate::{
    config::{Config, VirtualDeviceConfig},
    validate::validate_config,
    virtual_devices::{self, Registry},
};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};

#[derive(Default, PartialEq, Eq)]
pub struct Layout {
    rate: u32,
    devices: Vec<VirtualDeviceConfig>,
}

impl Layout {
    pub fn selected(snapshot: &Value, config: &Config) -> Result<Self> {
        let Some(value) = snapshot.get("preset_virtuals") else {
            return Ok(Self::default());
        };
        let devices: Vec<VirtualDeviceConfig> = serde_json::from_value(value.clone())?;
        ensure!(
            devices.iter().all(|v| config.virtual_devices.contains(v)),
            "preset virtual missing from graph"
        );
        Ok(if devices.is_empty() {
            Self::default()
        } else {
            Self {
                rate: config.engine.sample_rate,
                devices,
            }
        })
    }
}

#[derive(Default)]
pub struct Publication {
    layout: Layout,
    pub ids: BTreeMap<String, String>,
    unavailable: Vec<String>,
    pending: bool,
}

impl Publication {
    // Reconcile a previous session directly with the selected policy. An
    // intervening empty publication could disconnect the user's default mic.
    pub fn startup(dir: &Path) -> Self {
        Self {
            pending: dir.join("preset-virtual-registry.json").exists(),
            ..Self::default()
        }
    }
    pub fn unavailable(&self, name: &str) -> bool {
        self.unavailable.iter().any(|s| s == name)
    }
    pub fn matches(&self, layout: &Layout) -> bool {
        !self.pending && &self.layout == layout
    }
    pub fn publish(&mut self, dir: &Path, layout: Layout) -> Result<()> {
        // Never fall back to a same-name device after a rejected publication.
        self.pending = true;
        self.unavailable = layout.devices.iter().map(|v| v.name.clone()).collect();
        let path = dir.join("preset-virtual-registry.json");
        let mut registry: Registry = if path.try_exists()? {
            serde_json::from_slice(&fs::read(&path)?)?
        } else {
            if layout.devices.is_empty() {
                ensure!(self.ids.is_empty(), "preset virtual registry missing");
                self.pending = false;
                return Ok(());
            }
            Registry::default()
        };
        let plan = validate_config(Config {
            engine: crate::config::EngineConfig {
                sample_rate: if layout.devices.is_empty() {
                    crate::config::DEFAULT_SAMPLE_RATE
                } else {
                    layout.rate
                },
                ..Default::default()
            },
            devices: vec![],
            routes: vec![],
            virtual_devices: layout.devices.clone(),
        })
        .map_err(|e| anyhow::anyhow!(e.join("; ")))?;
        let mut ids = BTreeMap::new();
        if !layout.devices.is_empty() {
            registry.reserve(layout.devices.iter().map(|v| v.name.clone()))?;
            for v in &layout.devices {
                ids.insert(v.name.clone(), registry.device_uid(&v.name)?);
            }
            // Save the owner before touching HAL, including on first use.
            crate::daemon::atomic(&path, &serde_json::to_vec(&registry)?)?;
        }
        virtual_devices::begin(&registry, &plan)?.commit();
        self.pending = false;
        self.unavailable.clear();
        self.layout = layout;
        self.ids = ids;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejected_publication_reserves_names_without_changing_static_devices() {
        let state = tempfile::tempdir().unwrap();
        fs::write(
            state.path().join("preset-virtual-registry.json"),
            b"invalid",
        )
        .unwrap();
        let snapshot = json!({"preset_virtuals":[{"name":"transient","channels":2}]});
        let config: Config = serde_json::from_value(json!({"virtual_devices":[
            {"name":"persistent","channels":2},{"name":"transient","channels":2}
        ]}))
        .unwrap();
        let layout = Layout::selected(&snapshot, &config).unwrap();
        assert_eq!(layout.devices.len(), 1);
        let mut publication = Publication::default();
        // Invalid registry fails before any driver access.
        assert!(publication.publish(state.path(), layout).is_err());
        assert!(publication.unavailable("transient"));
        assert!(!publication.unavailable("persistent"));
        assert!(!publication.matches(&Layout::selected(&snapshot, &config).unwrap()));
        assert!(!state.path().join("virtual.toml").exists());
        assert!(!state.path().join("virtual-registry.json").exists());
    }
}
