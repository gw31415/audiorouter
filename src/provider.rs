//! AudioControl v1. All HAL writes including renewal and release are serialized
//! on one control worker. Managed callbacks read just the clock and deadline.
use serde_json::Value;

#[cfg(target_os = "macos")]
pub use mac::{Provider, lease_valid, open_ui};

#[cfg(not(target_os = "macos"))]
#[derive(Default)]
pub struct Provider;
#[cfg(not(target_os = "macos"))]
impl Provider {
    pub fn apply(&mut self, _: &str, _: &Value) -> Result<(), String> {
        Err("AudioControl requires macOS".into())
    }
    pub fn healthy(&self) -> bool {
        false
    }
    pub fn release(&mut self) {}
}
#[cfg(not(target_os = "macos"))]
pub fn open_ui(_: &str) -> Result<(), String> {
    Err("no processor UI available".into())
}

#[cfg(target_os = "macos")]
mod mac {
    use super::Value;
    use crate::direct_monitor::{address, advertises, data_property, device_id};
    use objc2_core_audio::AudioObjectSetPropertyData;
    use objc2_core_foundation::{CFData, CFRetained, CFType};
    use std::{
        ptr::{NonNull, null},
        sync::{
            atomic::{AtomicU64, Ordering},
            mpsc,
        },
        thread,
        time::Duration,
    };
    const SELECTOR: u32 = u32::from_be_bytes(*b"ac01");
    type Params = [u8; 8];

    #[derive(serde::Deserialize)]
    struct Parameter {
        id: String,
        min: f64,
        max: f64,
    }
    #[derive(serde::Deserialize)]
    struct Manifest {
        version: u32,
        uid: String,
        ui: String,
        parameters: [Parameter; 2],
    }

    // Only the installed, signed driver declares the wire parameter order.
    // Keep this verification entirely outside renewals and live adjustments.
    fn descriptor() -> Result<Manifest, String> {
        use std::process::Command;
        let path = "/Library/Audio/Plug-Ins/HAL/Koe.driver";
        let signature=Command::new("/usr/bin/codesign").args(["--verify","--strict",r#"-R=anchor apple generic and identifier "dev.amas.koe.driver" and certificate leaf[subject.OU] = "P5X9736J6B""#,path]).output().map_err(|e|e.to_string())?;
        if !signature.status.success() {
            return Err("untrusted or missing AudioControl driver".into());
        }
        let result = Command::new("/usr/bin/plutil")
            .args([
                "-extract",
                "AudioControlProvider",
                "json",
                "-o",
                "-",
                &format!("{path}/Contents/Info.plist"),
            ])
            .output()
            .map_err(|e| e.to_string())?;
        let manifest: Manifest =
            serde_json::from_slice(&result.stdout).map_err(|_| "missing AudioControl manifest")?;
        if manifest.version != 1 || manifest.ui != "dev.amas.koe" {
            return Err("unsupported AudioControl manifest".into());
        }
        Ok(manifest)
    }

    fn params(schema: &[Parameter; 2], value: &Value) -> Result<Params, String> {
        let mut out = [0; 8];
        for (index, field) in schema.iter().enumerate() {
            let key = &field.id;
            let n = value
                .get(key)
                .and_then(Value::as_f64)
                .filter(|n| (field.min..=field.max).contains(n))
                .ok_or_else(|| format!("invalid {key}"))?;
            out[index * 4..index * 4 + 4].copy_from_slice(&(n as f32).to_le_bytes());
        }
        Ok(out)
    }
    struct Lease {
        device: u32,
        session: u64,
        seq: u64,
    }
    impl Lease {
        fn write(&mut self, op: u32, values: Params) -> Result<(), String> {
            self.seq += 1;
            let mut packet = [0u8; 32];
            packet[..4].copy_from_slice(b"AC01");
            packet[4..8].copy_from_slice(&op.to_le_bytes());
            packet[8..16].copy_from_slice(&self.session.to_le_bytes());
            packet[16..24].copy_from_slice(&self.seq.to_le_bytes());
            packet[24..].copy_from_slice(&values);
            let data = CFData::from_bytes(&packet);
            let ptr = CFRetained::as_ptr(&data);
            // SAFETY: the device advertises a CFPropertyList. data stays retained through the call.
            let status = unsafe {
                AudioObjectSetPropertyData(
                    self.device,
                    NonNull::from(&address(SELECTOR)),
                    0,
                    null(),
                    size_of::<*const CFType>() as u32,
                    NonNull::from(&ptr).cast(),
                )
            };
            if status != 0 {
                return Err(format!(
                    "{} (HAL {status})",
                    if op == 1 {
                        "controller_busy"
                    } else {
                        "lease_lost"
                    }
                ));
            }
            if op != 3
                && data_property(self.device, SELECTOR, 8).as_deref() != Some(values.as_slice())
            {
                return Err("control_readback_failed".into());
            }
            Ok(())
        }
    }
    impl Drop for Lease {
        fn drop(&mut self) {
            let _ = self.write(3, [0; 8]);
        }
    }
    // Darwin CLOCK_MONOTONIC includes time asleep, unlike UPTIME_RAW or
    // Instant. The driver expires after 5s; reserve 1s for scheduling and HAL.
    unsafe extern "C" {
        fn clock_gettime_nsec_np(clock: libc::clockid_t) -> u64;
    }
    #[inline]
    fn now() -> u64 {
        // SAFETY: constant Darwin clock ID, no pointers or allocation.
        unsafe { clock_gettime_nsec_np(libc::CLOCK_MONOTONIC) }
    }
    const VALID_NS: u64 = 4_000_000_000;
    const STARTING: u64 = u64::MAX;
    static DEADLINE: AtomicU64 = AtomicU64::new(0);
    #[inline]
    fn valid(deadline: u64, at: u64) -> bool {
        deadline != STARTING && at < deadline
    }
    #[inline]
    pub fn lease_valid() -> bool {
        valid(DEADLINE.load(Ordering::Acquire), now())
    }

    // Base the local deadline on request start, never on the return of a
    // potentially stalled HAL call. A timeout/release invalidates its CAS.
    fn publish(clock: &AtomicU64, prior: u64, start: u64, end: u64) -> Result<(), String> {
        let next = start.saturating_add(VALID_NS);
        if (prior != STARTING && !valid(prior, end))
            || !valid(next, end)
            || clock
                .compare_exchange(prior, next, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return Err("lease_lost".into());
        }
        Ok(())
    }
    type Ack = mpsc::SyncSender<Result<(), String>>;
    struct Worker {
        manifest: Manifest,
        tx: Option<mpsc::Sender<(Params, Ack)>>,
        done: mpsc::Receiver<()>,
        join: thread::JoinHandle<()>,
    }
    #[derive(Default)]
    pub struct Provider(Option<Worker>);
    impl Provider {
        pub fn apply(&mut self, uid: &str, value: &Value) -> Result<(), String> {
            let (ack, result) = mpsc::sync_channel(1);
            if let Some(w) = &self.0
                && w.manifest.uid == uid
                && self.healthy()
            {
                let values = params(&w.manifest.parameters, value)?;
                w.tx.as_ref()
                    .ok_or("lease_lost")?
                    .send((values, ack))
                    .map_err(|_| "lease_lost")?;
            } else {
                self.release();
                if self.0.is_some() {
                    return Err("controller_busy: previous HAL worker pending".into());
                }
                let manifest = descriptor()?;
                if uid != manifest.uid {
                    return Err("AudioControl device mismatch".into());
                }
                let mut values = params(&manifest.parameters, value)?;
                let uid = uid.to_owned();
                let (tx, rx) = mpsc::channel::<(Params, Ack)>();
                let (done_tx, done) = mpsc::sync_channel(1);
                DEADLINE.store(STARTING, Ordering::Release);
                let join = thread::Builder::new()
                    .name("audio-control".into())
                    .spawn(move || {
                        let mut lease = None;
                        let mut step = || -> Result<(), String> {
                            let device = device_id(&uid)
                                .filter(|id| {
                                    crate::audio::inline_monitor::provider(*id).as_deref()
                                        == Some("dev.amas.koe.driver")
                                })
                                .filter(|id| advertises(*id, SELECTOR))
                                .ok_or("AudioControl v1 unavailable or unexpected HAL owner")?;
                            if DEADLINE.load(Ordering::Acquire) != STARTING {
                                return Err("control_timeout".into());
                            }
                            let controller = lease.insert(Lease {
                                device,
                                session: getrandom::u64().map_err(|e| e.to_string())?.max(1),
                                seq: 0,
                            });
                            let start = now();
                            controller.write(1, values)?;
                            publish(&DEADLINE, STARTING, start, now())
                        };
                        let mut response = step();
                        let mut reply = Some(ack);
                        loop {
                            let failed = response.is_err();
                            if failed {
                                DEADLINE.store(0, Ordering::Release);
                            }
                            if let Some(ack) = reply {
                                let _ = ack.send(response);
                            }
                            if failed {
                                break;
                            }
                            reply = match rx.recv_timeout(Duration::from_secs(1)) {
                                Ok((new, ack)) => {
                                    values = new;
                                    Some(ack)
                                }
                                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                                Err(mpsc::RecvTimeoutError::Timeout) => None,
                            };
                            let prior = DEADLINE.load(Ordering::Acquire);
                            let start = now();
                            if !valid(prior, start) {
                                break;
                            }
                            response = lease
                                .as_mut()
                                .expect("acquired lease")
                                .write(2, values)
                                .and_then(|_| publish(&DEADLINE, prior, start, now()));
                        }
                        DEADLINE.store(0, Ordering::Release);
                        drop(lease);
                        let _ = done_tx.send(());
                    })
                    .map_err(|e| e.to_string())?;
                self.0 = Some(Worker {
                    manifest,
                    tx: Some(tx),
                    done,
                    join,
                });
            }
            match result.recv_timeout(Duration::from_secs(2)) {
                Ok(Ok(())) if self.healthy() => Ok(()),
                reply => {
                    DEADLINE.store(0, Ordering::Release);
                    Err(match reply {
                        Ok(Err(e)) => e,
                        Err(mpsc::RecvTimeoutError::Timeout) => "control_timeout".into(),
                        _ => "lease_lost".into(),
                    })
                }
            }
        }
        pub fn healthy(&self) -> bool {
            self.0
                .as_ref()
                .is_some_and(|w| w.tx.is_some() && lease_valid() && !w.join.is_finished())
        }
        pub fn release(&mut self) {
            if let Some(w) = &mut self.0 {
                DEADLINE.store(0, Ordering::Release);
                // Retain a timed-out worker, preventing a second acquisition
                // until the old session has actually finished releasing.
                let wait = if w.tx.take().is_some() {
                    Duration::from_millis(100)
                } else {
                    Duration::ZERO
                };
                // done is sent after the final HAL release and the last
                // deadline store. Never join a possibly stuck HAL thread.
                if w.done.recv_timeout(wait).is_ok() || w.join.is_finished() {
                    self.0 = None;
                }
            }
        }
    }
    impl Drop for Provider {
        fn drop(&mut self) {
            self.release();
        }
    }

    pub fn open_ui(id: &str) -> Result<(), String> {
        crate::dashboard::launch(Some(id))
            .map_err(|e| format!("cannot open AudioRouter dashboard: {e}"))
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn deadline_fails_closed_after_sleep_or_cancelled_write() {
            let clock = AtomicU64::new(STARTING);
            assert!(!valid(STARTING, 1));
            publish(&clock, STARTING, 10, 20).unwrap();
            let deadline = clock.load(Ordering::Acquire);
            assert!(valid(deadline, deadline - 1));
            assert!(!valid(deadline, deadline));
            assert!(publish(&clock, deadline, 20, deadline + 1).is_err());
            clock.store(0, Ordering::Release);
            assert!(publish(&clock, deadline, 20, 21).is_err());
            assert_eq!(clock.load(Ordering::Acquire), 0);
            assert!(publish(&clock, 0, 20, 21).is_err());
            assert!(now() > 0);
        }
        #[test]
        fn stalled_worker_is_retained_without_waiting_for_hal() {
            let (tx, _rx) = mpsc::channel();
            let (done_tx, done) = mpsc::sync_channel(1);
            let (resume, pause) = mpsc::channel();
            let join = thread::spawn(move || {
                let _ = pause.recv();
                let _ = done_tx.send(());
            });
            let manifest = Manifest {
                version: 1,
                uid: "test".into(),
                ui: String::new(),
                parameters: ["a", "b"].map(|k| Parameter {
                    id: k.into(),
                    min: 0.,
                    max: 1.,
                }),
            };
            let mut provider = Provider(Some(Worker {
                manifest,
                tx: Some(tx),
                done,
                join,
            }));
            provider.release();
            assert!(!provider.healthy());
            assert!(provider.0.is_some());
            assert!(
                provider
                    .apply("test", &Value::Null)
                    .unwrap_err()
                    .contains("controller_busy")
            );
            resume.send(()).unwrap();
            let worker = provider.0.take().unwrap();
            worker.join.join().unwrap();
        }
        #[test]
        fn values() {
            let fields = ["pitch", "formant"].map(|key| Parameter {
                id: key.into(),
                min: -12.,
                max: 12.,
            });
            assert!(params(&fields, &serde_json::json!({"pitch":12.01,"formant":0})).is_err());
            assert_eq!(
                params(&fields, &serde_json::json!({"pitch":-12,"formant":1.5})).unwrap()[4..],
                1.5f32.to_le_bytes()
            );
        }
    }
}
