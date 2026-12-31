//! DM02 control plane. All property calls run on the engine thread, never
//! on an audio thread. The provider returns the postmix in our existing input.
use cpal::traits::DeviceTrait;
use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectHasProperty, AudioObjectPropertyAddress,
    AudioObjectSetPropertyData, kAudioHardwarePropertyTranslateUIDToDevice,
    kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
};
use objc2_core_foundation::{CFData, CFRetained, CFString, CFType};
use std::mem::size_of;
use std::ptr::{NonNull, null, null_mut};

use crate::{devices::ResolvedAudioDevices, validate::ValidatedConfig};

pub(crate) const fn address(selector: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: 0,
    }
}
const MONITOR: AudioObjectPropertyAddress = address(u32::from_be_bytes(*b"dmon"));
const PTR_SIZE: u32 = size_of::<*const CFType>() as u32;

pub(crate) fn device_id(uid: &str) -> Option<u32> {
    translated_device(
        kAudioObjectSystemObject as u32,
        kAudioHardwarePropertyTranslateUIDToDevice,
        uid,
    )
}

pub(crate) fn translated_device(object: u32, selector: u32, uid: &str) -> Option<u32> {
    let name = CFString::from_str(uid);
    let ptr = CFRetained::as_ptr(&name);
    let mut id = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: translate takes a CFStringRef qualifier and writes one AudioDeviceID.
    let err = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address(selector)),
            PTR_SIZE,
            (&ptr as *const NonNull<CFString>).cast(),
            NonNull::from(&mut size),
            NonNull::from(&mut id).cast(),
        )
    };
    (err == 0 && size == 4 && id != 0).then_some(id)
}

#[derive(Debug, PartialEq)]
struct Status {
    enabled: bool,
    advance: u32,
    blocks: u32,
}

impl Status {
    fn idle(&self) -> bool {
        !self.enabled && self.advance == 0 && self.blocks == 0
    }

    fn parse(packet: &[u8]) -> Option<Self> {
        if packet.len() != 16 || &packet[..4] != b"DM02" {
            return None;
        }
        let field = |offset| u32::from_le_bytes(packet[offset..offset + 4].try_into().unwrap());
        let enabled = field(4);
        (enabled <= 1).then(|| Self {
            enabled: enabled == 1,
            advance: field(8),
            blocks: field(12),
        })
    }
}

// The same fourcc might refer to an unrelated scalar on a different device.
// Require the HAL custom-property descriptor before interpreting any CF pointer.
pub(crate) fn advertises(id: u32, selector: u32) -> bool {
    let list = address(u32::from_be_bytes(*b"cust"));
    let mut entries = [[0u32; 3]; 128];
    let mut size = size_of_val(&entries) as u32;
    // SAFETY: cust returns an array of AudioServerPlugInCustomPropertyInfo
    // (selector, data type, qualifier type), each three consecutive UInt32s.
    let err = unsafe {
        AudioObjectGetPropertyData(
            id,
            NonNull::from(&list),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut entries).cast(),
        )
    };
    err == 0
        && size.is_multiple_of(12)
        && size as usize <= size_of_val(&entries)
        && entries[..size as usize / 12].contains(&[selector, u32::from_be_bytes(*b"plst"), 0])
}

fn is_bridge<'a>(alias: &str, routes: impl Iterator<Item = (&'a str, &'a str)>) -> bool {
    let (mut incoming, mut outgoing) = (false, false);
    for (from, to) in routes {
        if from != to {
            incoming |= to == alias;
            outgoing |= from == alias;
        }
    }
    incoming && outgoing
}

pub(crate) fn data_property(id: u32, selector: u32, max: usize) -> Option<Vec<u8>> {
    let mut ptr: *mut CFType = null_mut();
    let mut size = PTR_SIZE;
    // SAFETY: caller checked the CFPropertyList descriptor. HAL returns a
    // retained reference. Check both the dynamic type and exact wire format.
    let err = unsafe {
        AudioObjectGetPropertyData(
            id,
            NonNull::from(&address(selector)),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut ptr).cast(),
        )
    };
    if err != 0 || size != PTR_SIZE {
        return None;
    }
    let value = unsafe { CFRetained::from_raw(NonNull::new(ptr)?) };
    let data = value.downcast_ref::<CFData>()?;
    if data.len() > max {
        return None;
    }
    Some(data.to_vec())
}

fn read(id: u32) -> Option<Status> {
    Status::parse(&data_property(id, MONITOR.mSelector, 16)?)
}

fn request(id: u32, enable: bool) -> bool {
    let mut packet = [0u8; 16];
    packet[..4].copy_from_slice(b"DM02");
    packet[4] = u8::from(enable);
    let value = CFData::from_bytes(&packet);
    let ptr = CFRetained::as_ptr(&value);
    // SAFETY: HAL takes a pointer to a CFPropertyListRef valid through the call.
    unsafe {
        AudioObjectSetPropertyData(
            id,
            NonNull::from(&MONITOR),
            0,
            null(),
            PTR_SIZE,
            NonNull::from(&ptr).cast(),
        ) == 0
    }
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Endpoint {
    pub id: u32,
    pub uid: String,
    pub driver: String,
    pub rate: u32,
    pub channels: u32,
    pub inline: bool,
    direct: bool,
}

impl Endpoint {
    fn current(&self) -> bool {
        device_id(&self.uid) == Some(self.id)
            && crate::audio::inline_monitor::provider(self.id).as_ref() == Some(&self.driver)
            && advertises(self.id, MONITOR.mSelector)
            && unsafe { AudioObjectHasProperty(self.id, NonNull::from(&MONITOR)) }
    }
}

pub(crate) type MonitorPlan = std::collections::BTreeMap<String, Endpoint>;

pub(crate) fn prepare(
    plan: &ValidatedConfig,
    devices: &ResolvedAudioDevices,
    controls: &crate::provider::RouteControls,
) -> MonitorPlan {
    let mut result = MonitorPlan::new();
    for dev in devices.devices.values() {
        let (Some(input), Some(output), Some(rx), Some(tx)) = (
            &dev.input,
            &dev.output,
            &dev.input_config,
            &dev.output_config,
        ) else {
            continue;
        };
        let routes = plan
            .routes
            .iter()
            .enumerate()
            .filter(|(i, _)| devices.route_enabled(*i))
            .map(|(_, r)| (r.from.as_str(), r.to.as_str()));
        if !is_bridge(&dev.alias, routes) || rx.config.sample_rate() != tx.config.sample_rate() {
            continue;
        }
        let (Ok(uid), Ok(target)) = (input.id(), output.id()) else {
            continue;
        };
        if uid != target {
            continue;
        }
        let Some(id) = device_id(uid.id()) else {
            continue;
        };
        let Some(driver) = crate::audio::inline_monitor::provider(id) else {
            continue;
        };
        let shared = controls.get(&format!("id:{uid}")).is_some_and(|c| c.shared);
        let inline = !shared
            && rx.config.channels() == tx.config.channels()
            && rx.config.sample_format() == cpal::SampleFormat::F32
            && tx.config.sample_format() == cpal::SampleFormat::F32
            && crate::audio::inline_monitor::virtual_transport(id);
        let direct = rx.frames == tx.frames
            && advertises(id, MONITOR.mSelector)
            && crate::inline_loader::timing_driver(uid.id(), &driver);
        result.insert(
            dev.alias.clone(),
            Endpoint {
                id,
                uid: uid.id().to_owned(),
                driver,
                inline,
                rate: rx.config.sample_rate(),
                channels: rx.config.channels().into(),
                direct,
            },
        );
    }
    result
}

pub struct Monitor {
    endpoint: Endpoint,
    alias: String,
    requested: bool,
    blocks: u32,
    advance: u32,
}

impl Monitor {
    pub fn reconcile(previous: &mut Vec<Self>, plan: &MonitorPlan) {
        let mut monitors = Vec::new();
        for (alias, endpoint) in plan {
            if !endpoint.direct
                || monitors
                    .iter()
                    .any(|m: &Monitor| m.endpoint.id == endpoint.id)
            {
                continue;
            }
            if let Some(index) = previous.iter().position(|m| {
                m.endpoint.id == endpoint.id
                    && m.endpoint.uid == endpoint.uid
                    && m.endpoint.driver == endpoint.driver
            }) {
                let mut m = previous.swap_remove(index);
                m.alias = alias.clone();
                monitors.push(m);
                continue;
            }
            let mut monitor = Self {
                endpoint: endpoint.clone(),
                alias: alias.clone(),
                requested: false,
                blocks: 0,
                advance: 0,
            };
            monitor.try_start();
            monitors.push(monitor);
        }
        *previous = monitors;
    }

    fn try_start(&mut self) {
        let e = &self.endpoint;
        if e.current()
            && read(e.id).is_some_and(|status| status.idle())
            && crate::audio::inline_monitor::exclusive_device(e.id) == Some(true)
            && e.current()
        {
            self.requested = request(e.id, true);
        }
    }

    pub fn poll(&mut self) -> bool {
        if !self.requested {
            self.try_start();
            return false;
        }
        if !self.endpoint.current() {
            return false;
        }
        // DM02 is global on older drivers. Observe late joiners, never
        // toggle timestamps in the middle of a shared session.
        let exclusive = crate::audio::inline_monitor::exclusive_device(self.endpoint.id);
        tracing::trace!(?exclusive, alias = self.alias, "direct monitor ownership");
        self.observe(read(self.endpoint.id))
    }

    fn observe(&mut self, status: Option<Status>) -> bool {
        let mut advance = 0;
        if let Some(status) = status {
            // HAL may reset without changing IDs. Retry through the full
            // ownership and exclusivity checks on the next poll only.
            if status.idle() {
                self.requested = false;
            }
            let blocks = status.blocks.wrapping_sub(self.blocks);
            self.blocks = status.blocks;
            if status.enabled && blocks > 0 {
                advance = status.advance;
            }
            tracing::trace!(alias = self.alias, blocks, advance, "direct monitor");
        }
        if self.advance != advance {
            tracing::info!(
                alias = self.alias,
                advance,
                "direct monitor advance in frames"
            );
            self.advance = advance;
        }
        advance > 0
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        if self.requested && self.endpoint.current() && read(self.endpoint.id).is_some() {
            request(self.endpoint.id, false);
        }
    }
}

// APV1 device extension. Verify the HAL owner before interpreting any CF pointers.
const PUBLICATION: u32 = u32::from_be_bytes(*b"apv1");
pub(crate) fn publication(uid: &str) -> Option<(u32, bool)> {
    let owner = if uid == "Koe_UID" {
        "dev.amas.koe.driver"
    } else if uid.starts_with("dev.amas.appcapture.") {
        "dev.amas.appcapture.driver"
    } else {
        return None;
    };
    let id = device_id(uid)?;
    if !advertises(id, PUBLICATION) || crate::audio::inline_monitor::provider(id)? != owner {
        return None;
    }
    let state = data_property(id, PUBLICATION, 5)?;
    match state.as_slice() {
        b"APV1\x01" => Some((id, true)),
        b"APV1\0" => Some((id, false)),
        _ => None,
    }
}
pub(crate) fn publish(uid: &str, visible: bool) -> anyhow::Result<()> {
    let (id, old) = publication(uid)
        .ok_or_else(|| anyhow::anyhow!("公開設定に対応するドライバーが必要です。"))?;
    if old == visible {
        return Ok(());
    }
    let packet = CFData::from_bytes(&[b'A', b'P', b'V', b'1', visible as u8]);
    let ptr = CFRetained::as_ptr(&packet);
    // SAFETY: APV1 takes one retained CFDataRef for the duration of the property write.
    let err = unsafe {
        AudioObjectSetPropertyData(
            id,
            NonNull::from(&address(PUBLICATION)),
            0,
            null(),
            PTR_SIZE,
            NonNull::from(&ptr).cast(),
        )
    };
    anyhow::ensure!(err == 0, "公開設定を変更できませんでした ({err})");
    if publication(uid) != Some((id, visible)) {
        let restore = CFData::from_bytes(&[b'A', b'P', b'V', b'1', old as u8]);
        let previous = CFRetained::as_ptr(&restore);
        // SAFETY: same device and descriptor, checked again after the change.
        if device_id(uid) == Some(id) && advertises(id, PUBLICATION) {
            unsafe {
                AudioObjectSetPropertyData(
                    id,
                    NonNull::from(&address(PUBLICATION)),
                    0,
                    null(),
                    PTR_SIZE,
                    NonNull::from(&previous).cast(),
                );
            }
        }
        anyhow::bail!("公開設定を確認できませんでした。現在の状態を確認してください。")
    }
    Ok(())
}

// Hidden devices are absent from both public lists. The driver's aci1
// registry contains ACInputRecord[32] at most, with no writer secrets.
pub(crate) fn managed_uids() -> Vec<String> {
    let mut result = vec!["Koe_UID".to_owned()];
    let aci = u32::from_be_bytes(*b"aci1");
    if let Some(plugin) = plugin_id("dev.amas.appcapture.driver")
        && advertises(plugin, aci)
        && let Some(records) = data_property(plugin, aci, 160 * 32)
        && records.len().is_multiple_of(160)
    {
        for row in records.as_chunks::<160>().0 {
            let uuid = u128::from_be_bytes(row[144..160].try_into().unwrap());
            result.push(format!("dev.amas.appcapture.{uuid:032x}"));
        }
    }
    result
}

fn plugin_id(owner: &str) -> Option<u32> {
    translated_device(
        kAudioObjectSystemObject as u32,
        objc2_core_audio::kAudioHardwarePropertyTranslateBundleIDToPlugIn,
        owner,
    )
}
pub(crate) fn managed_owner(id: u32) -> Option<String> {
    let mut ptr: *mut CFString = null_mut();
    let mut size = PTR_SIZE;
    // SAFETY: device UID returns a retained CFStringRef.
    if unsafe {
        AudioObjectGetPropertyData(
            id,
            NonNull::from(&address(objc2_core_audio::kAudioDevicePropertyDeviceUID)),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut ptr).cast(),
        )
    } != 0
        || size != PTR_SIZE
    {
        return None;
    }
    let uid = unsafe { CFRetained::from_raw(NonNull::new(ptr)?) }.to_string();
    let owner = if uid == "Koe_UID" {
        "dev.amas.koe.driver"
    } else if uid.starts_with("dev.amas.appcapture.") {
        "dev.amas.appcapture.driver"
    } else {
        return None;
    };
    let plugin = plugin_id(owner)?;
    (device_id(&uid) == Some(id)
        && translated_device(
            plugin,
            objc2_core_audio::kAudioPlugInPropertyTranslateUIDToDevice,
            &uid,
        ) == Some(id))
    .then(|| owner.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_explicit_idle_rearms_direct_after_hal_reset() {
        let mut monitor = Monitor {
            endpoint: Endpoint::default(),
            alias: "fx".into(),
            requested: true,
            blocks: 50,
            advance: 15,
        };
        assert!(!monitor.observe(None));
        assert!(monitor.requested);
        for (enabled, advance, blocks) in
            [(true, 0, 0), (true, 0, 51), (false, 15, 0), (false, 0, 1)]
        {
            assert!(!monitor.observe(Some(Status {
                enabled,
                advance,
                blocks
            })));
            assert!(monitor.requested);
        }
        assert!(!monitor.observe(Some(Status {
            enabled: false,
            advance: 0,
            blocks: 0
        })));
        assert!(!monitor.requested);
        assert_eq!((monitor.advance, monitor.blocks), (0, 0));
    }

    #[test]
    fn requires_both_directions_and_ignores_self_routes() {
        let bridge = |edges: &[(&str, &str)]| is_bridge("fx", edges.iter().copied());
        assert!(!bridge(&[("mic", "fx"), ("fx", "fx")]));
        assert!(!bridge(&[("fx", "phones")]));
        assert!(bridge(&[
            ("mic", "fx"),
            ("music", "fx"),
            ("fx", "left"),
            ("fx", "right")
        ]));
    }

    #[test]
    fn requires_version_exact_size_and_boolean() {
        let mut p = [0; 16];
        assert!(Status::parse(&p).is_none());
        p[..4].copy_from_slice(b"DM02");
        assert!(Status::parse(&p[..15]).is_none());
        p[5] = 1;
        assert!(Status::parse(&p).is_none());
        p[5] = 0;
        p[4] = 1;
        p[8] = 15;
        p[13] = 2;
        assert_eq!(
            Status::parse(&p),
            Some(Status {
                enabled: true,
                advance: 15,
                blocks: 512
            })
        );
    }
}
