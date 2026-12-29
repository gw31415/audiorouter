//! Pure config validation and device role inference.
//!
//! This module does not touch CPAL. All validation here is about internal
//! config consistency — device aliases, channel numbers, route references,
//! and role/channel-count inference.

use std::collections::HashMap;

use serde::Serialize;

use crate::config::{Config, DeviceConfig, RouteConfig};

/// A device with its inferred input/output roles and required channel counts.
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedDeviceRole {
    pub name: String,
    pub device: String,
    pub limiter: bool,
    pub needs_input: bool,
    pub needs_output: bool,
    pub required_input_channels: usize,
    pub required_output_channels: usize,
}

/// A route that has passed pure validation.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ValidatedRoute {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub composite: Option<Box<crate::composite::Instance>>,
    pub from: String,
    pub to: String,
    pub from_channels: Vec<usize>,
    pub to_channels: Vec<usize>,
    pub nodes: Vec<crate::composite::Node>,
    pub mute: bool,
}

/// The output of successful validation.
#[derive(Debug, Clone, Serialize)]
pub struct ValidatedConfig {
    pub config: Config,
    pub devices: Vec<ResolvedDeviceRole>,
    pub routes: Vec<ValidatedRoute>,
    pub warnings: Vec<String>,
}

impl ValidatedConfig {
    /// Returns the resolved device role for the given alias.
    pub fn device_by_name(&self, name: &str) -> Option<&ResolvedDeviceRole> {
        self.devices.iter().find(|d| d.name == name)
    }
}

/// Logical defaults are endpoint selectors, never display names for loopbacks.
pub fn system_endpoint(name: &str) -> bool {
    matches!(
        name.strip_prefix("id:").unwrap_or(name),
        "system:input" | "system:output"
    )
}

/// Run pure config validation, returning a [`ValidatedConfig`] or a list of
/// error messages.
///
/// This function does not touch CPAL. It validates internal consistency only.
pub fn validate_config(config: Config) -> Result<ValidatedConfig, Vec<String>> {
    for d in &config.devices {
        if system_endpoint(&d.name)
            && d.name.strip_prefix("id:").unwrap_or(&d.name)
                != d.device.strip_prefix("id:").unwrap_or(&d.device)
        {
            return Err(vec![format!(
                "cannot rebind reserved system endpoint {:?}",
                d.name
            )]);
        }
    }
    for alias in config.output_fx.keys() {
        if !config.routes.iter().any(|r| &r.to == alias) {
            return Err(vec![format!("output_fx {alias:?} has no incoming route")]);
        }
    }
    validate_pinned_config(config)
}

/// Internal engine plans retain logical aliases after the daemon pins their
/// physical IDs. External configuration must enter through validate_config.
pub fn validate_pinned_config(mut config: Config) -> Result<ValidatedConfig, Vec<String>> {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    // --- engine ---
    if config.engine.sample_rate == 0 {
        errors.push("engine.sample_rate must be positive".to_string());
    }
    if config.engine.buffer_size == 0 {
        errors.push("engine.buffer_size must be positive".to_string());
    }

    let mut virtual_channels = HashMap::new();
    if config.virtual_devices.len() > 32 {
        errors.push("virtual_devices supports at most 32 devices".into());
    }
    if !config.virtual_devices.is_empty() && !config.engine.sample_rate_in_recommended_range() {
        errors.push("virtual_devices requires engine.sample_rate of 44100 or 48000".into());
    }
    for (i, device) in config.virtual_devices.iter().enumerate() {
        let name = device.name.as_str();
        if system_endpoint(name) {
            errors.push(format!(
                "virtual_devices[{i}] shadows reserved system endpoint {name:?}"
            ));
        }
        if name.is_empty()
            || name.len() > 127
            || name.trim() != name
            || name.contains(char::is_control)
        {
            errors.push(format!("virtual_devices[{i}].name must be 1–127 UTF-8 bytes without surrounding whitespace or control characters"));
        }
        if !(1..=16).contains(&device.channels) {
            errors.push(format!(
                "virtual_devices[{i}].channels must be between 1 and 16"
            ));
        }
        if virtual_channels
            .insert(name, usize::from(device.channels))
            .is_some()
        {
            errors.push(format!("duplicate virtual device name {name:?}"));
        }
    }

    add_implicit_route_devices(&mut config.devices, &config.routes);

    let mut name_map: HashMap<&str, &DeviceConfig> = HashMap::new();
    for dev in &config.devices {
        if dev.name != dev.device && virtual_channels.contains_key(dev.name.as_str()) {
            errors.push(format!(
                "device alias {:?} shadows a virtual device",
                dev.name
            ));
        }
        if dev.name.is_empty() {
            errors.push("device name must be non-empty".to_string());
        }
        if dev.device.is_empty() {
            errors.push(format!(
                "device \"{}\" has an empty 'device' field (audio device name)",
                dev.name
            ));
        }
        if let Some(_existing) = name_map.get(dev.name.as_str()) {
            errors.push(format!(
                "duplicate device name \"{}\"; names must be unique",
                dev.name
            ));
        } else {
            name_map.insert(dev.name.as_str(), dev);
        }
    }

    // --- routes ---
    for (i, route) in config.routes.iter().enumerate() {
        validate_route(i, route, &name_map, &mut errors);
        for (field, alias, channels) in [
            ("from", &route.from, &route.from_channels),
            ("to", &route.to, &route.to_channels),
        ] {
            if let Some(device) = name_map.get(alias.as_str())
                && let Some(&limit) = virtual_channels.get(device.device.as_str())
                && channels.iter().any(|&ch| ch > limit)
            {
                errors.push(format!("route[{i}].{field}_channels exceeds the {limit} channels of virtual device {:?}", device.device));
            }
        }
        if route.from != route.to
            && let (Some(from), Some(to)) = (
                name_map.get(route.from.as_str()),
                name_map.get(route.to.as_str()),
            )
            && from.device == to.device
            && virtual_channels.contains_key(from.device.as_str())
        {
            errors.push(format!(
                "route[{i}] connects virtual device {:?} to itself through aliases",
                from.device
            ));
        }
    }

    let mut instances = HashMap::new();
    for (i, r) in config.routes.iter().enumerate() {
        if let Some(fx) = r.composite.as_deref() {
            if config.engine.sample_rate != crate::composite::RATE
                || r.from_channels.iter().any(|c| *c != 1)
            {
                errors.push(format!("route[{i}] needs 48 kHz mono input"));
            }
            if let Some((from, old)) = instances.insert(&fx.id, (&r.from, fx)) {
                if from != &r.from || old != fx {
                    errors.push(format!("route[{i}] conflicting instance {}", fx.id))
                }
            } else if let Err(err) = fx.compile() {
                errors.push(format!("route[{i}] {err}"))
            }
        }
    }
    // Check both configuration aliases and the pinned physical endpoints.
    // An old editor adding a parallel cable must not expose the original
    // signal on a destination already receiving this input through FX.
    if !instances.is_empty() {
        let mut endpoints = HashMap::new();
        for r in &config.routes {
            if let (Some(src), Some(dst)) =
                (name_map.get(r.from.as_str()), name_map.get(r.to.as_str()))
            {
                let wet = r.composite.is_some();
                if endpoints
                    .insert((&src.device, &dst.device), wet)
                    .is_some_and(|old| old != wet)
                {
                    errors.push(format!("conflict: raw and processed routes share {} → {}; use a Mix inside the definition",r.from,r.to));
                }
            }
        }
    }
    // Reduced engine plans may temporarily omit all routes for an unavailable sink.
    config
        .output_fx
        .retain(|alias, _| config.routes.iter().any(|r| &r.to == alias));
    let mut output_ids = std::collections::HashSet::new();
    for (alias, fx) in &config.output_fx {
        if config.engine.sample_rate != crate::composite::RATE {
            errors.push(format!("output_fx {alias:?} requires 48 kHz"));
        }
        if instances.contains_key(&fx.id) || !output_ids.insert(&fx.id) {
            errors.push(format!("output_fx {alias:?} needs a distinct instance ID"));
        }
        if let Err(err) = fx.compile() {
            errors.push(format!("output_fx {alias:?}: {err}"))
        }
        // Every contributor to this physical output must pass through the same sum.
        if let Some(d) = name_map.get(alias.as_str())
            && config.routes.iter().any(|r| {
                r.to != *alias
                    && name_map
                        .get(r.to.as_str())
                        .is_some_and(|other| other.device == d.device)
            })
        {
            errors.push(format!(
                "output_fx {alias:?} shares a destination with another alias"
            ));
        }
    }
    // Return early if there are structural errors.
    if !errors.is_empty() {
        return Err(errors);
    }

    // --- role inference ---
    let mut roles: HashMap<String, ResolvedDeviceRole> = config
        .devices
        .iter()
        .map(|d| {
            (
                d.name.clone(),
                ResolvedDeviceRole {
                    name: d.name.clone(),
                    device: d.device.clone(),
                    limiter: d.limiter,
                    needs_input: false,
                    needs_output: false,
                    required_input_channels: 0,
                    required_output_channels: 0,
                },
            )
        })
        .collect();

    for route in &config.routes {
        if let Some(role) = roles.get_mut(&route.from) {
            role.needs_input = true;
            for &ch in &route.from_channels {
                if ch > role.required_input_channels {
                    role.required_input_channels = ch;
                }
            }
        }
        if let Some(role) = roles.get_mut(&route.to) {
            role.needs_output = true;
            for &ch in &route.to_channels {
                if ch > role.required_output_channels {
                    role.required_output_channels = ch;
                }
            }
        }
    }

    // --- warnings ---
    if !config.engine.sample_rate_in_recommended_range() {
        warnings.push(format!(
            "engine.sample_rate {} is outside the recommended range (44100 or 48000)",
            config.engine.sample_rate
        ));
    }
    if config.engine.buffer_size > 2048 {
        warnings.push(format!(
            "engine.buffer_size {} exceeds 2048 frames and may increase latency",
            config.engine.buffer_size
        ));
    }

    let devices: Vec<ResolvedDeviceRole> = config
        .devices
        .iter()
        .map(|d| roles.get(&d.name).cloned().unwrap())
        .collect();

    let routes: Vec<ValidatedRoute> = config
        .routes
        .iter()
        .map(|r| ValidatedRoute {
            composite: r.composite.clone(),
            from: r.from.clone(),
            to: r.to.clone(),
            from_channels: r.from_channels.clone(),
            to_channels: r.to_channels.clone(),
            nodes: r.nodes.clone(),
            mute: r.mute,
        })
        .collect();

    Ok(ValidatedConfig {
        config,
        devices,
        routes,
        warnings,
    })
}

fn add_implicit_route_devices(devices: &mut Vec<DeviceConfig>, routes: &[RouteConfig]) {
    let mut known: std::collections::HashSet<String> =
        devices.iter().map(|device| device.name.clone()).collect();

    for route_device in routes.iter().flat_map(|route| [&route.from, &route.to]) {
        if known.insert(route_device.clone()) {
            devices.push(DeviceConfig {
                name: route_device.clone(),
                device: route_device.clone(),
                limiter: false,
            });
        }
    }
}

fn validate_route(
    i: usize,
    route: &RouteConfig,
    name_map: &HashMap<&str, &DeviceConfig>,
    errors: &mut Vec<String>,
) {
    let known: Vec<&str> = name_map.keys().copied().collect();

    if !name_map.contains_key(route.from.as_str()) {
        errors.push(format!(
            "route[{i}].from references unknown device alias \"{}\"; known devices: {}",
            route.from,
            known.join(", ")
        ));
    }
    if !name_map.contains_key(route.to.as_str()) {
        errors.push(format!(
            "route[{i}].to references unknown device alias \"{}\"; known devices: {}",
            route.to,
            known.join(", ")
        ));
    }

    if route.from == route.to {
        errors.push(format!(
            "route[{i}].from and route[{i}].to are both \"{}\"; same-device routes are rejected in v0.1 to prevent feedback",
            route.from
        ));
    }

    if route.from_channels.is_empty() {
        errors.push(format!("route[{i}].from_channels is empty",));
    }
    if route.to_channels.is_empty() {
        errors.push(format!("route[{i}].to_channels is empty",));
    }

    if route.from_channels.len() != route.to_channels.len() {
        errors.push(format!(
            "route[{i}] maps from_channels length {} to to_channels length {}; lengths must match. \
             Use from_channels = [1, 1] for mono-to-stereo.",
            route.from_channels.len(),
            route.to_channels.len()
        ));
    }

    for &ch in &route.from_channels {
        if ch == 0 {
            errors.push(format!(
                "route[{i}].from_channels contains invalid channel 0; channels are 1-based"
            ));
        }
    }
    for &ch in &route.to_channels {
        if ch == 0 {
            errors.push(format!(
                "route[{i}].to_channels contains invalid channel 0; channels are 1-based"
            ));
        }
    }

    let mut ids = std::collections::BTreeSet::new();
    let mut scale = 1.0;
    for node in &route.nodes {
        if !ids.insert(&node.id) {
            errors.push(format!("route[{i}] duplicate device {}", node.id));
        }
        match node.gain_value() {
            Ok(db) => scale *= crate::composite::linear_gain(db),
            Err(e) => errors.push(format!("route[{i}] {}: {e}", node.id)),
        }
    }
    if !scale.is_finite() || route.nodes.len() > 64 {
        errors.push(format!("route[{i}] excessive processing chain"));
    }
}

// ─── helpers on EngineConfig for recommended-range warnings ───────────────

trait EngineConfigExt {
    fn sample_rate_in_recommended_range(&self) -> bool;
}

impl EngineConfigExt for crate::config::EngineConfig {
    fn sample_rate_in_recommended_range(&self) -> bool {
        matches!(self.sample_rate, 44100 | 48000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_defaults_cannot_be_shadowed() {
        for id in [
            "system:input",
            "system:output",
            "id:system:input",
            "id:system:output",
        ] {
            let virtual_config =
                toml::from_str(&format!("[[virtual_devices]]\nname='{id}'\nchannels=2")).unwrap();
            assert!(validate_config(virtual_config).is_err());
            let mut alias: Config =
                toml::from_str(&format!("[[devices]]\nname='{id}'\ndevice='id:other'")).unwrap();
            assert!(validate_config(alias.clone()).is_err());
            validate_pinned_config(alias.clone()).unwrap();
            alias.devices[0].device = id.into();
            validate_config(alias).unwrap();
        }
    }

    #[test]
    fn virtual_device_limits() {
        use crate::config::VirtualDeviceConfig;
        assert!(toml::from_str::<Config>("[[virtual_devices]]\nname='bus'").is_err());
        let mut config: Config = toml::from_str("").unwrap();
        config.virtual_devices = (0..32)
            .map(|i| VirtualDeviceConfig {
                name: format!("Bus {i}"),
                low_latency: true,
                input_only: false,
                published: true,
                channels: 1,
            })
            .collect();
        config.engine.sample_rate = 44100;
        validate_config(config.clone()).unwrap();
        config.virtual_devices.push(VirtualDeviceConfig {
            name: "extra".into(),
            low_latency: true,
            input_only: false,
            published: true,
            channels: 2,
        });
        assert!(validate_config(config.clone()).is_err());
        config.virtual_devices.pop();
        for name in ["", " bus", "bus ", "b\nus", "Bus 1", &"あ".repeat(43)] {
            config.virtual_devices[0].name = name.into();
            assert!(validate_config(config.clone()).is_err());
        }
        config.virtual_devices[0].name = "a".repeat(127);
        validate_config(config.clone()).unwrap();
        for channels in [0, 17] {
            config.virtual_devices[0].channels = channels;
            assert!(validate_config(config.clone()).is_err());
        }
        config.virtual_devices[0].channels = 16;
        config.engine.sample_rate = 96000;
        assert!(validate_config(config).is_err());
    }

    #[test]
    fn virtual_channels_follow_aliases() {
        let mut config: Config = toml::from_str(
            r#"
[[virtual_devices]]
name = "Bus"
channels = 2
[[devices]]
name = "alias"
device = "Bus"
[[routes]]
from = "alias"
to = "speaker"
from_channels = [2]
to_channels = [3]
"#,
        )
        .unwrap();
        validate_config(config.clone()).unwrap();
        config.routes[0].from_channels = vec![3];
        assert!(validate_config(config.clone()).is_err());
        config.routes[0].from_channels = vec![1];
        config.routes[0].to = "Bus".into();
        config.routes[0].from = "mic".into();
        assert!(validate_config(config.clone()).is_err());
        config.routes[0].to_channels = vec![1];
        validate_config(config.clone()).unwrap();
        config.routes[0].from = "alias".into();
        assert!(validate_config(config.clone()).is_err());
        config.devices[0].name = "Bus".into();
        config.devices[0].device = "Mic".into();
        assert!(validate_config(config).is_err());
    }

    fn make_config() -> Config {
        toml::from_str(
            r#"
[engine]
sample_rate = 48000
buffer_size = 256

[[devices]]
name = "src"
device = "Source"

[[devices]]
name = "dst"
device = "Dest"

[[routes]]
from = "src"
to = "dst"
from_channels = [1, 2]
to_channels = [1, 2]
"#,
        )
        .unwrap()
    }

    #[test]
    fn valid_config_passes() {
        let config = make_config();
        let result = validate_config(config).unwrap();
        assert_eq!(result.devices.len(), 2);
        assert_eq!(result.routes.len(), 1);
    }

    #[test]
    fn duplicate_device_names_fail() {
        let mut config = make_config();
        config.devices[1].name = "src".to_string();
        let result = validate_config(config);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert!(errors.iter().any(|e| e.contains("duplicate")));
    }

    #[test]
    fn mismatched_channel_lengths_fail() {
        let mut config = make_config();
        config.routes[0].to_channels = vec![1, 2, 3];
        let result = validate_config(config);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert!(errors.iter().any(|e| e.contains("lengths must match")));
    }

    #[test]
    fn zero_channel_fails() {
        let mut config = make_config();
        config.routes[0].from_channels = vec![0, 2];
        let result = validate_config(config);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert!(errors.iter().any(|e| e.contains("invalid channel 0")));
    }

    #[test]
    fn same_device_route_fails() {
        let mut config = make_config();
        config.routes[0].to = "src".to_string();
        let result = validate_config(config);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert!(errors.iter().any(|e| e.contains("same-device routes")));
    }

    #[test]
    fn nan_gain_fails() {
        let mut config = make_config();
        config.routes[0].nodes = vec![crate::composite::Node::gain("test", f32::NAN)];
        let result = validate_config(config);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert!(errors.iter().any(|e| e.contains("not a finite number")));
    }

    #[test]
    fn finite_db_overflow_fails() {
        let mut config = make_config();
        config.routes[0].nodes = vec![crate::composite::Node::gain("test", 800.)];
        let errors = validate_config(config).unwrap_err();
        assert!(errors.iter().any(|e| e.contains("gain out of range")));
    }

    #[test]
    fn inf_gain_fails() {
        let mut config = make_config();
        config.routes[0].nodes = vec![crate::composite::Node::gain("test", f32::INFINITY)];
        let result = validate_config(config);
        assert!(result.is_err());
    }

    #[test]
    fn role_inference_from_only() {
        let config = make_config();
        let result = validate_config(config).unwrap();
        let src = result.device_by_name("src").unwrap();
        let dst = result.device_by_name("dst").unwrap();
        assert!(src.needs_input);
        assert!(!src.needs_output);
        assert!(!dst.needs_input);
        assert!(dst.needs_output);
    }

    #[test]
    fn role_inference_both() {
        let config: Config = toml::from_str(
            r#"
[engine]
sample_rate = 48000
buffer_size = 256

[[devices]]
name = "a"
device = "DevA"

[[devices]]
name = "b"
device = "DevB"

[[routes]]
from = "a"
to = "b"
from_channels = [1]
to_channels = [1]

[[routes]]
from = "b"
to = "a"
from_channels = [1]
to_channels = [1]
"#,
        )
        .unwrap();
        let result = validate_config(config).unwrap();
        let a = result.device_by_name("a").unwrap();
        let b = result.device_by_name("b").unwrap();
        assert!(a.needs_input && a.needs_output);
        assert!(b.needs_input && b.needs_output);
    }

    #[test]
    fn required_channel_counts() {
        let config: Config = toml::from_str(
            r#"
[engine]
sample_rate = 48000
buffer_size = 256

[[devices]]
name = "src"
device = "Source"

[[devices]]
name = "dst"
device = "Dest"

[[routes]]
from = "src"
to = "dst"
from_channels = [3, 4]
to_channels = [1, 2]
"#,
        )
        .unwrap();
        let result = validate_config(config).unwrap();
        let src = result.device_by_name("src").unwrap();
        let dst = result.device_by_name("dst").unwrap();
        assert_eq!(src.required_input_channels, 4);
        assert_eq!(dst.required_output_channels, 2);
    }

    #[test]
    fn no_warning_for_unused_device() {
        // Devices not referenced by any route are allowed without warning.
        let config: Config = toml::from_str(
            r#"
[engine]
sample_rate = 48000
buffer_size = 256

[[devices]]
name = "src"
device = "Source"

[[devices]]
name = "dst"
device = "Dest"

[[devices]]
name = "unused"
device = "Unused"

[[routes]]
from = "src"
to = "dst"
from_channels = [1]
to_channels = [1]
"#,
        )
        .unwrap();
        let result = validate_config(config).unwrap();
        assert!(
            !result
                .warnings
                .iter()
                .any(|w| w.contains("not used by any route"))
        );
    }

    #[test]
    fn missing_devices_are_inferred_from_routes() {
        let config: Config = toml::from_str(
            r#"
[engine]
sample_rate = 48000
buffer_size = 256

[[routes]]
from = "Source"
to = "Dest"
from_channels = [1]
to_channels = [1]
"#,
        )
        .unwrap();
        let result = validate_config(config).unwrap();

        assert_eq!(result.config.devices.len(), 2);
        assert_eq!(result.devices.len(), 2);

        let source = result.device_by_name("Source").unwrap();
        assert_eq!(source.device, "Source");
        assert!(source.needs_input);
        assert!(!source.needs_output);

        let dest = result.device_by_name("Dest").unwrap();
        assert_eq!(dest.device, "Dest");
        assert!(!dest.needs_input);
        assert!(dest.needs_output);
    }

    #[test]
    fn missing_route_devices_are_added_to_explicit_devices() {
        let config: Config = toml::from_str(
            r#"
[engine]
sample_rate = 48000
buffer_size = 256

[[devices]]
name = "out"
device = "BlackHole 2ch"
limiter = true

[[routes]]
from = "VT-4"
to = "out"
from_channels = [3, 4]
to_channels = [1, 2]
"#,
        )
        .unwrap();
        let result = validate_config(config).unwrap();

        assert_eq!(result.config.devices.len(), 2);
        let input = result.device_by_name("VT-4").unwrap();
        assert_eq!(input.device, "VT-4");
        assert!(input.needs_input);

        let output = result.device_by_name("out").unwrap();
        assert_eq!(output.device, "BlackHole 2ch");
        assert!(output.limiter);
        assert!(output.needs_output);
    }

    #[test]
    fn empty_routes_passes() {
        let config: Config = toml::from_str(
            r#"
[engine]
sample_rate = 48000
buffer_size = 256

[[devices]]
name = "a"
device = "DevA"
"#,
        )
        .unwrap();
        let result = validate_config(config).unwrap();
        assert!(result.routes.is_empty());
        assert_eq!(result.devices.len(), 1);
    }

    #[test]
    fn zero_sample_rate_fails() {
        let mut config = make_config();
        config.engine.sample_rate = 0;
        assert!(validate_config(config).is_err());
    }

    #[test]
    fn low_latency_buffer_is_valid_without_a_warning() {
        let mut config = make_config();
        config.engine.buffer_size = 15;
        assert!(validate_config(config).unwrap().warnings.is_empty());
    }

    #[test]
    fn zero_buffer_size_fails() {
        let mut config = make_config();
        config.engine.buffer_size = 0;
        assert!(validate_config(config).is_err());
    }
}
