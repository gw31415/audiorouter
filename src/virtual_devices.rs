//! Control plane for the optional macOS loopback plug-in. A configuration
//! owns a set of devices. No audio samples cross this interface.
use crate::{error::AppError, validate::ValidatedConfig};
use std::path::Path;

#[cfg(target_os = "macos")]
pub use mac::{BUNDLE_ID, UID_PREFIX, begin, check};

#[cfg(not(target_os = "macos"))]
pub fn check(_: &Path, plan: &ValidatedConfig) -> Result<(), AppError> {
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
pub fn begin(path: &Path, plan: &ValidatedConfig) -> Result<Change, AppError> {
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

    pub const BUNDLE_ID: &str = "dev.amas.audiorouter.driver";
    pub const UID_PREFIX: &str = "dev.amas.audiorouter.";
    const LIST: u32 = u32::from_be_bytes(*b"arv1");
    const RECORD: usize = 144;
    // Flag opt-outs only, keeping legacy records in automatic mode.
    const DISABLE_LOW_LATENCY: u32 = 1 << 31;
    const MAX: usize = 32;
    type Owner = [u8; 8];
    const INSTALL: &str = "AudioRouter.driver unavailable. Install the macOS driver with scripts/install-driver.sh before using [[virtual_devices]].";

    // FNV-1a of the full path stays stable across atomic saves and software
    // upgrades. The token namespaces configurations, it is not a credential.
    fn owner(path: &Path) -> Owner {
        path.as_os_str()
            .as_encoded_bytes()
            .iter()
            .fold(0xcbf29ce484222325u64, |n, b| {
                (n ^ u64::from(*b)).wrapping_mul(0x100000001b3)
            })
            .to_be_bytes()
    }

    fn uid(key: Owner, name: &str) -> String {
        format!("{UID_PREFIX}{:016x}.{name}", u64::from_be_bytes(key))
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

    fn packet(key: Owner, plan: &ValidatedConfig) -> Vec<u8> {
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
            record[12..16].copy_from_slice(&(u32::from(dev.channels) | flags).to_le_bytes());
            record[16..16 + dev.name.len()].copy_from_slice(dev.name.as_bytes());
            bytes.extend(record);
        }
        bytes
    }

    fn previous(key: Owner, table: &[u8]) -> Result<Vec<u8>, AppError> {
        if !table.len().is_multiple_of(RECORD) || table.len() > MAX * RECORD {
            return Err(AppError::runtime("invalid AudioRouter.driver response"));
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
        // SAFETY: arv1 is advertised as a CFPropertyListRef. data lives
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
                "AudioRouter.driver rejected the update ({status:#x}). Check for duplicate names, busy format changes or the {MAX}-device limit."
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

    pub fn check(path: &Path, plan: &ValidatedConfig) -> Result<(), AppError> {
        prepare(path, plan).map(|_| ())
    }

    struct Update {
        id: u32,
        key: Owner,
        old: Vec<u8>,
        new: Vec<u8>,
    }

    fn prepare(path: &Path, plan: &ValidatedConfig) -> Result<Option<Update>, AppError> {
        let devices = &plan.config.virtual_devices;
        let Some(id) = plugin() else {
            return if devices.is_empty() {
                Ok(None)
            } else {
                Err(AppError::runtime(INSTALL))
            };
        };
        let canonical = path
            .canonicalize()
            .map_err(|e| AppError::runtime(format!("{}: {e}", path.display())))?;
        let key = owner(&canonical);
        let table = data_property(id, LIST, MAX * RECORD)
            .ok_or_else(|| AppError::runtime("cannot read AudioRouter.driver device list"))?;
        let old = previous(key, &table)?;
        let new = packet(key, plan);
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
            let name = std::ffi::CStr::from_bytes_until_nul(&record[16..])
                .ok()
                .and_then(|s| s.to_str().ok())
                .ok_or_else(|| AppError::runtime("invalid virtual device name from driver"))?;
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
                let name = device.to_string();
                if devices.iter().any(|d| d.name == name)
                    && !device.id().is_ok_and(|id| id.id() == uid(key, &name))
                {
                    return Err(AppError::config(format!(
                        "virtual device name {name:?} is already in use"
                    )));
                }
            }
        }
        Ok(Some(Update { id, key, old, new }))
    }

    pub fn begin(path: &Path, plan: &ValidatedConfig) -> Result<Change, AppError> {
        let Some(Update { id, key, old, new }) = prepare(path, plan)? else {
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
            let name = uid(key, &device.name);
            while device_id(&name).is_none() {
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
        fn packet_preserves_channel_count_and_marks_only_opt_outs() {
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
"#,
                )
                .unwrap(),
            )
            .unwrap();
            let key = owner(Path::new("/a/config.toml"));
            let bytes = packet(key, &plan);
            assert_eq!(&bytes[20..24], &[16, 0, 0, 0x80]);
            assert_eq!(&bytes[RECORD + 20..RECORD + 24], &[2, 0, 0, 0]);
            assert_eq!(previous(key, &bytes[8..]).unwrap(), bytes);
        }

        #[test]
        fn driver_packet_is_owner_scoped_and_utf8() {
            let plan = crate::validate::validate_config(
                toml::from_str("[[virtual_devices]]\nname='通話'\nchannels=1").unwrap(),
            )
            .unwrap();
            let a = owner(Path::new("/a/config.toml"));
            let b = owner(Path::new("/b/config.toml"));
            let one = packet(a, &plan);
            let two = packet(b, &plan);
            assert_ne!(a, b);
            assert_eq!(one.len(), 8 + RECORD);
            assert_eq!(&one[16..20], &48000u32.to_le_bytes());
            assert_eq!(&one[20..24], &1u32.to_le_bytes());
            assert_eq!(&one[24..30], "通話".as_bytes());
            let table = [&one[8..], &two[8..]].concat();
            assert_eq!(previous(b, &table).unwrap(), two);
            assert_eq!(previous(a, &[]).unwrap(), a);
            assert!(previous(a, &table[1..]).is_err());
            assert_eq!(
                uid([0, 1, 2, 3, 4, 5, 6, 255], "通話"),
                "dev.amas.audiorouter.00010203040506ff.通話"
            );
        }
    }
}
