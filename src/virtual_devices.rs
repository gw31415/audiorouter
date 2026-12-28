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

    fn packet(registry: &Registry, plan: &ValidatedConfig) -> Result<Vec<u8>, AppError> {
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
                &(u32::from(dev.channels) | flags | if dev.input_only { INPUT_ONLY } else { 0 })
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
    pub struct Change(Option<(u32, Vec<u8>)>);
    impl Change {
        pub fn commit(mut self) {
            self.0 = None;
        }
    }
    impl Drop for Change {
        fn drop(&mut self) {
            if let Some((id, bytes)) = self.0.take()
                && let Err(e) = write(id, &bytes)
            {
                tracing::error!("could not restore virtual devices: {e}");
            }
        }
    }

    struct Update {
        id: u32,
        old: Vec<u8>,
        new: Vec<u8>,
    }

    fn prepare(path: &Registry, plan: &ValidatedConfig) -> Result<Option<Update>, AppError> {
        let devices = &plan.config.virtual_devices;
        let Some(id) = plugin() else {
            return if devices.is_empty() {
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
            write(id, &new)?;
            change.0 = Some((id, old));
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
