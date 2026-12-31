//! Shared schema for the portable virtual.toml registry.
use audiorouter_core::config::{EngineConfig, VirtualDeviceConfig};
use serde::{Deserialize, Serialize};
#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct File {
    #[serde(default)]
    pub engine: EngineConfig,
    #[serde(default)]
    pub virtual_devices: Vec<Entry>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    #[serde(default)]
    pub limiter: bool,
    #[serde(flatten)]
    pub device: VirtualDeviceConfig,
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.trim() == id
        && id.len() <= 127
        && !id.chars().any(char::is_control)
        && !id.starts_with("id:")
        && !matches!(id, "system:input" | "system:output")
}
