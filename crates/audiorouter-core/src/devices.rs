//! CPAL device enumeration and resolution.
//!
//! This module bridges the validated config plan to CPAL audio devices.

use std::collections::{HashMap, HashSet};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    Device, Host, SampleFormat, SupportedBufferSize, SupportedStreamConfig,
    SupportedStreamConfigRange,
};

use crate::config::DEFAULT_BUFFER_SIZE;
use crate::validate::ValidatedConfig;

/// Print all available audio devices with their input and output channel counts.
/// Does not read config.
///
/// # Errors
///
/// Returns an error if the CPAL host or device enumeration fails.
pub fn print_devices(show_rates: bool) -> anyhow::Result<()> {
    let inventory = crate::device_inventory::list_audio_devices()?;

    println!("Audio devices");
    for device in &inventory.all {
        let marker = match (device.is_default_input, device.is_default_output) {
            (true, true) => " · default",
            (true, false) => " · default in",
            (false, true) => " · default out",
            (false, false) => "",
        };
        let rates = if show_rates {
            " · rates: use audiorouter check for configured sample-rate validation"
        } else {
            ""
        };
        println!(
            "  {} — {}ch in, {}ch out{}{}",
            device.name, device.max_input_channels, device.max_output_channels, marker, rates
        );
    }

    Ok(())
}

/// Information about a resolved audio device.
#[derive(Clone)]
#[allow(dead_code)]
pub struct ResolvedDevice {
    /// Config-local alias.
    pub alias: String,
    /// Actual CPAL device name.
    pub name: String,
    /// A headset can expose two distinct CPAL handles under one name.
    /// Each active direction must use the handle whose formats were checked.
    pub input: Option<Device>,
    pub output: Option<Device>,
    /// Negotiated physical layouts for the active handles, including fixed periods.
    pub input_config: Option<StreamSettings>,
    pub output_config: Option<StreamSettings>,
    /// Physical input width at the configured rate when active.
    pub max_input_channels: u16,
    /// Physical output width at the configured rate when active.
    pub max_output_channels: u16,
    /// Preferred (default) input channel count reported by the OS
    /// (CoreAudio `kAudioDevicePropertyStreamFormat`).
    pub preferred_input_channels: u16,
    /// Preferred (default) output channel count reported by the OS.
    pub preferred_output_channels: u16,
}

#[derive(Clone)]
pub struct StreamSettings {
    pub config: SupportedStreamConfig,
    pub frames: u32,
}

impl StreamSettings {
    pub fn stream_config(&self) -> cpal::StreamConfig {
        let mut config = self.config.config();
        config.buffer_size = cpal::BufferSize::Fixed(self.frames);
        config
    }
}

/// A fully resolved set of devices, ready for stream opening.
#[derive(Clone)]
pub struct ResolvedAudioDevices {
    pub devices: HashMap<String, ResolvedDevice>,
    /// Warnings about config-defined devices that are not currently connected.
    pub connect_warnings: Vec<String>,
    /// Route indices disabled because at least one endpoint device is not connected.
    pub disabled_route_indices: HashSet<usize>,
    /// Route-referenced input aliases that are currently unavailable.
    pub unavailable_inputs: HashSet<String>,
    /// Route-referenced output aliases that are currently unavailable.
    pub unavailable_outputs: HashSet<String>,
}

impl ResolvedAudioDevices {
    /// Report the periods actually selected, including different independent routes.
    pub fn buffer_label(&self) -> String {
        let mut sizes: Vec<_> = self
            .devices
            .values()
            .flat_map(|d| {
                d.input_config
                    .iter()
                    .chain(&d.output_config)
                    .map(|s| s.frames)
            })
            .collect();
        sizes.sort_unstable();
        sizes.dedup();
        if sizes.is_empty() {
            return "idle".into();
        }
        sizes
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Compare capabilities, not the period a backend rounded or accepted on retry.
    /// An unrelated hotplug must not restart a working graph.
    pub fn same_streams(&self, next: &Self) -> bool {
        self.disabled_route_indices == next.disabled_route_indices
            && self.devices.len() == next.devices.len()
            && self.devices.iter().all(|(alias, a)| {
                next.devices.get(alias).is_some_and(|b| {
                    let id = |d: &Option<Device>| d.as_ref().and_then(|d| d.id().ok());
                    let format = |s: &Option<StreamSettings>| s.as_ref().map(|s| s.config);
                    id(&a.input) == id(&b.input)
                        && id(&a.output) == id(&b.output)
                        && format(&a.input_config) == format(&b.input_config)
                        && format(&a.output_config) == format(&b.output_config)
                })
            })
    }

    /// Group by physical name so two aliases of one device never compete for
    /// different periods. Only active routes link groups.
    fn buffer_groups(&self, plan: &ValidatedConfig) -> Vec<Vec<String>> {
        let mut edges: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut aliases: HashMap<&str, Vec<String>> = HashMap::new();
        for d in self.devices.values() {
            aliases.entry(&d.name).or_default().push(d.alias.clone());
        }
        for (i, r) in plan.routes.iter().enumerate() {
            if self.route_enabled(i) {
                let from = self.devices[&r.from].name.as_str();
                let to = self.devices[&r.to].name.as_str();
                edges.entry(from).or_default().push(to);
                edges.entry(to).or_default().push(from);
            }
        }
        let mut groups = Vec::new();
        for &root in edges.keys() {
            if !aliases.contains_key(root) {
                continue;
            }
            let mut group = Vec::new();
            let mut stack = vec![root];
            while let Some(name) = stack.pop() {
                if let Some(names) = aliases.remove(name) {
                    group.extend(names);
                    stack.extend(edges[name].iter().copied());
                }
            }
            groups.push(group);
        }
        groups
    }

    // A 15-frame callback leaves only 312 µs at 48 kHz, even on blocks
    // that must process an entire denoiser window. Keep a shared period
    // across the connected component, without slowing unrelated routes.
    fn dsp_period(plan: &ValidatedConfig, group: &[String], active: impl Fn(usize) -> bool) -> u32 {
        fn needs_headroom(nodes: &[crate::composite::Node]) -> bool {
            nodes.iter().any(|node| {
                node.plugin.is_some()
                    || node.builtin.as_deref() == Some("denoise")
                    || node
                        .composite
                        .as_ref()
                        .is_some_and(|d| needs_headroom(&d.nodes))
            })
        }
        if plan.routes.iter().enumerate().any(|(i, route)| {
            active(i)
                && group.contains(&route.to)
                && (needs_headroom(&route.nodes)
                    || route
                        .composite
                        .as_ref()
                        .is_some_and(|fx| needs_headroom(&fx.definition.nodes))
                    || plan
                        .config
                        .output_fx
                        .get(&route.to)
                        .is_some_and(|fx| needs_headroom(&fx.definition.nodes)))
        }) {
            64
        } else {
            DEFAULT_BUFFER_SIZE
        }
    }

    fn select_periods(&mut self, plan: &ValidatedConfig) {
        if plan.config.engine.buffer_size != DEFAULT_BUFFER_SIZE {
            return;
        }
        for group in self.buffer_groups(plan) {
            // With disjoint ranges, clamp each side and let the route
            // ring bridge different callback sizes.
            let frames = group
                .iter()
                .flat_map(|alias| {
                    let d = &self.devices[alias];
                    d.input_config.iter().chain(&d.output_config)
                })
                .map(|s| preferred_frames(s.config.buffer_size(), DEFAULT_BUFFER_SIZE))
                .max()
                .unwrap_or(DEFAULT_BUFFER_SIZE)
                .max(Self::dsp_period(plan, &group, |i| self.route_enabled(i)));
            self.set_group_period(&group, frames);
        }
    }

    fn set_group_period(&mut self, group: &[String], frames: u32) {
        for alias in group {
            let d = self.devices.get_mut(alias).unwrap();
            for stream in d.input_config.iter_mut().chain(&mut d.output_config) {
                stream.frames = fixed_frames(stream.config.buffer_size(), frames);
            }
        }
    }

    /// Drivers can advertise a continuous range but accept only specific sizes.
    /// Raise just this component and never retry a rejected period.
    pub fn retry_period(
        &mut self,
        plan: &ValidatedConfig,
        alias: &str,
        input: bool,
        reported: Option<u32>,
    ) -> bool {
        if plan.config.engine.buffer_size != DEFAULT_BUFFER_SIZE {
            return false;
        }
        let d = &self.devices[alias];
        let Some(s) = (if input {
            &d.input_config
        } else {
            &d.output_config
        }) else {
            return false;
        };
        let next = reported.or_else(|| {
            [16, 32, 64, 128, 256, 512, 1024, 2048]
                .into_iter()
                .find(|&n| n > s.frames)
        });
        let Some(target) = next else { return false };
        let target = fixed_frames(s.config.buffer_size(), target);
        if target <= s.frames {
            return false;
        }
        let Some(group) = self
            .buffer_groups(plan)
            .into_iter()
            .find(|g| g.iter().any(|a| a == alias))
        else {
            return false;
        };
        self.set_group_period(&group, target);
        true
    }

    /// All device aliases that are currently missing (not connected).
    /// Combines unavailable inputs and outputs.
    pub fn missing_device_aliases(&self) -> HashSet<String> {
        let mut missing = self.unavailable_inputs.clone();
        missing.extend(self.unavailable_outputs.iter().cloned());
        missing
    }

    /// Returns true when the route at `index` is active for stream construction.
    pub fn route_enabled(&self, index: usize) -> bool {
        !self.disabled_route_indices.contains(&index)
    }

    /// Number of active routes after connectivity pruning.
    pub fn active_route_count(&self, plan: &ValidatedConfig) -> usize {
        plan.routes
            .iter()
            .enumerate()
            .filter(|(i, _)| self.route_enabled(*i))
            .count()
    }

    /// All resolved device aliases that need an input stream.
    pub fn input_device_names(&self) -> Vec<&str> {
        self.devices
            .values()
            .filter(|d| d.input.is_some())
            .map(|d| d.alias.as_str())
            .collect()
    }

    /// All resolved device aliases that need an output stream.
    pub fn output_device_names(&self) -> Vec<&str> {
        self.devices
            .values()
            .filter(|d| d.output.is_some())
            .map(|d| d.alias.as_str())
            .collect()
    }

    /// Human-readable device connectivity changes between two resolutions.
    pub fn connectivity_events(
        &self,
        next: &ResolvedAudioDevices,
        plan: &ValidatedConfig,
    ) -> Vec<String> {
        let mut events = Vec::new();

        for alias in self.unavailable_inputs.difference(&next.unavailable_inputs) {
            events.push(format_device_event(plan, alias, "input", "connected"));
        }
        for alias in next.unavailable_inputs.difference(&self.unavailable_inputs) {
            events.push(format_device_event(plan, alias, "input", "disconnected"));
        }
        for alias in self
            .unavailable_outputs
            .difference(&next.unavailable_outputs)
        {
            events.push(format_device_event(plan, alias, "output", "connected"));
        }
        for alias in next
            .unavailable_outputs
            .difference(&self.unavailable_outputs)
        {
            events.push(format_device_event(plan, alias, "output", "disconnected"));
        }

        events.sort();
        events
    }
}

fn format_device_event(plan: &ValidatedConfig, alias: &str, side: &str, state: &str) -> String {
    let device = plan
        .device_by_name(alias)
        .map(|role| role.device.as_str())
        .unwrap_or(alias);
    format!("device \"{alias}\" (\"{device}\") {state} as {side}")
}

/// Resolve all devices in the validated config against actual CPAL devices.
///
/// For each device that `needs_input`, search input devices by exact name.
/// For each device that `needs_output`, search output devices by exact name.
/// Then validate channel counts and sample rate.
///
/// Devices **not used by any route** (neither input nor output) are checked
/// for connectivity only — if they are not currently found among system
/// devices, a warning is added to [`ResolvedAudioDevices::connect_warnings`]
/// instead of returning an error. This lets users keep a config with optional
/// devices that may be plugged in later.
///
/// # Errors
///
/// Missing route-referenced devices are warnings, not errors: every route that
/// uses the missing input/output side is disabled. Still returns a `Config`
/// error when a connected device has insufficient channels or an unsupported
/// sample rate. Returns a `Runtime` error for CPAL enumeration failures.
pub fn resolve_devices(
    plan: &ValidatedConfig,
) -> Result<ResolvedAudioDevices, crate::error::AppError> {
    resolve_with_sources(plan, &[])
}

/// Resolve physical streams alongside host-pulled sources. No CPAL input is
/// opened for an explicitly supplied source alias.
///
/// # Errors
/// Rejects unsupported channel layouts or an unavailable device backend.
pub fn resolve_with_sources(
    plan: &ValidatedConfig,
    sources: &[(&str, u16)],
) -> Result<ResolvedAudioDevices, crate::error::AppError> {
    let source = |alias: &str| {
        sources
            .iter()
            .find(|(id, _)| *id == alias)
            .map(|(_, ch)| *ch)
    };
    let host = cpal::default_host();

    let input_devices = collect_devices(&host, true).map_err(|e| {
        crate::error::AppError::runtime(format!("failed to enumerate input devices: {e}"))
    })?;
    let output_devices = collect_devices(&host, false).map_err(|e| {
        crate::error::AppError::runtime(format!("failed to enumerate output devices: {e}"))
    })?;

    // Never fall back to a same-named physical device when a declared
    // loopback is missing or the system inventory is changing.
    let matches = |d: &Device, name: &str| {
        (name.strip_prefix("id:").map_or_else(
            || d.description().is_ok_and(|desc| desc.name() == name),
            |id| d.id().is_ok_and(|key| key.to_string() == id),
        )) && (!plan.config.virtual_devices.iter().any(|v| v.name == name)
            || d.id().is_ok_and(|uid| mix_namespace(uid.id())))
    };
    let sample_rate = plan.config.engine.sample_rate;

    let mut resolved: HashMap<String, ResolvedDevice> = HashMap::new();
    let mut connect_warnings: Vec<String> = Vec::new();
    let mut unavailable_inputs: HashSet<String> = HashSet::new();
    let mut unavailable_outputs: HashSet<String> = HashSet::new();

    // First pass: identify route endpoint sides that are currently missing.
    // Missing input disables routes that read from that alias; missing output
    // disables routes that write to that alias. If the same device is still
    // available in the opposite direction, routes using that side may continue.
    for role in &plan.devices {
        let dev_name = &role.device;

        if role.needs_input
            && source(&role.name).is_none()
            && !input_devices.iter().any(|d| matches(d, dev_name))
        {
            unavailable_inputs.insert(role.name.clone());
            connect_warnings.push(format!(
                "device \"{}\" (\"{}\") is not currently connected as input; related routes disabled",
                role.name, dev_name
            ));
        }

        if role.needs_output && !output_devices.iter().any(|d| matches(d, dev_name)) {
            unavailable_outputs.insert(role.name.clone());
            connect_warnings.push(format!(
                "device \"{}\" (\"{}\") is not currently connected as output; related routes disabled",
                role.name, dev_name
            ));
        }
    }

    let disabled_route_indices: HashSet<usize> = plan
        .routes
        .iter()
        .enumerate()
        .filter_map(|(i, route)| {
            if unavailable_inputs.contains(&route.from) || unavailable_outputs.contains(&route.to) {
                Some(i)
            } else {
                None
            }
        })
        .collect();

    if !disabled_route_indices.is_empty() {
        connect_warnings.push(format!(
            "{} route(s) disabled because required audio devices are not connected",
            disabled_route_indices.len()
        ));
    }

    for role in &plan.devices {
        let dev_name = &role.device;

        let mut cpal_input_device: Option<Device> = None;
        let mut input_config = None;
        let mut output_config = None;
        let mut max_in_ch: u16 = 0;
        let mut pref_in_ch: u16 = 0;
        let mut cpal_output_device: Option<Device> = None;
        let mut max_out_ch: u16 = 0;
        let mut pref_out_ch: u16 = 0;

        let active_input_routes: Vec<_> = plan
            .routes
            .iter()
            .enumerate()
            .filter(|(i, r)| !disabled_route_indices.contains(i) && r.from == role.name)
            .map(|(_, r)| r)
            .collect();
        let active_output_routes: Vec<_> = plan
            .routes
            .iter()
            .enumerate()
            .filter(|(i, r)| !disabled_route_indices.contains(i) && r.to == role.name)
            .map(|(_, r)| r)
            .collect();
        let needs_input = !active_input_routes.is_empty();
        let needs_output = !active_output_routes.is_empty();
        let required_input_channels = active_input_routes
            .iter()
            .flat_map(|r| r.from_channels.iter())
            .copied()
            .max()
            .unwrap_or(0);
        let required_output_channels = active_output_routes
            .iter()
            .flat_map(|r| r.to_channels.iter())
            .copied()
            .max()
            .unwrap_or(0);

        let mut negotiate = |device: &Device, is_input, required| {
            let requested = plan.config.engine.buffer_size;
            let config = find_config_for(device, is_input, sample_rate, required, requested)
                .map_err(|e| {
                    crate::error::AppError::config(format!("device alias {:?}: {e}", role.name))
                })?;
            let frames = preferred_frames(config.buffer_size(), requested);
            if frames != requested && requested != DEFAULT_BUFFER_SIZE {
                let side = if is_input { "input" } else { "output" };
                connect_warnings.push(format!(
                    "{dev_name} ({side}): requested engine.buffer_size {requested} frames, using {frames} frames"
                ));
            }
            Ok::<_, crate::error::AppError>(StreamSettings { config, frames })
        };

        if let Some(channels) = source(&role.name) {
            if needs_output || channels == 0 || required_input_channels > usize::from(channels) {
                return Err(crate::error::AppError::config("invalid source layout"));
            }
            if !needs_input {
                continue;
            }
            max_in_ch = channels;
            pref_in_ch = channels;
            input_config = Some(StreamSettings {
                config: SupportedStreamConfigRange::new(
                    channels,
                    sample_rate,
                    sample_rate,
                    SupportedBufferSize::Unknown,
                    SampleFormat::F32,
                )
                .with_sample_rate(sample_rate),
                frames: plan.config.engine.buffer_size,
            });
        } else if needs_input {
            let Some(d) = input_devices.iter().find(|d| matches(d, dev_name)) else {
                continue;
            };
            let settings = negotiate(d, true, required_input_channels)?;
            max_in_ch = settings.config.channels();
            input_config = Some(settings);
            pref_in_ch = preferred_channels(d, true);
            cpal_input_device = Some(d.clone());
        }

        if needs_output {
            let Some(d) = output_devices.iter().find(|d| matches(d, dev_name)) else {
                continue;
            };
            let settings = negotiate(d, false, required_output_channels)?;
            max_out_ch = settings.config.channels();
            output_config = Some(settings);
            pref_out_ch = preferred_channels(d, false);
            cpal_output_device = Some(d.clone());
        }

        // Devices not used by any route: check connectivity, warn if absent.
        if !needs_input && !needs_output {
            if unavailable_inputs.contains(&role.name) || unavailable_outputs.contains(&role.name) {
                continue;
            }
            let found_as_input = input_devices.iter().any(|d| matches(d, dev_name));
            let found_as_output = output_devices.iter().any(|d| matches(d, dev_name));
            if !found_as_input && !found_as_output {
                connect_warnings.push(format!(
                    "device \"{}\" (\"{}\") is not currently connected",
                    role.name, dev_name
                ));
            }
            continue;
        }

        // Probe physical channel counts for the unused direction (display only, never fails).
        if max_in_ch == 0
            && let Some(d) = input_devices.iter().find(|d| matches(d, dev_name))
        {
            max_in_ch = max_channels(d, true).unwrap_or(0);
            pref_in_ch = preferred_channels(d, true);
        }
        if max_out_ch == 0
            && let Some(d) = output_devices.iter().find(|d| matches(d, dev_name))
        {
            max_out_ch = max_channels(d, false).unwrap_or(0);
            pref_out_ch = preferred_channels(d, false);
        }

        resolved.insert(
            role.name.clone(),
            ResolvedDevice {
                alias: role.name.clone(),
                name: role.device.clone(),
                input: cpal_input_device,
                output: cpal_output_device,
                input_config,
                output_config,
                max_input_channels: max_in_ch,
                max_output_channels: max_out_ch,
                preferred_input_channels: pref_in_ch,
                preferred_output_channels: pref_out_ch,
            },
        );
    }

    let mut result = ResolvedAudioDevices {
        devices: resolved,
        connect_warnings,
        disabled_route_indices,
        unavailable_inputs,
        unavailable_outputs,
    };
    result.select_periods(plan);
    Ok(result)
}

/// Choose the widest usable physical layout for the active routes.
/// Unknown hardware ranges are tried with a fixed size when opening the stream.
pub fn find_config_for(
    device: &Device,
    is_input: bool,
    sample_rate: u32,
    required_channels: usize,
    buffer_frames: u32,
) -> anyhow::Result<SupportedStreamConfig> {
    let direction = if is_input { "input" } else { "output" };
    let configs = supported_configs(device, is_input)?;
    select_config(&configs, sample_rate, required_channels, buffer_frames).map_err(|e| {
        let description = device.description().ok();
        let name = description
            .as_ref()
            .map_or("unavailable device", |d| d.name());
        anyhow::anyhow!("{name} ({direction}): {e}")
    })
}

fn preferred_frames(range: &SupportedBufferSize, requested: u32) -> u32 {
    match range {
        SupportedBufferSize::Unknown if requested == DEFAULT_BUFFER_SIZE => 64,
        _ => fixed_frames(range, requested),
    }
}

fn fixed_frames(range: &SupportedBufferSize, requested: u32) -> u32 {
    match *range {
        SupportedBufferSize::Range { min, max } if min <= max => requested.clamp(min, max),
        _ => requested,
    }
}

fn select_config(
    configs: &[SupportedStreamConfigRange],
    rate: u32,
    required: usize,
    frames: u32,
) -> anyhow::Result<SupportedStreamConfig> {
    configs
        .iter()
        .filter(|c| {
            (c.min_sample_rate()..=c.max_sample_rate()).contains(&rate)
                && usize::from(c.channels()) >= required.max(1)
                && matches!(
                    c.sample_format(),
                    SampleFormat::F32 | SampleFormat::I32 | SampleFormat::I16 | SampleFormat::U16
                )
                && !matches!(c.buffer_size(), SupportedBufferSize::Range { min, max } if min > max || *max == 0)
                && frames > 0
        })
        .max_by_key(|c| {
            (
                c.channels(),
                std::cmp::Reverse(preferred_frames(c.buffer_size(), frames).abs_diff(frames)),
                c.sample_format() == SampleFormat::F32,
            )
        })
        .map(|c| c.with_sample_rate(rate))
        .ok_or_else(|| {
            anyhow::anyhow!("no supported config at {rate} Hz with >= {required} channels")
        })
}

pub fn find_stream_config(
    device: &Device,
    is_input: bool,
    sample_rate: u32,
    desired_buffer_size: u32,
) -> anyhow::Result<SupportedStreamConfig> {
    find_config_for(device, is_input, sample_rate, 1, desired_buffer_size)
}

/// Public VirtualMix endpoint identifiers.
/// This classifies endpoints only. Loading code still requires a signed driver.
pub fn mix_token(uid: &str) -> Option<&str> {
    uid.strip_prefix("dev.amas.virtualmix.")
        .filter(|t| t.len() == 32 && t.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub fn mix_namespace(uid: &str) -> bool {
    uid.starts_with("dev.amas.virtualmix.")
}

/// A microphone-only mix still has a logical sink inside AudioRouter.
/// Its hidden writer shares the public microphone's format and clock.
pub fn is_virtual_mic(device: &Device) -> bool {
    cfg!(target_os = "macos")
        && device.id().is_ok_and(|id| mix_namespace(id.id()))
        && !device.supports_output()
        && device.supports_input()
}

pub(crate) fn collect_devices(host: &Host, is_input: bool) -> anyhow::Result<Vec<Device>> {
    let mut result = Vec::new();
    if is_input {
        for device in host.input_devices()? {
            result.push(device);
        }
    } else {
        #[cfg(target_os = "macos")]
        result.extend(host.input_devices()?.filter(is_virtual_mic));
        for device in host.output_devices()? {
            result.push(device);
        }
    }
    #[cfg(target_os = "macos")]
    append_private(&mut result, Some(is_input));
    Ok(result)
}

pub(crate) fn max_channels(device: &Device, is_input: bool) -> Option<u16> {
    let configs = supported_configs(device, is_input).ok()?;
    configs.iter().map(|c| c.channels()).max()
}

/// Query the OS-reported preferred (default) channel count for a device.
///
/// On macOS this reads the device's default stream format
/// (`kAudioDevicePropertyStreamFormat`), which reflects the channel layout
/// the device advertises when an app simply opens it without explicit
/// channel configuration — the "preferred channels".
pub(crate) fn preferred_channels(device: &Device, is_input: bool) -> u16 {
    let result = if is_input || is_virtual_mic(device) {
        device.default_input_config()
    } else {
        device.default_output_config()
    };
    match result {
        Ok(config) => config.channels(),
        Err(_) => 0,
    }
}

/// Collect supported stream config ranges into a Vec, handling the
/// input/output type mismatch by collecting eagerly.
fn supported_configs(
    device: &Device,
    is_input: bool,
) -> anyhow::Result<Vec<SupportedStreamConfigRange>> {
    if is_input || is_virtual_mic(device) {
        Ok(device.supported_input_configs()?.collect())
    } else {
        Ok(device.supported_output_configs()?.collect())
    }
}

/// Recheck the input direction immediately before opening. On macOS CPAL
/// otherwise treats a now output-only device as a request for system loopback.
#[cfg(target_os = "macos")]
pub fn require_input(device: &Device) -> Result<(), cpal::Error> {
    if device.supports_input() {
        Ok(())
    } else {
        Err(cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable))
    }
}

/// Play silence to a device briefly to verify it can be opened.
///
/// Used by `--check` mode to confirm stream viability without keeping a
/// long-running stream alive.
#[allow(dead_code)]
pub fn verify_device_openable(
    device: &Device,
    is_input: bool,
    sample_rate: u32,
) -> anyhow::Result<()> {
    let config = find_stream_config(
        device,
        is_input,
        sample_rate,
        crate::config::DEFAULT_BUFFER_SIZE,
    )?;
    let stream_config = cpal::StreamConfig {
        channels: config.channels(),
        sample_rate,
        buffer_size: cpal::BufferSize::Fixed(preferred_frames(
            config.buffer_size(),
            crate::config::DEFAULT_BUFFER_SIZE,
        )),
    };

    let err_fn = |err| tracing::error!("stream error: {err}");

    if is_input {
        #[cfg(target_os = "macos")]
        require_input(device)?;
        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => device.build_input_stream::<f32, _, _>(
                stream_config,
                |_d: &[f32], _i: &cpal::InputCallbackInfo| {},
                err_fn,
                None,
            )?,
            cpal::SampleFormat::I16 => device.build_input_stream::<i16, _, _>(
                stream_config,
                |_d: &[i16], _i: &cpal::InputCallbackInfo| {},
                err_fn,
                None,
            )?,
            cpal::SampleFormat::I32 => device.build_input_stream::<i32, _, _>(
                stream_config,
                |_d: &[i32], _i: &cpal::InputCallbackInfo| {},
                err_fn,
                None,
            )?,
            cpal::SampleFormat::U16 => device.build_input_stream::<u16, _, _>(
                stream_config,
                |_d: &[u16], _i: &cpal::InputCallbackInfo| {},
                err_fn,
                None,
            )?,
            _ => anyhow::bail!("unsupported sample format"),
        };
        stream.play()?;
        drop(stream);
    } else {
        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => device.build_output_stream::<f32, _, _>(
                stream_config,
                |_d: &mut [f32], _i: &cpal::OutputCallbackInfo| {},
                err_fn,
                None,
            )?,
            cpal::SampleFormat::I16 => device.build_output_stream::<i16, _, _>(
                stream_config,
                |_d: &mut [i16], _i: &cpal::OutputCallbackInfo| {},
                err_fn,
                None,
            )?,
            cpal::SampleFormat::I32 => device.build_output_stream::<i32, _, _>(
                stream_config,
                |_d: &mut [i32], _i: &cpal::OutputCallbackInfo| {},
                err_fn,
                None,
            )?,
            cpal::SampleFormat::U16 => device.build_output_stream::<u16, _, _>(
                stream_config,
                |_d: &mut [u16], _i: &cpal::OutputCallbackInfo| {},
                err_fn,
                None,
            )?,
            _ => anyhow::bail!("unsupported sample format"),
        };
        stream.play()?;
        drop(stream);
    }

    Ok(())
}

// Hidden Core Audio endpoints are deliberately absent from the system list.
// Only the daemon supplies known, accepted virtual UIDs. Resolve afresh on
// each inventory refresh so a Core Audio restart cannot recycle an object.
#[cfg(target_os = "macos")]
type PrivateBuses = (Vec<String>, fn(&str) -> Option<u32>);
#[cfg(target_os = "macos")]
static PRIVATE: std::sync::RwLock<PrivateBuses> = std::sync::RwLock::new((vec![], |_| None));
#[cfg(target_os = "macos")]
pub fn private_buses(uids: Vec<String>, resolve: fn(&str) -> Option<u32>) {
    *PRIVATE.write().unwrap_or_else(|e| e.into_inner()) = (uids, resolve);
}
#[cfg(target_os = "macos")]
pub(crate) fn append_private(devices: &mut Vec<Device>, direction: Option<bool>) {
    let (uids, resolve) = PRIVATE.read().unwrap_or_else(|e| e.into_inner()).clone();
    for uid in uids {
        let Some(id) = resolve(&uid) else { continue };
        let d = cpal::platform::coreaudio_device(id);
        if devices.contains(&d) || d.id().ok().is_none_or(|actual| actual.id() != uid) {
            continue;
        }
        if match direction {
            None => true,
            Some(true) => d.supports_input(),
            Some(false) => d.supports_output() || is_virtual_mic(&d),
        } {
            devices.push(d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(channels: u16, rate: u32, format: SampleFormat) -> SupportedStreamConfigRange {
        SupportedStreamConfigRange::new(
            channels,
            rate,
            rate,
            SupportedBufferSize::Range { min: 32, max: 512 },
            format,
        )
    }

    #[test]
    fn rate_width_and_format_must_be_supported_together() {
        let configs = [
            range(8, 44100, SampleFormat::F32),
            range(2, 48000, SampleFormat::F32),
            range(2, 48000, SampleFormat::I16),
            range(1, 48000, SampleFormat::F32),
        ];
        let chosen = select_config(&configs, 48000, 1, 64).unwrap();
        assert_eq!(chosen.channels(), 2);
        assert_eq!(chosen.sample_format(), SampleFormat::F32);
        assert!(select_config(&configs, 48000, 3, 64).is_err());
        assert!(select_config(&configs, 48000, 65537, 64).is_err());
    }

    #[test]
    fn clamps_outside_known_ranges_and_prefers_matching_periods() {
        let c = range(2, 48000, SampleFormat::F32);
        assert_eq!(fixed_frames(c.buffer_size(), 31), 32);
        assert_eq!(fixed_frames(c.buffer_size(), 513), 512);
        assert_eq!(fixed_frames(c.buffer_size(), 64), 64);
        let unknown = SupportedStreamConfigRange::new(
            2,
            48000,
            48000,
            SupportedBufferSize::Unknown,
            SampleFormat::I16,
        );
        assert_eq!(
            select_config(&[c, unknown], 48000, 2, 16)
                .unwrap()
                .sample_format(),
            SampleFormat::I16
        );
    }

    fn mock_graph() -> (ValidatedConfig, ResolvedAudioDevices) {
        let routes = [
            ("mic", "koe"),
            ("koe", "monitor"),
            ("mic", "usb"),
            ("other", "sink"),
        ];
        let config = crate::Config {
            output_fx: Default::default(),
            virtual_devices: vec![],
            engine: Default::default(),
            devices: vec![],
            routes: routes
                .iter()
                .map(|&(from, to)| crate::RouteConfig {
                    composite: None,
                    from: from.into(),
                    to: to.into(),
                    from_channels: vec![1],
                    to_channels: vec![1],
                    nodes: vec![],
                    mute: false,
                })
                .collect(),
        };
        let plan = crate::validate_config(config).unwrap();
        let devices = plan
            .devices
            .iter()
            .map(|role| {
                let min = match role.name.as_str() {
                    "usb" => 128,
                    "sink" => 32,
                    _ => 15,
                };
                let settings = || StreamSettings {
                    config: SupportedStreamConfigRange::new(
                        1,
                        48000,
                        48000,
                        SupportedBufferSize::Range { min, max: 512 },
                        SampleFormat::F32,
                    )
                    .with_sample_rate(48000),
                    frames: min,
                };
                (
                    role.name.clone(),
                    ResolvedDevice {
                        alias: role.name.clone(),
                        name: role.device.clone(),
                        input: None,
                        output: None,
                        input_config: role.needs_input.then(settings),
                        output_config: role.needs_output.then(settings),
                        max_input_channels: 1,
                        max_output_channels: 1,
                        preferred_input_channels: 1,
                        preferred_output_channels: 1,
                    },
                )
            })
            .collect();
        (
            plan,
            ResolvedAudioDevices {
                devices,
                disabled_route_indices: HashSet::new(),
                connect_warnings: vec![],
                unavailable_inputs: HashSet::new(),
                unavailable_outputs: HashSet::new(),
            },
        )
    }

    #[test]
    fn automatic_dsp_period_respects_groups_devices_and_manual_settings() {
        let (mut plan, mut graph) = mock_graph();
        graph.disabled_route_indices.insert(2);
        graph.devices.remove("usb");
        let fx = serde_json::from_value(serde_json::json!({
            "id":"mic_noise","definition":{"id":"noise","schema":1,"revision":1,
            "rate":48000,"inputs":[],"outputs":[],"edges":[],
            "nodes":[{"id":"noise","builtin":"denoise"}]}
        }))
        .unwrap();
        plan.config.output_fx.insert("koe".into(), fx);
        graph.select_periods(&plan);
        assert_eq!(graph.buffer_label(), "32/64");
        assert_eq!(
            graph.devices["monitor"]
                .output_config
                .as_ref()
                .unwrap()
                .frames,
            64
        );
        let mic = graph.devices.remove("mic").unwrap();
        graph.disabled_route_indices.insert(0);
        graph.select_periods(&plan);
        assert_eq!(graph.buffer_label(), "15/32");
        graph.disabled_route_indices.remove(&0);
        graph.devices.insert("mic".into(), mic);
        plan.config.engine.buffer_size = 16;
        for group in graph.buffer_groups(&plan) {
            graph.set_group_period(&group, 16);
        }
        graph.select_periods(&plan);
        assert_eq!(graph.buffer_label(), "16/32");
    }

    #[test]
    fn hotplug_negotiates_only_connected_routes_and_returns_to_minimum() {
        let (plan, mut graph) = mock_graph();
        let usb = graph.devices.remove("usb").unwrap();
        graph.disabled_route_indices.insert(2);
        graph.select_periods(&plan);
        assert_eq!(graph.buffer_label(), "15/32");
        let initial = graph.clone();
        graph.disabled_route_indices.clear();
        graph.devices.insert("usb".into(), usb);
        graph.select_periods(&plan);
        assert!(!initial.same_streams(&graph));
        assert_eq!(graph.buffer_label(), "32/128");
        assert_eq!(
            graph.devices["monitor"]
                .output_config
                .as_ref()
                .unwrap()
                .frames,
            128
        );
        graph.disabled_route_indices.insert(2);
        graph.devices.remove("usb");
        graph.select_periods(&plan);
        assert_eq!(graph.buffer_label(), "15/32");
        assert!(initial.same_streams(&graph));
    }

    #[test]
    fn alias_links_components_and_disjoint_limits_are_respected() {
        let (plan, mut graph) = mock_graph();
        graph.devices.get_mut("other").unwrap().name = "mic".into();
        let sink = graph
            .devices
            .get_mut("sink")
            .unwrap()
            .output_config
            .as_mut()
            .unwrap();
        sink.config = SupportedStreamConfigRange::new(
            1,
            48000,
            48000,
            SupportedBufferSize::Range { min: 32, max: 64 },
            SampleFormat::F32,
        )
        .with_sample_rate(48000);
        graph.select_periods(&plan);
        assert_eq!(graph.buffer_label(), "64/128");
        assert_eq!(
            graph.devices["other"].input_config.as_ref().unwrap().frames,
            128
        );
        assert!(!graph.retry_period(&plan, "sink", false, None));
    }

    #[test]
    fn failed_opens_are_bounded_and_manual_requests_are_preserved() {
        let (mut plan, mut graph) = mock_graph();
        graph.select_periods(&plan);
        let original = graph.clone();
        assert!(graph.retry_period(&plan, "sink", false, None));
        assert_eq!(graph.buffer_label(), "64/128");
        assert!(graph.retry_period(&plan, "other", true, Some(512)));
        assert_eq!(graph.buffer_label(), "128/512");
        assert!(!graph.retry_period(&plan, "other", true, None));
        assert!(graph.same_streams(&original));
        plan.config.engine.buffer_size = 256;
        assert!(!graph.retry_period(&plan, "mic", true, None));
        graph.select_periods(&plan);
        assert_eq!(graph.buffer_label(), "128/512");
        assert_eq!(preferred_frames(&SupportedBufferSize::Unknown, 15), 64);
        assert_eq!(preferred_frames(&SupportedBufferSize::Unknown, 256), 256);
    }
}
