//! Determine the actual output port, never the user's default or a display name.
use crate::direct_monitor::{address, device_id};
use objc2_core_audio::*;
use objc2_core_foundation::{CFRetained, CFString};
use std::{
    ffi::c_void,
    ptr::{NonNull, null, null_mut},
    sync::atomic::{AtomicU64, Ordering},
};

fn read<const N: usize>(id: u32, addr: AudioObjectPropertyAddress) -> Option<([u32; N], usize)> {
    let mut result = [0; N];
    let mut size = size_of_val(&result) as u32;
    // SAFETY: The selected HAL properties return one UInt32 or an array of IDs;
    // the supplied byte size never exceeds our local storage.
    let status = unsafe {
        AudioObjectGetPropertyData(
            id,
            NonNull::from(&addr),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut result).cast(),
        )
    };
    (status == 0 && size >= 4 && size % 4 == 0 && size as usize <= size_of_val(&result))
        .then_some((result, size as usize / 4))
}
fn output(selector: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mScope: kAudioObjectPropertyScopeOutput,
        ..address(selector)
    }
}
fn source() -> AudioObjectPropertyAddress {
    output(kAudioDevicePropertyDataSource)
}
fn word(id: u32, addr: AudioObjectPropertyAddress) -> Option<u32> {
    read::<1>(id, addr).map(|(v, _)| v[0])
}

fn classify(transport: Option<u32>, active: Option<u32>, headphones: bool) -> (bool, &'static str) {
    if transport == Some(kAudioDeviceTransportTypeBuiltIn) {
        if let Some(port) = active {
            // The active selector takes precedence over the static stream descriptor.
            return if matches!(&port.to_be_bytes(), b"hdpn" | b"hdph") {
                (true, "headphones")
            } else {
                (false, "built_in_speaker_or_unknown")
            };
        }
        return (false, "built_in_speaker_or_unknown");
    }
    if headphones
        && transport.is_some_and(|t| {
            [
                kAudioDeviceTransportTypeUSB,
                kAudioDeviceTransportTypeBluetooth,
                kAudioDeviceTransportTypeBluetoothLE,
            ]
            .contains(&t)
        })
    {
        (true, "headphone_terminal")
    } else {
        (false, "headphones_not_verified")
    }
}
fn model(id: u32) -> Option<String> {
    let mut ptr: *mut CFString = null_mut();
    let mut size = size_of_val(&ptr) as u32;
    // SAFETY: HAL returns a retained CFStringRef for model UID.
    let status = unsafe {
        AudioObjectGetPropertyData(
            id,
            NonNull::from(&address(kAudioDevicePropertyModelUID)),
            0,
            null(),
            NonNull::from(&mut size),
            NonNull::from(&mut ptr).cast(),
        )
    };
    if status != 0 || size as usize != size_of_val(&ptr) {
        return None;
    }
    Some(unsafe { CFRetained::from_raw(NonNull::new(ptr)?) }.to_string())
}
fn related(id: u32) -> Vec<u32> {
    read::<32>(id, address(kAudioDevicePropertyRelatedDevices))
        .map_or_else(Vec::new, |(values, n)| values[..n].to_vec())
}
fn kraken(id: u32) -> bool {
    // This particular USB headset reports a generic 'spkr' terminal. Match
    // HAL's model UID including the USB vendor/product IDs, never display names.
    word(id, address(kAudioDevicePropertyTransportType)) == Some(kAudioDeviceTransportTypeUSB)
        && model(id).as_deref() == Some("Razer Kraken X USB:1532:0526")
}
fn inspect(id: u32) -> (bool, &'static str) {
    let transport = word(id, address(kAudioDevicePropertyTransportType));
    let active = word(id, source());
    if active.is_none() && transport == Some(kAudioDeviceTransportTypeUSB) && kraken(id) {
        return (true, "usb_headset_1532_0526");
    }
    let headphones =
        read::<32>(id, output(kAudioDevicePropertyStreams)).is_some_and(|(streams, n)| {
            streams[..n].iter().all(|s| {
                word(*s, address(kAudioStreamPropertyTerminalType))
                    == Some(kAudioStreamTerminalTypeHeadphones)
            })
        });
    classify(transport, active, headphones)
}
// Only pair two one-way physical engines with a unique reciprocal relationship.
// Grouping alone cannot identify an endpoint as a headphone.
struct Engine {
    hal: u32,
    input: bool,
    transport: u32,
    siblings: Vec<u32>,
}
fn peer(engines: &[Engine], e: &Engine) -> Option<u32> {
    let mut peers = engines.iter().filter(|other| {
        other.input != e.input
            && other.transport == e.transport
            && e.hal != other.hal
            && e.siblings.contains(&other.hal)
            && other.siblings.contains(&e.hal)
    });
    let id = peers.next()?.hal;
    peers.next().is_none().then_some(id)
}
fn unique_pair(engines: &[Engine], input: &Engine) -> Option<usize> {
    let out = peer(engines, input)?;
    let index = engines.iter().position(|e| e.hal == out)?;
    (peer(engines, &engines[index]) == Some(input.hal)).then_some(index)
}

fn monitor_candidate(safe: bool, reason: &str, input: u32) -> bool {
    safe && match reason {
        "headphone_terminal" => true,
        "usb_headset_1532_0526" => kraken(input),
        _ => false,
    }
}

fn group(d: &mut audiorouter_core::DevicesResponse) {
    let physical = d
        .all
        .iter()
        .filter_map(|dev| {
            if (dev.max_input_channels > 0) == (dev.max_output_channels > 0) {
                return None;
            }
            let hal = device_id(&dev.uid)?;
            let transport = word(hal, address(kAudioDevicePropertyTransportType))?;
            if ![
                kAudioDeviceTransportTypeUSB,
                kAudioDeviceTransportTypeBluetooth,
                kAudioDeviceTransportTypeBluetoothLE,
                kAudioDeviceTransportTypeThunderbolt,
                kAudioDeviceTransportTypeFireWire,
            ]
            .contains(&transport)
            {
                return None;
            }
            let siblings = related(hal);
            Some((
                dev.id.clone(),
                Engine {
                    hal,
                    transport,
                    input: dev.max_input_channels > 0,
                    siblings,
                },
            ))
        })
        .collect::<Vec<_>>();
    let (keys, engines): (Vec<_>, Vec<_>) = physical.into_iter().unzip();
    for (id, input) in keys.iter().zip(&engines).filter(|(_, e)| e.input) {
        let Some(index) = unique_pair(&engines, input) else {
            continue;
        };
        // Use HAL evidence directly. Display grouping alone is never sufficient.
        if let Some(out) = d.outputs.iter().find(|o| o.id == keys[index])
            && monitor_candidate(out.safe_monitor, &out.monitor_reason, input.hal)
        {
            for dev in d
                .inputs
                .iter_mut()
                .chain(&mut d.all)
                .filter(|dev| dev.id == *id)
            {
                dev.monitor_output_id = Some(out.id.clone());
            }
        }
        for device in d
            .outputs
            .iter_mut()
            .chain(&mut d.all)
            .filter(|dev| dev.id == keys[index])
        {
            device.group_id.clone_from(id);
        }
    }
}
pub fn enrich(d: &mut audiorouter_core::DevicesResponse) {
    // CPAL does not expose transport for every Core Audio endpoint.
    for dev in &mut d.all {
        dev.physical = device_id(&dev.uid)
            .and_then(|id| word(id, address(kAudioDevicePropertyTransportType)))
            .is_some_and(|kind| {
                [
                    kAudioDeviceTransportTypeBuiltIn,
                    kAudioDeviceTransportTypeUSB,
                    kAudioDeviceTransportTypeBluetooth,
                    kAudioDeviceTransportTypeBluetoothLE,
                    kAudioDeviceTransportTypeThunderbolt,
                    kAudioDeviceTransportTypeFireWire,
                    kAudioDeviceTransportTypeHDMI,
                    kAudioDeviceTransportTypeDisplayPort,
                    kAudioDeviceTransportTypePCI,
                ]
                .contains(&kind)
            });
    }
    for dev in d.inputs.iter_mut().chain(&mut d.outputs) {
        dev.physical = d
            .all
            .iter()
            .any(|other| other.id == dev.id && other.physical);
    }
    for dev in &mut d.outputs {
        let (safe, reason) = device_id(&dev.uid)
            .map(inspect)
            .unwrap_or((false, "output_unavailable"));
        dev.safe_monitor = safe;
        dev.monitor_reason = reason.into();
        for other in d
            .all
            .iter_mut()
            .chain(&mut d.inputs)
            .filter(|other| other.id == dev.id)
        {
            other.safe_monitor = safe;
            other.monitor_reason = reason.into();
        }
    }
    group(d);
}

// A built-in headphone jack can switch to speakers without changing its UID.
// HAL listeners only publish a number. No caller-owned pointer crosses the FFI.
// High bits form a change token. Inspecting a safe port can acknowledge only
// the exact notification seen before the HAL query, never a later unplug.
static CHANGED: AtomicU64 = AtomicU64::new(0);
fn invalidate(id: u32) {
    let mut old = CHANGED.load(Ordering::Acquire);
    loop {
        let next = (old >> 32).wrapping_add(1) << 32 | id as u64;
        match CHANGED.compare_exchange_weak(old, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return,
            Err(seen) => old = seen,
        }
    }
}
fn acknowledge(id: u32, token: u64) {
    if token as u32 == id {
        let _ = CHANGED.compare_exchange(
            token,
            token & !0xffff_ffff,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}
unsafe extern "C-unwind" fn changed(
    id: u32,
    _: u32,
    _: NonNull<AudioObjectPropertyAddress>,
    _: *mut c_void,
) -> i32 {
    invalidate(id);
    0
}
pub fn pending() -> bool {
    CHANGED.load(Ordering::Acquire) as u32 != 0
}
pub fn gated(id: u32) -> bool {
    id != 0 && CHANGED.load(Ordering::Acquire) as u32 == id
}
pub(crate) fn output_id(uid: &str) -> Result<u32, cpal::Error> {
    device_id(uid).ok_or_else(|| cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable))
}
fn watch_target(
    id: Option<u32>,
    transport: impl FnOnce(u32) -> Option<u32>,
) -> anyhow::Result<Option<u32>> {
    let Some(id) = id else { return Ok(None) };
    anyhow::ensure!(
        transport(id) == Some(kAudioDeviceTransportTypeBuiltIn),
        "cannot verify built-in headphone transport"
    );
    Ok(Some(id))
}
#[derive(Default)]
pub struct Jack(Option<u32>);
impl Jack {
    pub fn switches_away(&self, uid: Option<&str>) -> bool {
        self.0.is_some() && self.0 != uid.and_then(device_id)
    }
    pub fn watch(&mut self, uid: Option<&str>) -> anyhow::Result<()> {
        let next = watch_target(uid.map(output_id).transpose()?, |id| {
            word(id, address(kAudioDevicePropertyTransportType))
        })?;
        if self.0 != next {
            self.detach();
            if let Some(id) = next {
                // SAFETY: callback and registration are static and carry no context.
                let status = unsafe {
                    AudioObjectAddPropertyListener(
                        id,
                        NonNull::from(&source()),
                        Some(changed),
                        null_mut(),
                    )
                };
                anyhow::ensure!(status == 0, "headphone source notifications unavailable");
                self.0 = Some(id);
            }
        }
        if let Some(id) = next {
            let token = CHANGED.load(Ordering::Acquire);
            if !inspect(id).0 {
                invalidate(id);
                anyhow::bail!("headphones disconnected");
            }
            acknowledge(id, token);
        }
        Ok(())
    }
    fn detach(&mut self) {
        if let Some(id) = self.0.take() {
            // SAFETY: identical listener and context as registration above.
            unsafe {
                AudioObjectRemovePropertyListener(
                    id,
                    NonNull::from(&source()),
                    Some(changed),
                    null_mut(),
                );
            }
            acknowledge(id, CHANGED.load(Ordering::Acquire));
        }
    }
}
impl Drop for Jack {
    fn drop(&mut self) {
        self.detach()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grouping_needs_unique_reciprocal_opposite_sides() {
        let engine = |hal, input, siblings| Engine {
            hal,
            input,
            siblings,
            transport: kAudioDeviceTransportTypeUSB,
        };
        let mut list = vec![engine(3, true, vec![4, 5]), engine(4, false, vec![])];
        assert_eq!(peer(&list, &list[0]), None);
        list[1].siblings.push(3);
        assert_eq!(peer(&list, &list[0]), Some(4));
        assert_eq!(peer(&list, &list[1]), Some(3));
        assert_eq!(unique_pair(&list, &list[0]), Some(1));
        list.push(engine(6, true, vec![4]));
        list[1].siblings.push(6);
        assert_eq!(unique_pair(&list, &list[0]), None);
        list.push(engine(5, false, vec![3]));
        assert_eq!(peer(&list, &list[0]), None);
    }
    #[test]
    fn split_monitor_needs_verified_headphone_terminal() {
        assert!(monitor_candidate(true, "headphone_terminal", 0));
        assert!(!monitor_candidate(false, "headphone_terminal", 0));
        assert!(!monitor_candidate(true, "unknown", 0));
        assert!(!monitor_candidate(true, "headphones", 0));
    }
    #[test]
    fn unavailable_output_cannot_disable_jack_monitoring() {
        let missing = "dev.amas.test.missing-output";
        assert_eq!(
            output_id(missing).unwrap_err().kind(),
            cpal::ErrorKind::DeviceNotAvailable
        );
        assert!(Jack::default().watch(Some(missing)).is_err());
        assert!(watch_target(Some(77), |_| None).is_err());
        assert!(watch_target(Some(77), |_| Some(kAudioDeviceTransportTypeUSB)).is_err());
        assert_eq!(watch_target(None, |_| unreachable!()).unwrap(), None);
    }
    #[test]
    fn unplug_between_query_and_ack_stays_gated() {
        invalidate(77);
        let seen = CHANGED.load(Ordering::Acquire);
        invalidate(77);
        acknowledge(77, seen);
        assert!(gated(77));
        assert!(!gated(88));
        acknowledge(77, CHANGED.load(Ordering::Acquire));
        assert!(!pending());
    }
    #[test]
    fn switching_source_overrides_stale_terminal() {
        let built = Some(kAudioDeviceTransportTypeBuiltIn);
        assert!(classify(built, Some(u32::from_be_bytes(*b"hdpn")), false).0);
        assert!(!classify(built, Some(u32::from_be_bytes(*b"ispk")), true).0);
        assert!(!classify(Some(kAudioDeviceTransportTypeUSB), None, false).0);
        assert!(classify(Some(kAudioDeviceTransportTypeUSB), None, true).0);
        assert!(!classify(None, None, false).0);
    }
}
