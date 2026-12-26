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
    let name = CFString::from_str(uid);
    let ptr = CFRetained::as_ptr(&name);
    let mut id = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: translate takes a CFStringRef qualifier and writes one AudioDeviceID.
    let err = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject as u32,
            NonNull::from(&address(kAudioHardwarePropertyTranslateUIDToDevice)),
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

pub struct Monitor {
    id: u32,
    alias: String,
    blocks: u32,
    advance: u32,
}

impl Monitor {
    pub fn reconcile(
        previous: &mut Vec<Self>,
        plan: &ValidatedConfig,
        devices: &ResolvedAudioDevices,
    ) {
        let mut monitors = Vec::new();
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
            if !is_bridge(&dev.alias, routes)
                || rx.config.sample_rate() != tx.config.sample_rate()
                || rx.frames != tx.frames
            {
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
            if let Some(index) = previous.iter().position(|monitor| monitor.id == id) {
                monitors.push(previous.swap_remove(index));
                continue;
            }
            // SAFETY: a global address on a live device. Unsupported devices
            // are never written to, even if the selector happens to collide.
            if !unsafe { AudioObjectHasProperty(id, NonNull::from(&MONITOR)) }
                || !advertises(id, MONITOR.mSelector)
            {
                continue;
            }
            if !matches!(
                read(id),
                Some(Status {
                    enabled: false,
                    advance: 0,
                    blocks: 0
                })
            ) {
                continue;
            }
            if request(id, true) {
                tracing::debug!(alias = dev.alias, "requested direct monitor");
                monitors.push(Self {
                    id,
                    alias: dev.alias.clone(),
                    blocks: 0,
                    advance: 0,
                });
            }
        }
        *previous = monitors;
    }

    pub fn poll(&mut self) -> bool {
        let mut advance = 0;
        if let Some(status) = read(self.id) {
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
        request(self.id, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
