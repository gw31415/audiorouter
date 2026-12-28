//! Control plane for the optional macOS loopback plug-in. A configuration
//! owns a set of devices. No audio samples cross this interface.
use crate::{error::AppError, validate::ValidatedConfig};
use anyhow::{Context, Result as AnyResult, ensure};
pub use audiorouter::virtual_config::{Entry, File};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub fn published_ids(dir: &Path, root: &Path) -> AnyResult<BTreeMap<String, String>> {
    let path = dir.join("virtual-registry.json");
    if !path.try_exists()? {
        return Ok(BTreeMap::new());
    }
    let data: Value = serde_json::from_slice(&std::fs::read(path)?)?;
    if data["published"].is_null() || data["published"]["root"] != json!(root.canonicalize()?) {
        return Ok(BTreeMap::new());
    }
    let config = serde_json::from_value(data["published"]["config"].clone())?;
    let reg = Registry::read(dir, data)?;
    reg.validate(&config)?;
    reg.entries
        .iter()
        .map(|(id, e)| Ok((id.clone(), reg.device_uid(&e.name)?)))
        .collect()
}

pub(crate) use audiorouter::virtual_config::valid_id;

pub const UID_PREFIX: &str = "dev.amas.virtualmix.";
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Registry {
    owner: [u8; 8],
    entries: BTreeMap<String, Identity>,
    #[serde(skip)]
    preserved: BTreeSet<String>,
    #[cfg(target_os = "macos")]
    #[serde(skip)]
    expected_previous: Option<Vec<u8>>,
    // An ambiguous HAL write must leave its durable intent for reconciliation.
    #[serde(skip)]
    pub(crate) write_attempted: std::cell::Cell<bool>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Identity {
    #[serde(default)]
    limiter: bool,
    name: String,
    uuid: [u8; 16],
}
fn random<const N: usize>() -> AnyResult<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(bytes)
}
const ORIGINAL: &str = "dev.amas.audiorouter.";
fn uid(uuid: &[u8; 16], original: bool) -> String {
    let prefix = if original { ORIGINAL } else { UID_PREFIX };
    format!("{prefix}{:032x}", u128::from_be_bytes(*uuid))
}
impl Registry {
    fn expect_previous(&mut self, previous: Option<&(Registry, ValidatedConfig)>) -> AnyResult<()> {
        #[cfg(target_os = "macos")]
        {
            self.expected_previous = Some(match previous {
                Some((registry, plan)) => mac::packet(registry, plan)?,
                None => self.owner.to_vec(),
            });
        }
        #[cfg(not(target_os = "macos"))]
        let _ = previous;
        Ok(())
    }

    // The configuration and registry format stay portable. Import only
    // machine-local, explicitly observed UIDs, never names or timestamps.
    pub fn read(dir: &Path, data: Value) -> AnyResult<Self> {
        let mut reg: Self = serde_json::from_value(data)?;
        let file = dir.join("preserved-mix-uids.json");
        if file.try_exists()? {
            reg.preserved = serde_json::from_slice(&std::fs::read(file)?)?;
            ensure!(
                reg.preserved
                    .iter()
                    .all(|id| id.starts_with(ORIGINAL) && crate::devices::mix_token(id).is_some()),
                "invalid mix UID receipt"
            );
        }
        Ok(reg)
    }
    fn full_uid(&self, uuid: &[u8; 16]) -> String {
        let old = uid(uuid, true);
        if self.preserved.contains(&old) {
            old
        } else {
            uid(uuid, false)
        }
    }
    // The logical key belongs in portable virtual.toml; only the private
    // registry holds the machine-local UUID. Removing a key retires its UUID.
    pub fn reconcile(&mut self, entries: &[(String, String)]) -> AnyResult<()> {
        if self.owner == [0; 8] {
            self.owner = random()?
        }
        let mut next = BTreeMap::new();
        for (id, name) in entries {
            ensure!(valid_id(id), "invalid virtual id");
            let uuid = if let Some(prev) = self.entries.get(id) {
                prev.uuid
            } else {
                let mut u: [u8; 16] = random()?;
                u[6] = (u[6] & 0xf) | 0x40;
                u[8] = (u[8] & 0x3f) | 0x80;
                u
            };
            ensure!(
                next.insert(
                    id.clone(),
                    Identity {
                        limiter: self.entries.get(id).is_some_and(|e| e.limiter),
                        name: name.clone(),
                        uuid
                    }
                )
                .is_none(),
                "duplicate virtual id"
            );
        }
        self.entries = next;
        Ok(())
    }
    pub fn reconcile_file(&mut self, entries: &[Entry]) -> AnyResult<()> {
        self.reconcile(
            &entries
                .iter()
                .map(|d| (d.id.clone(), d.device.name.clone()))
                .collect::<Vec<_>>(),
        )?;
        for d in entries {
            self.entries
                .get_mut(&d.id)
                .context("missing virtual ID")?
                .limiter = d.limiter;
        }
        Ok(())
    }
    fn validate(&self, plan: &crate::config::Config) -> AnyResult<()> {
        let mut uuids = BTreeSet::new();
        let mut names = BTreeSet::new();
        ensure!(
            self.owner != [0; 8]
                && self.entries.len() == plan.virtual_devices.len()
                && self.entries.iter().all(|(id, e)| valid_id(id)
                    && e.uuid != [0; 16]
                    && uuids.insert(e.uuid)
                    && names.insert(&e.name)
                    && plan.virtual_devices.iter().any(|d| d.name == e.name)),
            "virtual registry does not match its accepted publication"
        );
        Ok(())
    }
    pub fn published_entries(&self, plan: &crate::config::Config) -> AnyResult<Vec<Value>> {
        self.validate(plan)?;
        plan.virtual_devices
            .iter()
            .map(|device| {
                let (id, _) = self
                    .entries
                    .iter()
                    .find(|(_, entry)| entry.name == device.name)
                    .context("unregistered virtual device")?;
                Ok(self.describe(id, device))
            })
            .collect()
    }
    pub fn device_uid(&self, name: &str) -> AnyResult<String> {
        Ok(self.full_uid(&self.uuid(name)?))
    }
    fn uuid(&self, name: &str) -> AnyResult<[u8; 16]> {
        Ok(self
            .entries
            .values()
            .find(|e| e.name == name)
            .context("unregistered virtual device")?
            .uuid)
    }
    pub fn removed_uids(&self, next: &Self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|(id, _)| !next.entries.contains_key(*id))
            .map(|(_, entry)| self.full_uid(&entry.uuid))
            .collect()
    }
    pub fn describe(&self, id: &str, d: &crate::config::VirtualDeviceConfig) -> Value {
        let mut v = json!(d);
        v["input_only"] = json!(d.input_only);
        v["published"] = json!(d.published);
        v["low_latency"] = json!(d.low_latency);
        v["id"] = json!(id);
        v["limiter"] = json!(self.entries.get(id).is_some_and(|e| e.limiter));
        v["uid"] = json!(self.entries.get(id).map(|e| self.full_uid(&e.uuid)));
        v
    }
}
#[cfg(target_os = "macos")]
pub use mac::{BUNDLE_ID, begin, installed};

#[cfg(not(target_os = "macos"))]
pub fn check(_: &Registry, plan: &ValidatedConfig) -> Result<(), AppError> {
    if plan.config.virtual_devices.is_empty() {
        Ok(())
    } else {
        Err(AppError::config("[[virtual_devices]] requires macOS"))
    }
}

#[cfg(not(target_os = "macos"))]
pub struct Change;
#[cfg(not(target_os = "macos"))]
impl Change {
    pub fn commit(self) {}
}
#[cfg(not(target_os = "macos"))]
pub fn begin(path: &Registry, plan: &ValidatedConfig) -> Result<Change, AppError> {
    check(path, plan)?;
    Ok(Change)
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use crate::direct_monitor::{address, advertises, data_property, device_id};
    use cpal::traits::{DeviceTrait, HostTrait};
    use objc2_core_audio::{
        AudioObjectGetPropertyData, AudioObjectSetPropertyData,
        kAudioHardwarePropertyTranslateBundleIDToPlugIn, kAudioObjectSystemObject,
    };
    use objc2_core_foundation::{CFData, CFRetained, CFString};
    use std::ptr::{NonNull, null};
    use std::time::{Duration, Instant};

    pub const BUNDLE_ID: &str = "dev.amas.virtualmix.driver";

    const LIST: u32 = u32::from_be_bytes(*b"arv2");
    const RECORD: usize = 160;
    // Flag opt-outs only, keeping legacy records in automatic mode.
    const DISABLE_LOW_LATENCY: u32 = 1 << 31;
    const INPUT_ONLY: u32 = 1 << 30;
    const PRESERVE_UID: u32 = 1 << 29;
    const MAX: usize = 32;
    type Owner = [u8; 8];
    const INSTALL: &str = "VirtualMix.driver unavailable. Install VirtualMix from https://github.com/gw31415/virtualmix before using [[virtual_devices]].";

    pub fn installed() -> bool {
        plugin().is_some()
    }
    fn plugin() -> Option<u32> {
        let bundle = CFString::from_str(BUNDLE_ID);
        let ptr = CFRetained::as_ptr(&bundle);
        let mut id = 0u32;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: bidp takes a CFStringRef qualifier and returns an AudioObjectID.
        let status = unsafe {
            AudioObjectGetPropertyData(
                kAudioObjectSystemObject as u32,
                NonNull::from(&address(kAudioHardwarePropertyTranslateBundleIDToPlugIn)),
                size_of_val(&ptr) as u32,
                (&ptr as *const NonNull<CFString>).cast(),
                NonNull::from(&mut size),
                NonNull::from(&mut id).cast(),
            )
        };
        (status == 0 && size == 4 && id != 0 && advertises(id, LIST)).then_some(id)
    }

    pub(super) fn packet(registry: &Registry, plan: &ValidatedConfig) -> Result<Vec<u8>, AppError> {
        let key = registry.owner;
        let mut bytes = key.to_vec();
        for dev in &plan.config.virtual_devices {
            let mut record = [0; RECORD];
            record[..8].copy_from_slice(&key);
            record[8..12].copy_from_slice(&plan.config.engine.sample_rate.to_le_bytes());
            let flags = if dev.low_latency {
                0
            } else {
                DISABLE_LOW_LATENCY
            };
            let name = registry
                .device_uid(&dev.name)
                .map_err(|e| AppError::config(e.to_string()))?;
            let flags = flags
                | if name.starts_with(ORIGINAL) {
                    PRESERVE_UID
                } else {
                    0
                };
            record[12..16].copy_from_slice(
                &(u32::from(dev.channels)
                    | flags
                    | if dev.published { 0 } else { 0x1000_0000 }
                    | if dev.input_only { INPUT_ONLY } else { 0 })
                .to_le_bytes(),
            );
            record[16..16 + dev.name.len()].copy_from_slice(dev.name.as_bytes());
            record[144..].copy_from_slice(
                &registry
                    .uuid(&dev.name)
                    .map_err(|e| AppError::config(e.to_string()))?,
            );
            bytes.extend(record);
        }
        Ok(bytes)
    }

    fn previous(key: Owner, table: &[u8]) -> Result<Vec<u8>, AppError> {
        if !table.len().is_multiple_of(RECORD) || table.len() > MAX * RECORD {
            return Err(AppError::runtime("invalid VirtualMix.driver response"));
        }
        let mut bytes = key.to_vec();
        for record in table
            .as_chunks::<RECORD>()
            .0
            .iter()
            .filter(|r| r[..8] == key)
        {
            bytes.extend(record);
        }
        Ok(bytes)
    }

    fn write(id: u32, bytes: &[u8]) -> Result<(), AppError> {
        let data = CFData::from_bytes(bytes);
        let ptr = CFRetained::as_ptr(&data);
        // SAFETY: arv2 is advertised as a CFPropertyListRef. data lives
        // through this synchronous call, including when removing the last device.
        let status = unsafe {
            AudioObjectSetPropertyData(
                id,
                NonNull::from(&address(LIST)),
                0,
                null(),
                size_of_val(&ptr) as u32,
                NonNull::from(&ptr).cast(),
            )
        };
        if status == 0 {
            Ok(())
        } else {
            Err(AppError::runtime(format!(
                "VirtualMix.driver rejected the update ({status:#x}). Check for duplicate names, busy format changes or the {MAX}-device limit."
            )))
        }
    }

    // On a failed stream open restore just this file's previous declarations.
    #[derive(Default)]
    pub struct Change(Option<Update>);
    impl Change {
        pub fn commit(mut self) {
            self.0 = None;
        }
    }
    impl Drop for Change {
        fn drop(&mut self) {
            if let Some(update) = self.0.take() {
                if !matches_table(update.id, &update.new) {
                    tracing::error!("virtual device owner table changed; skipping rollback");
                } else if let Err(e) = write(update.id, &update.old) {
                    tracing::error!("could not restore virtual devices: {e}");
                }
            }
        }
    }

    fn matches_table(id: u32, expected: &[u8]) -> bool {
        plugin() == Some(id)
            && data_property(id, LIST, MAX * RECORD)
                .and_then(|table| previous(expected[..8].try_into().ok()?, &table).ok())
                .is_some_and(|current| current == expected)
    }

    struct Update {
        id: u32,
        old: Vec<u8>,
        new: Vec<u8>,
    }

    fn prepare(path: &Registry, plan: &ValidatedConfig) -> Result<Option<Update>, AppError> {
        let devices = &plan.config.virtual_devices;
        let Some(id) = plugin() else {
            return if devices.is_empty()
                && path.expected_previous.as_ref().is_none_or(|v| v.len() == 8)
            {
                Ok(None)
            } else {
                Err(AppError::runtime(INSTALL))
            };
        };
        let key = path.owner;
        let table = data_property(id, LIST, MAX * RECORD)
            .ok_or_else(|| AppError::runtime("cannot read VirtualMix.driver device list"))?;
        let old = previous(key, &table)?;
        let new = packet(path, plan)?;
        // A normal restore can repopulate an empty owner table. A transaction
        // may only replace its captured predecessor, or observe its own result.
        let predecessor = path.expected_previous.as_deref().unwrap_or(&key);
        if old != new && old != predecessor {
            return Err(AppError::runtime("conflict: virtual owner table changed"));
        }
        for record in table.as_chunks::<RECORD>().0 {
            if record[..8] != key
                && [predecessor, &new].iter().any(|bytes| {
                    bytes[8..]
                        .as_chunks::<RECORD>()
                        .0
                        .iter()
                        .any(|ours| ours[144..] == record[144..])
                })
            {
                return Err(AppError::runtime(
                    "conflict: a virtual UID belongs to another owner",
                ));
            }
        }
        // Never create a duplicate while the former driver still publishes
        // this identity. The same check protects a hidden microphone writer.
        for dev in devices {
            let name = path
                .device_uid(&dev.name)
                .map_err(|e| AppError::config(e.to_string()))?;
            for candidate in [name.clone(), format!("{name}.writer")] {
                if let Some(object) = device_id(&candidate)
                    // The hidden .writer is omitted from kAudioPlugInPropertyDeviceList.
                    // Require the verified VirtualMix plug-in to resolve exactly the
                    // same object as the system for both public and hidden UIDs.
                    && crate::direct_monitor::translated_device(
                        id, objc2_core_audio::kAudioPlugInPropertyTranslateUIDToDevice, &candidate,
                    ) != Some(object)
                {
                    return Err(AppError::runtime(format!(
                        "UID {candidate} already belongs to another HAL driver"
                    )));
                }
            }
        }
        if old == new && devices.is_empty() {
            return Ok(None);
        }
        if table.len() + new.len() - old.len() > MAX * RECORD {
            return Err(AppError::config(format!(
                "the driver supports at most {MAX} virtual devices across all configurations"
            )));
        }
        // An old route left in the file would keep its own pending deletion
        // alive forever, since a busy device remains visible in Core Audio.
        for record in old[8..].as_chunks::<RECORD>().0 {
            let name = std::ffi::CStr::from_bytes_until_nul(&record[16..144])
                .ok()
                .and_then(|s| s.to_str().ok())
                .ok_or_else(|| AppError::runtime("invalid virtual device name from driver"))?;
            let same_format = new[8..].as_chunks::<RECORD>().0.iter().any(|candidate| {
                candidate[144..] == record[144..]
                    && candidate[8..12] == record[8..12]
                    && candidate[12..15] == record[12..15]
                    && (candidate[15] ^ record[15]) & 0x60 == 0
                    && candidate[16..144] == record[16..144]
            });
            if !same_format
                && let Some(object) = device_id(&uid(
                    record[144..].try_into().unwrap(),
                    record[15] & 0x20 != 0,
                ))
            {
                let mut running = 0u32;
                let mut size = 4u32;
                // SAFETY: DeviceIsRunning is a single UInt32 on the device global scope.
                let status = unsafe {
                    AudioObjectGetPropertyData(
                        object,
                        NonNull::from(&address(
                            objc2_core_audio::kAudioDevicePropertyDeviceIsRunning,
                        )),
                        0,
                        std::ptr::null(),
                        NonNull::from(&mut size),
                        NonNull::from(&mut running).cast(),
                    )
                };
                if status != 0 || size != 4 || running != 0 {
                    return Err(AppError::config(format!(
                        "conflict: 仮想デバイス「{name}」の使用を停止してから変更してください。"
                    )));
                }
            }
            if !devices.iter().any(|d| d.name == name)
                && plan
                    .devices
                    .iter()
                    .any(|d| d.device == name && (d.needs_input || d.needs_output))
            {
                return Err(AppError::config(format!(
                    "remove routes using virtual device {name:?} before deleting it"
                )));
            }
        }
        if !devices.is_empty() {
            for device in cpal::default_host()
                .devices()
                .map_err(|e| AppError::runtime(e.to_string()))?
            {
                // The HAL object may disappear during the collision check.
                // Fail this publication instead of formatting a stale device.
                let description = device
                    .description()
                    .map_err(|e| AppError::runtime(e.to_string()))?;
                let name = description.name();
                if devices.iter().any(|d| d.name == name)
                    && !device
                        .id()
                        .is_ok_and(|id| path.device_uid(name).is_ok_and(|u| id.id() == u))
                {
                    return Err(AppError::config(format!(
                        "virtual device name {name:?} is already in use"
                    )));
                }
            }
        }
        Ok(Some(Update { id, old, new }))
    }

    pub fn begin(path: &Registry, plan: &ValidatedConfig) -> Result<Change, AppError> {
        path.validate(&plan.config)
            .map_err(|e| AppError::config(e.to_string()))?;
        let Some(Update { id, old, new }) = prepare(path, plan)? else {
            return Ok(Change::default());
        };
        let mut change = Change::default();
        if new != old {
            if !matches_table(id, &old) {
                return Err(AppError::runtime(
                    "conflict: virtual table changed before publication",
                ));
            }
            path.write_attempted.set(true);
            if let Err(e) = write(id, &new) {
                path.write_attempted.set(!matches_table(id, &old));
                return Err(e);
            }
            change.0 = Some(Update {
                id,
                old,
                new: new.clone(),
            });
        }
        // HAL publishes inventory asynchronously after PropertiesChanged.
        // Wait only on the control thread, never on a device's I/O thread.
        let deadline = Instant::now() + Duration::from_secs(2);
        for device in &plan.config.virtual_devices {
            let name = path
                .device_uid(&device.name)
                .map_err(|e| AppError::config(e.to_string()))?;
            while device_id(&name).is_none()
                || device.input_only && device_id(&format!("{name}.writer")).is_none()
            {
                if Instant::now() >= deadline {
                    return Err(AppError::runtime(format!(
                        "Core Audio did not publish {:?}",
                        device.name
                    )));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        if !matches_table(id, &new) {
            return Err(AppError::runtime("conflict: virtual table readback failed"));
        }
        Ok(change)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn packet_preserves_channel_count_and_encodes_independent_modes() {
            let plan = crate::validate::validate_config(
                toml::from_str(
                    r#"
[[virtual_devices]]
name = "Recording"
channels = 16
low_latency = false
[[virtual_devices]]
name = "Voice"
channels = 2
low_latency = true
input_only = true
"#,
                )
                .unwrap(),
            )
            .unwrap();
            let mut reg = Registry::default();
            reg.reconcile(&[
                ("one".into(), "Recording".into()),
                ("two".into(), "Voice".into()),
            ])
            .unwrap();
            let key = reg.owner;
            let bytes = packet(&reg, &plan).unwrap();
            assert_eq!(&bytes[20..24], &[16, 0, 0, 0x80]);
            assert_eq!(&bytes[RECORD + 20..RECORD + 24], &[2, 0, 0, 0x40]);
            assert_eq!(previous(key, &bytes[8..]).unwrap(), bytes);
            let old = uid(&reg.uuid("Voice").unwrap(), true);
            let state = tempfile::tempdir().unwrap();
            std::fs::write(
                state.path().join("preserved-mix-uids.json"),
                json!([old]).to_string(),
            )
            .unwrap();
            let mut restored = Registry::read(state.path(), json!(reg)).unwrap();
            assert_eq!(json!(reg), json!(restored));
            assert_eq!(restored.device_uid("Voice").unwrap(), old);
            let flags = packet(&restored, &plan).unwrap();
            assert_eq!(flags[23], 0x80);
            assert_eq!(flags[RECORD + 23], 0x60);
            restored
                .reconcile(&[("two".into(), "Renamed".into())])
                .unwrap();
            assert_eq!(restored.device_uid("Renamed").unwrap(), old);
            restored.reconcile(&[]).unwrap();
            restored
                .reconcile(&[("two".into(), "Voice".into())])
                .unwrap();
            assert!(
                restored
                    .device_uid("Voice")
                    .unwrap()
                    .starts_with(UID_PREFIX)
            );
        }

        #[test]
        fn driver_packet_is_owner_scoped_and_utf8() {
            let plan = crate::validate::validate_config(
                toml::from_str("[[virtual_devices]]\nname='通話'\nchannels=1").unwrap(),
            )
            .unwrap();
            let mut r = Registry::default();
            r.reconcile(&[("one".into(), "通話".into())]).unwrap();
            let a = r.owner;
            let one = packet(&r, &plan).unwrap();
            r.owner = random().unwrap();
            let b = r.owner;
            let two = packet(&r, &plan).unwrap();
            assert_ne!(a, b);
            assert_eq!(one.len(), 8 + RECORD);
            assert_eq!(&one[16..20], &48000u32.to_le_bytes());
            assert_eq!(&one[20..24], &1u32.to_le_bytes());
            assert_eq!(&one[24..30], "通話".as_bytes());
            let table = [&one[8..], &two[8..]].concat();
            assert_eq!(previous(b, &table).unwrap(), two);
            assert_eq!(previous(a, &[]).unwrap(), a);
            assert!(previous(a, &table[1..]).is_err());
            assert_eq!(&one[8 + 144..], r.uuid("通話").unwrap());
        }
    }
}
#[cfg(test)]
mod registry_tests {
    use super::*;
    #[test]
    #[ignore = "requires a 0.8 state backup, matching configuration and captured live status"]
    fn preserved_mixes_restore_identical_uids_without_publishing() {
        let dir = std::path::PathBuf::from(std::env::var_os("MIX_STATE").unwrap());
        let saved: Value =
            serde_json::from_slice(&std::fs::read(dir.join("virtual-registry.json")).unwrap())
                .unwrap();
        let root = Path::new(saved["published"]["root"].as_str().unwrap());
        let ids = published_ids(&dir, root).unwrap();
        let status: Value =
            serde_json::from_slice(&std::fs::read(dir.join("status")).unwrap()).unwrap();
        let expected = &status["data"]["virtual_devices"];
        let registry = Registry::read(&dir, saved.clone()).unwrap();
        let config = serde_json::from_value(saved["published"]["config"].clone()).unwrap();
        assert_eq!(
            json!(registry.published_entries(&config).unwrap()),
            *expected
        );
        assert_eq!(ids.len(), expected.as_array().unwrap().len());
        assert!(!ids.is_empty());
        for d in expected.as_array().unwrap() {
            let id = d["id"].as_str().unwrap();
            assert_eq!(ids[id], d["uid"]);
            assert!(ids[id].starts_with(ORIGINAL));
        }
    }
    #[test]
    fn rejects_ambiguous_ids() {
        for id in [" ", "id:abc", "system:input", "system:output"] {
            assert!(
                Registry::default()
                    .reconcile(&[(id.into(), "Valid".into())])
                    .is_err()
            );
        }
    }
    #[test]
    fn published_identity_is_root_bound_and_independent_of_display_name() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let mut reg = Registry::default();
        reg.reconcile(&[("mix".into(), "First".into())]).unwrap();
        let expected = reg.device_uid("First").unwrap();
        reg.reconcile(&[("mix".into(), "New".into())]).unwrap();
        let plan: crate::config::Config =
            toml::from_str("[[virtual_devices]]\nname='New'\nchannels=2").unwrap();
        let rows = reg.published_entries(&plan).unwrap();
        assert_eq!(rows[0]["id"], "mix");
        assert_eq!(rows[0]["uid"], expected);
        assert_eq!(rows[0]["low_latency"], true);
        let mut saved = json!(reg);
        saved["published"] = json!({"root":dir.path().canonicalize().unwrap(),"config":plan});
        std::fs::write(dir.path().join("virtual-registry.json"), saved.to_string()).unwrap();
        assert_eq!(
            published_ids(dir.path(), dir.path()).unwrap()["mix"],
            expected
        );
        assert!(published_ids(dir.path(), other.path()).unwrap().is_empty());
    }
    #[test]
    fn rename_and_recreate() {
        let mut r = Registry::default();
        r.reconcile(&[("desk".into(), "Old".into())]).unwrap();
        let old = r.uuid("Old").unwrap();
        let mut r: Registry = serde_json::from_value(json!(r)).unwrap();
        r.reconcile(&[("desk".into(), "New".into())]).unwrap();
        assert_eq!(r.uuid("New").unwrap(), old);
        r.reconcile(&[]).unwrap();
        r.reconcile(&[("desk".into(), "New".into())]).unwrap();
        assert_ne!(r.uuid("New").unwrap(), old);
    }
}

// One daemon writer holds the control thread across this transaction. Every
// path is fixed here, never supplied by a journal. A stage means "about to
// apply": the current target alone may already have its new bytes on disk.
pub(crate) mod publication {
    use super::*;
    use anyhow::Result;
    use sha2::{Digest, Sha256};
    use std::{fs, path::PathBuf};

    const NAME: &str = "virtual-publication.json";
    pub fn pending(dir: &Path) -> Result<bool> {
        match fs::symlink_metadata(dir.join(NAME)) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
    pub fn read(path: &Path) -> Result<Option<String>> {
        match fs::symlink_metadata(path) {
            Ok(info) => {
                ensure!(
                    info.is_file(),
                    "conflict: invalid publication file {}",
                    path.display()
                );
                Ok(Some(fs::read_to_string(path)?))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn digest(value: &str) -> String {
        format!("{:x}", Sha256::digest(value.as_bytes()))
    }
    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Target {
        old: Option<String>,
        next: Option<String>,
        old_hash: Option<String>,
        next_hash: Option<String>,
    }
    impl Target {
        fn new(old: Option<String>, next: Option<String>) -> Self {
            Self {
                old_hash: old.as_deref().map(digest),
                next_hash: next.as_deref().map(digest),
                old,
                next,
            }
        }
        fn valid(&self) -> bool {
            self.old.as_deref().map(digest) == self.old_hash
                && self.next.as_deref().map(digest) == self.next_hash
        }
    }
    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct Journal {
        schema: u8,
        root: PathBuf,
        owner: [u8; 8],
        request_id: String,
        expected: BTreeMap<String, String>,
        files: [Target; 3],
        stage: usize,
        dsp_only: bool,
    }
    impl Journal {
        pub fn prepare(
            dir: &Path,
            root: &Path,
            request: Option<&str>,
            dsp_only: bool,
            source: (Option<String>, String),
            registry: (Option<Vec<u8>>, String),
            policy: (Option<String>, Option<String>),
        ) -> Result<Self> {
            let saved: Value = serde_json::from_str(&registry.1)?;
            let reg = Registry::read(dir, saved)?;
            let journal = Self {
                schema: 1,
                root: root.canonicalize()?,
                owner: reg.owner,
                request_id: match request {
                    Some(s) => s.to_owned(),
                    None => format!("{:032x}", u128::from_be_bytes(random()?)),
                },
                expected: reg
                    .entries
                    .iter()
                    .map(|(id, e)| (id.clone(), reg.full_uid(&e.uuid)))
                    .collect(),
                files: [
                    Target::new(source.0, Some(source.1)),
                    Target::new(
                        registry.0.map(String::from_utf8).transpose()?,
                        Some(registry.1),
                    ),
                    Target::new(policy.0, policy.1),
                ],
                stage: 0,
                dsp_only,
            };
            ensure!(!pending(dir)?, "conflict: pending virtual publication");
            journal.check(dir, root)?;
            journal.plan(dir)?;
            // Never replace another writer's intent in the check/create gap.
            use std::io::Write;
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            tmp.write_all(&serde_json::to_vec(&journal)?)?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(dir.join(NAME))?;
            #[cfg(unix)]
            fs::File::open(dir)?.sync_all()?;
            Ok(journal)
        }
        pub fn load(dir: &Path, root: &Path) -> Result<Option<Self>> {
            let Some(raw) = read(&dir.join(NAME))? else {
                return Ok(None);
            };
            let journal: Self = serde_json::from_str(&raw)
                .context("conflict: invalid virtual publication journal")?;
            journal.check(dir, root)?;
            Ok(Some(journal))
        }
        fn paths(&self, dir: &Path) -> [PathBuf; 3] {
            [
                self.root.join("virtual.toml"),
                dir.join("virtual-registry.json"),
                dir.join("accepted.json"),
            ]
        }
        fn sync(&self, dir: &Path) -> Result<()> {
            crate::daemon::atomic(&dir.join(NAME), &serde_json::to_vec(self)?)
        }
        fn check(&self, dir: &Path, root: &Path) -> Result<()> {
            ensure!(
                self.schema == 1
                    && self.stage <= 4
                    && self.root == root.canonicalize()?
                    && self.owner != [0; 8]
                    && !self.request_id.is_empty()
                    && self.files.iter().all(Target::valid),
                "conflict: invalid virtual publication journal or root"
            );
            for (index, path) in self.paths(dir).iter().enumerate() {
                let current = read(path)?;
                let file = &self.files[index];
                ensure!(
                    (self.stage <= index + 1 && current == file.old)
                        || (self.stage >= index + 1 && current == file.next),
                    "conflict: external change to {}",
                    path.display()
                );
            }
            Ok(())
        }
        pub fn source(&self) -> Result<&str> {
            self.files[0]
                .next
                .as_deref()
                .context("conflict: missing publication source")
        }
        pub fn policy(&self) -> (Option<&str>, Option<&str>) {
            (self.files[2].old.as_deref(), self.files[2].next.as_deref())
        }
        pub fn plan(&self, dir: &Path) -> Result<(Registry, ValidatedConfig)> {
            let saved: Value =
                serde_json::from_str(self.files[1].next.as_deref().context("missing registry")?)?;
            ensure!(
                saved["published"]["root"] == json!(self.root),
                "conflict: wrong publication root"
            );
            let plan = crate::validate::validate_config(serde_json::from_value(
                saved["published"]["config"].clone(),
            )?)
            .map_err(|errors| anyhow::anyhow!(errors.join("; ")))?;
            let mut reg = Registry::read(dir, saved)?;
            reg.validate(&plan.config)?;
            ensure!(
                reg.owner == self.owner
                    && reg.entries.len() == self.expected.len()
                    && reg
                        .entries
                        .iter()
                        .all(|(id, e)| self.expected.get(id) == Some(&reg.full_uid(&e.uuid))),
                "conflict: publication ownership or UID changed"
            );
            let file: File = toml::from_str(self.source()?)?;
            let mut matching = reg.clone();
            matching.reconcile_file(&file.virtual_devices)?;
            ensure!(
                file.engine == plan.config.engine
                    && serde_json::to_value(matching)? == json!(reg)
                    && file
                        .virtual_devices
                        .iter()
                        .map(|d| &d.device)
                        .eq(plan.config.virtual_devices.iter()),
                "conflict: publication source and registry disagree"
            );
            let mut prior = None;
            if let Some(old) = self.files[1].old.as_deref() {
                let saved: Value = serde_json::from_str(old)?;
                let previous = Registry::read(dir, saved.clone())?;
                ensure!(
                    previous.owner == self.owner,
                    "conflict: publication owner changed"
                );
                if !previous.entries.is_empty() {
                    ensure!(
                        saved["published"]["root"] == json!(self.root),
                        "conflict: previous publication root changed"
                    );
                    let old_plan = crate::validate::validate_config(serde_json::from_value(
                        saved["published"]["config"].clone(),
                    )?)
                    .map_err(|errors| anyhow::anyhow!(errors.join("; ")))?;
                    previous.validate(&old_plan.config)?;
                    prior = Some((previous, old_plan));
                }
            }
            reg.expect_previous(prior.as_ref())?;
            Ok((reg, plan))
        }
        pub fn hardware(&self) -> bool {
            !self.dsp_only
        }
        pub fn advance(&mut self, dir: &Path, root: &Path) -> Result<()> {
            self.check(dir, root)?;
            ensure!(self.stage < 4, "publication already verified");
            ensure!(
                read(&dir.join(NAME))?.as_deref() == Some(serde_json::to_string(self)?.as_str()),
                "conflict: publication journal changed"
            );
            self.stage += 1;
            self.sync(dir)
        }
        pub fn finish(&mut self, dir: &Path, root: &Path) -> Result<()> {
            self.check(dir, root)?;
            if self.stage == 0 {
                self.advance(dir, root)?;
            }
            while self.stage <= 3 {
                self.write_target(dir, root)?;
                self.advance(dir, root)?;
            }
            self.check(dir, root)?;
            self.remove(dir)
        }
        fn write_target(&self, dir: &Path, root: &Path) -> Result<()> {
            self.check(dir, root)?;
            ensure!(
                read(&dir.join(NAME))?.as_deref() == Some(serde_json::to_string(self)?.as_str()),
                "conflict: publication journal changed"
            );
            let i = self.stage - 1;
            let path = &self.paths(dir)[i];
            let target = &self.files[i];
            if read(path)? != target.next {
                let bytes = target
                    .next
                    .as_deref()
                    .context("conflict: missing publication data")?;
                ensure!(
                    read(path)? == target.old,
                    "conflict: publication target changed"
                );
                use std::io::Write;
                let parent = path.parent().context("missing publication folder")?;
                let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
                tmp.write_all(bytes.as_bytes())?;
                tmp.as_file().sync_all()?;
                self.check(dir, root)?;
                if target.old.is_none() {
                    tmp.persist_noclobber(path)?;
                } else {
                    ensure!(
                        read(path)? == target.old,
                        "conflict: publication target changed"
                    );
                    tmp.persist(path)?;
                }
                #[cfg(unix)]
                fs::File::open(parent)?.sync_all()?;
            }
            ensure!(
                read(path)? == target.next,
                "conflict: publication readback failed"
            );
            Ok(())
        }
        pub fn cancel_before_hal(&self, dir: &Path, root: &Path) -> Result<()> {
            self.check(dir, root)?;
            ensure!(self.stage == 0, "publication has already started");
            self.remove(dir)
        }
        fn remove(&self, dir: &Path) -> Result<()> {
            let path = dir.join(NAME);
            ensure!(
                read(&path)?.as_deref() == Some(serde_json::to_string(self)?.as_str()),
                "conflict: publication journal changed"
            );
            fs::remove_file(path)?;
            #[cfg(unix)]
            fs::File::open(dir)?.sync_all()?;
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn staged(dir: &Path) -> Journal {
            let root = dir.join("config");
            fs::create_dir(&root).unwrap();
            let source =
                "[[virtual_devices]]\nid='voice'\nname='Voice'\nchannels=1\ninput_only=true\n";
            let file: File = toml::from_str(source).unwrap();
            let mut registry = Registry::default();
            registry.reconcile_file(&file.virtual_devices).unwrap();
            let config = crate::config::Config {
                output_fx: Default::default(),
                engine: file.engine,
                devices: vec![],
                routes: vec![],
                virtual_devices: file.virtual_devices.into_iter().map(|e| e.device).collect(),
            };
            let mut saved = json!(registry);
            saved["published"] = json!({"config":config,"root":root.canonicalize().unwrap()});
            fs::write(dir.join("accepted.json"), "old policy").unwrap();
            Journal::prepare(
                dir,
                &root,
                Some("request-1"),
                false,
                (None, source.into()),
                (None, saved.to_string()),
                (Some("old policy".into()), Some("new policy".into())),
            )
            .unwrap()
        }

        #[test]
        fn restart_before_and_after_each_durable_write_reuses_reserved_uid() {
            for cut in 0..=7 {
                let dir = tempfile::tempdir().unwrap();
                let dir = dir.path();
                let root = dir.join("config");
                let mut j = staged(dir);
                let uid = j.expected["voice"].clone();
                for step in 0..cut {
                    if step % 2 == 0 {
                        j.advance(dir, &root).unwrap();
                    } else {
                        j.write_target(dir, &root).unwrap();
                    }
                }
                drop(j);
                let mut loaded = Journal::load(dir, &root).unwrap().unwrap();
                let (reg, plan) = loaded.plan(dir).unwrap();
                assert_eq!(reg.device_uid("Voice").unwrap(), uid);
                assert!(plan.config.virtual_devices[0].input_only);
                loaded.finish(dir, &root).unwrap();
                assert!(!pending(dir).unwrap());
                assert_eq!(published_ids(dir, &root).unwrap()["voice"], uid);
                assert_eq!(
                    fs::read_to_string(dir.join("accepted.json")).unwrap(),
                    "new policy"
                );
            }
        }
        #[test]
        fn recovery_refuses_changed_files_roots_owners_and_corrupt_journal() {
            for step in 0..=7 {
                let dir = tempfile::tempdir().unwrap();
                let dir = dir.path();
                let root = dir.join("config");
                let mut j = staged(dir);
                for n in 0..step {
                    if n % 2 == 0 {
                        j.advance(dir, &root).unwrap();
                    } else {
                        j.write_target(dir, &root).unwrap();
                    }
                }
                assert!(Journal::load(dir, dir).is_err());
                let mut altered = serde_json::to_value(&j).unwrap();
                altered["owner"] = json!([0, 0, 0, 0, 0, 0, 0, 0]);
                fs::write(dir.join(NAME), altered.to_string()).unwrap();
                assert!(Journal::load(dir, &root).is_err());
                j.sync(dir).unwrap();
                for path in j.paths(dir) {
                    let prior = read(&path).unwrap();
                    fs::write(&path, "external").unwrap();
                    assert!(Journal::load(dir, &root).is_err());
                    assert!(j.finish(dir, &root).is_err());
                    assert_eq!(read(&path).unwrap().as_deref(), Some("external"));
                    if let Some(prior) = prior {
                        fs::write(path, prior).unwrap();
                    } else {
                        fs::remove_file(path).unwrap();
                    }
                }
                assert!(pending(dir).unwrap());
            }
        }
    }
}
