//! System audio device inventory for dashboard/device-list APIs.

use std::collections::{HashMap, HashSet};

use cpal::traits::{DeviceTrait, HostTrait};
use serde::Serialize;

#[cfg(not(target_os = "macos"))]
use crate::devices::{collect_devices, max_channels, preferred_channels};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AudioDeviceInfo {
    pub id: String,
    /// Physical presentation only. Never use as a routing or permission key.
    pub group_id: String,
    pub uid: String,
    pub physical: bool,
    pub safe_monitor: bool,
    pub monitor_output_id: Option<String>,
    pub monitor_reason: String,
    pub name: String,
    pub max_input_channels: u16,
    pub max_output_channels: u16,
    pub preferred_input_channels: u16,
    pub preferred_output_channels: u16,
    pub is_default_input: bool,
    pub is_default_output: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
pub struct DevicesResponse {
    pub inputs: Vec<AudioDeviceInfo>,
    pub outputs: Vec<AudioDeviceInfo>,
    pub all: Vec<AudioDeviceInfo>,
}

#[cfg(target_os = "macos")]
fn logical_output(uid: &str, input: Option<u16>, output: Option<u16>) -> Option<u16> {
    output.or_else(|| input.filter(|_| crate::devices::mix_namespace(uid)))
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn only_microphone_mixes_mirror_input_width() {
    let token = "1234567890abcdef1234567890abcdef";
    for prefix in ["dev.amas.virtualmix.", "dev.amas.audiorouter."] {
        let uid = format!("{prefix}{token}");
        assert_eq!(logical_output(&uid, Some(2), None), Some(2));
        assert_eq!(logical_output(&uid, Some(2), Some(4)), Some(4));
        assert_eq!(logical_output(&uid, None, None), None);
    }
    assert_eq!(logical_output("ordinary", Some(2), None), None);
    assert_eq!(logical_output("ordinary", None, Some(1)), Some(1));
}

/// Enumerate currently visible system audio devices without reading audiorouter config.
pub fn list_audio_devices() -> anyhow::Result<DevicesResponse> {
    let host = cpal::default_host();
    let default_input = host.default_input_device().and_then(|d| d.id().ok());
    let default_output = host.default_output_device().and_then(|d| d.id().ok());
    let mut endpoints = std::collections::BTreeMap::new();
    // CPAL implements supports_input/output by querying the complete format
    // list. Do not enumerate inputs twice for microphone-only mixes or query
    // formats again to determine the maximum. Nothing survives this snapshot.
    #[cfg(target_os = "macos")]
    let mut visible: Vec<_> = host.devices()?.collect();
    #[cfg(target_os = "macos")]
    crate::devices::append_private(&mut visible, None);
    #[cfg(target_os = "macos")]
    for device in visible {
        let Ok(id) = device.id() else { continue };
        let input = device
            .supported_input_configs()
            .ok()
            .and_then(|c| c.map(|v| v.channels()).max());
        let native_output = device
            .supported_output_configs()
            .ok()
            .and_then(|c| c.map(|v| v.channels()).max());
        let output = logical_output(id.id(), input, native_output);
        if input.is_none() && output.is_none() {
            continue;
        }
        let pair = endpoints.entry(id.to_string()).or_insert((None, None));
        let input_width = if let Some(max) = input {
            let width = device.default_input_config().map_or(0, |c| c.channels());
            pair.0 = Some((device.clone(), max, width));
            width
        } else {
            0
        };
        if let Some(max) = output {
            // A hidden writer shares the public microphone format. Reuse
            // that exact snapshot, including its default channel count.
            let width = if native_output.is_some() {
                device.default_output_config().map_or(0, |c| c.channels())
            } else {
                input_width
            };
            pair.1 = Some((device, max, width));
        }
    }
    #[cfg(not(target_os = "macos"))]
    for input in [true, false] {
        for device in collect_devices(&host, input)? {
            // A device can retire between enumeration and the property read.
            // Never identify a disappearing device by its display name.
            let Ok(id) = device.id() else { continue };
            let pair = endpoints.entry(id.to_string()).or_insert((None, None));
            if input {
                pair.0 = Some(device)
            } else {
                pair.1 = Some(device)
            }
        }
    }
    let mut all = Vec::new();
    for (id, (input, output)) in &endpoints {
        #[cfg(target_os = "macos")]
        let (preferred_input_channels, preferred_output_channels) = (
            input.as_ref().map_or(0, |v| v.2),
            output.as_ref().map_or(0, |v| v.2),
        );
        #[cfg(target_os = "macos")]
        let (input, output, max_input_channels, max_output_channels) = (
            input.as_ref().map(|v| &v.0),
            output.as_ref().map(|v| &v.0),
            input.as_ref().map_or(0, |v| v.1),
            output.as_ref().map_or(0, |v| v.1),
        );
        #[cfg(not(target_os = "macos"))]
        let (input, output) = (input.as_ref(), output.as_ref());
        let device = input.or(output).unwrap();
        // CPAL's macOS Display calls description() again, returning fmt::Error
        // on removal. Calling to_string() in that case would panic.
        let description = device.description().ok();
        let name = description
            .as_ref()
            .map(|d| d.name().to_owned())
            .unwrap_or_else(|| id.clone());
        let physical = description.as_ref().is_some_and(|d| {
            !matches!(
                d.interface_type(),
                cpal::InterfaceType::Unknown
                    | cpal::InterfaceType::Virtual
                    | cpal::InterfaceType::Aggregate
                    | cpal::InterfaceType::Network
            )
        });
        let safe_monitor = output.is_some()
            && description.is_some_and(|d| {
                matches!(
                    d.device_type(),
                    cpal::DeviceType::Headphones | cpal::DeviceType::Headset
                ) && !matches!(
                    d.interface_type(),
                    cpal::InterfaceType::Virtual
                        | cpal::InterfaceType::Aggregate
                        | cpal::InterfaceType::Network
                        | cpal::InterfaceType::Hdmi
                        | cpal::InterfaceType::DisplayPort
                )
            });

        let Ok(endpoint) = device.id() else { continue };
        if endpoint.to_string() != *id {
            continue;
        }
        all.push(AudioDeviceInfo {
            id: id.clone(),
            group_id: id.clone(),
            uid: endpoint.id().to_string(),
            physical,
            safe_monitor,
            monitor_output_id: None,
            monitor_reason: if safe_monitor {
                "headphones"
            } else {
                "headphones_not_verified"
            }
            .into(),
            #[cfg(target_os = "macos")]
            max_input_channels,
            #[cfg(target_os = "macos")]
            max_output_channels,
            #[cfg(not(target_os = "macos"))]
            max_input_channels: input.and_then(|d| max_channels(d, true)).unwrap_or(0),
            #[cfg(not(target_os = "macos"))]
            max_output_channels: output.and_then(|d| max_channels(d, false)).unwrap_or(0),
            #[cfg(target_os = "macos")]
            preferred_input_channels,
            #[cfg(target_os = "macos")]
            preferred_output_channels,
            #[cfg(not(target_os = "macos"))]
            preferred_input_channels: input.map(|d| preferred_channels(d, true)).unwrap_or(0),
            #[cfg(not(target_os = "macos"))]
            preferred_output_channels: output.map(|d| preferred_channels(d, false)).unwrap_or(0),
            is_default_input: default_input.as_ref() == Some(&endpoint),
            is_default_output: default_output.as_ref() == Some(&endpoint),
            name,
        });
    }

    all.sort_by(|a, b| a.name.cmp(&b.name));
    let inputs = all
        .iter()
        .filter(|d| d.max_input_channels > 0)
        .cloned()
        .collect();
    let outputs = all
        .iter()
        .filter(|d| d.max_output_channels > 0)
        .cloned()
        .collect();

    Ok(DevicesResponse {
        inputs,
        outputs,
        all,
    })
}

/// Compact fingerprint of a device inventory snapshot for change detection.
/// Two equal fingerprints guarantee identical device names, channel counts,
/// and default-device flags.
fn device_fingerprint(response: &DevicesResponse) -> String {
    let mut entries: Vec<(&str, u16, u16, bool, bool)> = response
        .all
        .iter()
        .map(|d| {
            (
                d.name.as_str(),
                d.max_input_channels,
                d.max_output_channels,
                d.is_default_input,
                d.is_default_output,
            )
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    entries
        .into_iter()
        .map(|(n, i, o, di, do_)| format!("{n}:{i}/{o}/{di}/{do_}"))
        .collect::<Vec<_>>()
        .join(";")
}

/// A set of human-readable descriptions of what changed between two snapshots.
/// Returns an empty vec when nothing changed.
pub fn device_diff(prev: &DevicesResponse, curr: &DevicesResponse) -> Vec<String> {
    if device_fingerprint(prev) == device_fingerprint(curr) {
        return Vec::new();
    }

    let prev_map: HashMap<&str, &AudioDeviceInfo> =
        prev.all.iter().map(|d| (d.name.as_str(), d)).collect();
    let curr_map: HashMap<&str, &AudioDeviceInfo> =
        curr.all.iter().map(|d| (d.name.as_str(), d)).collect();

    let prev_names: HashSet<&str> = prev_map.keys().copied().collect();
    let curr_names: HashSet<&str> = curr_map.keys().copied().collect();

    let mut events = Vec::new();

    // Added devices
    let mut added: Vec<&str> = curr_names.difference(&prev_names).copied().collect();
    added.sort_unstable();
    for name in added {
        let d = &curr_map[name];
        events.push(format!(
            "{name} connected (in:{}, out:{})",
            d.max_input_channels, d.max_output_channels
        ));
    }

    // Removed devices
    let mut removed: Vec<&str> = prev_names.difference(&curr_names).copied().collect();
    removed.sort_unstable();
    for name in removed {
        events.push(format!("{name} disconnected"));
    }

    // Changed devices (channel counts or defaults)
    let mut changed: Vec<&str> = curr_names.intersection(&prev_names).copied().collect();
    changed.sort_unstable();
    for name in changed {
        let p = &prev_map[name];
        let c = &curr_map[name];
        if p.max_input_channels != c.max_input_channels
            || p.max_output_channels != c.max_output_channels
        {
            events.push(format!(
                "{name} channels changed (in:{}→{}, out:{}→{})",
                p.max_input_channels,
                c.max_input_channels,
                p.max_output_channels,
                c.max_output_channels
            ));
        }
        if p.is_default_input != c.is_default_input && c.is_default_input {
            events.push(format!("{name} became default input"));
        }
        if p.is_default_output != c.is_default_output && c.is_default_output {
            events.push(format!("{name} became default output"));
        }
    }

    events
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, i: u16, o: u16) -> AudioDeviceInfo {
        AudioDeviceInfo {
            id: name.to_string(),
            group_id: name.to_string(),
            uid: name.to_string(),
            physical: true,
            safe_monitor: false,
            monitor_output_id: None,
            monitor_reason: String::new(),
            name: name.to_string(),
            max_input_channels: i,
            max_output_channels: o,
            preferred_input_channels: i.min(2),
            preferred_output_channels: o.min(2),
            is_default_input: false,
            is_default_output: false,
        }
    }

    fn resp(devs: &[AudioDeviceInfo]) -> DevicesResponse {
        let all = devs.to_vec();
        let inputs = all
            .iter()
            .filter(|d| d.max_input_channels > 0)
            .cloned()
            .collect();
        let outputs = all
            .iter()
            .filter(|d| d.max_output_channels > 0)
            .cloned()
            .collect();
        DevicesResponse {
            inputs,
            outputs,
            all,
        }
    }

    #[test]
    fn no_change_returns_empty() {
        let r = resp(&[dev("A", 2, 0), dev("B", 0, 2)]);
        assert!(device_diff(&r, &r).is_empty());
    }

    #[test]
    fn device_added() {
        let prev = resp(&[dev("A", 2, 0)]);
        let curr = resp(&[dev("A", 2, 0), dev("B", 0, 2)]);
        let diff = device_diff(&prev, &curr);
        assert_eq!(diff.len(), 1);
        assert!(diff[0].contains("B connected"));
    }

    #[test]
    fn device_removed() {
        let prev = resp(&[dev("A", 2, 0), dev("B", 0, 2)]);
        let curr = resp(&[dev("A", 2, 0)]);
        let diff = device_diff(&prev, &curr);
        assert_eq!(diff.len(), 1);
        assert!(diff[0].contains("B disconnected"));
    }

    #[test]
    fn channel_count_changed() {
        let prev = resp(&[dev("A", 2, 2)]);
        let curr = resp(&[dev("A", 4, 2)]);
        let diff = device_diff(&prev, &curr);
        assert_eq!(diff.len(), 1);
        assert!(diff[0].contains("channels changed"));
    }

    #[test]
    fn fingerprint_order_independent() {
        let r1 = resp(&[dev("A", 2, 0), dev("B", 0, 2)]);
        let r2 = resp(&[dev("B", 0, 2), dev("A", 2, 0)]);
        assert_eq!(device_fingerprint(&r1), device_fingerprint(&r2));
    }
}
